use anyhow::{anyhow, Result};
use serde_json::json;

use mhm_core::app::context::AppContext;
use mhm_core::app::hosts::{resolve_host, HostTarget};
use mhm_core::app::services::{
    discover_services, get_services_overview, remove_service, save_service, service_definitions,
    test_service_with_def, DiscoverFilter, SaveVerifyMode,
};
use mhm_core::config::AppConfig;
use mhm_core::services::definitions::{ServiceConfigIssue, DEFAULT_PROBE_INTERVAL_SECONDS};
use mhm_core::services::history::normalize_service_range;

use super::open_standalone_ctx;
use crate::args::{DiscoverArgs, ServiceAction, StatusArgs};
use crate::output::{
    fmt_json_num, print_config_issues_stderr, print_json, print_offline_host_notices,
};
use crate::service_flags::build_service_from_flags;

fn reject_paired_host_tag(ctx: &AppContext, host_flag: Option<&str>) -> Result<()> {
    let Some(h) = host_flag.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(());
    };
    if let Ok(HostTarget::Paired(node)) = resolve_host(ctx, Some(h)) {
        return Err(anyhow!(
            "--host 仅作为本机探针的归属标签使用；「{}」是已配对的子节点，请到 Hub 网页界面或直接在该子节点上操作",
            node.name
        ));
    }
    Ok(())
}

pub(crate) async fn run_status(cfg: AppConfig, args: StatusArgs) -> Result<()> {
    let ctx = open_standalone_ctx(cfg)?;
    let norm_range = normalize_service_range(Some(args.range.as_str()));
    let data =
        get_services_overview(&ctx, args.host.as_deref(), norm_range, args.incidents_only).await?;
    let down = data["summary"]["down"].as_u64().unwrap_or(0);
    let has_offline = data["offlineHosts"]
        .as_array()
        .is_some_and(|a| !a.is_empty());
    let config_issues: Vec<ServiceConfigIssue> =
        serde_json::from_value(data["configIssues"].clone()).unwrap_or_default();
    if args.json {
        print_json(&data)?;
    } else {
        print_offline_host_notices(&data["offlineHosts"]);
        let sm = &data["summary"];
        println!(
            "Services ({norm_range}): {}/{} UP (warn={}, down={}, withIncidents={})",
            sm["up"].as_u64().unwrap_or(0),
            sm["total"].as_u64().unwrap_or(0),
            sm["warn"].as_u64().unwrap_or(0),
            down,
            sm["withIncidentsInRange"].as_u64().unwrap_or(0),
        );
        if let Some(svcs) = data["services"].as_array() {
            for s in svcs {
                let st = s["status"].as_str().unwrap_or("warn");
                let icon = match st {
                    "up" => "OK  ",
                    "warn" => "WARN",
                    _ => "DOWN",
                };
                let inc_len = s["incidents"].as_array().map(|a| a.len()).unwrap_or(0);
                let inc_note = if inc_len > 0 {
                    format!(" ({inc_len} incident window(s))")
                } else {
                    String::new()
                };
                println!(
                    "  [{icon}] {} ({}, {}) — {} · {norm_range} {}{inc_note}",
                    s["name"].as_str().unwrap_or(""),
                    s["id"].as_str().unwrap_or(""),
                    s["source"].as_str().unwrap_or(""),
                    s["summary"].as_str().unwrap_or(""),
                    fmt_json_num(&s["uptimePct"], "%"),
                );
            }
        }
        print_config_issues_stderr(&config_issues);
    }
    if down > 0 || has_offline || !config_issues.is_empty() {
        std::process::exit(1);
    }
    Ok(())
}

pub(crate) async fn run_discover(cfg: AppConfig, args: DiscoverArgs) -> Result<()> {
    let ctx = open_standalone_ctx(cfg)?;
    let res = discover_services(
        &ctx,
        args.host.as_deref(),
        DiscoverFilter {
            kind: args.kind,
            unmonitored_only: args.unmonitored_only,
        },
    )
    .await?;
    if args.json {
        print_json(&json!({
            "scannedAt": res.scanned_at,
            "total": res.candidates.len(),
            "candidates": res.candidates,
        }))?;
    } else {
        println!("Discovered candidates ({}):", res.candidates.len());
        for item in &res.candidates {
            println!("  [{:<11}] {}  — {}", item.kind, item.title, item.subtitle);
        }
    }
    Ok(())
}

