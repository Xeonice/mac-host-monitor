use chrono::Utc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};
use tokio::sync::{watch, RwLock};

use crate::alerts::engine::AlertEngine;
use crate::config::AppConfig;
use crate::models::ServiceStatusSnapshot;
use crate::services::batch::collect_shared_batch;
use crate::services::definitions::{
    load_services_config_with_cache, normalize_group, ServiceConfigCache, ServiceConfigIssue,
    ServiceDef, DEFAULT_PROBE_INTERVAL_SECONDS,
};
use crate::services::history::{compute_service_history, persist_service_check};
use crate::services::labels::{load_effective_service_definitions, merge_effective_definitions};
use crate::services::probe::{futures_util_join_all, run_single_probe};
use crate::store::MonitorStore;
use crate::util::find_binary;

fn resolve_service_log_name(cfg: &AppConfig, def: &ServiceDef) -> String {
    let configured = def
        .log_service
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("all");
    if def.svc_type.as_deref() == Some("monitor_stack")
        && configured == "beszel-agent"
        && (cfg.is_node_mode() || find_binary("beszel").is_none())
    {
        return "all".to_string();
    }
    configured.to_string()
}

#[derive(Debug, Clone, Default)]
pub struct LocalServiceSnapshots {
    pub checked_at: i64,
    pub interval_seconds: u64,
    pub config_issues: Vec<ServiceConfigIssue>,
    pub snapshots: Vec<ServiceStatusSnapshot>,
}

pub struct ProbePassOutput {
    pub interval_seconds: u64,
    pub definitions: Vec<ServiceDef>,
    pub config_issues: Vec<ServiceConfigIssue>,
    pub snapshots: Vec<ServiceStatusSnapshot>,
    pub checked_at: i64,
}

pub fn filter_snapshots_by_host(
    snapshots: Vec<ServiceStatusSnapshot>,
    host_match: Option<&str>,
) -> Vec<ServiceStatusSnapshot> {
    let Some(target) = host_match.map(str::trim).filter(|s| !s.is_empty()) else {
        return snapshots;
    };
    snapshots
        .into_iter()
        .filter(|s| s.host.eq_ignore_ascii_case(target))
        .collect()
}

/// Runs a single probe pass across all effective service definitions (config,
/// drop-ins, and label-discovered). When `persist` is `true`, writes each check
/// into SQLite before computing history so the newly recorded sample is included.
pub async fn run_probe_pass(
    http: &reqwest::Client,
    cfg: &AppConfig,
    store: &MonitorStore,
    persist: bool,
    host_override: Option<&str>,
) -> ProbePassOutput {
    run_probe_pass_with_cache(http, cfg, store, persist, host_override, None).await
}

async fn run_probe_pass_with_cache(
    http: &reqwest::Client,
    cfg: &AppConfig,
    store: &MonitorStore,
    persist: bool,
    host_override: Option<&str>,
    config_cache: Option<&StdMutex<ServiceConfigCache>>,
) -> ProbePassOutput {
    let scfg = match config_cache {
        Some(cache_mutex) => {
            let mut guard = cache_mutex.lock().unwrap_or_else(|e| e.into_inner());
            load_services_config_with_cache(cfg, host_override, Some(&mut guard))
        }
        None => load_services_config_with_cache(cfg, host_override, None),
    };
    let ctx = collect_shared_batch(&scfg.services).await;
    let all_defs = merge_effective_definitions(scfg.services, &ctx);
    let local_host = host_override
        .map(String::from)
        .unwrap_or_else(|| cfg.local_host_name());
    let now = Utc::now().timestamp_millis();

    let futs = all_defs.iter().map(|def| async {
        let res = run_single_probe(http, cfg, def, &ctx).await;
        let host_id = if host_override.is_some() {
            local_host.clone()
        } else {
            match def.host.as_deref() {
                None | Some("") | Some("local") => local_host.clone(),
                Some(h) => h.to_string(),
            }
        };
        let source = def.source.clone().unwrap_or_else(|| "config".to_string());
        let mut snap = ServiceStatusSnapshot {
            id: def.id.clone(),
            badge: def.badge.clone().unwrap_or_default(),
            host: host_id,
            group: normalize_group(def.group.as_deref()),
            name: def.name.clone(),
            status: res.status,
            latency_ms: res.latency_ms,
            summary: res.summary,
            layers: res.layers,
            log_service: resolve_service_log_name(cfg, def),
            force_direct_telegram: def.force_direct_telegram.unwrap_or(false),
            editable: source == "dropin",
            source,
            checked_at: now,
            uptime_24h: None,
            range: None,
            uptime_pct: None,
            strip: Vec::new(),
            buckets: None,
        };
        if persist {
            if let Err(err) = persist_service_check(store, now, &snap) {
                tracing::warn!("failed to record service check {}: {err}", def.id);
            }
        }
        let hist = compute_service_history(store, &snap.host, &snap.id, "24h");
        snap.uptime_24h = hist.uptime_pct;
        snap.strip = hist.strip;
        snap
    });

    let snapshots = futures_util_join_all(futs).await;
    ProbePassOutput {
        interval_seconds: scfg.interval_seconds,
        definitions: all_defs,
        config_issues: scfg.config_issues,
        snapshots,
        checked_at: now,
    }
}

