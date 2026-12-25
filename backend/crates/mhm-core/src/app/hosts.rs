use chrono::Utc;
use serde_json::Value;

use crate::app::context::AppContext;
use crate::app::nodes::{list_managed_hosts, paired_node_overview, try_fetch_hub_overview};
use crate::host::beszel::{build_beszel_overview, list_beszel_hosts, BeszelHost};
use crate::host::collector::sample_local_snapshot_once;
use crate::host::mac::{build_local_mac_overview, has_mem_breakdown_data, query_mac_history};
use crate::host::metrics::overview_to_metrics_json;
use crate::host::overview::{HostOverview, OverviewRange};
use crate::models::PairedNodeRow;
use crate::services::scheduler::filter_snapshots_by_host;

#[derive(Debug, Clone)]
pub enum HostTarget {
    Local,
    Paired(Box<PairedNodeRow>),
    Beszel(BeszelHost),
}

/// Resolves a host query string into a concrete `HostTarget`, returning `None`
/// for unrecognized host names (including `"all"`).
///
/// Rules:
/// - Empty, `"local"`, `"localhost"`, `"127.0.0.1"`, or local host name (case-insensitive) -> `Some(Local)`
/// - Matching paired sub-node by `id` or `name` (case-insensitive) -> `Some(Paired)`
/// - Matching non-local Beszel host by `id` or `name` (case-insensitive) -> `Some(Beszel)`
/// - Anything else -> `None`
pub fn try_resolve_host(ctx: &AppContext, query: Option<&str>) -> Option<HostTarget> {
    let Some(raw) = query.map(str::trim).filter(|s| !s.is_empty()) else {
        return Some(HostTarget::Local);
    };
    let lower = raw.to_lowercase();
    if lower == "local"
        || lower == "localhost"
        || lower == "127.0.0.1"
        || raw.eq_ignore_ascii_case(&ctx.config.local_host_name())
    {
        return Some(HostTarget::Local);
    }

    if let Ok(Some(node)) = ctx.store.find_paired_node(raw) {
        return Some(HostTarget::Paired(Box::new(node)));
    }

    if let Some(b) = list_beszel_hosts(&ctx.config)
        .into_iter()
        .find(|h| h.id.eq_ignore_ascii_case(raw) || h.name.eq_ignore_ascii_case(raw))
    {
        return Some(HostTarget::Beszel(b));
    }

    None
}

/// Resolves a host query string into a concrete `HostTarget`, falling back to
/// `HostTarget::Local` when the query is `"all"` or unrecognized.
pub(crate) fn resolve_host(ctx: &AppContext, query: Option<&str>) -> HostTarget {
    try_resolve_host(ctx, query).unwrap_or(HostTarget::Local)
}

pub async fn host_overview(
    ctx: &AppContext,
    query: Option<&str>,
    range: OverviewRange,
) -> HostOverview {
    if let Some(ov) = try_fetch_hub_overview(ctx, query, range).await {
        return ov;
    }

    match resolve_host(ctx, query) {
        HostTarget::Local => {
            let local_name = ctx.config.local_host_name();
            let hist_rows = query_mac_history(&ctx.store, &local_name, range);
            let latest_db = ctx
                .store
                .get_latest_macmon_sample(&local_name)
                .ok()
                .flatten();

            let (snap, services, ts) = if let Some(local) = &ctx.local {
                let snap = local.collector.snapshot().await;
                let services =
                    filter_snapshots_by_host(local.probes.snapshots().await, Some(&local_name));
                (snap, services, Utc::now().timestamp_millis())
            } else {
                let snap = sample_local_snapshot_once().await;
                let ts = if snap.latest.is_some()
                    || snap.cpu_breakdown_fallback.is_some()
                    || has_mem_breakdown_data(&snap.mem_breakdown)
                {
                    Utc::now().timestamp_millis()
                } else {
                    latest_db
                        .as_ref()
                        .map(|r| r.ts)
                        .unwrap_or_else(|| Utc::now().timestamp_millis())
                };
                (snap, Vec::new(), ts)
            };

            build_local_mac_overview(
                &local_name,
                &snap,
                range,
                hist_rows,
                latest_db.as_ref(),
                services,
                ts,
            )
        }
        HostTarget::Paired(node) => paired_node_overview(ctx, &node, range).await,
        HostTarget::Beszel(beszel_host) => {
            let services = match &ctx.local {
                Some(local) => filter_snapshots_by_host(
                    local.probes.snapshots().await,
                    Some(&beszel_host.name),
                ),
                None => Vec::new(),
            };
            build_beszel_overview(&ctx.config, &beszel_host, range, services)
        }
    }
}

