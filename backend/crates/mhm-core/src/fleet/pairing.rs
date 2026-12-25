use anyhow::Result;
use chrono::Utc;
use regex::Regex;
use serde_json::json;
use std::sync::LazyLock;

use crate::alerts::engine::AlertEngine;
use crate::config::AppConfig;
use crate::deploy::vector::VectorFileError;
use crate::fleet::registry::NodeRegistry;
use crate::fleet::{
    random_bytes, sha256_hex, timing_safe_hex_equal, CompletePairingInput, CompletePairingOutput,
    FleetRpcError, PairingError, PairingTokenIssued, RotateTokenOutput, RpcErrorKind, RpcStreamMsg,
    UnpairOutput,
};
use crate::models::{AgentBuildInfo, CompletePairingDbInput, MachineMeta, PairedNodeRow};
use crate::store::MonitorStore;
use crate::util::slugify;

const PAIRING_ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
static NON_NODE_NAME_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[^A-Za-z0-9._-]+").unwrap());

pub fn generate_pairing_code() -> String {
    let seg = |len: usize| -> String {
        random_bytes(len)
            .into_iter()
            .map(|b| PAIRING_ALPHABET[(b as usize) % PAIRING_ALPHABET.len()] as char)
            .collect()
    };
    format!("MHM-{}-{}", seg(4), seg(4))
}

pub fn generate_node_token() -> String {
    format!("mhm_node_{}", hex::encode(random_bytes(32)))
}

pub fn normalize_pairing_code(raw: &str) -> String {
    raw.trim().to_uppercase()
}

pub fn sanitize_node_name(raw: &str) -> String {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_suffix(".local")
        .or_else(|| trimmed.strip_suffix(".LOCAL"))
        .unwrap_or(trimmed);
    slugify(stripped, &NON_NODE_NAME_RE, '-', 64)
        .unwrap_or_else(|| format!("mac-node-{}", hex::encode(random_bytes(3))))
}

impl NodeRegistry {
    pub fn create_pairing_token(
        &self,
        store: &MonitorStore,
        hub_url: &str,
        ttl_minutes: Option<i64>,
    ) -> Result<PairingTokenIssued> {
        let now = Utc::now().timestamp_millis();
        let ttl_ms = ttl_minutes.unwrap_or(15).clamp(1, 60) * 60_000;
        let code = generate_pairing_code();
        let id = format!("pair-{}", hex::encode(random_bytes(6)));
        let hint_prefix: String = code.chars().take(8).collect();
        let code_hint = format!("{hint_prefix}****");
        let expires_at = now + ttl_ms;
        let trimmed_url = hub_url.trim().to_string();

        store.insert_pairing_token(
            &id,
            &sha256_hex(&code),
            &code_hint,
            &trimmed_url,
            now,
            expires_at,
        )?;
        Ok(PairingTokenIssued {
            id,
            code,
            code_hint,
            hub_url: trimmed_url,
            created_at: now,
            expires_at,
        })
    }

    pub fn revoke_pairing_token(&self, store: &MonitorStore, id: &str) -> bool {
        store
            .revoke_pairing_token(id, Utc::now().timestamp_millis())
            .unwrap_or(false)
    }

