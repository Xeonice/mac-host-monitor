use anyhow::Result;

use crate::config::{set_env_file_value, AppConfig};
use crate::host::beszel::try_list_all_beszel_hosts;
use crate::store::MonitorStore;

pub const LOCAL_NAME_MIGRATION_VERSION: i64 = 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LegacyNameMigrationOutcome {
    AlreadyMigrated,
    NoChange,
    PersistedLegacyName {
        name: String,
    },
    RenamedHistory {
        from: String,
        to: String,
        rows_affected: usize,
    },
    SkippedPairedNodeConflict {
        legacy_name: String,
        configured_name: String,
    },
}

/// One-shot upgrade migration decoupling the local host name from Beszel.
///
/// Uses SQLite `PRAGMA user_version` (>= 1) as the completion marker so Beszel
/// is never read again after migration succeeds.
pub fn migrate_legacy_local_name(
    cfg: &AppConfig,
    store: &MonitorStore,
) -> Result<LegacyNameMigrationOutcome> {
    if store.user_version()? >= LOCAL_NAME_MIGRATION_VERSION {
        return Ok(LegacyNameMigrationOutcome::AlreadyMigrated);
    }

    let legacy_name = try_list_all_beszel_hosts(cfg)?
        .into_iter()
        .find(|h| h.is_local)
        .map(|h| h.name.trim().to_string())
        .filter(|s| !s.is_empty());

    let current_name = cfg.local_host_name();
    let Some(legacy_name) = legacy_name else {
        store.set_user_version(LOCAL_NAME_MIGRATION_VERSION)?;
        return Ok(LegacyNameMigrationOutcome::NoChange);
    };

    if legacy_name == current_name {
        store.set_user_version(LOCAL_NAME_MIGRATION_VERSION)?;
        return Ok(LegacyNameMigrationOutcome::NoChange);
    }

    let outcome = match cfg.configured_host_name() {
        None => {
            let env_path = cfg.config_dir.join("monitor.env");
            set_env_file_value(&env_path, "LOCAL_HOST_NAME", &legacy_name)?;
            tracing::info!(
                "persisted legacy Beszel local host name {:?} to {}",
                legacy_name,
                env_path.display()
            );
            LegacyNameMigrationOutcome::PersistedLegacyName { name: legacy_name }
        }
        Some(configured_name) => {
            let paired_nodes = store.list_paired_nodes()?;
            let legacy_conflict = paired_nodes
                .iter()
                .any(|n| n.name.eq_ignore_ascii_case(&legacy_name));
            let configured_conflict = paired_nodes
                .iter()
                .any(|n| n.name.eq_ignore_ascii_case(&configured_name));
            if legacy_conflict || configured_conflict {
                let reason = match (legacy_conflict, configured_conflict) {
                    (true, true) => "both legacy name and configured name match paired sub-nodes",
                    (true, false) => "legacy name matches a paired sub-node",
                    (false, true) => "configured name matches a paired sub-node",
                    (false, false) => unreachable!(),
                };
                tracing::warn!(
                    "skipping legacy host history rename from {:?} to {:?}: {}",
                    legacy_name,
                    configured_name,
                    reason
                );
                LegacyNameMigrationOutcome::SkippedPairedNodeConflict {
                    legacy_name,
                    configured_name,
                }
            } else {
                let rows_affected = store.rename_host(&legacy_name, &configured_name)?;
                tracing::info!(
                    "renamed {} legacy history rows from {:?} to {:?}",
                    rows_affected,
                    legacy_name,
                    configured_name
                );
                LegacyNameMigrationOutcome::RenamedHistory {
                    from: legacy_name,
                    to: configured_name,
                    rows_affected,
                }
            }
        }
    };

    store.set_user_version(LOCAL_NAME_MIGRATION_VERSION)?;
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::test_config;
    use crate::models::{
        AgentBuildInfo, CompletePairingDbInput, MachineMeta, MacmonSampleRecord, NewAlertEvent,
        ServiceCheckHourlyInput,
    };
    use chrono::Utc;
    use rusqlite::{params, Connection};
    use std::path::Path;

    fn seed_beszel_systems(db_path: &Path, systems: &[(&str, &str, &str, &str)]) {
        std::fs::create_dir_all(db_path.parent().unwrap()).unwrap();
        let conn = Connection::open(db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS systems (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                host TEXT NOT NULL,
                port TEXT NOT NULL,
                status TEXT,
                info TEXT,
                created TEXT NOT NULL DEFAULT ''
            );",
        )
        .unwrap();
        for (idx, (id, name, host, port)) in systems.iter().enumerate() {
            conn.execute(
                "INSERT INTO systems (id, name, host, port, status, info, created)
                 VALUES (?1, ?2, ?3, ?4, 'up', '{}', ?5)",
                params![id, name, host, port, format!("2025-01-01 00:00:0{idx}Z")],
            )
            .unwrap();
        }
    }

    #[test]
    fn persists_legacy_beszel_name_when_unconfigured_and_ignores_future_beszel_changes() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = test_config(dir.path());
        let store = MonitorStore::open(&cfg.data_dir).unwrap();
        seed_beszel_systems(
            &cfg.beszel_db_path,
            &[("sys-1", "Legacy Beszel Mac", "127.0.0.1", "45876")],
        );

        let outcome = migrate_legacy_local_name(&cfg, &store).unwrap();
        assert_eq!(
            outcome,
            LegacyNameMigrationOutcome::PersistedLegacyName {
                name: "Legacy Beszel Mac".to_string(),
            }
        );
        assert_eq!(store.user_version().unwrap(), 1);
        assert_eq!(cfg.local_host_name(), "Legacy Beszel Mac");
        assert_eq!(
            cfg.configured_host_name().as_deref(),
            Some("Legacy Beszel Mac")
        );

        // Even if Beszel later changes the local system's name, re-running migration does nothing
        let conn = Connection::open(&cfg.beszel_db_path).unwrap();
        conn.execute(
            "UPDATE systems SET name = 'ChangedInBeszel' WHERE id = 'sys-1'",
            [],
        )
        .unwrap();

        let second = migrate_legacy_local_name(&cfg, &store).unwrap();
        assert_eq!(second, LegacyNameMigrationOutcome::AlreadyMigrated);
        assert_eq!(cfg.local_host_name(), "Legacy Beszel Mac");
    }

    #[test]
    fn renames_and_merges_history_when_explicitly_configured_to_different_name() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = test_config(dir.path());
        set_env_file_value(
            &cfg.config_dir.join("monitor.env"),
            "LOCAL_HOST_NAME",
            "new-mac",
        )
        .unwrap();
        let store = MonitorStore::open(&cfg.data_dir).unwrap();
        seed_beszel_systems(
            &cfg.beszel_db_path,
            &[("sys-1", "old-beszel-mac", "127.0.0.1", "45876")],
        );

        let hour = (Utc::now().timestamp_millis() / 3_600_000) * 3_600_000;
        // Seed all 5 tables with colliding hourly rows
        store
            .record_macmon_sample(&MacmonSampleRecord {
                ts: hour + 1_000,
                host_id: "old-beszel-mac".into(),
                cpu_pct: 20.0,
                mem_pct: 40.0,
                mem_pressure: 20.0,
                gpu_pct: 10.0,
                cpu_temp: 75.0,
                gpu_temp: 60.0,
                fan_rpm: 1000,
                sys_power: 18.0,
                chip_power: 9.0,
                disk_read_mb: 1.0,
                disk_write_mb: 2.0,
                net_in_mb: 3.0,
                net_out_mb: 4.0,
            })
            .unwrap();
        store
            .record_macmon_sample(&MacmonSampleRecord {
                ts: hour + 2_000,
                host_id: "new-mac".into(),
                cpu_pct: 60.0,
                mem_pct: 80.0,
                mem_pressure: 40.0,
                gpu_pct: 30.0,
                cpu_temp: 55.0,
                gpu_temp: 65.0,
                fan_rpm: 1100,
                sys_power: 22.0,
                chip_power: 11.0,
                disk_read_mb: 3.0,
                disk_write_mb: 4.0,
                net_in_mb: 5.0,
                net_out_mb: 6.0,
            })
            .unwrap();

        store
            .record_service_check(&ServiceCheckHourlyInput {
                ts: hour + 1_000,
                host_id: "old-beszel-mac".into(),
                service_id: "web".into(),
                status: "down".into(),
                latency_ms: 300,
                summary: "legacy down".into(),
                layers_json: r#"[{"state":"down"}]"#.into(),
            })
            .unwrap();
        store
            .record_service_check(&ServiceCheckHourlyInput {
                ts: hour + 3_000,
                host_id: "new-mac".into(),
                service_id: "web".into(),
                status: "warn".into(),
                latency_ms: 90,
                summary: "new warn".into(),
                layers_json: r#"[{"state":"warn"}]"#.into(),
            })
            .unwrap();

        store
            .insert_alert_event(&NewAlertEvent {
                host_id: "old-beszel-mac".into(),
                rule_id: "cpu_high".into(),
                target: "cpu".into(),
                severity: "alert".into(),
                title: "CPU high".into(),
                message: "95%".into(),
                channel_used: "telegram_direct".into(),
                delivered: true,
            })
            .unwrap();

        let outcome = migrate_legacy_local_name(&cfg, &store).unwrap();
        assert_eq!(
            outcome,
            LegacyNameMigrationOutcome::RenamedHistory {
                from: "old-beszel-mac".to_string(),
                to: "new-mac".to_string(),
                rows_affected: 5,
            }
        );
        assert_eq!(store.user_version().unwrap(), 1);

        // Verify all 5 tables moved and hourly rows merged cleanly
        assert_eq!(
            store
                .get_macmon_raw_samples("new-mac", hour - 3_600_000)
                .unwrap()
                .len(),
            2
        );
        let mac_hourly = store
            .get_macmon_hourly_history("new-mac", hour - 3_600_000)
            .unwrap();
        assert_eq!(mac_hourly.len(), 1);
        assert_eq!(mac_hourly[0].cpu_pct, 40.0); // (20 + 60) / 2
        assert_eq!(mac_hourly[0].cpu_temp, 75.0); // max(75, 65)

        assert_eq!(
            store
                .query_service_checks("new-mac", "web", hour - 3_600_000, hour + 3_600_000)
                .unwrap()
                .len(),
            2
        );
        let svc_hourly = store
            .query_service_checks_hourly("new-mac", "web", hour - 3_600_000, hour + 3_600_000)
            .unwrap();
        assert_eq!(svc_hourly.len(), 1);
        assert_eq!(svc_hourly[0].total_count, 2);
        assert_eq!(svc_hourly[0].down_count, 1);
        assert_eq!(svc_hourly[0].warn_count, 1);
        assert_eq!(svc_hourly[0].latency_max, 300);
        assert_eq!(svc_hourly[0].last_incident_status.as_deref(), Some("down"));

        let events = store.get_recent_alert_events(10).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].host_id, "new-mac");
    }

    #[test]
    fn skips_rename_when_legacy_name_belongs_to_paired_subnode() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = test_config(dir.path());
        set_env_file_value(
            &cfg.config_dir.join("monitor.env"),
            "LOCAL_HOST_NAME",
            "hub-mac",
        )
        .unwrap();
        let store = MonitorStore::open(&cfg.data_dir).unwrap();
        seed_beszel_systems(
            &cfg.beszel_db_path,
            &[("sys-1", "worker-mac", "127.0.0.1", "45876")],
        );

        let now = Utc::now().timestamp_millis();
        store
            .insert_pairing_token(
                "tok-1",
                "hash-1",
                "MHM-1234",
                "http://127.0.0.1:8096",
                now,
                now + 60_000,
            )
            .unwrap();
        store
            .complete_pairing_tx(&CompletePairingDbInput {
                token_row_id: "tok-1".into(),
                default_node_id: "node-1".into(),
                node_name: "worker-mac".into(),
                node_token_hash: "node-hash".into(),
                machine: MachineMeta {
                    hostname: "worker-mac".into(),
                    chip: "Apple M4".into(),
                    os_version: "macOS 15".into(),
                    arch: "aarch64".into(),
                    core_count: 10,
                    memory_gb: 24.0,
                    lan_ip: "192.168.1.20".into(),
                    tailscale_ip: String::new(),
                },
                agent: AgentBuildInfo {
                    agent_version: "v2.0.0".into(),
                    ..Default::default()
                },
                now_ms: now,
            })
            .unwrap();
        store
            .insert_alert_event(&NewAlertEvent {
                host_id: "worker-mac".into(),
                rule_id: "cpu_high".into(),
                target: "cpu".into(),
                severity: "alert".into(),
                title: "CPU high".into(),
                message: "92%".into(),
                channel_used: "telegram_direct".into(),
                delivered: true,
            })
            .unwrap();

        let outcome = migrate_legacy_local_name(&cfg, &store).unwrap();
        assert_eq!(
            outcome,
            LegacyNameMigrationOutcome::SkippedPairedNodeConflict {
                legacy_name: "worker-mac".to_string(),
                configured_name: "hub-mac".to_string(),
            }
        );
        assert_eq!(store.user_version().unwrap(), 1);
        // History under worker-mac must remain untouched
        let events = store.get_recent_alert_events(10).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].host_id, "worker-mac");
    }

    #[test]
    fn succeeds_and_sets_marker_when_beszel_db_missing() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = test_config(dir.path());
        let store = MonitorStore::open(&cfg.data_dir).unwrap();
        assert!(!cfg.beszel_db_path.exists());

        let outcome = migrate_legacy_local_name(&cfg, &store).unwrap();
        assert_eq!(outcome, LegacyNameMigrationOutcome::NoChange);
        assert_eq!(store.user_version().unwrap(), 1);
        assert!(!cfg.config_dir.join("monitor.env").exists());

        let second = migrate_legacy_local_name(&cfg, &store).unwrap();
        assert_eq!(second, LegacyNameMigrationOutcome::AlreadyMigrated);
    }

    #[test]
    fn corrupt_beszel_db_errors_without_setting_marker_and_retries_when_repaired() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = test_config(dir.path());
        let store = MonitorStore::open(&cfg.data_dir).unwrap();

        std::fs::create_dir_all(cfg.beszel_db_path.parent().unwrap()).unwrap();
        std::fs::write(&cfg.beszel_db_path, b"not a valid sqlite database").unwrap();

        let err = migrate_legacy_local_name(&cfg, &store);
        assert!(err.is_err());
        assert_eq!(store.user_version().unwrap(), 0);
        assert!(!cfg.config_dir.join("monitor.env").exists());

        // Replace with a valid Beszel DB and retry
        std::fs::remove_file(&cfg.beszel_db_path).unwrap();
        seed_beszel_systems(
            &cfg.beszel_db_path,
            &[("sys-1", "RecoveredMac", "127.0.0.1", "45876")],
        );

        let outcome = migrate_legacy_local_name(&cfg, &store).unwrap();
        assert_eq!(
            outcome,
            LegacyNameMigrationOutcome::PersistedLegacyName {
                name: "RecoveredMac".to_string(),
            }
        );
        assert_eq!(store.user_version().unwrap(), 1);
        assert_eq!(cfg.local_host_name(), "RecoveredMac");
    }

    #[test]
    fn skips_rename_when_configured_name_belongs_to_paired_subnode() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = test_config(dir.path());
        set_env_file_value(
            &cfg.config_dir.join("monitor.env"),
            "LOCAL_HOST_NAME",
            "worker-mac",
        )
        .unwrap();
        let store = MonitorStore::open(&cfg.data_dir).unwrap();
        seed_beszel_systems(
            &cfg.beszel_db_path,
            &[("sys-1", "old-hub-mac", "127.0.0.1", "45876")],
        );

        let now = Utc::now().timestamp_millis();
        store
            .insert_pairing_token(
                "tok-2",
                "hash-2",
                "MHM-5678",
                "http://127.0.0.1:8096",
                now,
                now + 60_000,
            )
            .unwrap();
        store
            .complete_pairing_tx(&CompletePairingDbInput {
                token_row_id: "tok-2".into(),
                default_node_id: "node-2".into(),
                node_name: "Worker-Mac".into(),
                node_token_hash: "node-hash-2".into(),
                machine: MachineMeta {
                    hostname: "Worker-Mac".into(),
                    chip: "Apple M4".into(),
                    os_version: "macOS 15".into(),
                    arch: "aarch64".into(),
                    core_count: 10,
                    memory_gb: 24.0,
                    lan_ip: "192.168.1.21".into(),
                    tailscale_ip: String::new(),
                },
                agent: AgentBuildInfo {
                    agent_version: "v2.0.0".into(),
                    ..Default::default()
                },
                now_ms: now,
            })
            .unwrap();
        store
            .insert_alert_event(&NewAlertEvent {
                host_id: "old-hub-mac".into(),
                rule_id: "cpu_high".into(),
                target: "cpu".into(),
                severity: "alert".into(),
                title: "CPU high".into(),
                message: "92%".into(),
                channel_used: "telegram_direct".into(),
                delivered: true,
            })
            .unwrap();

        let outcome = migrate_legacy_local_name(&cfg, &store).unwrap();
        assert_eq!(
            outcome,
            LegacyNameMigrationOutcome::SkippedPairedNodeConflict {
                legacy_name: "old-hub-mac".to_string(),
                configured_name: "worker-mac".to_string(),
            }
        );
        assert_eq!(store.user_version().unwrap(), 1);
        // History under old-hub-mac must NOT be merged into paired node Worker-Mac
        let events = store.get_recent_alert_events(10).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].host_id, "old-hub-mac");
    }
}
