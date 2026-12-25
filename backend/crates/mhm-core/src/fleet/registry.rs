use chrono::Utc;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{broadcast, watch, Mutex, RwLock};

use crate::alerts::engine::AlertEngine;
use crate::config::AppConfig;
use crate::fleet::telemetry::{build_paired_mac_overview, live_node_source, NodeTelemetryPayload};
use crate::fleet::{
    is_node_online_at, FleetEvent, LiveNodeState, NodeServicesUpdate, PendingRpc, RpcStreamEntry,
};
use crate::host::beszel::try_list_beszel_hosts;
use crate::host::collector::LocalCollector;
use crate::host::mac::{
    build_mac_host_info, build_mac_sample_input, derive_mac_readings, query_mac_history, MacSource,
};
use crate::host::normalize_host_status;
use crate::host::overview::{HostOverview, OverviewRange};
use crate::host::workloads::{HostProcess, NativeContainerRow};
use crate::models::{
    HostSummary, PairedNodeRow, PairedNodeTelemetryDbPatch, ProbeLayer, ServiceStatusSnapshot,
};
use crate::services::definitions::ServiceConfigIssue;
use crate::services::history::{
    compute_service_history, enrich_snapshots_for_range, normalize_service_range,
    persist_service_check,
};
use crate::store::MonitorStore;
use crate::util::{opt_round, round_to, GIB};
use crate::version::BuildMeta;

pub struct NodeRegistry {
    pub(super) live_map: RwLock<HashMap<String, LiveNodeState>>,
    pub(super) rpc_streams: RwLock<HashMap<String, RpcStreamEntry>>,
    pub(super) pending_rpc: Mutex<HashMap<String, PendingRpc>>,
    pub(super) failed_pair_timestamps: Mutex<Vec<i64>>,
    pub(super) events_tx: broadcast::Sender<FleetEvent>,
    pub(super) watchdog_stop_tx: watch::Sender<bool>,
}

impl NodeRegistry {
    pub fn new() -> Arc<Self> {
        let (events_tx, _) = broadcast::channel(64);
        let (watchdog_stop_tx, _) = watch::channel(false);
        Arc::new(Self {
            live_map: RwLock::new(HashMap::new()),
            rpc_streams: RwLock::new(HashMap::new()),
            pending_rpc: Mutex::new(HashMap::new()),
            failed_pair_timestamps: Mutex::new(Vec::new()),
            events_tx,
            watchdog_stop_tx,
        })
    }

    pub fn subscribe(&self) -> broadcast::Receiver<FleetEvent> {
        self.events_tx.subscribe()
    }

    pub fn notify_change(&self, meta: Value) {
        let _ = self.events_tx.send(FleetEvent { meta });
    }

