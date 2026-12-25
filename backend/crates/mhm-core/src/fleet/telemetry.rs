use serde::{Deserialize, Serialize};

use crate::host::mac::{build_mac_overview, has_mem_breakdown_data, MacSource};
use crate::host::macmon::MacmonSample;
use crate::host::overview::{HostOverview, OverviewHost, OverviewHostMeta, OverviewRange};
use crate::host::system::{
    CpuBreakdownFallback, MemoryBreakdown, NativeDiskStats, NativeNetInterface,
};
use crate::host::workloads::{HostProcess, NativeContainerRow};
use crate::models::{MachineMeta, MacmonSampleRecord, PairedNodeRow, ServiceStatusSnapshot};
use crate::version::BuildMeta;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeTelemetryPayload {
    pub meta: Option<MachineMeta>,
    pub build_meta: Option<BuildMeta>,
    pub uptime_sec: Option<f64>,
    pub load_avg: Option<Vec<f64>>,
    pub cpu_breakdown_fallback: Option<CpuBreakdownFallback>,
    pub macmon: Option<MacmonSample>,
    pub mem_breakdown: Option<MemoryBreakdown>,
    pub disk_stats: Option<NativeDiskStats>,
    pub net_interfaces: Option<Vec<NativeNetInterface>>,
    pub top_processes: Option<Vec<HostProcess>>,
    pub containers: Option<Vec<NativeContainerRow>>,
    pub services: Option<Vec<ServiceStatusSnapshot>>,
    pub services_checked_at: Option<i64>,
}

impl<'a> MacSource<'a> {
    pub(crate) fn from_node_telemetry(
        tel: Option<&'a NodeTelemetryPayload>,
        node_memory_gb: f64,
    ) -> Self {
        let macmon = tel.and_then(|t| t.macmon.as_ref());
        let load_avg = tel
            .and_then(|t| t.load_avg.as_deref())
            .map(|v| {
                [
                    v.first().copied().unwrap_or(0.0),
                    v.get(1).copied().unwrap_or(0.0),
                    v.get(2).copied().unwrap_or(0.0),
                ]
            })
            .unwrap_or([0.0, 0.0, 0.0]);
        Self {
            macmon,
            cpu_fallback: tel.and_then(|t| t.cpu_breakdown_fallback.as_ref()),
            mem_breakdown: tel
                .and_then(|t| t.mem_breakdown.as_ref())
                .filter(|b| has_mem_breakdown_data(b)),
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

pub(crate) fn build_paired_mac_overview(
    node: &PairedNodeRow,
    online: bool,
    tel: Option<&NodeTelemetryPayload>,
    range: OverviewRange,
    hist_rows: Vec<MacmonSampleRecord>,
    services: Vec<ServiceStatusSnapshot>,
    ts: i64,
) -> HostOverview {
    let src = MacSource::from_node_telemetry(tel, node.machine.memory_gb);
    let display_meta = node.display_machine();
    let host = OverviewHost {
        id: node.id.clone(),
        name: node.name.clone(),
        status: if online { "up" } else { "off" }.to_string(),
        is_local: false,
        meta: OverviewHostMeta::from(&display_meta),
        uptime_sec: 0,
    };
    build_mac_overview(host, &src, range, hist_rows, None, services, ts)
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

        let snap = CollectorSnapshot {
            latest: Some(mac.clone()),
            top_processes: vec![],
            mem_breakdown: mem_bd.clone(),
            disk_stats: disk.clone(),
            net_interfaces: ifaces.clone(),
            containers: vec![],
            cpu_breakdown_fallback: None,
            load_avg: load,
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

        // Incoming telemetry JSON omits chip, osVersion, arch, coreCount, memoryGb, lanIp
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

        let merged = old.merge_telemetry(payload.meta.as_ref(), None);
        assert_eq!(merged, old);
    }
}
