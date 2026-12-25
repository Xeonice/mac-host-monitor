pub mod hub_ipc;
mod pairing;
pub mod registry;
mod rpc;
pub mod telemetry;
#[cfg(test)]
mod tests;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::sync::{mpsc, oneshot};

use crate::deploy::vector::VectorFileError;
use crate::fleet::telemetry::NodeTelemetryPayload;
use crate::models::{PairedNodeRow, ServiceStatusSnapshot};
use crate::services::definitions::ServiceConfigIssue;

const NODE_OFFLINE_THRESHOLD_MS: i64 = 45_000;

pub(crate) fn is_node_online_at(row: &PairedNodeRow, has_rpc: bool, now_ms: i64) -> bool {
    has_rpc || (row.status == "online" && now_ms - row.last_seen_at < NODE_OFFLINE_THRESHOLD_MS)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcRequest {
    pub id: String,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RpcErrorKind {
    InvalidInput,
    NotFound,
    UnsupportedHostOp,
    Upstream,
    Internal,
}

#[derive(Debug)]
pub enum FleetRpcError {
    NotFound(String),
    Offline(String),
    Timeout {
        node_name: String,
        method: String,
        timeout_ms: u64,
    },
    Remote {
        kind: Option<RpcErrorKind>,
        message: String,
    },
    Store(anyhow::Error),
}

impl std::fmt::Display for FleetRpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound(id) => write!(f, "未找到已配对的子节点：{id}"),
            Self::Offline(name) => write!(f, "子节点「{name}」当前离线，无法执行远程操作"),
            Self::Timeout {
                node_name,
                method,
                timeout_ms,
            } => write!(
                f,
                "子节点「{node_name}」执行 {method} 超时（{timeout_ms}ms）"
            ),
            Self::Remote { message, .. } => write!(f, "{message}"),
            Self::Store(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for FleetRpcError {}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcResponse {
    pub id: String,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(rename = "errorKind", default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<RpcErrorKind>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingTokenIssued {
    pub id: String,
    pub code: String,
    pub code_hint: String,
    pub hub_url: String,
    pub created_at: i64,
    pub expires_at: i64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompletePairingInput {
    #[serde(default)]
    pub token: String,
    pub name: Option<String>,
    pub chip: Option<String>,
    pub os_version: Option<String>,
    pub arch: Option<String>,
    pub core_count: Option<i64>,
    pub memory_gb: Option<f64>,
    pub lan_ip: Option<String>,
    pub tailscale_ip: Option<String>,
    pub agent_version: Option<String>,
    pub agent_commit: Option<String>,
    pub agent_built_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompletePairingOutput {
    pub node_id: String,
    pub node_name: String,
    pub node_token: String,
    pub hub_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RotateTokenOutput {
    pub node_id: String,
    pub node_name: String,
    pub rotated: bool,
    pub pushed_live: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub vector_errors: Vec<VectorFileError>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnpairOutput {
    pub deleted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_name: Option<String>,
}

#[derive(Debug, Clone)]
pub struct PairingError {
    pub status: u16,
    pub message: String,
}

impl std::fmt::Display for PairingError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for PairingError {}

#[derive(Debug, Clone)]
pub struct FleetEvent {
    pub meta: Value,
}

#[derive(Debug)]
pub enum RpcStreamMsg {
    Request(RpcRequest),
    Close,
}

#[derive(Debug, Clone, Default)]
pub struct LiveNodeState {
    pub telemetry: Option<NodeTelemetryPayload>,
    pub telemetry_at: i64,
    pub last_persist_ts: i64,
    pub last_service_persist_ts: i64,
    pub services: Vec<ServiceStatusSnapshot>,
    pub services_interval_seconds: Option<u64>,
    pub services_config_issues: Vec<ServiceConfigIssue>,
}

pub(super) struct RpcStreamEntry {
    pub(super) stream_id: String,
    pub(super) tx: mpsc::UnboundedSender<RpcStreamMsg>,
}

pub(super) struct PendingRpc {
    pub(super) node_id: String,
    pub(super) tx: oneshot::Sender<std::result::Result<Value, (Option<RpcErrorKind>, String)>>,
}

pub fn sha256_hex(raw: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(raw.as_bytes());
    hex::encode(hasher.finalize())
}

pub fn timing_safe_hex_equal(a_hex: &str, b_hex: &str) -> bool {
    if a_hex.is_empty() || b_hex.is_empty() || a_hex.len() != b_hex.len() {
        return false;
    }
    let (Ok(a), Ok(b)) = (hex::decode(a_hex), hex::decode(b_hex)) else {
        return false;
    };
    a.len() == b.len() && bool::from(a.ct_eq(&b))
}

fn fill_random_with(
    len: usize,
    fill: impl FnOnce(&mut [u8]) -> Result<(), getrandom::Error>,
) -> Vec<u8> {
    let mut buf = vec![0u8; len];
    fill(&mut buf).expect(
        "CSPRNG failure (getrandom): refusing to generate predictable pairing code or node token",
    );
    buf
}

pub(super) fn random_bytes(len: usize) -> Vec<u8> {
    fill_random_with(len, getrandom::getrandom)
}

#[cfg(test)]
mod random_tests {
    use super::*;

    #[test]
    #[should_panic(expected = "CSPRNG failure")]
    fn random_bytes_panics_on_csprng_failure() {
        let _ = fill_random_with(16, |_| Err(getrandom::Error::UNSUPPORTED));
    }
}

#[derive(Debug, Clone, Default)]
pub struct NodeServicesUpdate {
    pub services: Vec<ServiceStatusSnapshot>,
    pub checked_at: Option<i64>,
    pub interval_seconds: Option<u64>,
    pub config_issues: Option<Vec<ServiceConfigIssue>>,
}