pub(crate) async fn run_service(cfg: AppConfig, action: ServiceAction) -> Result<()> {
    match action {
        ServiceAction::List {
            host,
            json: as_json,
        } => {
            let ctx = open_standalone_ctx(cfg)?;
            let res = service_definitions(&ctx, host.as_deref()).await?;
            let list = res.definitions;
            if as_json {
                print_json(&json!({
                    "total": list.len(),
                    "intervalSeconds": res.interval_seconds,
                    "configIssues": res.config_issues,
                    "services": list,
                }))?;
            } else {
                for s in &list {
                    println!(
                        "  {:<26} [{:<6}] {} ({})",
                        s.id,
                        s.source.as_deref().unwrap_or("config"),
                        s.name,
                        s.group.as_deref().unwrap_or("host")
                    );
                }
                print_config_issues_stderr(&res.config_issues);
            }
        }
        ServiceAction::Test {
            flags,
            json: as_json,
        } => {
            let ctx = open_standalone_ctx(cfg)?;
            reject_paired_host_tag(&ctx, flags.host.as_deref())?;
            let def = build_service_from_flags(&flags)?;
            let (norm_def, result) = test_service_with_def(&ctx, None, def).await?;
            if as_json {
                print_json(&json!({
                    "definition": norm_def,
                    "result": result,
                }))?;
            } else {
                println!(
                    "[{}] {} — {} ({} ms)",
                    result.status.to_uppercase(),
                    norm_def.name,
                    result.summary,
                    result.latency_ms
                );
                for l in &result.layers {
                    println!("  - ({}) {}", l.state, l.text);
                }
            }
            if result.status == "down" {
                std::process::exit(2);
            }
        }
        ServiceAction::Add {
            flags,
            test,
            allow_unhealthy,
            json: as_json,
        } => {
            let ctx = open_standalone_ctx(cfg)?;
            reject_paired_host_tag(&ctx, flags.host.as_deref())?;
            let def = build_service_from_flags(&flags)?;
            let verify_mode = if !test {
                SaveVerifyMode::Skip
            } else if allow_unhealthy {
                SaveVerifyMode::ProbeAndAllowUnhealthy
            } else {
                SaveVerifyMode::RequireHealthy
            };
            let res = save_service(&ctx, None, def.clone(), verify_mode, None).await?;
            if !res.saved {
                let probe = res.probe_result.unwrap_or_default();
                let norm_def = res.service.unwrap_or(def);
                if as_json {
                    print_json(&json!({
                        "saved": false,
                        "error": "Probe failed before saving (use --allow-unhealthy to persist anyway)",
                        "definition": norm_def,
                        "probeResult": probe,
                    }))?;
                } else {
                    eprintln!("[FAIL] 探测未通过，未写入配置：{}", probe.summary);
                    for l in &probe.layers {
                        eprintln!("  - ({}) {}", l.state, l.text);
                    }
                }
                std::process::exit(2);
            }
            let file_str = res.file.clone();
            let interval_sec = res
                .interval_seconds
                .unwrap_or(DEFAULT_PROBE_INTERVAL_SECONDS);
            if as_json {
                print_json(&json!({
                    "saved": true,
                    "service": res.service,
                    "file": file_str,
                    "intervalSeconds": interval_sec,
                    "probeResult": res.probe_result,
                }))?;
            } else {
                println!(
                    "[OK] 已写入 {}（{} 秒内热生效）",
                    file_str.unwrap_or_default(),
                    interval_sec
                );
                if let Some(pr) = &res.probe_result {
                    println!(
                        "     探测结果：{} · {}",
                        pr.status.to_uppercase(),
                        pr.summary
                    );
                }
            }
        }
        ServiceAction::Remove { id, json: as_json } => {
            let ctx = open_standalone_ctx(cfg)?;
            let res = remove_service(&ctx, None, &id, None).await?;
            if as_json {
                print_json(&res.to_delete_result())?;
            } else if res.deleted {
                println!("[OK] 已移除 {}", res.file.unwrap_or_default());
            } else {
                eprintln!("未找到可删除的 drop-in 服务：{id}");
            }
            if !res.deleted {
                std::process::exit(1);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use mhm_core::fleet::registry::NodeRegistry;
    use mhm_core::fleet::CompletePairingInput;
    use mhm_core::store::MonitorStore;

    #[tokio::test]
    async fn reject_paired_host_tag_blocks_paired_nodes_and_allows_local_and_custom_tags() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = AppConfig::with_dirs(dir.path().to_path_buf(), dir.path().join("data"));
        let store = MonitorStore::open(&cfg.data_dir).unwrap();
        let fleet = NodeRegistry::new();
        let tok = fleet.create_pairing_token(&store, "", Some(15)).unwrap();
        let paired = fleet
            .complete_pairing(
                &cfg,
                &store,
                CompletePairingInput {
                    token: tok.code,
                    name: Some("Sub-Mac".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();

        let ctx = AppContext::standalone(cfg, store);
        assert!(reject_paired_host_tag(&ctx, None).is_ok());
        assert!(reject_paired_host_tag(&ctx, Some("local")).is_ok());
        assert!(reject_paired_host_tag(&ctx, Some("router")).is_ok());
        let err = reject_paired_host_tag(&ctx, Some("Sub-Mac")).unwrap_err();
        assert!(err.to_string().contains("已配对的子节点"));
        assert!(reject_paired_host_tag(&ctx, Some(&paired.node_id)).is_err());
    }
}
