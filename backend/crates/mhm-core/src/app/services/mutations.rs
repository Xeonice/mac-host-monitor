use chrono::Utc;
use serde_json::{json, Value};
use std::collections::HashSet;

use crate::app::context::AppContext;
use crate::app::error::{AppError, AppResult};
use crate::app::hosts::{resolve_host, HostTarget};
use crate::app::nodes::{
    call_node_rpc, paired_node_services_full, update_paired_node_services, PairedNodeServicesData,
};
use crate::app::services::{
    service_snapshots, RemoveServiceResult, SaveServiceResult, SaveVerifyMode,
    ServiceSnapshotsResult, NODE_SERVICE_RPC_TIMEOUT_MS,
};
use crate::fleet::NodeServicesUpdate;
use crate::models::{PairedNodeRow, ServiceStatusSnapshot};
use crate::services::definitions::{
    delete_dropin_service, load_services_config, normalize_service_def_for_save,
    save_dropin_service, ServiceConfigIssue, ServiceDef,
};
use crate::services::history::normalize_service_range;
use crate::services::probe::{test_service_definition, ProbeOutcome};

async fn sync_paired_node_services(
    ctx: &AppContext,
    node: &PairedNodeRow,
    rpc_res: &Value,
    range: &str,
    checked_at: i64,
) -> PairedNodeServicesData {
    if let Some(svcs_val) = rpc_res.get("services") {
        if let Ok(svcs) = serde_json::from_value::<Vec<ServiceStatusSnapshot>>(svcs_val.clone()) {
            let interval_seconds = rpc_res
                .get("intervalSeconds")
                .or_else(|| rpc_res.get("interval_seconds"))
                .and_then(|v| v.as_u64());
            let config_issues = rpc_res
                .get("configIssues")
                .and_then(|v| serde_json::from_value::<Vec<ServiceConfigIssue>>(v.clone()).ok());
            update_paired_node_services(
                ctx,
                node,
                NodeServicesUpdate {
                    services: svcs,
                    checked_at: Some(checked_at),
                    interval_seconds,
                    config_issues,
                },
            )
            .await;
        }
    }
    paired_node_services_full(ctx, node, range, false)
        .await
        .unwrap_or_else(|_| PairedNodeServicesData {
            checked_at,
            interval_seconds: None,
            config_issues: Vec::new(),
            services: Vec::new(),
        })
}

async fn refresh_local_and_snapshot(
    ctx: &AppContext,
    host: Option<&str>,
    range: &str,
) -> AppResult<ServiceSnapshotsResult> {
    if let Some(local) = &ctx.local {
        local
            .probes
            .refresh_now(&ctx.http, &ctx.config, &ctx.store)
            .await;
    }
    service_snapshots(ctx, host, Some(range)).await
}

async fn forward_paired_node_service_rpc(
    ctx: &AppContext,
    node_id: &str,
    method: &str,
    mut def: ServiceDef,
) -> AppResult<Value> {
    def.host = Some("local".to_string());
    let params = serde_json::to_value(&def)
        .map_err(|e| AppError::InvalidInput(format!("无效的服务定义：{e}")))?;
    call_node_rpc(ctx, node_id, method, params, NODE_SERVICE_RPC_TIMEOUT_MS).await
}

fn canonical_service_host(ctx: &AppContext, raw_host: Option<&str>) -> String {
    match resolve_host(ctx, raw_host) {
        Ok(HostTarget::Local) => ctx.config.local_host_name(),
        Ok(HostTarget::Beszel(b)) => b.name,
        Ok(HostTarget::Paired(p)) => p.name,
        Err(_) => raw_host
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(|| ctx.config.local_host_name()),
    }
}

fn normalize_local_service_def(ctx: &AppContext, def: &ServiceDef) -> AppResult<ServiceDef> {
    let target_host = canonical_service_host(ctx, def.host.as_deref());
    let target_host_lc = target_host.to_lowercase();
    let target_name = def.name.trim();
    let loaded = load_services_config(&ctx.config);
    let existing_id = loaded
        .services
        .iter()
        .find(|s| {
            canonical_service_host(ctx, s.host.as_deref()).to_lowercase() == target_host_lc
                && s.name.trim() == target_name
        })
        .map(|s| s.id.clone());
    let taken_ids: HashSet<String> = loaded.services.iter().map(|s| s.id.clone()).collect();
    let identity_key = format!("service\0{target_host_lc}\0{target_name}");

    normalize_service_def_for_save(def, existing_id.as_deref(), &identity_key, |cand| {
        taken_ids.contains(cand)
    })
    .map_err(|e| AppError::InvalidInput(e.to_string()))
}

