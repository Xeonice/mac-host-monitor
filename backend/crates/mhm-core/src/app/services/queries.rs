use chrono::Utc;
use serde_json::{json, Value};

use crate::app::context::AppContext;
use crate::app::error::{AppError, AppResult};
use crate::app::hosts::{offline_paired_hosts_for_ids, resolve_host, HostTarget};
use crate::app::nodes::{call_node_rpc, paired_node_services_full};
use crate::app::services::{
    DiscoverCandidate, DiscoverFilter, DiscoverServicesResult, ServiceDefinitionsResult,
    ServiceSnapshotsResult, NODE_SERVICE_RPC_TIMEOUT_MS,
};
use crate::services::definitions::{ServiceConfigIssue, ServiceDef};
use crate::services::discovery::discover_local_services;
use crate::services::history::{
    enrich_snapshots_for_range, format_service_overview_item, normalize_service_range,
};
use crate::services::labels::load_effective_service_definitions;
use crate::services::scheduler::{filter_snapshots_by_host, run_probe_pass, LocalServiceSnapshots};
use crate::services::targets::{LocalHostIdentity, MonitoredTargets};

async fn get_local_raw_snapshots_full(ctx: &AppContext) -> LocalServiceSnapshots {
    if let Some(local) = &ctx.local {
        local.probes.wait_ready().await;
        return local.probes.snapshots_full().await;
    }
    let pass = run_probe_pass(&ctx.http, &ctx.config, &ctx.store, false, None).await;
    LocalServiceSnapshots {
        checked_at: pass.checked_at,
        interval_seconds: pass.interval_seconds,
        config_issues: pass.config_issues,
        snapshots: pass.snapshots,
    }
}

async fn load_local_definitions_with_meta(
    ctx: &AppContext,
) -> (u64, Vec<ServiceDef>, Vec<ServiceConfigIssue>) {
    if let Some(local) = &ctx.local {
        return local.probes.definitions_with_meta(&ctx.config).await;
    }
    let (interval, defs, issues) = load_effective_service_definitions(&ctx.config).await;
    (
        interval,
        defs.into_iter().map(|d| d.without_source_file()).collect(),
        issues,
    )
}

async fn local_service_snapshots_for_filter(
    ctx: &AppContext,
    host_filter: Option<&str>,
    norm_range: &str,
) -> ServiceSnapshotsResult {
    let raw = get_local_raw_snapshots_full(ctx).await;
    let filtered = filter_snapshots_by_host(raw.snapshots, host_filter);
    let enriched = enrich_snapshots_for_range(&ctx.store, filtered, norm_range);
    ServiceSnapshotsResult {
        checked_at: raw.checked_at,
        range: norm_range.to_string(),
        interval_seconds: Some(raw.interval_seconds),
        config_issues: raw.config_issues,
        services: enriched,
    }
}

/// Returns service status snapshots enriched with history for the requested `range`,
/// filtered according to the unified host-selection rules:
/// - Empty: all snapshots from the local scheduler (including remote hosts probed locally)
/// - `local` / `localhost` / `127.0.0.1` / local host name: local host only
/// - `all`: all local scheduler snapshots + all paired sub-nodes (interval is `None`, issues merged)
/// - Paired sub-node id or name: that sub-node
/// - Beszel/NAS id or name: local snapshots tagged for that NAS
/// - Unrecognized host: if local snapshots contain services tagged with that custom host label
///   (e.g. `host: router`), returns them; otherwise returns `AppError::UnknownHost`.
pub async fn service_snapshots(
    ctx: &AppContext,
    host: Option<&str>,
    range: Option<&str>,
) -> AppResult<ServiceSnapshotsResult> {
    service_snapshots_with_paired_ids(ctx, host, range)
        .await
        .map(|(res, _)| res)
}

