use anyhow::Result;

use mhm_core::app::hosts::get_host_metrics;
use mhm_core::app::workloads::list_workloads;
use mhm_core::config::AppConfig;
use mhm_core::host::overview::OverviewRange;

use super::open_standalone_ctx;
use crate::args::{MetricsArgs, TopArgs};
use crate::output::{
    fmt_json_num, fmt_opt_f64, print_json, print_offline_host_notices, UNKNOWN_DISPLAY,
};

pub(crate) async fn run_metrics(cfg: AppConfig, args: MetricsArgs) -> Result<()> {
    let ctx = open_standalone_ctx(cfg)?;
    let norm_range = OverviewRange::parse(Some(args.range.as_str())).as_str();
    let data = get_host_metrics(&ctx, args.host.as_deref(), norm_range, args.series).await?;
    if args.json {
        print_json(&data)?;
    } else {
        let c = &data["current"];
        let load_str = c["loadAvg"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|v| fmt_json_num(v, ""))
                    .collect::<Vec<_>>()
                    .join(" / ")
            })
            .unwrap_or_else(|| UNKNOWN_DISPLAY.to_string());
        println!(
            "Host: {} ({} cores, status={})",
            data["host"]["name"].as_str().unwrap_or(""),
            fmt_json_num(&data["host"]["cores"], ""),
            data["host"]["status"].as_str().unwrap_or(""),
        );
        println!(
            "  CPU:     {}  (Load: {load_str})  [{norm_range} avg={} peak={}]",
            fmt_json_num(&c["cpuPct"], "%"),
            fmt_json_num(&data["trend"]["avgCpuPct"], "%"),
            fmt_json_num(&data["trend"]["peakCpuPct"], "%"),
        );
        println!(
            "  Memory:  {}/{} GB ({})  Swap: {}/{} GB",
            fmt_json_num(&c["memory"]["usedGb"], ""),
            fmt_json_num(&c["memory"]["totalGb"], ""),
            fmt_json_num(&c["memory"]["usedPct"], "%"),
            fmt_json_num(&c["memory"]["swapUsedGb"], ""),
            fmt_json_num(&c["memory"]["swapTotalGb"], ""),
        );
        println!(
            "  Disk/IO: {}/{} GB ({}) · R {} MB/s / W {} MB/s",
            fmt_json_num(&c["disk"]["usedGb"], ""),
            fmt_json_num(&c["disk"]["totalGb"], ""),
            fmt_json_num(&c["disk"]["usedPct"], "%"),
            fmt_json_num(&c["disk"]["readMBs"], ""),
            fmt_json_num(&c["disk"]["writeMBs"], ""),
        );
        println!(
            "  Network: ↓ {} MB/s · ↑ {} MB/s",
            fmt_json_num(&c["network"]["inMBs"], ""),
            fmt_json_num(&c["network"]["outMBs"], ""),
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
    .await?;
    if args.json {
        print_json(&data)?;
    } else {
        print_offline_host_notices(&data["offlineHosts"]);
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
                    "  {:>7} CPU  {:>10}  {} ({})",
                    fmt_opt_f64(c["cpuPct"].as_f64(), 1, "%"),
                    fmt_opt_f64(c["memoryMb"].as_f64(), 1, " MB"),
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
