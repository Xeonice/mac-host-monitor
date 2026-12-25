use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::host::mac::{build_mac_overview, has_mem_breakdown_data, MacSource};
use crate::host::macmon::MacmonSample;
use crate::host::overview::{HostOverview, OverviewHost, OverviewHostMeta, OverviewRange};
use crate::host::system::{
    CpuBreakdownFallback, MemoryBreakdown, NativeDiskStats, NativeNetInterface, SwapUsage,
};
use crate::host::workloads::{HostProcess, NativeContainerRow};
use crate::models::{MachineMeta, MacmonSampleRecord, PairedNodeRow, ServiceStatusSnapshot};
use crate::services::definitions::ServiceConfigIssue;
use crate::version::BuildMeta;

/// Wire format for container rows in sub-node telemetry.
/// Keeps `cpu`, `memory`, `net` as concrete numbers so 2.0.3 Hubs parse telemetry without error;
/// on Hub read, `cpu == 0.0 && memory == 0.0` is restored to unknown (`None`), and sub-node `net`
/// is always unknown (`None`).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct WireContainerRow {
    pub id: String,
    pub name: String,
    pub image: String,
    pub status: String,
    pub health: i64,
    pub cpu: f64,
    pub memory: f64,
    pub net: f64,
    pub updated: String,
}

impl From<NativeContainerRow> for WireContainerRow {
    fn from(row: NativeContainerRow) -> Self {
        Self {
            id: row.id,
            name: row.name,
            image: row.image,
            status: row.status,
            health: row.health,
            cpu: row.cpu.unwrap_or(0.0),
            memory: row.memory.unwrap_or(0.0),
            net: row.net.unwrap_or(0.0),
            updated: row.updated,
        }
    }
}

