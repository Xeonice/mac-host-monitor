use chrono::Utc;
use std::collections::HashMap;
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::{broadcast, Mutex, RwLock};

use crate::config::AppConfig;
use crate::host::mac::{build_mac_sample_input, MacSource};
use crate::host::macmon::{
    find_macmon_bin, parse_macmon_line, sample_macmon_once_from_bin, MacmonSample,
};
use crate::host::system::{
    collect_local_machine_meta, collect_system_readings, parse_netstat_ibn,
    sample_cpu_breakdown_fallback, CpuBreakdownFallback, MemoryBreakdown, NativeDiskStats,
    NativeNetInterface,
};
use crate::host::workloads::{
    refresh_top_processes, sample_docker_containers, HostProcess, NativeContainerRow,
};
use crate::models::MachineMeta;
use crate::store::MonitorStore;
use crate::util::{default_search_path, round_to, run_cmd_stdout, GIB, MIB};

#[derive(Debug, Clone, Default)]
pub struct CollectorSnapshot {
    pub latest: Option<MacmonSample>,
    pub top_processes: Vec<HostProcess>,
    pub mem_breakdown: MemoryBreakdown,
    pub disk_stats: NativeDiskStats,
    pub net_interfaces: Vec<NativeNetInterface>,
    pub containers: Vec<NativeContainerRow>,
    pub cpu_breakdown_fallback: Option<CpuBreakdownFallback>,
    pub load_avg: [f64; 3],
    pub uptime_sec: Option<f64>,
    pub meta: MachineMeta,
}
pub struct LocalCollector {
    state: RwLock<CollectorSnapshot>,
    prev_net: Mutex<HashMap<String, (u64, u64, Instant)>>,
    last_persist: Mutex<Option<Instant>>,
    macmon_pid: Mutex<Option<u32>>,
    stopped: AtomicBool,
    tx: broadcast::Sender<MacmonSample>,
}

impl LocalCollector {
    pub fn new() -> Arc<Self> {
        let (tx, _) = broadcast::channel(32);
        Arc::new(Self {
            state: RwLock::new(CollectorSnapshot {
                meta: MachineMeta::local_placeholder(),
                ..Default::default()
            }),
            prev_net: Mutex::new(HashMap::new()),
            last_persist: Mutex::new(None),
            macmon_pid: Mutex::new(None),
            stopped: AtomicBool::new(false),
            tx,
        })
    }

    pub fn subscribe(&self) -> broadcast::Receiver<MacmonSample> {
        self.tx.subscribe()
    }

    pub async fn snapshot(&self) -> CollectorSnapshot {
        self.state.read().await.clone()
    }

    pub async fn is_macmon_live(&self) -> bool {
        self.state.read().await.latest.is_some()
    }

    pub fn start(self: &Arc<Self>, cfg: AppConfig, store: MonitorStore) {
        self.stopped.store(false, Ordering::SeqCst);

        let meta_self = Arc::clone(self);
        tokio::spawn(async move {
            meta_self.refresh_meta().await;
        });

        let aux_self = Arc::clone(self);
        let aux_cfg = cfg.clone();
        let aux_store = store.clone();
        tokio::spawn(async move {
            aux_self.refresh_aux(&aux_cfg, &aux_store).await;
            let mut ticker = tokio::time::interval(Duration::from_secs(10));
            ticker.tick().await;
            while !aux_self.stopped.load(Ordering::SeqCst) {
                ticker.tick().await;
                if aux_self.stopped.load(Ordering::SeqCst) {
                    break;
                }
                aux_self.refresh_aux(&aux_cfg, &aux_store).await;
            }
        });

        let mm_self = Arc::clone(self);
        tokio::spawn(async move {
            mm_self.macmon_loop(cfg, store).await;
        });
    }

    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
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

    async fn macmon_loop(&self, cfg: AppConfig, store: MonitorStore) {
        while !self.stopped.load(Ordering::SeqCst) {
            let Some(bin) = find_macmon_bin() else {
                // Intel Macs or hosts without macmon gracefully use sysctl/vm_stat/top fallback.
                return;
            };

            let mut cmd = Command::new(&bin);
            cmd.args(["pipe", "-i", "2000"])
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .env("PATH", default_search_path())
                .kill_on_drop(true);

            let Ok(mut child) = cmd.spawn() else {
                tokio::time::sleep(Duration::from_secs(3)).await;
                continue;
            };
            {
                let mut pid_guard = self.macmon_pid.lock().await;
                *pid_guard = child.id();
            }

            if let Some(stdout) = child.stdout.take() {
                let mut lines = BufReader::new(stdout).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if self.stopped.load(Ordering::SeqCst) {
                        let _ = child.kill().await;
                        break;
                    }
                    if let Some(sample) = parse_macmon_line(&line) {
                        {
                            let mut st = self.state.write().await;
                            st.latest = Some(sample.clone());
                        }
                        let src = MacSource {
                            macmon: Some(&sample),
                            ..Default::default()
                        };
                        self.maybe_persist(&cfg, &store, &src, Duration::from_secs(10))
                            .await;
                        let _ = self.tx.send(sample);
                    }
                }
            }

            {
                let mut pid_guard = self.macmon_pid.lock().await;
                *pid_guard = None;
            }
            let _ = child.wait().await;
            if !self.stopped.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_secs(3)).await;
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