    pub fn start_watchdog(self: &Arc<Self>, store: MonitorStore, alerts: Arc<AlertEngine>) {
        // Offline detection and alert retries run in separate loops so slow
        // webhook/Telegram retries never delay node-offline checks.
        let me = Arc::clone(self);
        let offline_alerts = Arc::clone(&alerts);
        let mut offline_stop = self.watchdog_stop_tx.subscribe();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(15));
            ticker.tick().await;
            loop {
                tokio::select! {
                    _ = ticker.tick() => {
                        me.check_offline_nodes(&store, &offline_alerts).await;
                    }
                    _ = offline_stop.changed() => {
                        if *offline_stop.borrow() {
                            break;
                        }
                    }
                }
            }
        });

        let mut retry_stop = self.watchdog_stop_tx.subscribe();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(15));
            ticker.tick().await;
            loop {
                tokio::select! {
                    _ = ticker.tick() => {
                        alerts.process_retries().await;
                    }
                    _ = retry_stop.changed() => {
                        if *retry_stop.borrow() {
                            break;
                        }
                    }
                }
            }
        });
    }

    pub fn stop_watchdog(&self) {
        let _ = self.watchdog_stop_tx.send(true);
    }

    pub async fn is_node_online(&self, row: &PairedNodeRow) -> bool {
        let has_rpc = self.rpc_streams.read().await.contains_key(&row.id);
        is_node_online_at(row, has_rpc, Utc::now().timestamp_millis())
    }

    pub async fn has_rpc_stream(&self, node_id: &str) -> bool {
        self.rpc_streams.read().await.contains_key(node_id)
    }

    /// Updates only the cached service snapshots, persists check rows, and evaluates
    /// service alerts for a paired sub-node without disturbing its cached live telemetry
    /// (CPU, memory, containers, processes).
    pub async fn update_node_services(
        &self,
        store: &MonitorStore,
        alerts: &AlertEngine,
        node: &PairedNodeRow,
        update: NodeServicesUpdate,
    ) {
        let now = Utc::now().timestamp_millis();
        let mut should_eval_services: Option<(Vec<ServiceStatusSnapshot>, bool)> = None;
        let NodeServicesUpdate {
            services,
            checked_at,
            interval_seconds,
            config_issues,
        } = update;
        let is_complete = checked_at.unwrap_or(0) > 0;
        {
            let mut map = self.live_map.write().await;
            let cur = map.entry(node.id.clone()).or_default();
            if interval_seconds.is_some() {
                cur.services_interval_seconds = interval_seconds;
            }
            if let Some(issues) = config_issues {
                cur.services_config_issues = issues;
            }
            if !services.is_empty() {
                let normalized: Vec<ServiceStatusSnapshot> = services
                    .into_iter()
                    .map(|mut s| {
                        s.host = node.name.clone();
                        // Hub computes uptime24h from its own SQLite history.
                        s.uptime_24h = None;
                        s
                    })
                    .collect();
                cur.services = normalized.clone();
                let checked_ts = checked_at
                    .or_else(|| normalized.first().map(|s| s.checked_at))
                    .unwrap_or(now);
                if checked_ts > cur.last_service_persist_ts {
                    cur.last_service_persist_ts = checked_ts;
                    for s in &normalized {
                        let _ = persist_service_check(store, checked_ts, s);
                    }
                    should_eval_services = Some((normalized, is_complete));
                }
            } else {
                cur.services.clear();
                if is_complete {
                    if let Some(ts) = checked_at {
                        cur.last_service_persist_ts = cur.last_service_persist_ts.max(ts);
                    }
                    should_eval_services = Some((Vec::new(), true));
                }
            }
        }
        if let Some((svcs, complete)) = should_eval_services {
            alerts
                .evaluate_service_alerts_for_source_at(&node.id, &svcs, complete, now)
                .await;
        }
    }

    pub async fn ingest_telemetry(
        &self,
        store: &MonitorStore,
        alerts: &AlertEngine,
        node: &PairedNodeRow,
        payload: NodeTelemetryPayload,
    ) {
        let now = Utc::now().timestamp_millis();
        let prev_online = self.is_node_online(node).await;

        let macmon_ram_gb = payload
            .macmon
            .as_ref()
            .map(|m| round_to(m.memory.ram_total / GIB, 1))
            .filter(|&g| g > 0.0);
        let next_machine = node
            .machine
            .merge_telemetry(payload.meta.as_ref(), macmon_ram_gb);
        let next_agent = node
            .agent
            .merge_from_build_meta(payload.build_meta.as_ref());
        let next_mem_gb = next_machine.memory_gb;
        let version_changed = next_agent.agent_version != node.agent.agent_version;

        let _ = store.update_paired_node_telemetry(
            &node.id,
            &PairedNodeTelemetryDbPatch {
                machine: next_machine,
                agent: next_agent,
                last_seen_at: now,
            },
        );

        let services_update = payload.services.clone().map(|svcs| NodeServicesUpdate {
            services: svcs,
            checked_at: payload.services_checked_at,
            interval_seconds: payload.services_interval_seconds,
            config_issues: payload.services_config_issues.clone(),
        });
        let tel_interval = payload.services_interval_seconds;
        let tel_issues = payload.services_config_issues.clone();
        {
            let mut map = self.live_map.write().await;
            let cur = map.entry(node.id.clone()).or_default();
            cur.telemetry_at = now;
            if tel_interval.is_some() {
                cur.services_interval_seconds = tel_interval;
            }
            if let Some(issues) = tel_issues {
                cur.services_config_issues = issues;
            }

            if now - cur.last_persist_ts >= 10_000 {
                let src = MacSource::from_node_telemetry(Some(&payload), next_mem_gb);
                if let Some(sample) = build_mac_sample_input(&src, node.name.clone(), now) {
                    cur.last_persist_ts = now;
                    let _ = store.record_macmon_sample(&sample);
                }
            }

            cur.telemetry = Some(payload);
        }

        if let Some(update) = services_update {
            self.update_node_services(store, alerts, node, update).await;
        }
        alerts
            .evaluate_node_offline_alerts(&node.name, true, now)
            .await;

        if !prev_online || version_changed || node.status != "online" {
            self.notify_change(json!({
                "event": "node_update",
                "nodeId": node.id,
                "nodeName": node.name,
            }));
        }
    }

    async fn check_offline_nodes(&self, store: &MonitorStore, alerts: &AlertEngine) {
        let now = Utc::now().timestamp_millis();
        let Ok(rows) = store.list_paired_nodes() else {
            return;
        };
        let active_names: HashSet<String> = rows.iter().map(|r| r.name.clone()).collect();
        alerts.cleanup_removed_paired_nodes(&active_names).await;
        let mut changed = false;
        for row in rows {
            let has_rpc = self.has_rpc_stream(&row.id).await;
            let alive = is_node_online_at(&row, has_rpc, now);
            if !alive
                && row.status == "online"
                && store.mark_paired_node_offline(&row.id).unwrap_or(false)
            {
                changed = true;
            }
            if !alive && row.last_seen_at > 0 {
                alerts
                    .evaluate_node_offline_alerts(&row.name, false, row.last_seen_at)
                    .await;
            }
        }
        if changed {
            self.notify_change(json!({ "event": "watchdog" }));
        }
    }

    pub async fn get_node_service_meta(
        &self,
        node_id: &str,
    ) -> (Option<u64>, Vec<ServiceConfigIssue>) {
        let map = self.live_map.read().await;
        match map.get(node_id) {
            Some(l) => (
                l.services_interval_seconds,
                l.services_config_issues.clone(),
            ),
            None => (None, Vec::new()),
        }
    }

    pub async fn get_node_live_checked_at(&self, node: &PairedNodeRow) -> i64 {
        let map = self.live_map.read().await;
        map.get(&node.id)
            .map(|l| l.last_service_persist_ts)
            .filter(|&ts| ts > 0)
            .unwrap_or_else(|| {
                if node.last_seen_at > 0 {
                    node.last_seen_at
                } else {
                    Utc::now().timestamp_millis()
                }
            })
    }

    pub async fn get_node_processes(&self, node_id: &str) -> Vec<HostProcess> {
        self.live_map
            .read()
            .await
            .get(node_id)
            .and_then(|l| l.telemetry.as_ref())
            .and_then(|t| t.top_processes.clone())
            .unwrap_or_default()
    }

    pub async fn get_node_containers(&self, node_id: &str) -> Vec<NativeContainerRow> {
        self.live_map
            .read()
            .await
            .get(node_id)
            .and_then(|l| l.telemetry.as_ref())
            .and_then(|t| t.containers.as_ref())
            .map(|rows| rows.iter().cloned().map(NativeContainerRow::from).collect())
            .unwrap_or_default()
    }

    pub async fn get_node_services_raw(
        &self,
        store: &MonitorStore,
        node: &PairedNodeRow,
    ) -> Vec<ServiceStatusSnapshot> {
        if let Some(svcs) = self
            .live_map
            .read()
            .await
            .get(&node.id)
            .map(|l| l.services.clone())
            .filter(|s| !s.is_empty())
        {
            return svcs;
        }
        store
            .get_latest_service_checks_for_host(&node.name)
            .unwrap_or_default()
            .into_iter()
            .map(|r| {
                let layers: Vec<ProbeLayer> =
                    serde_json::from_str(&r.layers_json).unwrap_or_default();
                let st = if r.status == "down" || r.status == "warn" {
                    r.status
                } else {
                    "up".to_string()
                };
                ServiceStatusSnapshot {
                    id: r.service_id.clone(),
                    badge: String::new(),
                    host: node.name.clone(),
                    group: "host".to_string(),
                    name: r.service_id.clone(),
                    status: st,
                    latency_ms: r.latency_ms,
                    summary: r.summary,
                    layers,
                    log_service: r.service_id,
                    force_direct_telegram: false,
                    source: "dropin".to_string(),
                    editable: true,
                    checked_at: r.ts,
                    uptime_24h: None,
                    range: None,
                    uptime_pct: None,
                    strip: Vec::new(),
                    buckets: None,
                }
            })
            .collect()
    }

    pub async fn get_node_services_for_range(
        &self,
        store: &MonitorStore,
        node: &PairedNodeRow,
        range: &str,
    ) -> Vec<ServiceStatusSnapshot> {
        let norm_range = normalize_service_range(Some(range));
        let raw: Vec<ServiceStatusSnapshot> = self
            .get_node_services_raw(store, node)
            .await
            .into_iter()
            .map(|mut s| {
                s.host = node.name.clone();
                s
            })
            .collect();
        let mut enriched = enrich_snapshots_for_range(store, raw, norm_range);
        for item in &mut enriched {
            item.uptime_24h = if norm_range == "24h" {
                item.uptime_pct
            } else {
                compute_service_history(store, &item.host, &item.id, "24h").uptime_pct
            };
        }
        enriched
    }

    pub async fn list_managed_hosts(
        &self,
        cfg: &AppConfig,
        store: &MonitorStore,
        collector: &LocalCollector,
        boot_meta: &BuildMeta,
    ) -> Vec<HostSummary> {
        self.list_managed_hosts_with_status(cfg, store, collector, boot_meta)
            .await
            .0
    }

    /// Returns `(hosts, complete)` where `complete` is `true` only if both SQLite
    /// paired-node listing and Beszel DB listing succeeded without error.
    pub async fn list_managed_hosts_with_status(
        &self,
        cfg: &AppConfig,
        store: &MonitorStore,
        collector: &LocalCollector,
        boot_meta: &BuildMeta,
    ) -> (Vec<HostSummary>, bool) {
        let local_name = cfg.local_host_name();
        let snap = collector.snapshot().await;
        let (beszel_hosts, beszel_ok) = match try_list_beszel_hosts(cfg) {
            Ok(list) => (list, true),
            Err(err) => {
                tracing::warn!("failed to list Beszel hosts: {:#}", err);
                (Vec::new(), false)
            }
        };
        let now = Utc::now().timestamp_millis();
        let local_src = MacSource::from_collector_snapshot(&snap);
        let local_readings = derive_mac_readings(&local_src, None, now);
        let local_cpu = opt_round(local_readings.cpu_pct, 1);
        let local_uptime = local_readings.uptime_sec;
        let local_display = snap.meta.with_defaults("Apple Silicon");

        let port_str = cfg.port.to_string();
        let mut hosts = vec![HostSummary {
            id: "local".to_string(),
            name: local_name.clone(),
            host: snap.meta.preferred_ip().unwrap_or("").to_string(),
            port: port_str,
            status: "up".to_string(),
            is_local: true,
            info: build_mac_host_info(&local_display, local_uptime),
            role: Some("hub".to_string()),
            source: Some("local".to_string()),
            chip: Some(snap.meta.chip.clone()),
            memory_gb: if snap.meta.memory_gb > 0.0 {
                Some(snap.meta.memory_gb)
            } else {
                None
            },
            os_version: Some(snap.meta.os_version.clone()),
            arch: Some(snap.meta.arch.clone()),
            core_count: Some(snap.meta.core_count),
            lan_ip: Some(snap.meta.lan_ip.clone()),
            tailscale_ip: if snap.meta.tailscale_ip.is_empty() {
                None
            } else {
                Some(snap.meta.tailscale_ip.clone())
            },
            agent_version: Some(boot_meta.tag.clone()),
            last_seen_at: Some(now),
            rpc_connected: Some(true),
            cpu_pct: local_cpu,
        }];

        let mut seen: HashSet<String> = HashSet::new();
        seen.insert(local_name.to_lowercase());

        let paired_ok = match store.list_paired_nodes() {
            Ok(paired) => {
                let live_map = self.live_map.read().await;
                let streams = self.rpc_streams.read().await;
                for n in paired {
                    seen.insert(n.name.to_lowercase());
                    let rpc_conn = streams.contains_key(&n.id);
                    let online = is_node_online_at(&n, rpc_conn, now);
                    let tel = live_map.get(&n.id).and_then(|l| l.telemetry.as_ref());
                    let node_src = live_node_source(online, tel, n.machine.memory_gb);
                    let node_readings = derive_mac_readings(&node_src, None, now);
                    let cpu_pct = opt_round(node_readings.cpu_pct, 1);
                    let node_uptime = node_readings.uptime_sec;
                    let display = n.display_machine();
                    let ip = n.machine.preferred_ip().unwrap_or("outbound").to_string();
                    hosts.push(HostSummary {
                        id: n.id.clone(),
                        name: n.name.clone(),
                        host: ip,
                        port: "node".to_string(),
                        status: if online { "up" } else { "off" }.to_string(),
                        is_local: false,
                        info: build_mac_host_info(&display, node_uptime),
                        role: Some("node".to_string()),
                        source: Some("paired".to_string()),
                        chip: Some(display.chip),
                        memory_gb: Some(n.machine.memory_gb),
                        os_version: Some(display.os_version),
                        arch: if n.machine.arch.is_empty() {
                            None
                        } else {
                            Some(n.machine.arch)
                        },
                        core_count: if n.machine.core_count > 0 {
                            Some(n.machine.core_count)
                        } else {
                            None
                        },
                        lan_ip: Some(n.machine.lan_ip),
                        tailscale_ip: Some(n.machine.tailscale_ip),
                        agent_version: if n.agent.agent_version.is_empty() {
                            None
                        } else {
                            Some(n.agent.agent_version)
                        },
                        last_seen_at: Some(n.last_seen_at),
                        rpc_connected: Some(rpc_conn),
                        cpu_pct,
                    });
                }
                true
            }
            Err(err) => {
                tracing::warn!("failed to list paired nodes: {:#}", err);
                false
            }
        };

        for b in beszel_hosts {
            if b.is_local || seen.contains(&b.name.to_lowercase()) {
                continue;
            }
            seen.insert(b.name.to_lowercase());
            let chip = b.chip_name();
            hosts.push(HostSummary {
                id: b.id,
                name: b.name,
                host: b.host,
                port: b.port,
                status: normalize_host_status(&b.status),
                is_local: false,
                info: b.info.clone(),
                role: Some("beszel".to_string()),
                source: Some("beszel".to_string()),
                chip,
                memory_gb: None,
                os_version: b.info.get("k").and_then(|v| v.as_str()).map(String::from),
                arch: None,
                core_count: b.info.get("c").and_then(|v| v.as_i64()),
                lan_ip: None,
                tailscale_ip: None,
                agent_version: b
                    .info
                    .get("v")
                    .and_then(|v| v.as_str())
                    .map(|v| format!("v{}", v.trim_start_matches(['v', 'V']))),
                last_seen_at: None,
                rpc_connected: None,
                cpu_pct: None,
            });
        }

        (hosts, beszel_ok && paired_ok)
    }

    pub async fn build_paired_node_overview(
        &self,
        store: &MonitorStore,
        node: &PairedNodeRow,
        range: OverviewRange,
    ) -> HostOverview {
        let (live_at, tel_opt) = {
            let map = self.live_map.read().await;
            let live = map.get(&node.id);
            (
                live.map(|l| l.last_service_persist_ts.max(l.telemetry_at))
                    .unwrap_or(0),
                live.and_then(|l| l.telemetry.clone()),
            )
        };
        let online = self.is_node_online(node).await;
        let hist_rows = query_mac_history(store, &node.name, range);
        let services = self
            .get_node_services_for_range(store, node, normalize_service_range(Some(range.as_str())))
            .await;
        let ts_out = if live_at > 0 {
            live_at
        } else if node.last_seen_at > 0 {
            node.last_seen_at
        } else {
            Utc::now().timestamp_millis()
        };
        build_paired_mac_overview(
            node,
            online,
            tel_opt.as_ref(),
            range,
            hist_rows,
            services,
            ts_out,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::test_config;
    use crate::fleet::CompletePairingInput;
    use crate::host::system::{CpuBreakdownFallback, MemoryBreakdown};

    #[tokio::test]
    async fn list_managed_hosts_uses_config_for_local_and_keeps_remote_beszel() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = test_config(dir.path());
        crate::config::set_env_file_value(
            &cfg.config_dir.join("monitor.env"),
            "LOCAL_HOST_NAME",
            "configured-hub",
        )
        .unwrap();
        let store = MonitorStore::open(&cfg.data_dir).unwrap();
        let fleet = NodeRegistry::new();
        let collector = LocalCollector::new();
        let boot_meta = crate::version::get_build_meta(&cfg.data_dir);

        // Seed Beszel DB with a differently named local system (127.0.0.1) and a remote Linux host
        std::fs::create_dir_all(cfg.beszel_db_path.parent().unwrap()).unwrap();
        let conn = rusqlite::Connection::open(&cfg.beszel_db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE systems (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                host TEXT NOT NULL,
                port TEXT NOT NULL,
                status TEXT,
                info TEXT,
                created TEXT NOT NULL DEFAULT ''
            );
            INSERT INTO systems (id, name, host, port, status, info, created) VALUES
                ('bz-local-id', 'BeszelLocalAlias', '127.0.0.1', '45876', 'up', '{\"m\":\"BeszelCPU\"}', '2025-01-01 00:00:01Z'),
                ('bz-nas-id', 'nas-linux', '192.168.1.50', '45876', 'up', '{\"m\":\"Intel N100\",\"k\":\"Linux 6.6\",\"c\":4}', '2025-01-01 00:00:02Z');",
        )
        .unwrap();

        let hosts = fleet
            .list_managed_hosts(&cfg, &store, &collector, &boot_meta)
            .await;

        assert_eq!(hosts.len(), 2);
        let local = &hosts[0];
        assert!(local.is_local);
        assert_eq!(local.id, "local");
        assert_eq!(local.name, "configured-hub");
        assert_eq!(local.source.as_deref(), Some("local"));
        assert!(local.info.get("m").is_some());
        assert!(local.info.get("k").is_some());
        assert!(local.info.get("c").is_some());
        assert!(local.info.get("u").is_some());
        assert_ne!(
            local.info.get("m").and_then(|v| v.as_str()),
            Some("BeszelCPU")
        );

        let remote = &hosts[1];
        assert!(!remote.is_local);
        assert_eq!(remote.id, "bz-nas-id");
        assert_eq!(remote.name, "nas-linux");
        assert_eq!(remote.source.as_deref(), Some("beszel"));
    }

    #[tokio::test]
    async fn update_node_services_preserves_live_telemetry_containers_and_processes() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = test_config(dir.path());
        let store = MonitorStore::open(&cfg.data_dir).unwrap();
        let http = reqwest::Client::new();
        let alerts = AlertEngine::new(http, cfg.clone(), store.clone());
        let fleet = NodeRegistry::new();

        let tok = fleet.create_pairing_token(&store, "", Some(15)).unwrap();
        let paired = fleet
            .complete_pairing(
                &cfg,
                &store,
                CompletePairingInput {
                    token: tok.code,
                    name: Some("studio-sub".to_string()),
                    chip: Some("Apple M4 Max".to_string()),
                    memory_gb: Some(64.0),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let node = store.find_paired_node(&paired.node_id).unwrap().unwrap();
        let now = Utc::now().timestamp_millis();

        fleet
            .ingest_telemetry(
                &store,
                &alerts,
                &node,
                NodeTelemetryPayload {
                    cpu_breakdown_fallback: Some(CpuBreakdownFallback {
                        pct: 41.5,
                        user: 30.0,
                        system: 11.5,
                        idle: 58.5,
                    }),
                    mem_breakdown: Some(MemoryBreakdown {
                        app_gb: 20.0,
                        wired_gb: 5.0,
                        compressed_gb: 3.0,
                        cached_gb: 8.0,
                        free_gb: 28.0,
                    }),
                    containers: Some(vec![crate::fleet::telemetry::WireContainerRow::from(
                        NativeContainerRow {
                            id: "c1".into(),
                            name: "redis-cache".into(),
                            image: "redis:7".into(),
                            status: "Up 1 hour".into(),
                            health: 1,
                            cpu: Some(1.2),
                            memory: Some(64.0),
                            net: None,
                            updated: String::new(),
                        },
                    )]),
                    top_processes: Some(vec![HostProcess {
                        pid: 4242,
                        name: "postgres".into(),
                        cpu: 4.5,
                        mem_pct: 1.2,
                        rss_mb: 256.0,
                        args: "postgres -D /data".into(),
                    }]),
                    services: Some(vec![ServiceStatusSnapshot {
                        id: "svc-old".into(),
                        badge: String::new(),
                        host: "local".into(),
                        group: "host".into(),
                        name: "Old Svc".into(),
                        status: "up".into(),
                        latency_ms: 5,
                        summary: "ok".into(),
                        layers: vec![],
                        log_service: "all".into(),
                        force_direct_telegram: false,
                        source: "dropin".into(),
                        editable: true,
                        checked_at: now,
                        uptime_24h: Some(100.0),
                        range: None,
                        uptime_pct: None,
                        strip: vec![],
                        buckets: None,
                    }]),
                    services_checked_at: Some(now),
                    ..Default::default()
                },
            )
            .await;

        // Update ONLY services (as refresh/save/delete RPCs now do)
        fleet
            .update_node_services(
                &store,
                &alerts,
                &node,
                NodeServicesUpdate {
                    services: vec![ServiceStatusSnapshot {
                        id: "svc-new".into(),
                        badge: String::new(),
                        host: "local".into(),
                        group: "host".into(),
                        name: "New Svc".into(),
                        status: "up".into(),
                        latency_ms: 7,
                        summary: "fresh".into(),
                        layers: vec![],
                        log_service: "all".into(),
                        force_direct_telegram: false,
                        source: "dropin".into(),
                        editable: true,
                        checked_at: now + 5000,
                        uptime_24h: Some(100.0),
                        range: None,
                        uptime_pct: None,
                        strip: vec![],
                        buckets: None,
                    }],
                    checked_at: Some(now + 5000),
                    interval_seconds: None,
                    config_issues: None,
                },
            )
            .await;

        // Live CPU, memory, containers, and processes must all remain intact
        let ov = fleet
            .build_paired_node_overview(&store, &node, OverviewRange::OneHour)
            .await;
        assert_eq!(ov.cpu.pct, Some(41.5));
        assert_eq!(ov.memory.used_gb, Some(28.0));

        let containers = fleet.get_node_containers(&node.id).await;
        assert_eq!(containers.len(), 1);
        assert_eq!(containers[0].name, "redis-cache");

        let processes = fleet.get_node_processes(&node.id).await;
        assert_eq!(processes.len(), 1);
        assert_eq!(processes[0].name, "postgres");

        let svcs = fleet
            .get_node_services_for_range(&store, &node, "24h")
            .await;
        assert_eq!(svcs.len(), 1);
        assert_eq!(svcs[0].id, "svc-new");
        assert_eq!(svcs[0].host, "studio-sub");
    }

    #[tokio::test]
    async fn hub_computes_subnode_uptime24h_from_own_history_after_restart() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = test_config(dir.path());
        let store = MonitorStore::open(&cfg.data_dir).unwrap();
        let fleet = NodeRegistry::new();
        let tok = fleet.create_pairing_token(&store, "", Some(15)).unwrap();
        let paired = fleet
            .complete_pairing(
                &cfg,
                &store,
                CompletePairingInput {
                    token: tok.code,
                    name: Some("offline-sub".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let node = store.find_paired_node(&paired.node_id).unwrap().unwrap();

        // Seed 10 checks 3 hours ago (9 up, 1 down => 90% in 24h, empty in 1h)
        let base_ts = Utc::now().timestamp_millis() - 3 * 3_600_000;
        for i in 0..10 {
            store
                .record_service_check(&crate::models::ServiceCheckHourlyInput {
                    ts: base_ts + i * 1000,
                    host_id: "offline-sub".into(),
                    service_id: "web-api".into(),
                    status: if i == 0 { "down" } else { "up" }.into(),
                    latency_ms: 10,
                    summary: "check".into(),
                    layers_json: "[]".into(),
                })
                .unwrap();
        }

        // Fresh NodeRegistry simulates Hub restart (empty live_map)
        let restarted_fleet = NodeRegistry::new();
        let svcs_1h = restarted_fleet
            .get_node_services_for_range(&store, &node, "1h")
            .await;
        assert_eq!(svcs_1h.len(), 1);
        assert_eq!(svcs_1h[0].uptime_pct, None);
        assert_eq!(svcs_1h[0].uptime_24h, Some(90.0));

        let svcs_24h = restarted_fleet
            .get_node_services_for_range(&store, &node, "24h")
            .await;
        assert_eq!(svcs_24h[0].uptime_pct, Some(90.0));
        assert_eq!(svcs_24h[0].uptime_24h, Some(90.0));

        let ov = restarted_fleet
            .build_paired_node_overview(&store, &node, OverviewRange::OneHour)
            .await;
        assert_eq!(ov.services.len(), 1);
        assert_eq!(ov.services[0].uptime_24h, Some(90.0));
        assert_eq!(ov.services[0].uptime_pct, None);
    }
}
