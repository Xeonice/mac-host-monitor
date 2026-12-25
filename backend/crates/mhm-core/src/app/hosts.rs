use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;

use crate::app::context::AppContext;
use crate::app::error::{AppError, AppResult};
use crate::app::nodes::{list_managed_hosts, paired_node_overview, try_fetch_hub_overview};
use crate::host::beszel::{
    build_beszel_overview, list_beszel_hosts, try_list_beszel_hosts, BeszelHost,
};
use crate::host::collector::sample_local_snapshot_once;
use crate::host::mac::{build_local_mac_overview, has_mem_breakdown_data, query_mac_history};
use crate::host::metrics::overview_to_metrics_json;
use crate::host::overview::{HostOverview, OverviewRange};
use crate::models::PairedNodeRow;
use crate::services::scheduler::filter_snapshots_by_host;
use crate::util::local_rfc3339_from_millis;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct OfflineHostInfo {
    pub name: String,
    pub last_seen_at: Option<String>,
}

/// Single shared notice sentence describing an offline paired node, used by CLI (`status`/`top`)
/// and `triage_incident`.
pub fn format_offline_node_notice(name: &str, last_seen_at: Option<&str>, detail: &str) -> String {
    let seen = last_seen_at
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("unknown");
    format!("Host {name} is offline (last seen {seen}); {detail}.")
}

/// Resolves offline status for the given paired node IDs via `list_managed_hosts`.
/// Returns an empty list without querying `list_managed_hosts` when no paired nodes are involved.
pub(crate) async fn offline_paired_hosts_for_ids(
    ctx: &AppContext,
    paired_node_ids: &[String],
) -> Vec<OfflineHostInfo> {
    if paired_node_ids.is_empty() {
        return Vec::new();
    }
    let wanted: HashSet<&str> = paired_node_ids.iter().map(String::as_str).collect();
    list_managed_hosts(ctx)
        .await
        .into_iter()
        .filter(|h| {
            h.source.as_deref() == Some("paired")
                && wanted.contains(h.id.as_str())
                && h.status != "up"
        })
        .map(|h| OfflineHostInfo {
            name: h.name,
            last_seen_at: h.last_seen_at.and_then(local_rfc3339_from_millis),
        })
        .collect()
}

#[derive(Debug, Clone)]
pub enum HostTarget {
    Local,
    Paired(Box<PairedNodeRow>),
    Beszel(BeszelHost),
}

pub fn available_host_names(ctx: &AppContext) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut push = |name: String| {
        let lower = name.to_lowercase();
        if !name.is_empty() && seen.insert(lower) {
            out.push(name);
        }
    };
    push(ctx.config.local_host_name());
    if let Ok(nodes) = ctx.store.list_paired_nodes() {
        for n in nodes {
            push(n.name);
        }
    }
    for b in list_beszel_hosts(&ctx.config) {
        push(b.name);
    }
    out
}

/// Single host resolver used by all host-scoped operations across Web, CLI, and MCP.
///
/// Rules:
/// - Empty, `"local"`, `"localhost"`, `"127.0.0.1"`, or local host name (case-insensitive) -> `Ok(Local)`
/// - `"all"` (case-insensitive) -> `Err(InvalidInput)` (callers supporting `all` handle it explicitly)
/// - Matching paired sub-node by `id` or `name` (case-insensitive) -> `Ok(Paired)`
/// - Matching non-local Beszel host by `id` or `name` (case-insensitive) -> `Ok(Beszel)`
/// - Anything else -> `Err(UnknownHost { host, available })` (never falls back to Local)
pub fn resolve_host(ctx: &AppContext, query: Option<&str>) -> AppResult<HostTarget> {
    let Some(raw) = query.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(HostTarget::Local);
    };
    let lower = raw.to_lowercase();
    if lower == "all" {
        return Err(AppError::invalid_input("此操作需要指定一台主机"));
    }
    if lower == "local"
        || lower == "localhost"
        || lower == "127.0.0.1"
        || raw.eq_ignore_ascii_case(&ctx.config.local_host_name())
    {
        return Ok(HostTarget::Local);
    }

    if let Some(node) = ctx
        .store
        .find_paired_node(raw)
        .map_err(AppError::Internal)?
    {
        return Ok(HostTarget::Paired(Box::new(node)));
    }

    if let Some(b) = try_list_beszel_hosts(&ctx.config)
        .map_err(AppError::Internal)?
        .into_iter()
        .find(|h| h.id.eq_ignore_ascii_case(raw) || h.name.eq_ignore_ascii_case(raw))
    {
        return Ok(HostTarget::Beszel(b));
    }

    Err(AppError::unknown_host(raw, available_host_names(ctx)))
}