    pub async fn refresh_meta(&self) {
        let meta = collect_local_machine_meta().await;
        self.set_meta(meta).await;
    }

    pub async fn set_meta(&self, meta: MachineMeta) {
        let mut st = self.state.write().await;
        st.meta = meta;
    }

    async fn refresh_aux(&self, cfg: &AppConfig, store: &MonitorStore) {
        let has_macmon = self.is_macmon_live().await;
        let (procs, sys, net_raw, ctrs) = tokio::join!(
            refresh_top_processes(),
            collect_system_readings(!has_macmon),
            run_cmd_stdout("netstat", &["-ibn"], 3000, &[]),
            sample_docker_containers(),
        );

        let net_interfaces = match net_raw {
            Some(stdout) => self.compute_net_interfaces(&stdout).await,
            None => Vec::new(),
        };

        {
            let mut st = self.state.write().await;
            if let Some(p) = procs {
                st.top_processes = p;
            }
            if let Some(v) = sys.mem_breakdown {
                st.mem_breakdown = v;
            }
            if let Some(d) = sys.disk_stats {
                st.disk_stats = d;
            }
            if !net_interfaces.is_empty() {
                st.net_interfaces = net_interfaces;
            }
            st.containers = ctrs;
            st.cpu_breakdown_fallback = if has_macmon {
                None
            } else {
                sys.cpu_breakdown_fallback
            };
            if let Some(la) = sys.load_avg {
                st.load_avg = la;
            }
            if sys.uptime_sec.is_some() {
                st.uptime_sec = sys.uptime_sec;
            }
        }

        let snap = self.state.read().await.clone();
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
/// readings, without processes or containers) without writing to SQLite.
/// Captures a live one-shot `CollectorSnapshot` (macmon + machine meta + system readings, no DB writes).
pub async fn sample_local_snapshot_once() -> CollectorSnapshot {
    let macmon_bin = find_macmon_bin();
    sample_local_snapshot_once_with_macmon(macmon_bin.as_deref()).await
}

pub async fn sample_local_snapshot_once_with_macmon(
    macmon_bin: Option<&Path>,
) -> CollectorSnapshot {
    let (latest, meta, mut sys) = tokio::join!(
        async {
            match macmon_bin {
                Some(bin) => sample_macmon_once_from_bin(bin, 4000).await,
                None => None,
            }
        },
        collect_local_machine_meta(),
        collect_system_readings(macmon_bin.is_none()),
    );
    if latest.is_none() && sys.cpu_breakdown_fallback.is_none() {
        sys.cpu_breakdown_fallback = sample_cpu_breakdown_fallback().await;
    }
    CollectorSnapshot {
        latest,
        top_processes: Vec::new(),
        mem_breakdown: sys.mem_breakdown.unwrap_or_default(),
        disk_stats: sys.disk_stats.unwrap_or_default(),
        net_interfaces: Vec::new(),
        containers: Vec::new(),
        cpu_breakdown_fallback: sys.cpu_breakdown_fallback,
        load_avg: sys.load_avg.unwrap_or([0.0, 0.0, 0.0]),
        uptime_sec: sys.uptime_sec,
        meta,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[tokio::test]
    async fn one_shot_macmon_reads_first_sample_kills_child_and_falls_back_when_missing() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("fake_macmon.pid");
        let script = dir.path().join("fake-macmon.sh");
        // Emits a valid JSON line immediately and then loops forever without exiting on its own
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\necho $$ > \"{}\"\nwhile true; do\n  echo '{{\"uptime\":4200,\"cpu_active_ratio\":0.25,\"gpu_power\":3.5,\"sys_power\":18.2,\"temp\":{{\"cpu_temp_avg\":54.0,\"gpu_temp_avg\":49.0}},\"memory\":{{\"ram_total\":25769803776,\"ram_usage\":12884901888,\"swap_total\":2147483648,\"swap_usage\":536870912,\"pressure_percent\":35}}}}'\n  sleep 10\ndone\n",
                pid_file.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let started = Instant::now();
        let sample = sample_macmon_once_from_bin(&script, 4000).await.unwrap();
        assert!(started.elapsed() < Duration::from_secs(3));
        assert_eq!(sample.cpu_active_ratio, Some(0.25));
        assert_eq!(sample.gpu_power, 3.5);
        assert_eq!(sample.uptime, 4200.0);

        // Child must have been terminated (not left hanging in sleep)
        let pid: i32 = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        let alive = unsafe { libc::kill(pid, 0) } == 0;
        assert!(
            !alive,
            "fake macmon child process {pid} should be terminated"
        );

        // Nonexistent script falls back to system commands without panicking
        let missing = dir.path().join("does-not-exist-macmon");
        let snap = sample_local_snapshot_once_with_macmon(Some(&missing)).await;
        assert!(snap.latest.is_none());
        assert!(snap.meta.core_count >= 1);
    }
}
