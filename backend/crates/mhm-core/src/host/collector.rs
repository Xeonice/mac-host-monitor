use chrono::Utc;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::{broadcast, watch, Mutex, RwLock};

use crate::config::AppConfig;
use crate::host::mac::{build_mac_sample_input, MacSource};
use crate::host::macmon::{
    find_macmon_bin, parse_macmon_line, sample_macmon_once_from_bin, MacmonSample,
};
use crate::host::system::{
    collect_local_machine_meta, collect_system_readings, detect_local_ips, parse_netstat_ibn,
    CpuBreakdownFallback, MemoryBreakdown, NativeDiskStats, NativeNetInterface, SwapUsage,
};
use crate::host::workloads::{
    refresh_top_processes, sample_docker_containers, HostProcess, NativeContainerRow,
};
use crate::models::MachineMeta;
use crate::store::MonitorStore;
use crate::util::{default_search_path, round_to, run_cmd_stdout, GIB, MIB};

const DEFAULT_MACMON_LINE_TIMEOUT: Duration = Duration::from_secs(15);
const DEFAULT_MACMON_STALE_AFTER: Duration = Duration::from_secs(15);
const DEFAULT_MACMON_MISSING_RECHECK: Duration = Duration::from_secs(60);
const DEFAULT_MACMON_INITIAL_BACKOFF: Duration = Duration::from_secs(3);
const DEFAULT_MACMON_MAX_BACKOFF: Duration = Duration::from_secs(60);
const DEFAULT_IP_REFRESH_INTERVAL: Duration = Duration::from_secs(60);

#[derive(Debug, Clone)]
pub(crate) struct MacmonLoopConfig {
    pub(crate) bin_override: Option<PathBuf>,
    pub(crate) line_timeout: Duration,
    pub(crate) missing_recheck: Duration,
    pub(crate) initial_backoff: Duration,
    pub(crate) max_backoff: Duration,
}

impl Default for MacmonLoopConfig {
    fn default() -> Self {
        Self {
            bin_override: None,
            line_timeout: DEFAULT_MACMON_LINE_TIMEOUT,
            missing_recheck: DEFAULT_MACMON_MISSING_RECHECK,
            initial_backoff: DEFAULT_MACMON_INITIAL_BACKOFF,
            max_backoff: DEFAULT_MACMON_MAX_BACKOFF,
        }
    }
}

/// Computes `(sleep_duration, next_backoff)` after a `macmon` exit or spawn failure.
/// Resets to `initial` if a valid sample was received; otherwise doubles up to `max`.
pub(crate) fn compute_macmon_backoff(
    current: Duration,
    initial: Duration,
    max: Duration,
    received_valid_sample: bool,
) -> (Duration, Duration) {
    if received_valid_sample {
        (initial, initial)
    } else {
        (current, current.saturating_mul(2).min(max))
    }
}

#[derive(Debug, Clone, Default)]
pub struct CollectorSnapshot {
    pub latest: Option<MacmonSample>,
    pub top_processes: Vec<HostProcess>,
    pub mem_breakdown: MemoryBreakdown,
    pub disk_stats: NativeDiskStats,
    pub net_interfaces: Vec<NativeNetInterface>,
    pub containers: Vec<NativeContainerRow>,
    pub cpu_breakdown_fallback: Option<CpuBreakdownFallback>,
    pub swap: Option<SwapUsage>,
    pub mem_pressure_pct: Option<f64>,
    pub load_avg: Option<[f64; 3]>,
    pub uptime_sec: Option<f64>,
    pub meta: MachineMeta,
}

struct CollectorState {
    snap: CollectorSnapshot,
    latest_at: Option<Instant>,
}

pub struct LocalCollector {
    state: RwLock<CollectorState>,
    prev_net: Mutex<HashMap<String, (u64, u64, Instant)>>,
    last_persist: Mutex<Option<Instant>>,
    macmon_pid: Mutex<Option<u32>>,
    stop_tx: watch::Sender<bool>,
    stale_after: Duration,
    tx: broadcast::Sender<MacmonSample>,
}

