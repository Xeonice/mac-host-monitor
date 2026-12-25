use anyhow::Result;

use mhm_core::app::hosts::get_host_metrics;
use mhm_core::app::workloads::list_workloads;
use mhm_core::config::AppConfig;
use mhm_core::host::overview::OverviewRange;

use super::open_standalone_ctx;
use crate::args::{MetricsArgs, TopArgs};
use crate::output::print_json;

pub(crate) async fn run_metrics(cfg: AppConfig, args: MetricsArgs) -> Result<()> {
    let ctx = open_standalone_ctx(cfg)?;
    let norm_range = OverviewRange::parse(Some(args.range.as_str())).as_str();
    let data = get_host_metrics(&ctx, args.host.as_deref(), norm_range, args.series).await;
    if args.json {
        print_json(&data)?;
    } else {
        let c = &data["current"];
        let load_str = c["loadAvg"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|v| format!("{}", v.as_f64().unwrap_or(0.0)))
                    .collect::<Vec<_>>()
                    .join(" / ")
            })
            .unwrap_or_default();
        println!(
            "Host: {} ({} cores, status={})",
            data["host"]["name"].as_str().unwrap_or(""),
            data["host"]["cores"].as_i64().unwrap_or(0),
            data["host"]["status"].as_str().unwrap_or(""),
        );
        println!(
            "  CPU:     {}%  (Load: {load_str})  [{norm_range} avg={}% peak={}%]",
            c["cpuPct"].as_f64().unwrap_or(0.0),
            data["trend"]["avgCpuPct"].as_f64().unwrap_or(0.0),
            data["trend"]["peakCpuPct"].as_f64().unwrap_or(0.0),
        );
        println!(
            "  Memory:  {}/{} GB ({}%)  Swap: {}/{} GB",
            c["memory"]["usedGb"].as_f64().unwrap_or(0.0),
            c["memory"]["totalGb"].as_f64().unwrap_or(0.0),
            c["memory"]["usedPct"].as_f64().unwrap_or(0.0),
            c["memory"]["swapUsedGb"].as_f64().unwrap_or(0.0),
            c["memory"]["swapTotalGb"].as_f64().unwrap_or(0.0),
        );
        println!(
            "  Disk/IO: {}/{} GB ({}%) · R {} MB/s / W {} MB/s",
            c["disk"]["usedGb"].as_f64().unwrap_or(0.0),
            c["disk"]["totalGb"].as_f64().unwrap_or(0.0),
            c["disk"]["usedPct"].as_f64().unwrap_or(0.0),
            c["disk"]["readMBs"].as_f64().unwrap_or(0.0),
            c["disk"]["writeMBs"].as_f64().unwrap_or(0.0),
        );
        println!(
            "  Network: ↓ {} MB/s · ↑ {} MB/s",
            c["network"]["inMBs"].as_f64().unwrap_or(0.0),
            c["network"]["outMBs"].as_f64().unwrap_or(0.0),
        );
    }
    Ok(())
}

pub(crate) async fn run_top(cfg: AppConfig, args: TopArgs) -> Result<()> {
    let ctx = open_standalone_ctx(cfg)?;
    let data = list_workloads(
        &ctx,
        args.host.as_deref(),
        &args.kind,
        &args.sort,
        args.query.as_deref(),
        args.limit,
    )
    .await;
    if args.json {
        print_json(&data)?;
    } else {
        println!(
            "Host: {} (sorted by {})",
            data["host"].as_str().unwrap_or(""),
            data["sortBy"].as_str().unwrap_or("cpu"),
        );
        if let Some(ctrs) = data["containers"].as_array() {
            println!(
                "Containers ({}/{}):",
                ctrs.len(),
                data["containersTotal"].as_u64().unwrap_or(0)
            );
            for c in ctrs {
                println!(
                    "  {:>6.1}% CPU  {:>7.1} MB  {} ({})",
                    c["cpuPct"].as_f64().unwrap_or(0.0),
                    c["memoryMb"].as_f64().unwrap_or(0.0),
                    c["name"].as_str().unwrap_or(""),
                    c["status"].as_str().unwrap_or(""),
                );
            }
        }
        if let Some(procs) = data["processes"].as_array() {
            println!(
                "Host Processes ({}/{}):",
                procs.len(),
                data["processesTotal"].as_u64().unwrap_or(0)
            );
            for p in procs {
                println!(
                    "  PID {:>6}  {:>5.1}% CPU  {:>7.1} MB  {}",
                    p["pid"].as_i64().unwrap_or(0),
                    p["cpu"].as_f64().unwrap_or(0.0),
                    p["rssMb"].as_f64().unwrap_or(0.0),
                    p["name"].as_str().unwrap_or(""),
                );
            }
        }
    }
    Ok(())
}