async fn service_snapshots_with_paired_ids(
    ctx: &AppContext,
    host: Option<&str>,
    range: Option<&str>,
) -> AppResult<(ServiceSnapshotsResult, Vec<String>)> {
    let norm_range = normalize_service_range(range);
    let raw = host.unwrap_or("").trim();

    if raw.is_empty() {
        return Ok((
            local_service_snapshots_for_filter(ctx, None, norm_range).await,
            Vec::new(),
        ));
    }

    if raw.eq_ignore_ascii_case("all") {
        let mut combined = local_service_snapshots_for_filter(ctx, None, norm_range).await;
        combined.interval_seconds = None;
        let mut paired_ids = Vec::new();
        if let Ok(nodes) = ctx.store.list_paired_nodes() {
            for node in nodes {
                paired_ids.push(node.id.clone());
                if let Ok(mut data) = paired_node_services_full(ctx, &node, norm_range, false).await
                {
                    if data.checked_at > combined.checked_at {
                        combined.checked_at = data.checked_at;
                    }
                    combined.config_issues.append(&mut data.config_issues);
                    combined.services.append(&mut data.services);
                }
            }
        }
        return Ok((combined, paired_ids));
    }

    match resolve_host(ctx, Some(raw)) {
        Ok(HostTarget::Paired(node)) => {
            let id = node.id.clone();
            let data = paired_node_services_full(ctx, &node, norm_range, true).await?;
            Ok((
                ServiceSnapshotsResult::from_paired(norm_range, data),
                vec![id],
            ))
        }
        Ok(HostTarget::Local) => {
            let local_name = ctx.config.local_host_name();
            Ok((
                local_service_snapshots_for_filter(ctx, Some(&local_name), norm_range).await,
                Vec::new(),
            ))
        }
        Ok(HostTarget::Beszel(b)) => Ok((
            local_service_snapshots_for_filter(ctx, Some(&b.name), norm_range).await,
            Vec::new(),
        )),
        Err(err @ AppError::UnknownHost { .. }) => {
            // Custom service host labels (e.g. `host: router`) are valid if at least one
            // local service snapshot is tagged with that label.
            let res = local_service_snapshots_for_filter(ctx, Some(raw), norm_range).await;
            if res.services.is_empty() {
                Err(err)
            } else {
                Ok((res, Vec::new()))
            }
        }
        Err(err) => Err(err),
    }
}

/// Formatted multi-range SLA overview JSON used by CLI `status`, MCP `get_services_status`,
/// and `triage_incident`.
pub async fn get_services_overview(
    ctx: &AppContext,
    host: Option<&str>,
    range: &str,
    incidents_only: bool,
) -> AppResult<Value> {
    let norm_range = normalize_service_range(Some(range));
    let (snaps, paired_ids) =
        service_snapshots_with_paired_ids(ctx, host, Some(norm_range)).await?;
    let offline_hosts = offline_paired_hosts_for_ids(ctx, &paired_ids).await;

    let detailed: Vec<Value> = snaps
        .services
        .iter()
        .map(|s| format_service_overview_item(s, norm_range))
        .collect();
    let total = detailed.len();
    let count_status = |st: &str| {
        detailed
            .iter()
            .filter(|d| d["status"].as_str() == Some(st))
            .count()
    };
    let has_incidents = |d: &Value| d["incidents"].as_array().is_some_and(|a| !a.is_empty());
    let (up, warn, down) = (
        count_status("up"),
        count_status("warn"),
        count_status("down"),
    );
    let with_incidents = detailed.iter().filter(|d| has_incidents(d)).count();

    let out_services: Vec<Value> = if incidents_only {
        detailed
            .into_iter()
            .filter(|d| d["status"].as_str() != Some("up") || has_incidents(d))
            .collect()
    } else {
        detailed
    };

    Ok(json!({
        "range": norm_range,
        "summary": {
            "total": total,
            "up": up,
            "warn": warn,
            "down": down,
            "withIncidentsInRange": with_incidents,
        },
        "offlineHosts": offline_hosts,
        "configIssues": snaps.config_issues,
        "services": out_services,
    }))
}