pub async fn host_overview(
    ctx: &AppContext,
    query: Option<&str>,
    range: OverviewRange,
) -> AppResult<HostOverview> {
    if let Some(ov) = try_fetch_hub_overview(ctx, query, range).await? {
        return Ok(ov);
    }

    match resolve_host(ctx, query)? {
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

            Ok(build_local_mac_overview(
                &local_name,
                &snap,
                range,
                hist_rows,
                latest_db.as_ref(),
                services,
                ts,
            ))
        }
        HostTarget::Paired(node) => Ok(paired_node_overview(ctx, &node, range).await),
        HostTarget::Beszel(beszel_host) => {
            let services = match &ctx.local {
                Some(local) => filter_snapshots_by_host(
                    local.probes.snapshots().await,
                    Some(&beszel_host.name),
                ),
                None => Vec::new(),
            };
            Ok(build_beszel_overview(
                &ctx.config,
                &beszel_host,
                range,
                services,
            ))
        }
    }
}

pub async fn get_host_metrics(
    ctx: &AppContext,
    host: Option<&str>,
    range: &str,
    include_series: bool,
) -> AppResult<Value> {
    let norm_range = OverviewRange::parse(Some(range));
    let (all_hosts, ov_res) = tokio::join!(
        list_managed_hosts(ctx),
        host_overview(ctx, host, norm_range),
    );
    let ov = ov_res?;
    Ok(overview_to_metrics_json(&ov, &all_hosts, include_series))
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

        // Empty, local, localhost, 127.0.0.1, local name -> Local
        for alias in [
            None,
            Some(""),
            Some("local"),
            Some("localhost"),
            Some("127.0.0.1"),
            Some("hub-mac"),
        ] {
            assert!(
                matches!(resolve_host(&ctx, alias), Ok(HostTarget::Local)),
                "alias {alias:?} should resolve to Local"
            );
        }

        // Paired node by id or name (case-insensitive)
        assert!(matches!(
            resolve_host(&ctx, Some("node-abc")),
            Ok(HostTarget::Paired(n)) if n.id == "node-abc"
        ));
        assert!(matches!(
            resolve_host(&ctx, Some("sub-studio")),
            Ok(HostTarget::Paired(n)) if n.name == "Sub-Studio"
        ));

        // Remote Beszel host by id or name (case-insensitive)
        assert!(matches!(
            resolve_host(&ctx, Some("bz-nas")),
            Ok(HostTarget::Beszel(b)) if b.id == "bz-nas"
        ));
        assert!(matches!(
            resolve_host(&ctx, Some("nas-box")),
            Ok(HostTarget::Beszel(b)) if b.name == "NAS-Box"
        ));

        // "all" -> InvalidInput (requires a specific host)
        assert!(matches!(
            resolve_host(&ctx, Some("all")),
            Err(AppError::InvalidInput(_))
        ));
        assert!(matches!(
            resolve_host(&ctx, Some("ALL")),
            Err(AppError::InvalidInput(_))
        ));

        // Unknown host & excluded local Beszel alias -> UnknownHost with available host list
        let err = resolve_host(&ctx, Some("unknown-host")).unwrap_err();
        assert!(matches!(err, AppError::UnknownHost { .. }));
        let msg = err.to_string();
        assert!(msg.contains("unknown-host"), "msg={msg}");
        assert!(msg.contains("Hub-Mac"), "msg={msg}");
        assert!(msg.contains("Sub-Studio"), "msg={msg}");
        assert!(msg.contains("NAS-Box"), "msg={msg}");

        assert!(matches!(
            resolve_host(&ctx, Some("bz-local")),
            Err(AppError::UnknownHost { .. })
        ));

        // Corrupted Beszel DB returns Internal (500), never UnknownHost (404)
        std::fs::write(&ctx.config.beszel_db_path, b"not-a-sqlite-file").unwrap();
        assert!(matches!(
            resolve_host(&ctx, Some("NAS-Box")),
            Err(AppError::Internal(_))
        ));
    }
}