fn apply_beszel_default_host(def: &mut ServiceDef, beszel_name: String) {
    let needs_default = def
        .host
        .as_deref()
        .map(str::trim)
        .is_none_or(|h| h.is_empty() || h.eq_ignore_ascii_case("local"));
    if needs_default {
        def.host = Some(beszel_name);
    }
}

pub async fn test_service_with_def(
    ctx: &AppContext,
    host: Option<&str>,
    mut def: ServiceDef,
) -> AppResult<(ServiceDef, ProbeOutcome)> {
    let has_checks = def
        .checks
        .as_ref()
        .is_some_and(|cs| cs.iter().any(|c| !c.check_type.trim().is_empty()));
    let svc_type = def.svc_type.as_deref().unwrap_or("").trim();
    let has_type = !svc_type.is_empty() && !svc_type.eq_ignore_ascii_case("composite");
    if !has_checks && !has_type {
        return Err(AppError::invalid_input("请提供有效的探测配置"));
    }

    match resolve_host(ctx, host)? {
        HostTarget::Paired(node) => {
            let res =
                forward_paired_node_service_rpc(ctx, &node.id, "test_service", def.clone()).await?;
            let outcome: ProbeOutcome = serde_json::from_value(res)
                .map_err(|e| AppError::upstream(format!("解析子节点探测结果失败：{e}")))?;
            return Ok((def, outcome));
        }
        HostTarget::Beszel(b) => apply_beszel_default_host(&mut def, b.name),
        HostTarget::Local => {}
    }

    let norm = if !def.name.trim().is_empty() {
        let mut n = normalize_local_service_def(ctx, &def)?;
        if !def.extra.is_empty() {
            n.extra = def.extra;
        }
        n
    } else {
        if has_checks {
            def.svc_type = Some("composite".to_string());
        }
        def
    };
    let outcome = test_service_definition(&ctx.http, &ctx.config, &norm).await;
    Ok((norm, outcome))
}

pub async fn test_service(
    ctx: &AppContext,
    host: Option<&str>,
    def: ServiceDef,
) -> AppResult<ProbeOutcome> {
    test_service_with_def(ctx, host, def)
        .await
        .map(|(_, outcome)| outcome)
}

pub async fn save_service(
    ctx: &AppContext,
    host: Option<&str>,
    def: ServiceDef,
    verify: SaveVerifyMode,
    range: Option<&str>,
) -> AppResult<SaveServiceResult> {
    save_service_with_snapshot_host(ctx, host, host, def, verify, range).await
}

pub async fn save_service_with_snapshot_host(
    ctx: &AppContext,
    host: Option<&str>,
    snapshot_host: Option<&str>,
    mut def: ServiceDef,
    verify: SaveVerifyMode,
    range: Option<&str>,
) -> AppResult<SaveServiceResult> {
    let norm_range = normalize_service_range(range);

    match resolve_host(ctx, host)? {
        HostTarget::Paired(node) => {
            let res = forward_paired_node_service_rpc(ctx, &node.id, "upsert_service", def).await?;
            let data = sync_paired_node_services(
                ctx,
                &node,
                &res,
                norm_range,
                Utc::now().timestamp_millis(),
            )
            .await;
            let saved_def = res
                .get("saved")
                .cloned()
                .and_then(|v| serde_json::from_value::<ServiceDef>(v).ok())
                .map(|d| d.without_source_file());
            return Ok(SaveServiceResult {
                saved: true,
                service: saved_def,
                file: None,
                interval_seconds: data.interval_seconds,
                probe_result: None,
                range: norm_range.to_string(),
                services: data.services,
            });
        }
        HostTarget::Beszel(b) => apply_beszel_default_host(&mut def, b.name),
        HostTarget::Local => {}
    }

    // Validate & normalize once before any pre-save probe or disk write.
    let clean = normalize_local_service_def(ctx, &def)?;
    let probe_result = if verify != SaveVerifyMode::Skip {
        let probe = test_service_definition(&ctx.http, &ctx.config, &clean).await;
        if probe.status == "down" && verify == SaveVerifyMode::RequireHealthy {
            return Ok(SaveServiceResult {
                saved: false,
                service: Some(clean.without_source_file()),
                file: None,
                interval_seconds: None,
                probe_result: Some(probe),
                range: norm_range.to_string(),
                services: Vec::new(),
            });
        }
        Some(probe)
    } else {
        None
    };

    let saved = save_dropin_service(&ctx.config, &clean).map_err(AppError::Internal)?;
    let file = saved.source_file.clone();
    let (interval_seconds, services) = if ctx.local.is_some() {
        let snap = refresh_local_and_snapshot(ctx, snapshot_host, norm_range).await?;
        (snap.interval_seconds, snap.services)
    } else {
        let iv = load_services_config(&ctx.config).interval_seconds;
        (Some(iv), Vec::new())
    };

    Ok(SaveServiceResult {
        saved: true,
        service: Some(saved.without_source_file()),
        file,
        interval_seconds,
        probe_result,
        range: norm_range.to_string(),
        services,
    })
}

