use anyhow::Result;
use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension};

use super::MonitorStore;
use crate::models::{
    AgentBuildInfo, CompletePairingDbInput, MachineMeta, PairedNodeRow, PairedNodeTelemetryDbPatch,
    PairingTokenRow,
};

impl MonitorStore {
    pub fn list_paired_nodes(&self) -> Result<Vec<PairedNodeRow>> {
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT id, name, token_hash, chip, os_version, arch, core_count, memory_gb,
                    lan_ip, tailscale_ip, agent_version, agent_commit, agent_built_at,
                    status, last_seen_at, created_at, meta_json
             FROM paired_nodes ORDER BY created_at ASC",
        )?;
        let rows = stmt.query_map([], map_paired_node_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Finds a paired sub-node by exact id/name first, then case-insensitive id/name.
    pub fn find_paired_node(&self, id_or_name: &str) -> Result<Option<PairedNodeRow>> {
        let q = id_or_name.trim();
        if q.is_empty() {
            return Ok(None);
        }
        let rows = self.list_paired_nodes()?;
        let matched = rows
            .iter()
            .find(|r| r.id == q || r.name == q)
            .or_else(|| {
                rows.iter()
                    .find(|r| r.id.eq_ignore_ascii_case(q) || r.name.eq_ignore_ascii_case(q))
            })
            .cloned();
        Ok(matched)
    }

    pub fn list_active_pairing_tokens(&self) -> Result<Vec<PairingTokenRow>> {
        let now = Utc::now().timestamp_millis();
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT id, code_hint, hub_url, created_at, expires_at
             FROM pairing_tokens
             WHERE used_at IS NULL AND revoked_at IS NULL AND expires_at > ?1
             ORDER BY created_at DESC",
        )?;
        let rows = stmt.query_map(params![now], |r| {
            Ok(PairingTokenRow {
                id: r.get(0)?,
                code_hint: r.get(1)?,
                hub_url: r.get(2)?,
                created_at: r.get(3)?,
                expires_at: r.get(4)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn insert_pairing_token(
        &self,
        id: &str,
        token_hash: &str,
        code_hint: &str,
        hub_url: &str,
        created_at: i64,
        expires_at: i64,
    ) -> Result<()> {
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        conn.execute(
            "INSERT INTO pairing_tokens (id, token_hash, code_hint, hub_url, created_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![id, token_hash, code_hint, hub_url, created_at, expires_at],
        )?;
        Ok(())
    }

    pub fn list_active_pairing_token_hashes(&self, now_ms: i64) -> Result<Vec<(String, String)>> {
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT id, token_hash
             FROM pairing_tokens
             WHERE used_at IS NULL AND revoked_at IS NULL AND expires_at > ?1",
        )?;
        let rows = stmt.query_map(params![now_ms], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn revoke_pairing_token(&self, id: &str, now_ms: i64) -> Result<bool> {
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        let changes = conn.execute(
            "UPDATE pairing_tokens SET revoked_at = ?1 WHERE id = ?2 AND revoked_at IS NULL",
            params![now_ms, id],
        )?;
        Ok(changes > 0)
    }

    pub fn complete_pairing_tx(&self, input: &CompletePairingDbInput) -> Result<String> {
        let mut conn = self.conn.lock().expect("monitor db mutex poisoned");
        let tx = conn.transaction()?;

        let existing_id: Option<String> = tx
            .query_row(
                "SELECT id FROM paired_nodes WHERE lower(name) = lower(?1)",
                params![input.node_name],
                |r| r.get(0),
            )
            .optional()?;
        let node_id = existing_id
            .clone()
            .unwrap_or_else(|| input.default_node_id.clone());

        let consumed = tx.execute(
            "UPDATE pairing_tokens
             SET used_at = ?1, used_by_node_id = ?2
             WHERE id = ?3 AND used_at IS NULL AND revoked_at IS NULL",
            params![input.now_ms, node_id, input.token_row_id],
        )?;
        if consumed == 0 {
            return Err(anyhow::anyhow!("Pairing token has already been used"));
        }

        if existing_id.is_some() {
            tx.execute(
                "UPDATE paired_nodes SET name = ?1, token_hash = ?2 WHERE id = ?3",
                params![input.node_name, input.node_token_hash, node_id],
            )?;
        } else {
            tx.execute(
                "INSERT INTO paired_nodes (id, name, token_hash, status, last_seen_at, created_at)
                 VALUES (?1, ?2, ?3, 'online', ?4, ?4)",
                params![
                    node_id,
                    input.node_name,
                    input.node_token_hash,
                    input.now_ms
                ],
            )?;
        }
        write_paired_node_machine(&tx, &node_id, &input.machine, &input.agent, input.now_ms)?;
        tx.commit()?;
        Ok(node_id)
    }

    pub fn update_paired_node_telemetry(
        &self,
        node_id: &str,
        patch: &PairedNodeTelemetryDbPatch,
    ) -> Result<()> {
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        write_paired_node_machine(
            &conn,
            node_id,
            &patch.machine,
            &patch.agent,
            patch.last_seen_at,
        )?;
        Ok(())
    }

    pub fn mark_paired_node_offline(&self, node_id: &str) -> Result<bool> {
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        let changes = conn.execute(
            "UPDATE paired_nodes SET status = 'offline' WHERE id = ?1 AND status = 'online'",
            params![node_id],
        )?;
        Ok(changes > 0)
    }

    pub fn update_paired_node_token_hash(&self, node_id: &str, next_hash: &str) -> Result<bool> {
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        let changes = conn.execute(
            "UPDATE paired_nodes SET token_hash = ?1 WHERE id = ?2",
            params![next_hash, node_id],
        )?;
        Ok(changes > 0)
    }

    pub fn delete_paired_node(&self, node_id: &str) -> Result<bool> {
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        let changes = conn.execute("DELETE FROM paired_nodes WHERE id = ?1", params![node_id])?;
        Ok(changes > 0)
    }
}

fn write_paired_node_machine(
    conn: &Connection,
    node_id: &str,
    machine: &MachineMeta,
    agent: &AgentBuildInfo,
    last_seen_at: i64,
) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE paired_nodes SET
           chip = ?1, os_version = ?2, arch = ?3, core_count = ?4, memory_gb = ?5,
           lan_ip = ?6, tailscale_ip = ?7, agent_version = ?8, agent_commit = ?9, agent_built_at = ?10,
           status = 'online', last_seen_at = ?11
         WHERE id = ?12",
        params![
            machine.chip,
            machine.os_version,
            machine.arch,
            machine.core_count,
            machine.memory_gb,
            machine.lan_ip,
            machine.tailscale_ip,
            agent.agent_version,
            agent.agent_commit,
            agent.agent_built_at,
            last_seen_at,
            node_id,
        ],
    )?;
    Ok(())
}

fn map_paired_node_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<PairedNodeRow> {
    let name: String = r.get(1)?;
    Ok(PairedNodeRow {
        id: r.get(0)?,
        name: name.clone(),
        token_hash: r.get(2)?,
        machine: MachineMeta {
            hostname: name,
            chip: r.get(3)?,
            os_version: r.get(4)?,
            arch: r.get(5)?,
            core_count: r.get(6)?,
            memory_gb: r.get(7)?,
            lan_ip: r.get(8)?,
            tailscale_ip: r.get(9)?,
        },
        agent: AgentBuildInfo {
            agent_version: r.get(10)?,
            agent_commit: r.get(11)?,
            agent_built_at: r.get(12)?,
        },
        status: r.get(13)?,
        last_seen_at: r.get(14)?,
        created_at: r.get(15)?,
        meta_json: r.get(16)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repairing_same_name_preserves_id_updates_machine_and_rotates_token() {
        let dir = tempfile::tempdir().unwrap();
        let store = MonitorStore::open(dir.path()).unwrap();
        let now = Utc::now().timestamp_millis();

        store
            .insert_pairing_token(
                "t1",
                "th1",
                "MHM-1",
                "http://127.0.0.1:8096",
                now,
                now + 60_000,
            )
            .unwrap();
        let id1 = store
            .complete_pairing_tx(&CompletePairingDbInput {
                token_row_id: "t1".into(),
                default_node_id: "node-orig".into(),
                node_name: "Studio-Sub".into(),
                node_token_hash: "tok_hash_v1".into(),
                machine: MachineMeta {
                    hostname: "Studio-Sub".into(),
                    chip: "Apple M2 Max".into(),
                    os_version: "macOS 14".into(),
                    arch: "aarch64".into(),
                    core_count: 12,
                    memory_gb: 32.0,
                    lan_ip: "192.168.1.10".into(),
                    tailscale_ip: "100.64.0.1".into(),
                },
                agent: AgentBuildInfo {
                    agent_version: "v2.0.0".into(),
                    agent_commit: "aaa".into(),
                    agent_built_at: "2025-01-01".into(),
                },
                now_ms: now,
            })
            .unwrap();
        assert_eq!(id1, "node-orig");

        // Re-pair same node name (case-insensitive) with new token and updated machine info
        store
            .insert_pairing_token(
                "t2",
                "th2",
                "MHM-2",
                "http://127.0.0.1:8096",
                now + 1000,
                now + 60_000,
            )
            .unwrap();
        let id2 = store
            .complete_pairing_tx(&CompletePairingDbInput {
                token_row_id: "t2".into(),
                default_node_id: "node-new-unused".into(),
                node_name: "studio-sub".into(),
                node_token_hash: "tok_hash_v2".into(),
                machine: MachineMeta {
                    hostname: "studio-sub".into(),
                    chip: "Apple M4 Max".into(),
                    os_version: "macOS 15".into(),
                    arch: "aarch64".into(),
                    core_count: 16,
                    memory_gb: 64.0,
                    lan_ip: "192.168.1.11".into(),
                    tailscale_ip: String::new(),
                },
                agent: AgentBuildInfo {
                    agent_version: "v2.1.0".into(),
                    agent_commit: "bbb".into(),
                    agent_built_at: "2025-02-01".into(),
                },
                now_ms: now + 1000,
            })
            .unwrap();
        assert_eq!(id2, "node-orig");

        let all_nodes = store.list_paired_nodes().unwrap();
        assert!(!all_nodes.iter().any(|n| n.token_hash == "tok_hash_v1"));
        let updated = store.find_paired_node("studio-sub").unwrap().unwrap();
        assert_eq!(updated.token_hash, "tok_hash_v2");
        assert_eq!(updated.id, "node-orig");
        assert_eq!(updated.machine.chip, "Apple M4 Max");
        assert_eq!(updated.machine.core_count, 16);
        assert_eq!(updated.machine.memory_gb, 64.0);
        assert_eq!(updated.machine.tailscale_ip, "");
        assert_eq!(updated.agent.agent_version, "v2.1.0");
    }
}