struct ProbeSchedulerState {
    snapshots: Vec<ServiceStatusSnapshot>,
    definitions: Vec<ServiceDef>,
    config_issues: Vec<ServiceConfigIssue>,
    interval_seconds: u64,
    last_cycle_at: i64,
}

impl Default for ProbeSchedulerState {
    fn default() -> Self {
        Self {
            snapshots: Vec::new(),
            definitions: Vec::new(),
            config_issues: Vec::new(),
            interval_seconds: DEFAULT_PROBE_INTERVAL_SECONDS,
            last_cycle_at: 0,
        }
    }
}

#[derive(Default)]
struct CycleCoord {
    in_flight: bool,
    started_gen: u64,
    finished_gen: u64,
    rerun_requested: bool,
}

pub struct ProbeScheduler {
    state: RwLock<ProbeSchedulerState>,
    coord: StdMutex<CycleCoord>,
    config_cache: Arc<StdMutex<ServiceConfigCache>>,
    alerts: RwLock<Option<Arc<AlertEngine>>>,
    finished_tx: watch::Sender<u64>,
    started: AtomicBool,
    persist: bool,
    host_override: Option<String>,
    stop_tx: watch::Sender<bool>,
}

struct InFlightGuard<'a> {
    scheduler: &'a ProbeScheduler,
    armed: bool,
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let mut c = self
            .scheduler
            .coord
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        c.finished_gen = c.started_gen;
        c.rerun_requested = false;
        c.in_flight = false;
        self.scheduler.finished_tx.send_replace(c.finished_gen);
    }
}

impl ProbeScheduler {
    pub fn new() -> Arc<Self> {
        Self::with_mode(true, None)
    }

    pub fn new_node(node_name: String) -> Arc<Self> {
        Self::with_mode(false, Some(node_name))
    }

    fn with_mode(persist: bool, host_override: Option<String>) -> Arc<Self> {
        let (stop_tx, _) = watch::channel(false);
        let (finished_tx, _) = watch::channel(0u64);
        Arc::new(Self {
            state: RwLock::new(ProbeSchedulerState::default()),
            coord: StdMutex::new(CycleCoord::default()),
            config_cache: Arc::new(StdMutex::new(ServiceConfigCache::default())),
            alerts: RwLock::new(None),
            finished_tx,
            started: AtomicBool::new(false),
            persist,
            host_override,
            stop_tx,
        })
    }

    pub fn start(
        self: &Arc<Self>,
        http: reqwest::Client,
        cfg: AppConfig,
        store: MonitorStore,
        alerts: Arc<AlertEngine>,
    ) {
        self.start_loop(http, cfg, store, Some(alerts));
    }

    pub fn start_node(
        self: &Arc<Self>,
        http: reqwest::Client,
        cfg: AppConfig,
        store: MonitorStore,
    ) {
        self.start_loop(http, cfg, store, None);
    }

