use anyhow::Result;

use mhm_core::app::doctor::run_doctor;
use mhm_core::app::triage::triage_incident;
use mhm_core::config::AppConfig;

use super::open_standalone_ctx;
use crate::args::TriageArgs;
use crate::output::print_json;

pub(crate) async fn run_doctor_cmd(cfg: AppConfig, as_json: bool) -> Result<()> {
    let ctx = open_standalone_ctx(cfg)?;
    let report = run_doctor(&ctx).await;
    if as_json {
        print_json(&report)?;
    } else {
        println!(
            "Host: {} ({})  Role: {}  Version: v{}  Status: {}",
            report["host"].as_str().unwrap_or(""),
            report["platform"].as_str().unwrap_or(""),
            report["role"].as_str().unwrap_or("hub"),
            report["version"]["version"].as_str().unwrap_or(""),
            if report["ok"].as_bool() == Some(true) {
                "OK"
            } else {
                "ISSUES FOUND"
            }
        );
        if let Some(issues) = report["issues"].as_array() {
            for i in issues {
                if let Some(s) = i.as_str() {
                    println!("  - {s}");
                }
            }
        }
    }
    if report["ok"].as_bool() != Some(true) {
        std::process::exit(1);
    }
    Ok(())
}

pub(crate) async fn run_triage(cfg: AppConfig, args: TriageArgs) -> Result<()> {
    let ctx = open_standalone_ctx(cfg)?;
    let data = triage_incident(
        &ctx,
        args.host.as_deref(),
        args.service.as_deref(),
        &args.since,
    )
    .await;
    if args.json {
        print_json(&data)?;
    } else {
        println!(
            "Triage Report — {} (last {})",
            data["host"].as_str().unwrap_or(""),
            args.since
        );
        if let Some(findings) = data["findings"].as_array() {
            println!("Findings:");
            for f in findings {
                if let Some(s) = f.as_str() {
                    println!("  - {s}");
                }
            }
        }
        println!(
            "Hardware: CPU {}% · Mem {}% · Peak {}°C · Disk {}%",
            data["hardware"]["current"]["cpuPct"]
                .as_f64()
                .unwrap_or(0.0),
            data["hardware"]["current"]["memory"]["usedPct"]
                .as_f64()
                .unwrap_or(0.0),
            data["hardware"]["current"]["thermal"]["maxTempC"]
                .as_f64()
                .unwrap_or(0.0),
            data["hardware"]["current"]["disk"]["usedPct"]
                .as_f64()
                .unwrap_or(0.0),
        );
        println!(
            "Services: {}/{} UP · Error Logs ({}): {}",
            data["servicesSummary"]["up"].as_u64().unwrap_or(0),
            data["servicesSummary"]["total"].as_u64().unwrap_or(0),
            data["recentErrorLogs"]["serviceFilter"]
                .as_str()
                .unwrap_or("all"),
            data["recentErrorLogs"]["count"].as_u64().unwrap_or(0),
        );
    }
    Ok(())
}