    pub async fn complete_pairing(
        &self,
        cfg: &AppConfig,
        store: &MonitorStore,
        input: CompletePairingInput,
    ) -> std::result::Result<CompletePairingOutput, PairingError> {
        let now = Utc::now().timestamp_millis();
        {
            let mut fails = self.failed_pair_timestamps.lock().await;
            fails.retain(|&ts| now - ts <= 60_000);
            if fails.len() >= 15 {
                return Err(PairingError {
                    status: 429,
                    message: "Too many failed pairing attempts; try again in 1 minute".to_string(),
                });
            }
        }

        let normalized = normalize_pairing_code(&input.token);
        if normalized.is_empty() {
            self.failed_pair_timestamps.lock().await.push(now);
            return Err(PairingError {
                status: 400,
                message: "Pairing token is required".to_string(),
            });
        }

        let supplied_hash = sha256_hex(&normalized);
        let candidates = store
            .list_active_pairing_token_hashes(now)
            .unwrap_or_default();
        let matched = candidates
            .into_iter()
            .find(|(_, h)| timing_safe_hex_equal(h, &supplied_hash));
        let Some((token_row_id, _)) = matched else {
            self.failed_pair_timestamps.lock().await.push(now);
            return Err(PairingError {
                status: 401,
                message: "Invalid, expired, or already used pairing token".to_string(),
            });
        };

        let hub_local_name = cfg.local_host_name();
        let mut node_name = sanitize_node_name(input.name.as_deref().unwrap_or(""));
        if node_name.eq_ignore_ascii_case(&hub_local_name) {
            node_name = format!("{node_name}-node");
        }
        let default_node_id = format!("node-{}", hex::encode(random_bytes(6)));
        let node_token = generate_node_token();
        let node_token_hash = sha256_hex(&node_token);

        let node_id = store
            .complete_pairing_tx(&CompletePairingDbInput {
                token_row_id,
                default_node_id,
                node_name: node_name.clone(),
                node_token_hash,
                machine: MachineMeta {
                    hostname: node_name.clone(),
                    chip: input.chip.unwrap_or_default(),
                    os_version: input.os_version.unwrap_or_default(),
                    arch: input.arch.unwrap_or_default(),
                    core_count: input.core_count.unwrap_or(0),
                    memory_gb: input.memory_gb.unwrap_or(0.0),
                    lan_ip: input.lan_ip.unwrap_or_default(),
                    tailscale_ip: input.tailscale_ip.unwrap_or_default(),
                },
                agent: AgentBuildInfo {
                    agent_version: input.agent_version.unwrap_or_default(),
                    agent_commit: input.agent_commit.unwrap_or_default(),
                    agent_built_at: input.agent_built_at.unwrap_or_default(),
                },
                now_ms: now,
            })
            .map_err(|e| PairingError {
                status: 400,
                message: e.to_string(),
            })?;

        self.notify_change(json!({
            "event": "paired",
            "nodeId": node_id,
            "nodeName": node_name,
        }));

        Ok(CompletePairingOutput {
            node_id,
            node_name,
            node_token,
            hub_name: hub_local_name,
        })
    }

    pub fn authenticate_node_bearer(
        &self,
        store: &MonitorStore,
        auth_header: Option<&str>,
    ) -> Option<PairedNodeRow> {
        let raw = auth_header?.trim();
        let (scheme, tok) = raw.split_once(' ')?;
        if !scheme.eq_ignore_ascii_case("bearer") {
            return None;
        }
        let supplied = tok.trim();
        if supplied.is_empty() {
            return None;
        }
        let supplied_hash = sha256_hex(supplied);
        let rows = store.list_paired_nodes().ok()?;
        rows.into_iter()
            .find(|row| timing_safe_hex_equal(&row.token_hash, &supplied_hash))
    }

    pub async fn rotate_node_token(
        &self,
        store: &MonitorStore,
        node_id: &str,
    ) -> std::result::Result<RotateTokenOutput, FleetRpcError> {
        let Some(node) = store
            .find_paired_node(node_id)
            .map_err(FleetRpcError::Store)?
        else {
            return Err(FleetRpcError::NotFound(node_id.to_string()));
        };
        let next_token = generate_node_token();
        let next_hash = sha256_hex(&next_token);
        let mut pushed_live = false;
        let mut vector_errors = Vec::new();

        if self.has_rpc_stream(&node.id).await {
            let rpc_res = self
                .call_node_rpc(
                    store,
                    &node.id,
                    "rotate_token",
                    json!({ "newToken": next_token }),
                    8_000,
                )
                .await
                .map_err(|err| FleetRpcError::Remote {
                    kind: Some(RpcErrorKind::Upstream),
                    message: format!("向在线子节点「{}」下发新令牌失败：{}", node.name, err),
                })?;
            if let Some(errs_val) = rpc_res.get("vectorErrors") {
                if let Ok(errs) = serde_json::from_value::<Vec<VectorFileError>>(errs_val.clone()) {
                    vector_errors = errs;
                }
            }
            pushed_live = true;
        }
        store
            .update_paired_node_token_hash(&node.id, &next_hash)
            .map_err(FleetRpcError::Store)?;
        self.notify_change(json!({
            "event": "token_rotated",
            "nodeId": node.id,
        }));
        Ok(RotateTokenOutput {
            node_id: node.id,
            node_name: node.name,
            rotated: true,
            pushed_live,
            vector_errors,
        })
    }

