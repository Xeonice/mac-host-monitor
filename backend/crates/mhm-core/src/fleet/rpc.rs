use chrono::Utc;
use serde_json::{json, Value};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

use crate::fleet::registry::NodeRegistry;
use crate::fleet::{
    random_bytes, FleetRpcError, PendingRpc, RpcRequest, RpcResponse, RpcStreamEntry, RpcStreamMsg,
};
use crate::store::MonitorStore;

impl NodeRegistry {
    pub async fn register_rpc_stream(
        &self,
        node_id: &str,
    ) -> (String, mpsc::UnboundedReceiver<RpcStreamMsg>) {
        let stream_id = format!(
            "{}-{}",
            Utc::now().timestamp_millis(),
            hex::encode(random_bytes(4))
        );
        let (tx, rx) = mpsc::unbounded_channel();
        let prev = self.rpc_streams.write().await.insert(
            node_id.to_string(),
            RpcStreamEntry {
                stream_id: stream_id.clone(),
                tx,
            },
        );
        if let Some(old) = prev {
            if old.stream_id != stream_id {
                let _ = old.tx.send(RpcStreamMsg::Close);
            }
        }
        self.notify_change(json!({
            "event": "rpc_connected",
            "nodeId": node_id,
        }));
        (stream_id, rx)
    }

    pub async fn unregister_rpc_stream(&self, node_id: &str, stream_id: &str) {
        let mut streams = self.rpc_streams.write().await;
        let should_remove = streams
            .get(node_id)
            .map(|e| e.stream_id == stream_id)
            .unwrap_or(false);
        if should_remove {
            streams.remove(node_id);
            drop(streams);
            self.notify_change(json!({
                "event": "rpc_disconnected",
                "nodeId": node_id,
            }));
        }
    }

    pub async fn resolve_rpc_result(&self, node_id: &str, res: RpcResponse) -> bool {
        let mut pending = self.pending_rpc.lock().await;
        let matches = pending
            .get(&res.id)
            .map(|p| p.node_id == node_id)
            .unwrap_or(false);
        if !matches {
            return false;
        }
        if let Some(entry) = pending.remove(&res.id) {
            let outcome = if res.ok {
                Ok(res.result.unwrap_or(Value::Null))
            } else {
                Err((
                    res.error_kind,
                    res.error
                        .unwrap_or_else(|| "子节点 RPC 执行失败".to_string()),
                ))
            };
            let _ = entry.tx.send(outcome);
            true
        } else {
            false
        }
    }

    pub async fn call_node_rpc(
        &self,
        store: &MonitorStore,
        node_id_or_name: &str,
        method: &str,
        params: Value,
        timeout_ms: u64,
    ) -> std::result::Result<Value, FleetRpcError> {
        let Some(node) = store
            .find_paired_node(node_id_or_name)
            .map_err(FleetRpcError::Store)?
        else {
            return Err(FleetRpcError::NotFound(node_id_or_name.to_string()));
        };
        let tx = {
            let streams = self.rpc_streams.read().await;
            streams
                .get(&node.id)
                .map(|e| e.tx.clone())
                .ok_or_else(|| FleetRpcError::Offline(node.name.clone()))?
        };

        let req_id = format!(
            "rpc-{}-{}",
            Utc::now().timestamp_millis(),
            hex::encode(random_bytes(4))
        );
        let (resp_tx, resp_rx) = oneshot::channel();
        self.pending_rpc.lock().await.insert(
            req_id.clone(),
            PendingRpc {
                node_id: node.id.clone(),
                tx: resp_tx,
            },
        );

        let send_res = tx.send(RpcStreamMsg::Request(RpcRequest {
            id: req_id.clone(),
            method: method.to_string(),
            params,
        }));
        if send_res.is_err() {
            self.pending_rpc.lock().await.remove(&req_id);
            return Err(FleetRpcError::Offline(node.name));
        }

        match tokio::time::timeout(Duration::from_millis(timeout_ms), resp_rx).await {
            Ok(Ok(Ok(val))) => Ok(val),
            Ok(Ok(Err((kind, message)))) => Err(FleetRpcError::Remote { kind, message }),
            Ok(Err(_)) => {
                self.pending_rpc.lock().await.remove(&req_id);
                Err(FleetRpcError::Offline(node.name))
            }
            Err(_) => {
                self.pending_rpc.lock().await.remove(&req_id);
                Err(FleetRpcError::Timeout {
                    node_name: node.name,
                    method: method.to_string(),
                    timeout_ms,
                })
            }
        }
    }
}