impl LocalCollector {
    pub fn new() -> Arc<Self> {
        Self::with_stale_after(DEFAULT_MACMON_STALE_AFTER)
    }

    pub(crate) fn with_stale_after(stale_after: Duration) -> Arc<Self> {
        let (tx, _) = broadcast::channel(32);
        let (stop_tx, _) = watch::channel(false);
        Arc::new(Self {
            state: RwLock::new(CollectorState {
                snap: CollectorSnapshot {
                    meta: MachineMeta::local_placeholder(),
                    ..Default::default()
                },
                latest_at: None,
            }),
            prev_net: Mutex::new(HashMap::new()),
            last_persist: Mutex::new(None),
            macmon_pid: Mutex::new(None),
            stop_tx,
            stale_after,
            tx,
        })
    }

    fn is_stopped(&self) -> bool {
        *self.stop_tx.borrow()
    }

    fn is_sample_fresh(&self, st: &CollectorState) -> bool {
        st.snap.latest.is_some()
            && st
                .latest_at
                .map(|at| at.elapsed() <= self.stale_after)
                .unwrap_or(false)
    }

    pub fn subscribe(&self) -> broadcast::Receiver<MacmonSample> {
        self.tx.subscribe()
    }

    pub async fn snapshot(&self) -> CollectorSnapshot {
        let st = self.state.read().await;
        let mut snap = st.snap.clone();
        if !self.is_sample_fresh(&st) {
            snap.latest = None;
        }
        snap
    }

    pub async fn is_macmon_live(&self) -> bool {
        let st = self.state.read().await;
        self.is_sample_fresh(&st)
    }

    pub fn start(self: &Arc<Self>, cfg: AppConfig, store: MonitorStore) {
        let _ = self.stop_tx.send(false);

        let meta_self = Arc::clone(self);
        tokio::spawn(async move {
            meta_self
                .meta_refresh_loop(DEFAULT_IP_REFRESH_INTERVAL)
                .await;
        });

        let aux_self = Arc::clone(self);
        let aux_cfg = cfg.clone();
        let aux_store = store.clone();
        let mut aux_stop = self.stop_tx.subscribe();
        tokio::spawn(async move {
            aux_self.refresh_aux(&aux_cfg, &aux_store).await;
            let mut ticker = tokio::time::interval(Duration::from_secs(10));
            ticker.tick().await;
            while !aux_self.is_stopped() {
                tokio::select! {
                    _ = ticker.tick() => {
                        if aux_self.is_stopped() {
                            break;
                        }
                        aux_self.refresh_aux(&aux_cfg, &aux_store).await;
                    }
                    _ = aux_stop.changed() => {
                        if *aux_stop.borrow() {
                            break;
                        }
                    }
                }
            }
        });

        let mm_self = Arc::clone(self);
        tokio::spawn(async move {
            mm_self
                .macmon_loop_with_config(cfg, store, MacmonLoopConfig::default())
                .await;
        });
    }

