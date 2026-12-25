use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::app::context::AppContext;
use crate::app::error::AppResult;
use crate::app::hosts::{offline_paired_hosts_for_ids, resolve_host, HostTarget};
use crate::app::nodes::paired_node_workloads;
use crate::host::beszel::get_beszel_containers;
use crate::host::workloads::{
    cmp_containers, cmp_processes, sample_all_host_processes, sample_docker_containers,
    HostProcess, NativeContainerRow,
};
use crate::util::opt_round;

#[derive(Debug, Clone, Copy)]
pub struct WorkloadFetchOpts {
    pub include_containers: bool,
    pub include_processes: bool,
    /// When `true` (CLI/MCP), sample all local processes via `ps` and fall back to
    /// on-demand Docker sampling if collector cache is empty.
    /// When `false` (web UI), use the collector's cached containers & top processes.
    pub all_local_processes: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostWorkloads {
    pub host: String,
    pub containers: Vec<NativeContainerRow>,
    pub processes: Vec<HostProcess>,
}

pub async fn host_workloads(
    ctx: &AppContext,
    query: Option<&str>,
    opts: WorkloadFetchOpts,
) -> AppResult<HostWorkloads> {
    let target = resolve_host(ctx, query)?;
    host_workloads_for_target(ctx, target, opts).await
}

async fn host_workloads_for_target(
    ctx: &AppContext,
    target: HostTarget,
    opts: WorkloadFetchOpts,
) -> AppResult<HostWorkloads> {
    match target {
        HostTarget::Local => {
            let host = ctx.config.local_host_name();
            let snap_opt = match &ctx.local {
                Some(local) => Some(local.collector.snapshot().await),
                None => None,
            };
            let containers = if opts.include_containers {
                if let Some(snap) = &snap_opt {
                    if !snap.containers.is_empty() || !opts.all_local_processes {
                        snap.containers.clone()
                    } else {
                        sample_docker_containers().await
                    }
                } else {
                    sample_docker_containers().await
                }
            } else {
                Vec::new()
            };
            let processes = if opts.include_processes {
                if opts.all_local_processes {
                    sample_all_host_processes().await
                } else if let Some(snap) = snap_opt {
                    snap.top_processes
                } else {
                    sample_all_host_processes().await
                }
            } else {
                Vec::new()
            };
            Ok(HostWorkloads {
                host,
                containers,
                processes,
            })
        }
        HostTarget::Paired(node) => {
            let (containers, processes) =
                paired_node_workloads(ctx, &node, opts.include_containers, opts.include_processes)
                    .await?;
            Ok(HostWorkloads {
                host: node.name,
                containers,
                processes,
            })
        }
        HostTarget::Beszel(b) => {
            let containers = if opts.include_containers {
                get_beszel_containers(&ctx.config, &b.id)
            } else {
                Vec::new()
            };
            Ok(HostWorkloads {
                host: b.name,
                containers,
                processes: Vec::new(),
            })
        }
    }
}

#[derive(Debug, Clone)]
pub struct FilteredWorkloads {
    pub containers_total: usize,
    pub containers: Vec<NativeContainerRow>,
    pub processes_total: usize,
    pub processes: Vec<HostProcess>,
}

/// Shared filter, sort, and truncation pipeline used by Hub/CLI/MCP workloads
/// listing and sub-node `list_workloads` RPC.
pub fn filter_and_sort_workloads(
    mut containers: Vec<NativeContainerRow>,
    mut processes: Vec<HostProcess>,
    query: Option<&str>,
    sort_by_memory: bool,
    limit: usize,
) -> FilteredWorkloads {
    let q = query.unwrap_or("").trim().to_lowercase();
    if !q.is_empty() {
        containers
            .retain(|c| c.name.to_lowercase().contains(&q) || c.image.to_lowercase().contains(&q));
        processes.retain(|p| {
            p.name.to_lowercase().contains(&q)
                || p.args.to_lowercase().contains(&q)
                || p.pid.to_string() == q
        });
    }

    let containers_total = containers.len();
    let processes_total = processes.len();

    containers.sort_by(|a, b| cmp_containers(a, b, sort_by_memory));
    containers.truncate(limit);

    processes.sort_by(|a, b| cmp_processes(a, b, sort_by_memory));
    processes.truncate(limit);

    FilteredWorkloads {
        containers_total,
        containers,
        processes_total,
        processes,
    }
}

pub async fn list_workloads(
    ctx: &AppContext,
    host: Option<&str>,
    kind: &str,
    sort_by: &str,
    query: Option<&str>,
    limit: usize,
) -> AppResult<Value> {
    let norm_kind = match kind {
        "containers" | "processes" => kind,
        _ => "all",
    };
    let sort_by_memory = sort_by == "memory" || sort_by == "mem";
    let norm_sort = if sort_by_memory { "memory" } else { "cpu" };
    let lim = limit.clamp(1, 50);

    let target = resolve_host(ctx, host)?;
    let paired_ids: Vec<String> = match &target {
        HostTarget::Paired(node) => vec![node.id.clone()],
        HostTarget::Local | HostTarget::Beszel(_) => Vec::new(),
    };

    let fetched = host_workloads_for_target(
        ctx,
        target,
        WorkloadFetchOpts {
            include_containers: norm_kind == "all" || norm_kind == "containers",
            include_processes: norm_kind == "all" || norm_kind == "processes",
            all_local_processes: true,
        },
    )
    .await?;
    let offline_hosts = offline_paired_hosts_for_ids(ctx, &paired_ids).await;
    let target_name = fetched.host;
    let filtered = filter_and_sort_workloads(
        fetched.containers,
        fetched.processes,
        query,
        sort_by_memory,
        lim,
    );

    let mut out = json!({
        "host": target_name,
        "sortBy": norm_sort,
        "offlineHosts": offline_hosts,
    });
    if norm_kind == "all" || norm_kind == "containers" {
        let items: Vec<Value> = filtered
            .containers
            .into_iter()
            .map(|c| {
                json!({
                    "name": c.name,
                    "image": c.image,
                    "status": c.status,
                    "cpuPct": opt_round(c.cpu, 2),
                    "memoryMb": opt_round(c.memory, 1),
                })
            })
            .collect();
        out["containersTotal"] = json!(filtered.containers_total);
        out["containers"] = json!(items);
    }
    if norm_kind == "all" || norm_kind == "processes" {
        out["processesTotal"] = json!(filtered.processes_total);
        out["processes"] = json!(filtered.processes);
    }
    Ok(out)
}