/// Returns effective service definitions (config + drop-ins + container/Pod label-discovered)
/// stripped of `_sourceFile`.
pub async fn service_definitions(
    ctx: &AppContext,
    host: Option<&str>,
) -> AppResult<ServiceDefinitionsResult> {
    match resolve_host(ctx, host)? {
        HostTarget::Paired(node) => {
            let res = call_node_rpc(
                ctx,
                &node.id,
                "list_services",
                json!({}),
                NODE_SERVICE_RPC_TIMEOUT_MS,
            )
            .await?;
            let defs_val = res
                .get("definitions")
                .or_else(|| res.get("services"))
                .ok_or_else(|| {
                    AppError::upstream(format!(
                        "子节点「{}」返回的 list_services 缺少 definitions",
                        node.name
                    ))
                })?;
            let definitions: Vec<ServiceDef> =
                serde_json::from_value::<Vec<ServiceDef>>(defs_val.clone())
                    .map_err(|e| {
                        AppError::upstream(format!(
                            "子节点「{}」返回的 list_services 格式无效：{e}",
                            node.name
                        ))
                    })?
                    .into_iter()
                    .map(|d| d.without_source_file())
                    .collect();
            let interval_seconds = res
                .get("interval_seconds")
                .or_else(|| res.get("intervalSeconds"))
                .and_then(|v| v.as_u64());
            let config_issues = res
                .get("configIssues")
                .and_then(|v| serde_json::from_value::<Vec<ServiceConfigIssue>>(v.clone()).ok())
                .unwrap_or_default();
            Ok(ServiceDefinitionsResult {
                host: node.name,
                is_paired: true,
                interval_seconds,
                config_issues,
                definitions,
            })
        }
        target @ (HostTarget::Local | HostTarget::Beszel(_)) => {
            let (interval_seconds, mut definitions, config_issues) =
                load_local_definitions_with_meta(ctx).await;
            let host = match target {
                HostTarget::Beszel(b) => {
                    definitions.retain(|d| {
                        d.host
                            .as_deref()
                            .map(str::trim)
                            .is_some_and(|h| h.eq_ignore_ascii_case(&b.name))
                    });
                    b.name
                }
                _ => ctx.config.local_host_name(),
            };
            Ok(ServiceDefinitionsResult {
                host,
                is_paired: false,
                interval_seconds: Some(interval_seconds),
                config_issues,
                definitions,
            })
        }
    }
}

pub async fn discover_services(
    ctx: &AppContext,
    host: Option<&str>,
    filter: DiscoverFilter,
) -> AppResult<DiscoverServicesResult> {
    let (host_name, raw) = match resolve_host(ctx, host)? {
        HostTarget::Paired(node) => {
            let res = call_node_rpc(
                ctx,
                &node.id,
                "discover_services",
                json!({}),
                NODE_SERVICE_RPC_TIMEOUT_MS,
            )
            .await?;
            (node.name, res)
        }
        HostTarget::Beszel(b) => {
            return Err(AppError::beszel_unsupported(&b.name, "服务发现"));
        }
        HostTarget::Local => {
            let defs = service_definitions(ctx, None).await?.definitions;
            let meta = ctx.local_collector().await.snapshot().await.meta;
            let local_id = LocalHostIdentity {
                host_name: ctx.config.local_host_name(),
                lan_ip: meta.lan_ip,
                tailscale_ip: meta.tailscale_ip,
            };
            let targets = MonitoredTargets::from_definitions(&ctx.config, &defs, &local_id);
            (
                ctx.config.local_host_name(),
                discover_local_services(&ctx.config, &targets).await,
            )
        }
    };

    let scanned_at = raw
        .get("scannedAt")
        .and_then(|v| v.as_i64())
        .unwrap_or_else(|| Utc::now().timestamp_millis());
    let candidates_val = raw.get("candidates").ok_or_else(|| {
        AppError::upstream(format!(
            "主机「{host_name}」返回的 discover_services 缺少 candidates"
        ))
    })?;
    let mut candidates: Vec<DiscoverCandidate> = serde_json::from_value(candidates_val.clone())
        .map_err(|e| {
            AppError::upstream(format!(
                "主机「{host_name}」返回的 discover_services 格式无效：{e}"
            ))
        })?;

    if let Some(kind) = filter
        .kind
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        candidates.retain(|c| c.kind == kind);
    }
    if filter.unmonitored_only {
        candidates.retain(|c| !c.already_monitored);
    }

    Ok(DiscoverServicesResult {
        host: host_name,
        scanned_at,
        candidates,
    })
}