    fn start_loop(
        self: &Arc<Self>,
        http: reqwest::Client,
        cfg: AppConfig,
        store: MonitorStore,
        alerts: Option<Arc<AlertEngine>>,
    ) {
        self.started.store(true, Ordering::SeqCst);
        let me = Arc::clone(self);
        let mut stop_rx = self.stop_tx.subscribe();
        tokio::spawn(async move {
            if let Some(a) = alerts {
                *me.alerts.write().await = Some(a);
            }
            loop {
                let started_at = Instant::now();
                me.run_periodic_cycle(&http, &cfg, &store).await;
                let interval = Duration::from_secs(me.state.read().await.interval_seconds);
                let remaining = interval.saturating_sub(started_at.elapsed());
                if remaining.is_zero() {
                    if *stop_rx.borrow() {
                        break;
                    }
                    continue;
                }
                tokio::select! {
                    _ = tokio::time::sleep(remaining) => {}
                    _ = stop_rx.changed() => {
                        if *stop_rx.borrow() {
                            break;
                        }
                    }
                }
            }
        });
    }

    pub fn stop(&self) {
        let _ = self.stop_tx.send(true);
    }

    #[cfg(test)]
    pub fn completed_cycles(&self) -> u64 {
        *self.finished_tx.borrow()
    }

    /// Waits for the initial probe cycle to finish if the scheduler has been started
    /// and has not completed a cycle yet. Does not launch an extra cycle.
    pub async fn wait_ready(&self) {
        if !self.started.load(Ordering::SeqCst) {
            return;
        }
        let mut rx = self.finished_tx.subscribe();
        if *rx.borrow_and_update() >= 1 {
            return;
        }
        let mut stop_rx = self.stop_tx.subscribe();
        if *stop_rx.borrow_and_update() {
            return;
        }
        tokio::select! {
            _ = rx.wait_for(|&g| g >= 1) => {}
            _ = stop_rx.wait_for(|&stopped| stopped) => {}
        }
    }

    pub async fn snapshots(&self) -> Vec<ServiceStatusSnapshot> {
        self.state.read().await.snapshots.clone()
    }

    pub async fn snapshots_with_checked_at(&self) -> (i64, Vec<ServiceStatusSnapshot>) {
        let st = self.state.read().await;
        (st.last_cycle_at, st.snapshots.clone())
    }

    pub async fn snapshots_full(&self) -> LocalServiceSnapshots {
        let st = self.state.read().await;
        LocalServiceSnapshots {
            checked_at: st.last_cycle_at,
            interval_seconds: st.interval_seconds,
            config_issues: st.config_issues.clone(),
            snapshots: st.snapshots.clone(),
        }
    }

    pub async fn config_issues(&self) -> Option<Vec<ServiceConfigIssue>> {
        let st = self.state.read().await;
        (st.last_cycle_at > 0).then(|| st.config_issues.clone())
    }

    pub async fn meta(&self) -> (usize, i64) {
        let st = self.state.read().await;
        (st.snapshots.len(), st.last_cycle_at)
    }

    pub async fn definitions_with_meta(
        &self,
        cfg: &AppConfig,
    ) -> (u64, Vec<ServiceDef>, Vec<ServiceConfigIssue>) {
        self.wait_ready().await;
        let (cached_interval, cached_defs, cached_issues, has_cycle) = {
            let st = self.state.read().await;
            (
                st.interval_seconds,
                st.definitions.clone(),
                st.config_issues.clone(),
                st.last_cycle_at > 0,
            )
        };
        let (interval, defs, issues) = if has_cycle {
            (cached_interval, cached_defs, cached_issues)
        } else {
            load_effective_service_definitions(cfg).await
        };
        let cleaned = defs.into_iter().map(|d| d.without_source_file()).collect();
        (interval, cleaned, issues)
    }