pub async fn remove_service(
    ctx: &AppContext,
    host: Option<&str>,
    id: &str,
    range: Option<&str>,
) -> AppResult<RemoveServiceResult> {
    let norm_range = normalize_service_range(range);

    match resolve_host(ctx, host)? {
        HostTarget::Paired(node) => {
            let res = call_node_rpc(
                ctx,
                &node.id,
                "remove_service",
                json!({ "id": id }),
                NODE_SERVICE_RPC_TIMEOUT_MS,
            )
            .await?;
            if res.get("deleted").and_then(|v| v.as_bool()) != Some(true) {
                return Ok(RemoveServiceResult {
                    deleted: false,
                    file: None,
                    is_paired: true,
                    range: norm_range.to_string(),
                    services: Vec::new(),
                });
            }
            let data = sync_paired_node_services(
                ctx,
                &node,
                &res,
                norm_range,
                Utc::now().timestamp_millis(),
            )
            .await;
            let file = res.get("file").and_then(|v| v.as_str()).map(String::from);
            Ok(RemoveServiceResult {
                deleted: true,
                file,
                is_paired: true,
                range: norm_range.to_string(),
                services: data.services,
            })
        }
        HostTarget::Local | HostTarget::Beszel(_) => {
            let del = delete_dropin_service(&ctx.config, id).map_err(AppError::Internal)?;
            if !del.deleted {
                return Ok(RemoveServiceResult {
                    deleted: false,
                    file: del.file,
                    is_paired: false,
                    range: norm_range.to_string(),
                    services: Vec::new(),
                });
            }

            let services = if ctx.local.is_some() {
                refresh_local_and_snapshot(ctx, host, norm_range)
                    .await?
                    .services
            } else {
                Vec::new()
            };

            Ok(RemoveServiceResult {
                deleted: true,
                file: del.file,
                is_paired: false,
                range: norm_range.to_string(),
                services,
            })
        }
    }
}

pub async fn refresh_services(
    ctx: &AppContext,
    host: Option<&str>,
    range: Option<&str>,
) -> AppResult<ServiceSnapshotsResult> {
    let norm_range = normalize_service_range(range);
    let raw = host.map(str::trim).filter(|s| !s.is_empty());

    if raw.is_none() || raw.is_some_and(|h| h.eq_ignore_ascii_case("all")) {
        return refresh_local_and_snapshot(ctx, raw, norm_range).await;
    }

    match resolve_host(ctx, raw)? {
        HostTarget::Paired(node) => {
            let rpc_res = call_node_rpc(
                ctx,
                &node.id,
                "refresh_services",
                json!({}),
                NODE_SERVICE_RPC_TIMEOUT_MS,
            )
            .await?;
            let checked_at = rpc_res
                .get("checkedAt")
                .and_then(|v| v.as_i64())
                .unwrap_or_else(|| Utc::now().timestamp_millis());
            let data =
                sync_paired_node_services(ctx, &node, &rpc_res, norm_range, checked_at).await;
            let mut out = ServiceSnapshotsResult::from_paired(norm_range, data);
            out.checked_at = checked_at;
            Ok(out)
        }
        HostTarget::Local | HostTarget::Beszel(_) => {
            refresh_local_and_snapshot(ctx, raw, norm_range).await
        }
    }
}