    pub async fn unpair_node(
        &self,
        store: &MonitorStore,
        alerts: &AlertEngine,
        node_id: &str,
    ) -> std::result::Result<UnpairOutput, FleetRpcError> {
        let Some(node) = store
            .find_paired_node(node_id)
            .map_err(FleetRpcError::Store)?
        else {
            return Err(FleetRpcError::NotFound(node_id.to_string()));
        };
        if self.has_rpc_stream(&node.id).await {
            let _ = self
                .call_node_rpc(store, &node.id, "unpair", json!({}), 3_000)
                .await;
        }
        if let Some(stream) = self.rpc_streams.write().await.remove(&node.id) {
            let _ = stream.tx.send(RpcStreamMsg::Close);
        }
        self.live_map.write().await.remove(&node.id);
        store
            .delete_paired_node(&node.id)
            .map_err(FleetRpcError::Store)?;
        alerts.clear_host_and_source(&node.name, &node.id).await;
        self.notify_change(json!({
            "event": "unpaired",
            "nodeId": node.id,
            "nodeName": node.name,
        }));
        Ok(UnpairOutput {
            deleted: true,
            node_name: Some(node.name),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::test_config;

    #[tokio::test]
    async fn pairing_lifecycle_single_use_revoke_and_rate_limit() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = test_config(dir.path());
        let store = MonitorStore::open(&cfg.data_dir).unwrap();
        let fleet = NodeRegistry::new();

        // Issue & consume once
        let tok = fleet
            .create_pairing_token(&store, "http://127.0.0.1:8096", Some(15))
            .unwrap();
        assert!(tok.code.starts_with("MHM-"));
        let paired = fleet
            .complete_pairing(
                &cfg,
                &store,
                CompletePairingInput {
                    token: tok.code.to_lowercase(),
                    name: Some("sub-mac.local".to_string()),
                    chip: Some("Apple M4".to_string()),
                    memory_gb: Some(24.0),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(paired.node_name, "sub-mac");
        assert!(paired.node_token.starts_with("mhm_node_"));

        // Reuse rejected with 401
        let reuse = fleet
            .complete_pairing(
                &cfg,
                &store,
                CompletePairingInput {
                    token: tok.code,
                    name: Some("other".to_string()),
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert_eq!(reuse.status, 401);

        // Revoked rejected with 401
        let tok2 = fleet.create_pairing_token(&store, "", Some(15)).unwrap();
        assert!(fleet.revoke_pairing_token(&store, &tok2.id));
        let rev = fleet
            .complete_pairing(
                &cfg,
                &store,
                CompletePairingInput {
                    token: tok2.code,
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert_eq!(rev.status, 401);

        // Authenticate Bearer token
        let authed = fleet
            .authenticate_node_bearer(&store, Some(&format!("Bearer {}", paired.node_token)))
            .unwrap();
        assert_eq!(authed.id, paired.node_id);
        assert!(fleet
            .authenticate_node_bearer(&store, Some("Bearer mhm_node_wrong"))
            .is_none());

        // Hit 15 failures -> 429
        for _ in 0..13 {
            let _ = fleet
                .complete_pairing(
                    &cfg,
                    &store,
                    CompletePairingInput {
                        token: "MHM-AAAA-BBBB".to_string(),
                        ..Default::default()
                    },
                )
                .await;
        }
        let limited = fleet
            .complete_pairing(
                &cfg,
                &store,
                CompletePairingInput {
                    token: "MHM-AAAA-BBBB".to_string(),
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert_eq!(limited.status, 429);
    }
}