pub async fn get_host_metrics(
    ctx: &AppContext,
    host: Option<&str>,
    range: &str,
    include_series: bool,
) -> Value {
    let norm_range = OverviewRange::parse(Some(range));
    let (all_hosts, ov) = tokio::join!(
        list_managed_hosts(ctx),
        host_overview(ctx, host, norm_range),
    );
    overview_to_metrics_json(&ov, &all_hosts, include_series)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{set_env_file_value, test_config};
    use crate::models::{AgentBuildInfo, CompletePairingDbInput, MachineMeta};
    use crate::store::MonitorStore;
    use rusqlite::Connection;

    #[test]
    fn resolve_host_follows_all_routing_rules() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = test_config(dir.path());
        set_env_file_value(
            &cfg.config_dir.join("monitor.env"),
            "LOCAL_HOST_NAME",
            "Hub-Mac",
        )
        .unwrap();
        let store = MonitorStore::open(&cfg.data_dir).unwrap();

        // Pair a sub-node
        let now = Utc::now().timestamp_millis();
        store
            .insert_pairing_token(
                "tok-r",
                "hash-r",
                "MHM-1111",
                "http://127.0.0.1:8096",
                now,
                now + 60_000,
            )
            .unwrap();
        store
            .complete_pairing_tx(&CompletePairingDbInput {
                token_row_id: "tok-r".into(),
                default_node_id: "node-abc".into(),
                node_name: "Sub-Studio".into(),
                node_token_hash: "nhash".into(),
                machine: MachineMeta {
                    hostname: "Sub-Studio".into(),
                    chip: "Apple M4".into(),
                    os_version: "macOS 15".into(),
                    arch: "aarch64".into(),
                    core_count: 10,
                    memory_gb: 24.0,
                    lan_ip: "192.168.1.20".into(),
                    tailscale_ip: String::new(),
                },
                agent: AgentBuildInfo {
                    agent_version: "v2.0.3".into(),
                    ..Default::default()
                },
                now_ms: now,
            })
            .unwrap();

        // Seed Beszel DB with one local (127.0.0.1) and one remote NAS host
        std::fs::create_dir_all(cfg.beszel_db_path.parent().unwrap()).unwrap();
        let conn = Connection::open(&cfg.beszel_db_path).unwrap();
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
                ('bz-local', 'OldLocal', '127.0.0.1', '45876', 'up', '{}', '2025-01-01 00:00:01Z'),
                ('bz-nas', 'NAS-Box', '192.168.1.99', '45876', 'up', '{}', '2025-01-01 00:00:02Z');",
        )
        .unwrap();

        let ctx = AppContext::standalone(cfg, store);

        // Empty, local, all, local name (case-insensitive) -> Local
        assert!(matches!(resolve_host(&ctx, None), HostTarget::Local));
        assert!(matches!(resolve_host(&ctx, Some("")), HostTarget::Local));
        assert!(matches!(
            resolve_host(&ctx, Some("local")),
            HostTarget::Local
        ));
        assert!(matches!(resolve_host(&ctx, Some("ALL")), HostTarget::Local));
        assert!(matches!(
            resolve_host(&ctx, Some("hub-mac")),
            HostTarget::Local
        ));

        // Paired node by id or name (case-insensitive)
        assert!(matches!(
            resolve_host(&ctx, Some("node-abc")),
            HostTarget::Paired(n) if n.id == "node-abc"
        ));
        assert!(matches!(
            resolve_host(&ctx, Some("sub-studio")),
            HostTarget::Paired(n) if n.name == "Sub-Studio"
        ));

        // Remote Beszel host by id or name (case-insensitive)
        assert!(matches!(
            resolve_host(&ctx, Some("bz-nas")),
            HostTarget::Beszel(b) if b.id == "bz-nas"
        ));
        assert!(matches!(
            resolve_host(&ctx, Some("nas-box")),
            HostTarget::Beszel(b) if b.name == "NAS-Box"
        ));

        // Local Beszel record is excluded from public Beszel list -> falls back to Local
        assert!(matches!(
            resolve_host(&ctx, Some("bz-local")),
            HostTarget::Local
        ));
        assert!(matches!(
            resolve_host(&ctx, Some("unknown-host")),
            HostTarget::Local
        ));

        // try_resolve_host recognizes localhost/127.0.0.1 as Local and returns None for all/unknown
        assert!(matches!(
            try_resolve_host(&ctx, Some("localhost")),
            Some(HostTarget::Local)
        ));
        assert!(matches!(
            try_resolve_host(&ctx, Some("127.0.0.1")),
            Some(HostTarget::Local)
        ));
        assert!(try_resolve_host(&ctx, Some("all")).is_none());
        assert!(try_resolve_host(&ctx, Some("unknown-host")).is_none());
    }
}
