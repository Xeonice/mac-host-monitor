use anyhow::Result;
use serde_json::json;

use mhm_core::app::services::{
    discover_services, get_services_overview, remove_service, save_service, service_definitions,
    test_service, DiscoverFilter, SaveVerifyMode,
};
use mhm_core::config::AppConfig;
use mhm_core::services::history::normalize_service_range;

use super::open_standalone_ctx;
use crate::args::{DiscoverArgs, ServiceAction, StatusArgs};
use crate::output::print_json;
use crate::service_flags::build_service_from_flags;

pub(crate) async fn run_status(cfg: AppConfig, args: StatusArgs) -> Result<()> {
    let ctx = open_standalone_ctx(cfg)?;
    let norm_range = normalize_service_range(Some(args.range.as_str()));
    let data =
        get_services_overview(&ctx, args.host.as_deref(), norm_range, args.incidents_only).await;
    let down = data["summary"]["down"].as_u64().unwrap_or(0);
    if args.json {
        print_json(&data)?;
    } else {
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
                    "  [{icon}] {} ({}, {}) — {} · {norm_range} {}%{inc_note}",
                    s["name"].as_str().unwrap_or(""),
                    s["id"].as_str().unwrap_or(""),
                    s["source"].as_str().unwrap_or(""),
                    s["summary"].as_str().unwrap_or(""),
                    s["uptimePct"].as_f64().unwrap_or(100.0),
                );
            }
        }
    }
    if down > 0 {
        std::process::exit(1);
    }
    Ok(())
}

pub(crate) async fn run_discover(cfg: AppConfig, args: DiscoverArgs) -> Result<()> {
    let ctx = open_standalone_ctx(cfg)?;
    let res = discover_services(
        &ctx,
        None,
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
        ServiceAction::List { json: as_json } => {
            let ctx = open_standalone_ctx(cfg)?;
            let res = service_definitions(&ctx, None).await?;
            let list = res.definitions;
            if as_json {
                print_json(&json!({
                    "total": list.len(),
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
            }
        }
        ServiceAction::Test {
            flags,
            json: as_json,
        } => {
            let def = build_service_from_flags(&flags)?;
            let ctx = open_standalone_ctx(cfg)?;
            let result = test_service(&ctx, None, def.clone()).await?;
            if as_json {
                print_json(&json!({
                    "definition": def,
                    "result": result,
                }))?;
            } else {
                println!(
                    "[{}] {} — {} ({} ms)",
                    result.status.to_uppercase(),
                    def.name,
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
            let def = build_service_from_flags(&flags)?;
            let ctx = open_standalone_ctx(cfg)?;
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
                if as_json {
                    print_json(&json!({
                        "saved": false,
                        "error": "Probe failed before saving (use --allow-unhealthy to persist anyway)",
                        "definition": def,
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
            if as_json {
                print_json(&json!({
                    "saved": true,
                    "service": res.service,
                    "file": file_str,
                    "probeResult": res.probe_result,
                }))?;
            } else {
                println!(
                    "[OK] 已写入 {}（30 秒内热生效）",
                    file_str.unwrap_or_default()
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