    async fn execute_runner_loop(
        self: Arc<Self>,
        http: reqwest::Client,
        cfg: AppConfig,
        store: MonitorStore,
    ) {
        let mut guard = InFlightGuard {
            scheduler: &self,
            armed: true,
        };
        loop {
            let h = http.clone();
            let c = cfg.clone();
            let st = store.clone();
            let persist = self.persist;
            let host_override = self.host_override.clone();
            let cache = Arc::clone(&self.config_cache);

            match tokio::spawn(async move {
                run_probe_pass_with_cache(
                    &h,
                    &c,
                    &st,
                    persist,
                    host_override.as_deref(),
                    Some(&cache),
                )
                .await
            })
            .await
            {
                Ok(output) => {
                    {
                        let mut state = self.state.write().await;
                        state.interval_seconds = output.interval_seconds;
                        state.definitions = output.definitions;
                        state.config_issues = output.config_issues;
                        state.snapshots = output.snapshots.clone();
                        state.last_cycle_at = output.checked_at;
                    }

                    if self.persist {
                        if let Some(alerts) = self.alerts.read().await.clone() {
                            let snaps = output.snapshots;
                            if let Err(err) = tokio::spawn(async move {
                                alerts
                                    .evaluate_service_alerts_for_source("hub", &snaps, true)
                                    .await;
                            })
                            .await
                            {
                                tracing::error!("service alert evaluation panicked: {err}");
                            }
                        }
                    }
                }
                Err(err) => {
                    tracing::error!(
                        "probe cycle task panicked (keeping previous snapshots): {err}"
                    );
                }
            }

            let mut coord = self.coord.lock().unwrap_or_else(|e| e.into_inner());
            coord.finished_gen = coord.started_gen;
            self.finished_tx.send_replace(coord.finished_gen);
            if coord.rerun_requested {
                coord.rerun_requested = false;
                coord.started_gen += 1;
            } else {
                coord.in_flight = false;
                guard.armed = false;
                break;
            }
        }
    }

    /// Periodic tick entry point: skips immediately if a probe cycle is already running.
    pub async fn run_periodic_cycle(
        self: &Arc<Self>,
        http: &reqwest::Client,
        cfg: &AppConfig,
        store: &MonitorStore,
    ) {
        if self
            .coord
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .in_flight
        {
            return;
        }
        let _ = self.refresh_now(http, cfg, store).await;
    }

    /// Explicit refresh/save/delete entry point: guarantees a probe cycle that
    /// *started after this call arrived* completes before returning. Multiple
    /// concurrent callers arriving during an in-flight cycle coalesce into a single
    /// follow-up cycle.
    pub async fn refresh_now(
        self: &Arc<Self>,
        http: &reqwest::Client,
        cfg: &AppConfig,
        store: &MonitorStore,
    ) -> (i64, Vec<ServiceStatusSnapshot>) {
        let mut rx = self.finished_tx.subscribe();
        let (target_gen, should_spawn) = {
            let mut c = self.coord.lock().unwrap_or_else(|e| e.into_inner());
            let target = c.started_gen + 1;
            if c.in_flight {
                c.rerun_requested = true;
                (target, false)
            } else {
                c.in_flight = true;
                c.started_gen = target;
                c.rerun_requested = false;
                (target, true)
            }
        };
        if should_spawn {
            let me = Arc::clone(self);
            let h = http.clone();
            let c = cfg.clone();
            let st = store.clone();
            tokio::spawn(async move {
                me.execute_runner_loop(h, c, st).await;
            });
        }
        let _ = rx.wait_for(|&g| g >= target_gen).await;
        self.snapshots_with_checked_at().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::test_config;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn node_scheduler_cycle_does_not_write_local_service_checks_db() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv = tokio::spawn(async move {
            loop {
                let Ok((_s, _)) = listener.accept().await else {
                    break;
                };
            }
        });

        let dir = tempfile::tempdir().unwrap();
        let cfg = test_config(dir.path());
        std::fs::write(
            dir.path().join("services.yaml"),
            format!(
                r#"
interval_seconds: 20
services:
  - id: node-tcp
    name: Node TCP
    type: composite
    checks:
      - type: tcp
        host: 127.0.0.1
        port: {port}
"#
            ),
        )
        .unwrap();

        let store = MonitorStore::open(&cfg.data_dir).unwrap();
        let http = reqwest::Client::new();
        let node_probes = ProbeScheduler::new_node("sub-mac-01".to_string());
        let (_checked_at, snaps) = node_probes.refresh_now(&http, &cfg, &store).await;
        assert_eq!(snaps.len(), 1);
        assert_eq!(snaps[0].id, "node-tcp");
        assert_eq!(snaps[0].host, "sub-mac-01");
        assert_eq!(snaps[0].status, "up");

        // Node scheduler must NOT persist check rows into its local SQLite DB
        let raw_checks = store
            .query_service_checks("sub-mac-01", "node-tcp", 0, i64::MAX)
            .unwrap();
        assert!(raw_checks.is_empty());

        srv.abort();
    }
}
