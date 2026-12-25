use anyhow::{anyhow, Result};
use futures_util::StreamExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Notify, RwLock};

use crate::app::context::AppContext;
use crate::config::{AppConfig, NodeRoleConfig};
use crate::deploy::vector::repair_broken_node_vector_config_if_needed;
use crate::fleet::telemetry::{NodeTelemetryPayload, WireContainerRow};
use crate::fleet::RpcRequest;
use crate::host::collector::LocalCollector;
use crate::hub_client::build_hub_headers;
use crate::models::ServiceStatusSnapshot;
use crate::node::rpc::dispatch_rpc;
use crate::services::definitions::ServiceConfigIssue;
use crate::services::scheduler::{LocalServiceSnapshots, ProbeScheduler};
use crate::store::MonitorStore;
use crate::version::get_build_meta;

pub(super) fn fill_node_wire_uptime24h(snapshots: &mut [ServiceStatusSnapshot]) {
    // 2.0.3 Hubs require a numeric `uptime24h` on every service snapshot.
    for s in snapshots {
        if s.uptime_24h.is_none() {
            s.uptime_24h = Some(100.0);
        }
    }
}

pub(super) async fn collect_node_service_snapshots(app: &AppContext) -> LocalServiceSnapshots {
    let mut snaps = match &app.local {
        Some(local) => local.probes.snapshots_full().await,
        None => LocalServiceSnapshots::default(),
    };
    fill_node_wire_uptime24h(&mut snaps.snapshots);
    snaps
}

async fn build_telemetry_payload(
    cfg: &AppConfig,
    node: &NodeRoleConfig,
    collector: &LocalCollector,
    services: &[ServiceStatusSnapshot],
    services_checked_at: i64,
    services_interval_seconds: u64,
    services_config_issues: Vec<ServiceConfigIssue>,
) -> NodeTelemetryPayload {
    let snap = collector.snapshot().await;
    let mut meta = snap.meta;
    meta.hostname = node.node_name.clone();
    NodeTelemetryPayload {
        meta: Some(meta),
        build_meta: Some(get_build_meta(&cfg.data_dir)),
        uptime_sec: snap
            .uptime_sec
            .or_else(|| snap.latest.as_ref().map(|m| m.uptime)),
        load_avg: snap.load_avg.map(|a| a.to_vec()),
        cpu_breakdown_fallback: snap.cpu_breakdown_fallback,
        swap: snap.swap,
        mem_pressure_pct: snap.mem_pressure_pct,
        macmon: snap.latest,
        mem_breakdown: Some(snap.mem_breakdown),
        disk_stats: Some(snap.disk_stats),
        net_interfaces: Some(snap.net_interfaces),
        top_processes: Some(snap.top_processes),
        containers: Some(
            snap.containers
                .into_iter()
                .map(WireContainerRow::from)
                .collect(),
        ),
        services: Some(services.to_vec()),
        services_checked_at: Some(services_checked_at),
        services_interval_seconds: Some(services_interval_seconds),
        services_config_issues: Some(services_config_issues),
    }
}

pub(super) async fn push_telemetry(app: &AppContext, node: &NodeRoleConfig) {
    let Some(local) = &app.local else {
        return;
    };
    let local_snaps = collect_node_service_snapshots(app).await;
    let payload = build_telemetry_payload(
        &app.config,
        node,
        &local.collector,
        &local_snaps.snapshots,
        local_snaps.checked_at,
        local_snaps.interval_seconds,
        local_snaps.config_issues,
    )
    .await;
    let req = build_hub_headers(
        node,
        app.http
            .post(format!("{}/api/node/telemetry", node.hub_url))
            .timeout(Duration::from_secs(8))
            .json(&payload),
    );
    match req.send().await {
        Ok(res) if res.status().as_u16() == 401 => {
            tracing::warn!(
                "[node-agent] Hub rejected node credential (401); check if node was unpaired."
            );
        }
        _ => {}
    }
}

#[derive(Clone)]
pub(super) struct NodeAgentState {
    pub(super) node_state: Arc<RwLock<NodeRoleConfig>>,
    pub(super) stopped: Arc<AtomicBool>,
    pub(super) reconnect_notify: Arc<Notify>,
}