impl From<WireContainerRow> for NativeContainerRow {
    fn from(w: WireContainerRow) -> Self {
        let unknown_usage = w.cpu == 0.0 && w.memory == 0.0;
        Self {
            id: w.id,
            name: w.name,
            image: w.image,
            status: w.status,
            health: w.health,
            cpu: (!unknown_usage).then_some(w.cpu),
            memory: (!unknown_usage).then_some(w.memory),
            net: None,
            updated: w.updated,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeTelemetryPayload {
    pub meta: Option<MachineMeta>,
    pub build_meta: Option<BuildMeta>,
    pub uptime_sec: Option<f64>,
    pub load_avg: Option<Vec<f64>>,
    pub cpu_breakdown_fallback: Option<CpuBreakdownFallback>,
    #[serde(default)]
    pub swap: Option<SwapUsage>,
    #[serde(default)]
    pub mem_pressure_pct: Option<f64>,
    pub macmon: Option<MacmonSample>,
    pub mem_breakdown: Option<MemoryBreakdown>,
    pub disk_stats: Option<NativeDiskStats>,
    pub net_interfaces: Option<Vec<NativeNetInterface>>,
    pub top_processes: Option<Vec<HostProcess>>,
    pub containers: Option<Vec<WireContainerRow>>,
    pub services: Option<Vec<ServiceStatusSnapshot>>,
    pub services_checked_at: Option<i64>,
    #[serde(default)]
    pub services_interval_seconds: Option<u64>,
    #[serde(default)]
    pub services_config_issues: Option<Vec<ServiceConfigIssue>>,
}

impl<'a> MacSource<'a> {
    pub(crate) fn from_node_telemetry(
        tel: Option<&'a NodeTelemetryPayload>,
        node_memory_gb: f64,
    ) -> Self {
        let macmon = tel.and_then(|t| t.macmon.as_ref());
        let load_avg = tel.and_then(|t| t.load_avg.as_deref()).and_then(|v| {
            if v.len() >= 3 {
                Some([v[0], v[1], v[2]])
            } else {
                None
            }
        });
        Self {
            macmon,
            cpu_fallback: tel.and_then(|t| t.cpu_breakdown_fallback.as_ref()),
            mem_breakdown: tel
                .and_then(|t| t.mem_breakdown.as_ref())
                .filter(|b| has_mem_breakdown_data(b)),
            swap: tel.and_then(|t| t.swap.as_ref()),
            mem_pressure_pct: tel.and_then(|t| t.mem_pressure_pct),
            disk: tel
                .and_then(|t| t.disk_stats.as_ref())
                .filter(|d| d.total_gb > 0.0),
            net_interfaces: tel.and_then(|t| t.net_interfaces.as_deref()).unwrap_or(&[]),
            load_avg,
            uptime_sec: tel
                .and_then(|t| t.uptime_sec)
                .or_else(|| macmon.map(|m| m.uptime)),
            memory_total_gb: node_memory_gb,
        }
    }
}

/// Single source of truth for gating paired sub-node live telemetry on online status.
pub(crate) fn live_node_source<'a>(
    online: bool,
    tel: Option<&'a NodeTelemetryPayload>,
    node_memory_gb: f64,
) -> MacSource<'a> {
    if online {
        MacSource::from_node_telemetry(tel, node_memory_gb)
    } else {
        MacSource::default()
    }
}

pub(crate) fn build_paired_mac_overview(
    node: &PairedNodeRow,
    online: bool,
    tel: Option<&NodeTelemetryPayload>,
    range: OverviewRange,
    hist_rows: Vec<MacmonSampleRecord>,
    services: Vec<ServiceStatusSnapshot>,
    ts: i64,
) -> HostOverview {
    let src = live_node_source(online, tel, node.machine.memory_gb);
    let display_meta = node.display_machine();
    let host = OverviewHost {
        id: node.id.clone(),
        name: node.name.clone(),
        status: if online { "up" } else { "off" }.to_string(),
        is_local: false,
        meta: OverviewHostMeta::from(&display_meta),
        uptime_sec: None,
    };
    build_mac_overview(
        host,
        &src,
        range,
        hist_rows,
        None,
        online,
        services,
        ts,
        Utc::now().timestamp_millis(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::collector::CollectorSnapshot;
    use crate::host::mac::build_local_mac_overview;
    use crate::host::macmon::sample_macmon;
    use crate::models::AgentBuildInfo;

    #[test]
    fn local_and_paired_produce_identical_metrics_for_same_source() {
        let mac = sample_macmon();
        let mem_bd = MemoryBreakdown {
            app_gb: 8.0,
            wired_gb: 4.0,
            compressed_gb: 2.0,
            cached_gb: 5.0,
            free_gb: 5.0,
        };
        let disk = NativeDiskStats {
            total_gb: 926.35,
            used_gb: 412.14,
            pct: 44.49,
        };
        let ifaces = vec![NativeNetInterface {
            name: "en0".into(),
            tx_rate_mb: 1.1,
            rx_rate_mb: 2.2,
            tx_total_gb: 10.0,
            rx_total_gb: 20.0,
        }];
        let load = [1.25, 0.95, 0.72];
        let cpu_fb = CpuBreakdownFallback {
            pct: 28.0,
            user: 21.0,
            system: 7.0,
            idle: 72.0,
        };
        let swap = SwapUsage {
            total_gb: 6.0,
            used_gb: 4.9,
        };

        let snap = CollectorSnapshot {
            latest: Some(mac.clone()),
            top_processes: vec![],
            mem_breakdown: mem_bd.clone(),
            disk_stats: disk.clone(),
            net_interfaces: ifaces.clone(),
            containers: vec![],
            cpu_breakdown_fallback: Some(cpu_fb.clone()),
            swap: Some(swap.clone()),
            mem_pressure_pct: Some(55.0),
            load_avg: Some(load),
            uptime_sec: Some(mac.uptime),
            meta: MachineMeta {
                hostname: "mac-a".into(),
                chip: "Apple M4".into(),
                os_version: "macOS 15".into(),
                arch: "aarch64".into(),
                core_count: 10,
                memory_gb: 24.0,
                lan_ip: "192.168.1.10".into(),
                tailscale_ip: String::new(),
            },
        };

        let tel = NodeTelemetryPayload {
            macmon: Some(mac.clone()),
            cpu_breakdown_fallback: Some(cpu_fb),
            swap: Some(swap),
            mem_pressure_pct: Some(55.0),
            mem_breakdown: Some(mem_bd),
            disk_stats: Some(disk),
            net_interfaces: Some(ifaces),
            load_avg: Some(load.to_vec()),
            uptime_sec: Some(mac.uptime),
            ..Default::default()
        };

        let node = PairedNodeRow {
            id: "node-1".into(),
            name: "mac-b".into(),
            token_hash: String::new(),
            machine: MachineMeta {
                hostname: "mac-b".into(),
                chip: "Apple M4".into(),
                os_version: "macOS 15".into(),
                arch: "aarch64".into(),
                core_count: 10,
                memory_gb: 24.0,
                lan_ip: "192.168.1.11".into(),
                tailscale_ip: String::new(),
            },
            agent: AgentBuildInfo {
                agent_version: "v2.0.3".into(),
                ..Default::default()
            },
            status: "online".into(),
            last_seen_at: 1_700_000_000_000,
            created_at: 1_700_000_000_000,
            meta_json: "{}".into(),
        };

        let local_ov = build_local_mac_overview(
            "mac-a",
            &snap,
            OverviewRange::OneHour,
            vec![],
            None,
            vec![],
            1_700_000_000_000,
        );
        let paired_ov = build_paired_mac_overview(
            &node,
            true,
            Some(&tel),
            OverviewRange::OneHour,
            vec![],
            vec![],
            1_700_000_000_000,
        );

        assert_eq!(local_ov.cpu, paired_ov.cpu);
        assert_eq!(local_ov.memory, paired_ov.memory);
        assert_eq!(local_ov.gpu, paired_ov.gpu);
        assert_eq!(local_ov.power, paired_ov.power);
        assert_eq!(local_ov.thermal, paired_ov.thermal);
        assert_eq!(local_ov.disk, paired_ov.disk);
        assert_eq!(local_ov.network, paired_ov.network);
        assert_eq!(local_ov.host.id, "local");
        assert_eq!(local_ov.host.uptime_sec, paired_ov.host.uptime_sec);

        // Offline paired node: live metrics are None, history is preserved
        let hist = vec![MacmonSampleRecord {
            ts: Utc::now().timestamp_millis() - 5_000,
            host_id: "mac-b".into(),
            cpu_pct: 55.0,
            mem_pct: 60.0,
            mem_pressure: 40.0,
            gpu_pct: 12.0,
            cpu_temp: 58.0,
            gpu_temp: 52.0,
            fan_rpm: 1200,
            sys_power: 15.0,
            chip_power: 7.0,
            disk_read_mb: 1.0,
            disk_write_mb: 0.5,
            net_in_mb: 0.2,
            net_out_mb: 0.1,
        }];
        let offline_ov = build_paired_mac_overview(
            &node,
            false,
            Some(&tel),
            OverviewRange::OneHour,
            hist,
            vec![],
            1_700_000_000_000,
        );
        assert_eq!(offline_ov.host.status, "off");
        assert_eq!(offline_ov.cpu.pct, None);
        assert_eq!(offline_ov.memory.used_gb, None);
        assert_eq!(offline_ov.thermal.max_temp, None);
        assert_eq!(offline_ov.host.uptime_sec, None);
        assert_eq!(offline_ov.history.len(), 1);
    }

    #[test]
    fn partial_meta_json_deserializes_empty_and_preserves_existing_node_fields() {
        let old = MachineMeta {
            hostname: "sub-mac".into(),
            chip: "Apple M3 Max".into(),
            os_version: "macOS 15.1".into(),
            arch: "aarch64".into(),
            core_count: 14,
            memory_gb: 36.0,
            lan_ip: "192.168.1.33".into(),
            tailscale_ip: "100.64.0.33".into(),
        };

        // Incoming telemetry JSON omits chip, osVersion, arch, coreCount, memoryGb, lanIp, swap, memPressurePct
        let payload: NodeTelemetryPayload =
            serde_json::from_str(r#"{"meta":{"hostname":"sub-mac","tailscaleIp":"100.64.0.33"}}"#)
                .unwrap();
        let meta = payload.meta.as_ref().unwrap();
        assert_eq!(meta.chip, "");
        assert_eq!(meta.os_version, "");
        assert_eq!(meta.arch, "");
        assert_eq!(meta.core_count, 0);
        assert_eq!(meta.memory_gb, 0.0);
        assert_eq!(meta.lan_ip, "");
        assert!(payload.swap.is_none());
        assert!(payload.mem_pressure_pct.is_none());

        let merged = old.merge_telemetry(payload.meta.as_ref(), None);
        assert_eq!(merged, old);
    }

    #[tokio::test]
    async fn wire_telemetry_interoperates_with_203_strict_numeric_schema() {
        // Strict 2.0.3 Hub schema: cpu/memory/net and uptime24h are REQUIRED non-Option f64.
        #[derive(Deserialize)]
        struct V203Container {
            name: String,
            cpu: f64,
            memory: f64,
            net: f64,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct V203Service {
            id: String,
            #[serde(rename = "uptime24h")]
            uptime_24h: f64,
        }
        #[derive(Deserialize)]
        struct V203Payload {
            containers: Vec<V203Container>,
            services: Vec<V203Service>,
        }

        // 1. New sub-node -> 2.0.3 Hub: None container stats serialize as 0.0 and unknown uptime24h as 100.0
        let outbound = NodeTelemetryPayload {
            containers: Some(vec![
                WireContainerRow::from(NativeContainerRow {
                    id: "c1".into(),
                    name: "unknown-stats".into(),
                    image: "alpine".into(),
                    status: "Up".into(),
                    health: 1,
                    cpu: None,
                    memory: None,
                    net: None,
                    updated: "2026-01-01T00:00:00Z".into(),
                }),
                WireContainerRow::from(NativeContainerRow {
                    id: "c2".into(),
                    name: "known-stats".into(),
                    image: "redis".into(),
                    status: "Up".into(),
                    health: 1,
                    cpu: Some(0.0),
                    memory: Some(64.5),
                    net: None,
                    updated: "2026-01-01T00:00:00Z".into(),
                }),
            ]),
            services: Some(vec![ServiceStatusSnapshot {
                id: "svc-a".into(),
                badge: String::new(),
                host: "local".into(),
                group: "host".into(),
                name: "Svc A".into(),
                status: "up".into(),
                latency_ms: 5,
                summary: "ok".into(),
                layers: vec![],
                log_service: "all".into(),
                force_direct_telegram: false,
                source: "dropin".into(),
                editable: true,
                checked_at: 1_700_000_000_000,
                uptime_24h: Some(100.0),
                range: None,
                uptime_pct: None,
                strip: vec![],
                buckets: None,
            }]),
            ..Default::default()
        };

        let wire_json = serde_json::to_string(&outbound).unwrap();
        let parsed_by_203: V203Payload = serde_json::from_str(&wire_json)
            .expect("2.0.3 Hub must parse new sub-node telemetry JSON without error");
        assert_eq!(parsed_by_203.containers[0].name, "unknown-stats");
        assert_eq!(parsed_by_203.containers[0].cpu, 0.0);
        assert_eq!(parsed_by_203.containers[0].memory, 0.0);
        assert_eq!(parsed_by_203.containers[0].net, 0.0);
        assert_eq!(parsed_by_203.containers[1].memory, 64.5);
        assert_eq!(parsed_by_203.services[0].id, "svc-a");
        assert_eq!(parsed_by_203.services[0].uptime_24h, 100.0);

        // 2. 2.0.3 sub-node -> New Hub via real ingest_telemetry:
        //    get_node_containers restores 0/0 to None/None, keeps cpu=0/mem>0, sets net=None;
        //    get_node_services_for_range computes uptime_24h from Hub history instead of sub-node's 100.0.
        let dir = tempfile::tempdir().unwrap();
        let cfg = crate::config::test_config(dir.path());
        let store = crate::store::MonitorStore::open(&cfg.data_dir).unwrap();
        let alerts = crate::alerts::engine::AlertEngine::new(
            reqwest::Client::new(),
            cfg.clone(),
            store.clone(),
        );
        let fleet = crate::fleet::registry::NodeRegistry::new();
        let tok = fleet.create_pairing_token(&store, "", Some(15)).unwrap();
        let paired = fleet
            .complete_pairing(
                &cfg,
                &store,
                crate::fleet::CompletePairingInput {
                    token: tok.code,
                    name: Some("sub-203".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let node = store.find_paired_node(&paired.node_id).unwrap().unwrap();
        let now = Utc::now().timestamp_millis();

        // Seed 1 prior down check in Hub DB so 1 down + 1 ingested up => 50.0% in 24h (not 100.0!)
        store
            .record_service_check(&crate::models::ServiceCheckHourlyInput {
                ts: now - 60_000,
                host_id: "sub-203".into(),
                service_id: "svc-a".into(),
                status: "down".into(),
                latency_ms: 0,
                summary: "down".into(),
                layers_json: "[]".into(),
            })
            .unwrap();

        let v203_raw = format!(
            r#"{{
                "containers": [
                    {{"id":"c1","name":"zeroed","image":"alpine","status":"Up","health":1,"cpu":0.0,"memory":0.0,"net":0.0,"updated":""}},
                    {{"id":"c2","name":"idle-cpu","image":"redis","status":"Up","health":1,"cpu":0.0,"memory":48.2,"net":9.9,"updated":""}}
                ],
                "services": [
                    {{"id":"svc-a","badge":"","host":"local","group":"host","name":"Svc A","status":"up","latencyMs":5,"summary":"ok","layers":[],"logService":"all","forceDirectTelegram":false,"source":"dropin","editable":true,"checkedAt":{now},"uptime24h":100.0,"strip":[]}}
                ],
                "servicesCheckedAt": {now}
            }}"#
        );
        let incoming: NodeTelemetryPayload = serde_json::from_str(&v203_raw).unwrap();
        fleet
            .ingest_telemetry(&store, &alerts, &node, incoming)
            .await;

        let ctrs = fleet.get_node_containers(&node.id).await;
        assert_eq!(ctrs.len(), 2);
        assert_eq!(ctrs[0].cpu, None);
        assert_eq!(ctrs[0].memory, None);
        assert_eq!(ctrs[0].net, None);
        assert_eq!(ctrs[1].cpu, Some(0.0));
        assert_eq!(ctrs[1].memory, Some(48.2));
        assert_eq!(ctrs[1].net, None);

        let svcs = fleet
            .get_node_services_for_range(&store, &node, "24h")
            .await;
        assert_eq!(svcs.len(), 1);
        assert_eq!(svcs[0].uptime_24h, Some(50.0));
    }
}