    pub fn stop(&self) {
        let _ = self.stop_tx.send(true);
        if let Ok(mut guard) = self.macmon_pid.try_lock() {
            if let Some(pid) = guard.take() {
                let _ = std::process::Command::new("kill")
                    .args(["-TERM", &pid.to_string()])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
        }
    }

    async fn clear_macmon_latest(&self) {
        let mut st = self.state.write().await;
        st.snap.latest = None;
        st.latest_at = None;
    }

    async fn sleep_or_stop(&self, stop_rx: &mut watch::Receiver<bool>, dur: Duration) -> bool {
        if self.is_stopped() {
            return true;
        }
        tokio::select! {
            _ = tokio::time::sleep(dur) => self.is_stopped(),
            _ = stop_rx.changed() => *stop_rx.borrow() || self.is_stopped(),
        }
    }

    pub(crate) async fn macmon_loop_with_config(
        &self,
        cfg: AppConfig,
        store: MonitorStore,
        loop_cfg: MacmonLoopConfig,
    ) {
        let mut stop_rx = self.stop_tx.subscribe();
        let mut backoff = loop_cfg.initial_backoff;

        while !self.is_stopped() {
            let bin = match &loop_cfg.bin_override {
                Some(p) if p.exists() => Some(p.clone()),
                Some(_) => None,
                None => find_macmon_bin(),
            };
            let Some(bin) = bin else {
                self.clear_macmon_latest().await;
                if self
                    .sleep_or_stop(&mut stop_rx, loop_cfg.missing_recheck)
                    .await
                {
                    break;
                }
                continue;
            };

            let mut cmd = Command::new(&bin);
            cmd.args(["pipe", "-i", "2000"])
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .env("PATH", default_search_path())
                .kill_on_drop(true);

            let mut received_valid_sample = false;
            if let Ok(mut child) = cmd.spawn() {
                {
                    let mut pid_guard = self.macmon_pid.lock().await;
                    *pid_guard = child.id();
                }

                if let Some(stdout) = child.stdout.take() {
                    let mut lines = BufReader::new(stdout).lines();
                    loop {
                        if self.is_stopped() {
                            let _ = child.kill().await;
                            break;
                        }
                        let next = tokio::select! {
                            res = tokio::time::timeout(loop_cfg.line_timeout, lines.next_line()) => Some(res),
                            _ = stop_rx.changed() => {
                                if *stop_rx.borrow() {
                                    let _ = child.kill().await;
                                    None
                                } else {
                                    continue;
                                }
                            }
                        };
                        let Some(timed) = next else {
                            break;
                        };
                        match timed {
                            Ok(Ok(Some(line))) => {
                                if let Some(sample) = parse_macmon_line(&line) {
                                    received_valid_sample = true;
                                    let snap_for_persist = {
                                        let mut st = self.state.write().await;
                                        st.snap.latest = Some(sample.clone());
                                        st.latest_at = Some(Instant::now());
                                        st.snap.clone()
                                    };
                                    let src = MacSource::from_collector_snapshot(&snap_for_persist);
                                    self.maybe_persist(&cfg, &store, &src, Duration::from_secs(10))
                                        .await;
                                    let _ = self.tx.send(sample);
                                }
                            }
                            Ok(Ok(None)) | Ok(Err(_)) => break,
                            Err(_) => {
                                // Hung macmon child (e.g. after sleep/wake): terminate and restart.
                                tracing::warn!(
                                    "macmon pipe produced no sample for {:?}; restarting child",
                                    loop_cfg.line_timeout
                                );
                                let _ = child.kill().await;
                                break;
                            }
                        }
                    }
                }

                {
                    let mut pid_guard = self.macmon_pid.lock().await;
                    *pid_guard = None;
                }
                let _ = child.wait().await;
            }

            self.clear_macmon_latest().await;
            if self.is_stopped() {
                break;
            }
            let (wait, next_backoff) = compute_macmon_backoff(
                backoff,
                loop_cfg.initial_backoff,
                loop_cfg.max_backoff,
                received_valid_sample,
            );
            backoff = next_backoff;
            if self.sleep_or_stop(&mut stop_rx, wait).await {
                break;
            }
        }
    }

    async fn maybe_persist(
        &self,
        cfg: &AppConfig,
        store: &MonitorStore,
        src: &MacSource<'_>,
        min_interval: Duration,
    ) {
        if cfg.is_node_mode() {
            return;
        }
        let Some(sample) =
            build_mac_sample_input(src, cfg.local_host_name(), Utc::now().timestamp_millis())
        else {
            return;
        };
        let mut last = self.last_persist.lock().await;
        if let Some(at) = *last {
            if at.elapsed() < min_interval {
                return;
            }
        }
        *last = Some(Instant::now());
        drop(last);
        let _ = store.record_macmon_sample(&sample);
    }

    /// Performs one full machine metadata probe, then periodically refreshes only
    /// network addresses so hosts that boot offline or switch networks update automatically.
    pub(crate) async fn meta_refresh_loop(&self, ip_refresh_interval: Duration) {
        let mut stop_rx = self.stop_tx.subscribe();
        self.refresh_meta().await;
        while !self.sleep_or_stop(&mut stop_rx, ip_refresh_interval).await {
            let (lan_ip, tailscale_ip) = detect_local_ips().await;
            let mut st = self.state.write().await;
            st.snap.meta.lan_ip = lan_ip;
            st.snap.meta.tailscale_ip = tailscale_ip;
        }
    }

    pub async fn refresh_meta(&self) {
        let meta = collect_local_machine_meta().await;
        self.set_meta(meta).await;
    }

    pub async fn set_meta(&self, meta: MachineMeta) {
        let mut st = self.state.write().await;
        st.snap.meta = meta;
    }

    async fn refresh_aux(&self, cfg: &AppConfig, store: &MonitorStore) {
        let (procs, sys, net_raw, ctrs) = tokio::join!(
            refresh_top_processes(),
            collect_system_readings(),
            run_cmd_stdout("netstat", &["-ibn"], 3000, &[]),
            sample_docker_containers(),
        );

        let net_interfaces = match net_raw {
            Some(stdout) => self.compute_net_interfaces(&stdout).await,
            None => Vec::new(),
        };

        {
            let mut st = self.state.write().await;
            if st.snap.latest.is_some() && !self.is_sample_fresh(&st) {
                st.snap.latest = None;
                st.latest_at = None;
            }
            if let Some(p) = procs {
                st.snap.top_processes = p;
            }
            if let Some(v) = sys.mem_breakdown {
                st.snap.mem_breakdown = v;
            }
            if let Some(d) = sys.disk_stats {
                st.snap.disk_stats = d;
            }
            if !net_interfaces.is_empty() {
                st.snap.net_interfaces = net_interfaces;
            }
            st.snap.containers = ctrs;
            st.snap.cpu_breakdown_fallback = sys.cpu_breakdown_fallback;
            st.snap.swap = sys.swap;
            st.snap.mem_pressure_pct = sys.mem_pressure_pct;
            if sys.load_avg.is_some() {
                st.snap.load_avg = sys.load_avg;
            }
            if sys.uptime_sec.is_some() {
                st.snap.uptime_sec = sys.uptime_sec;
            }
        }

        let snap = self.snapshot().await;
        if snap.latest.is_none() {
            let src = MacSource::from_collector_snapshot(&snap);
            self.maybe_persist(cfg, store, &src, Duration::from_secs(15))
                .await;
        }
    }

    async fn compute_net_interfaces(&self, stdout: &str) -> Vec<NativeNetInterface> {
        let by_iface = parse_netstat_ibn(stdout);
        let now = Instant::now();
        let mut prev_map = self.prev_net.lock().await;
        let mut list = Vec::new();
        for (name, (rx, tx)) in by_iface {
            let (mut rx_rate, mut tx_rate) = (0.0, 0.0);
            if let Some(&(prev_rx, prev_tx, prev_at)) = prev_map.get(&name) {
                let dt = now.duration_since(prev_at).as_secs_f64();
                if dt > 0.0 {
                    if rx >= prev_rx {
                        rx_rate = round_to(((rx - prev_rx) as f64 / MIB) / dt, 2);
                    }
                    if tx >= prev_tx {
                        tx_rate = round_to(((tx - prev_tx) as f64 / MIB) / dt, 2);
                    }
                }
            }
            prev_map.insert(name.clone(), (rx, tx, now));
            let rx_total_gb = round_to(rx as f64 / GIB, 2);
            let tx_total_gb = round_to(tx as f64 / GIB, 2);
            if rx_total_gb > 0.01 || tx_total_gb > 0.01 || rx_rate > 0.0 || tx_rate > 0.0 {
                list.push(NativeNetInterface {
                    name,
                    tx_rate_mb: tx_rate,
                    rx_rate_mb: rx_rate,
                    tx_total_gb,
                    rx_total_gb,
                });
            }
        }
        list.sort_by(|a, b| {
            (b.tx_total_gb + b.rx_total_gb)
                .partial_cmp(&(a.tx_total_gb + a.rx_total_gb))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        list.truncate(6);
        list
    }
}

/// Captures a live one-shot `CollectorSnapshot` (macmon + machine meta + system readings, no DB writes).
pub async fn sample_local_snapshot_once() -> CollectorSnapshot {
    let macmon_bin = find_macmon_bin();
    sample_local_snapshot_once_with_macmon(macmon_bin.as_deref()).await
}

pub async fn sample_local_snapshot_once_with_macmon(
    macmon_bin: Option<&Path>,
) -> CollectorSnapshot {
    let (latest, meta, sys) = tokio::join!(
        async {
            match macmon_bin {
                Some(bin) => sample_macmon_once_from_bin(bin, 4000).await,
                None => None,
            }
        },
        collect_local_machine_meta(),
        collect_system_readings(),
    );
    CollectorSnapshot {
        latest,
        top_processes: Vec::new(),
        mem_breakdown: sys.mem_breakdown.unwrap_or_default(),
        disk_stats: sys.disk_stats.unwrap_or_default(),
        net_interfaces: Vec::new(),
        containers: Vec::new(),
        cpu_breakdown_fallback: sys.cpu_breakdown_fallback,
        swap: sys.swap,
        mem_pressure_pct: sys.mem_pressure_pct,
        load_avg: sys.load_avg,
        uptime_sec: sys.uptime_sec,
        meta,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::test_config;
    use std::os::unix::fs::PermissionsExt;

    const SAMPLE_JSON: &str = r#"{"uptime":4200,"cpu_active_ratio":0.25,"gpu_power":3.5,"sys_power":18.2,"temp":{"cpu_temp_avg":54.0,"gpu_temp_avg":49.0},"memory":{"ram_total":25769803776,"ram_usage":12884901888,"swap_total":2147483648,"swap_usage":536870912,"pressure_percent":35}}"#;

    #[test]
    fn backoff_doubles_to_cap_and_resets_after_valid_sample() {
        let init = Duration::from_secs(3);
        let cap = Duration::from_secs(60);
        let mut cur = init;
        let mut waits = Vec::new();
        for _ in 0..7 {
            let (w, next) = compute_macmon_backoff(cur, init, cap, false);
            waits.push(w.as_secs());
            cur = next;
        }
        assert_eq!(waits, vec![3, 6, 12, 24, 48, 60, 60]);

        let (w_ok, next_ok) = compute_macmon_backoff(cur, init, cap, true);
        assert_eq!(w_ok, init);
        assert_eq!(next_ok, init);
    }

    #[tokio::test]
    async fn one_shot_macmon_reads_first_sample_kills_child_and_falls_back_when_missing() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("fake_macmon.pid");
        let script = dir.path().join("fake-macmon.sh");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\necho $$ > \"{}\"\nwhile true; do\n  echo '{SAMPLE_JSON}'\n  sleep 10\ndone\n",
                pid_file.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let sample = sample_macmon_once_from_bin(&script, 10_000).await.unwrap();
        assert_eq!(sample.cpu_active_ratio, Some(0.25));
        assert_eq!(sample.gpu_power, 3.5);
        assert_eq!(sample.uptime, 4200.0);

        let pid: i32 = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while unsafe { libc::kill(pid, 0) } == 0 && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert_ne!(
            unsafe { libc::kill(pid, 0) },
            0,
            "fake macmon child process {pid} should be terminated"
        );

        let missing = dir.path().join("does-not-exist-macmon");
        let snap = sample_local_snapshot_once_with_macmon(Some(&missing)).await;
        assert!(snap.latest.is_none());
        assert!(snap.meta.core_count >= 1);
    }

    #[tokio::test]
    async fn macmon_loop_timeout_clears_stale_sample_and_restarts_hung_child() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = test_config(dir.path());
        let store = MonitorStore::open(&cfg.data_dir).unwrap();
        let count_file = dir.path().join("spawns.txt");
        let script = dir.path().join("hang-macmon.sh");
        // Emits one valid line then hangs indefinitely.
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\necho x >> \"{}\"\necho '{SAMPLE_JSON}'\nexec sleep 30\n",
                count_file.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let collector = LocalCollector::with_stale_after(Duration::from_millis(120));
        let mut rx = collector.subscribe();
        let loop_cfg = MacmonLoopConfig {
            bin_override: Some(script),
            line_timeout: Duration::from_millis(350),
            missing_recheck: Duration::from_millis(200),
            initial_backoff: Duration::from_millis(60),
            max_backoff: Duration::from_millis(240),
        };
        let c = Arc::clone(&collector);
        let handle = tokio::spawn(async move {
            c.macmon_loop_with_config(cfg, store, loop_cfg).await;
        });

        tokio::time::timeout(Duration::from_secs(10), rx.recv())
            .await
            .expect("first macmon sample should arrive")
            .unwrap();
        assert!(collector.is_macmon_live().await);

        // Wait past stale_after -> snapshot must hide stale latest
        tokio::time::sleep(Duration::from_millis(160)).await;
        assert!(!collector.is_macmon_live().await);
        assert!(collector.snapshot().await.latest.is_none());

        // Hung child must eventually be timed out, killed, and restarted
        tokio::time::timeout(Duration::from_secs(10), rx.recv())
            .await
            .expect("restarted macmon should emit second sample")
            .unwrap();
        let spawns = std::fs::read_to_string(&count_file)
            .unwrap_or_default()
            .lines()
            .count();
        assert!(
            spawns >= 2,
            "expected hung macmon to restart, spawns={spawns}"
        );

        collector.stop();
        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("stop should terminate loop promptly")
            .unwrap();
    }

    #[tokio::test]
    async fn macmon_loop_crash_backoff_and_fast_stop() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = test_config(dir.path());
        let store = MonitorStore::open(&cfg.data_dir).unwrap();
        let ts_file = dir.path().join("crash_ts.txt");
        let script = dir.path().join("crash-macmon.sh");
        // Records wall-clock millisecond timestamp on each launch, then exits non-zero.
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nperl -MTime::HiRes=time -e 'printf \"%.0f\\n\", time*1000' >> \"{}\"\nexit 1\n",
                ts_file.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let collector = LocalCollector::with_stale_after(Duration::from_secs(5));
        let loop_cfg = MacmonLoopConfig {
            bin_override: Some(script),
            line_timeout: Duration::from_secs(5),
            missing_recheck: Duration::from_secs(5),
            initial_backoff: Duration::from_millis(120),
            max_backoff: Duration::from_secs(10),
        };
        let c = Arc::clone(&collector);
        let handle = tokio::spawn(async move {
            c.macmon_loop_with_config(cfg, store, loop_cfg).await;
        });

        // Wait until at least 3 launches have been recorded (generous 10s deadline for busy CI).
        let deadline = Instant::now() + Duration::from_secs(10);
        let timestamps = loop {
            let vals: Vec<i64> = std::fs::read_to_string(&ts_file)
                .unwrap_or_default()
                .lines()
                .filter_map(|l| l.trim().parse::<i64>().ok())
                .collect();
            if vals.len() >= 3 || Instant::now() >= deadline {
                break vals;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        };
        assert!(
            timestamps.len() >= 3,
            "expected at least 3 crash launches within 10s, got {:?}",
            timestamps
        );
        // Assert lower bounds only (immune to scheduler slowness): gap1 >= 120ms, gap2 >= 240ms (20ms jitter margin).
        assert!(
            timestamps[1] - timestamps[0] >= 100,
            "first retry gap too short: {:?}",
            timestamps
        );
        assert!(
            timestamps[2] - timestamps[1] >= 220,
            "second retry gap did not back off: {:?}",
            timestamps
        );
        assert!(collector.snapshot().await.latest.is_none());

        // Stopping during backoff (now 480ms+) must exit promptly without waiting out max_backoff
        collector.stop();
        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("stop should interrupt backoff sleep promptly")
            .unwrap();
    }

    #[tokio::test]
    async fn macmon_loop_exit_clears_latest_and_restarts() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = test_config(dir.path());
        let store = MonitorStore::open(&cfg.data_dir).unwrap();
        let count_file = dir.path().join("exits.txt");
        let script = dir.path().join("exit-macmon.sh");
        // Emits two valid samples then exits cleanly; loop must clear latest on exit and restart.
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\necho x >> \"{}\"\necho '{SAMPLE_JSON}'\necho '{SAMPLE_JSON}'\nexit 0\n",
                count_file.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let collector = LocalCollector::with_stale_after(Duration::from_secs(30));
        let mut rx = collector.subscribe();
        let loop_cfg = MacmonLoopConfig {
            bin_override: Some(script),
            line_timeout: Duration::from_secs(5),
            missing_recheck: Duration::from_secs(5),
            initial_backoff: Duration::from_millis(300),
            max_backoff: Duration::from_secs(5),
        };
        let c = Arc::clone(&collector);
        let handle = tokio::spawn(async move {
            c.macmon_loop_with_config(cfg, store, loop_cfg).await;
        });

        tokio::time::timeout(Duration::from_secs(10), rx.recv())
            .await
            .unwrap()
            .unwrap();
        tokio::time::timeout(Duration::from_secs(10), rx.recv())
            .await
            .unwrap()
            .unwrap();

        // Wait until child exit clears latest (well before 30s stale_after)
        let deadline = Instant::now() + Duration::from_secs(5);
        while collector.is_macmon_live().await && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert!(!collector.is_macmon_live().await);
        assert!(collector.snapshot().await.latest.is_none());

        // After backoff, child restarts and emits a new sample
        tokio::time::timeout(Duration::from_secs(10), rx.recv())
            .await
            .unwrap()
            .unwrap();
        let spawns = std::fs::read_to_string(&count_file)
            .unwrap_or_default()
            .lines()
            .count();
        assert!(
            spawns >= 2,
            "expected exited macmon to restart, spawns={spawns}"
        );

        collector.stop();
        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn meta_refresh_loop_refreshes_ips_preserves_chip_and_stops_promptly() {
        let collector = LocalCollector::new();
        collector
            .set_meta(MachineMeta {
                chip: "pending-initial-meta".into(),
                ..MachineMeta::local_placeholder()
            })
            .await;

        let c = Arc::clone(&collector);
        let handle = tokio::spawn(async move {
            c.meta_refresh_loop(Duration::from_millis(50)).await;
        });

        let init_deadline = Instant::now() + Duration::from_secs(10);
        while collector.snapshot().await.meta.chip == "pending-initial-meta"
            && Instant::now() < init_deadline
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_ne!(
            collector.snapshot().await.meta.chip,
            "pending-initial-meta",
            "initial full metadata collection did not complete"
        );

        let mut seeded = collector.snapshot().await.meta;
        seeded.chip = "Custom-Chip-Sentinel".into();
        seeded.lan_ip = "invalid-lan-ip".into();
        seeded.tailscale_ip = "invalid-ts-ip".into();
        collector.set_meta(seeded).await;

        let refresh_deadline = Instant::now() + Duration::from_secs(5);
        let refreshed = loop {
            let meta = collector.snapshot().await.meta;
            if (meta.lan_ip != "invalid-lan-ip" && meta.tailscale_ip != "invalid-ts-ip")
                || Instant::now() >= refresh_deadline
            {
                break meta;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        };
        assert_ne!(
            refreshed.lan_ip, "invalid-lan-ip",
            "LAN IP should be refreshed periodically"
        );
        assert_ne!(
            refreshed.tailscale_ip, "invalid-ts-ip",
            "Tailscale IP should be refreshed periodically"
        );
        assert_eq!(
            refreshed.chip, "Custom-Chip-Sentinel",
            "periodic IP refresh should not overwrite static hardware fields"
        );

        collector.stop();
        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("meta_refresh_loop should stop promptly")
            .unwrap();
    }
}