pub async fn run_node_agent(
    http: reqwest::Client,
    cfg: AppConfig,
    store: MonitorStore,
) -> Result<()> {
    let initial = cfg.load_node_config().ok_or_else(|| {
        anyhow!(
            "Node mode is not configured ({} missing). Run `mhm join --hub <URL> --token <TOKEN>` first.",
            cfg.node_env_file.display()
        )
    })?;

    tracing::info!(
        "[mac-host-monitor][node-agent] started (node={}, hub={}, listeningPorts=none)",
        initial.node_name,
        initial.hub_url
    );

    match repair_broken_node_vector_config_if_needed(&cfg, true).await {
        Ok(true) => {
            tracing::info!(
                "[mac-host-monitor][node-agent] repaired legacy vector.yaml (moved CF Access headers to request.headers)"
            );
        }
        Ok(false) => {}
        Err(err) => {
            tracing::warn!(
                "[mac-host-monitor][node-agent] failed to repair legacy vector.yaml: {err}"
            );
        }
    }

    let initial_name = initial.node_name.clone();
    let node_state = Arc::new(RwLock::new(initial));
    let stopped = Arc::new(AtomicBool::new(false));
    let reconnect_notify = Arc::new(Notify::new());
    let collector = LocalCollector::new();
    collector.start(cfg.clone(), store.clone());
    let probes = ProbeScheduler::new_node(initial_name);
    probes.start_node(http.clone(), cfg.clone(), store.clone());

    let app = Arc::new(AppContext::node(
        cfg.clone(),
        store.clone(),
        http.clone(),
        Arc::clone(&collector),
        Arc::clone(&probes),
    ));
    let agent_state = NodeAgentState {
        node_state: Arc::clone(&node_state),
        stopped: Arc::clone(&stopped),
        reconnect_notify: Arc::clone(&reconnect_notify),
    };

    // Wait for initial probe cycle, then push initial telemetry
    probes.wait_ready().await;
    {
        let cur = node_state.read().await.clone();
        push_telemetry(&app, &cur).await;
    }

    // 3s telemetry push loop
    let tel_task = {
        let app_c = Arc::clone(&app);
        let ns = Arc::clone(&node_state);
        let stop_f = Arc::clone(&stopped);
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(3));
            ticker.tick().await;
            while !stop_f.load(Ordering::SeqCst) {
                ticker.tick().await;
                if stop_f.load(Ordering::SeqCst) {
                    break;
                }
                let cur = ns.read().await.clone();
                push_telemetry(&app_c, &cur).await;
            }
        })
    };

    // Signal shutdown watcher
    let sig_stop = Arc::clone(&stopped);
    let sig_notify = Arc::clone(&reconnect_notify);
    let sig_task = tokio::spawn(async move {
        let ctrl_c = async {
            let _ = tokio::signal::ctrl_c().await;
        };
        #[cfg(unix)]
        let term = async {
            if let Ok(mut s) =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            {
                s.recv().await;
            }
        };
        #[cfg(not(unix))]
        let term = std::future::pending::<()>();
        tokio::select! {
            _ = ctrl_c => {},
            _ = term => {},
        }
        sig_stop.store(true, Ordering::SeqCst);
        sig_notify.notify_waiters();
    });

    // Resilient outbound SSE RPC stream loop
    let mut backoff_ms = 1500u64;
    while !stopped.load(Ordering::SeqCst) {
        let cur = node_state.read().await.clone();
        let req = build_hub_headers(
            &cur,
            http.get(format!("{}/api/node/rpc/stream", cur.hub_url))
                .header("Accept", "text/event-stream"),
        );

        let connect_res = tokio::select! {
            r = req.send() => Some(r),
            _ = reconnect_notify.notified() => None,
        };

        let mut rotated_early = false;
        if let Some(Ok(resp)) = connect_res {
            if resp.status().is_success() {
                backoff_ms = 1500;
                let mut stream = resp.bytes_stream();
                let mut buf = String::new();
                while !stopped.load(Ordering::SeqCst) {
                    let next = tokio::select! {
                        chunk = stream.next() => Some(chunk),
                        _ = reconnect_notify.notified() => {
                            rotated_early = true;
                            None
                        }
                    };
                    let Some(Some(Ok(bytes))) = next else {
                        break;
                    };
                    buf.push_str(&String::from_utf8_lossy(&bytes));
                    while let Some(sep) = buf.find("\n\n") {
                        let frame = buf[..sep].to_string();
                        buf.drain(..sep + 2);
                        if frame.starts_with(':') || !frame.contains("event: rpc") {
                            continue;
                        }
                        if let Some(data_line) = frame.lines().find(|l| l.starts_with("data:")) {
                            let raw_json = data_line[5..].trim();
                            if let Ok(rpc_req) = serde_json::from_str::<RpcRequest>(raw_json) {
                                if !rpc_req.id.is_empty() && !rpc_req.method.is_empty() {
                                    tokio::spawn(dispatch_rpc(
                                        Arc::clone(&app),
                                        agent_state.clone(),
                                        rpc_req,
                                    ));
                                }
                            }
                        }
                    }
                }
            }
        }

        if stopped.load(Ordering::SeqCst) {
            break;
        }
        if rotated_early {
            backoff_ms = 200;
        }
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(backoff_ms)) => {},
            _ = reconnect_notify.notified() => {},
        }
        backoff_ms = ((backoff_ms as f64) * 1.5).round().min(15_000.0) as u64;
    }

    sig_task.abort();
    tel_task.abort();
    probes.stop();
    collector.stop();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fill_node_wire_uptime24h_defaults_unknown_to_100_without_overwriting_known() {
        let mut snaps = vec![
            ServiceStatusSnapshot {
                id: "svc-none".into(),
                badge: String::new(),
                host: "sub-mac".into(),
                group: "host".into(),
                name: "Svc None".into(),
                status: "up".into(),
                latency_ms: 5,
                summary: "ok".into(),
                layers: vec![],
                log_service: "all".into(),
                force_direct_telegram: false,
                source: "dropin".into(),
                editable: true,
                checked_at: 1_700_000_000_000,
                uptime_24h: None,
                range: None,
                uptime_pct: None,
                strip: vec![],
                buckets: None,
            },
            ServiceStatusSnapshot {
                id: "svc-known".into(),
                badge: String::new(),
                host: "sub-mac".into(),
                group: "host".into(),
                name: "Svc Known".into(),
                status: "up".into(),
                latency_ms: 5,
                summary: "ok".into(),
                layers: vec![],
                log_service: "all".into(),
                force_direct_telegram: false,
                source: "dropin".into(),
                editable: true,
                checked_at: 1_700_000_000_000,
                uptime_24h: Some(92.5),
                range: None,
                uptime_pct: None,
                strip: vec![],
                buckets: None,
            },
        ];
        fill_node_wire_uptime24h(&mut snaps);
        assert_eq!(snaps[0].uptime_24h, Some(100.0));
        assert_eq!(snaps[1].uptime_24h, Some(92.5));
    }
}
