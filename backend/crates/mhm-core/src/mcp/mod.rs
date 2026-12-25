mod calls;
mod resources;
mod tools;

use anyhow::Result;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use crate::app::context::AppContext;
use crate::app::error::AppError;
use crate::mcp::calls::handle_mcp_tool_call;
use crate::mcp::resources::{build_prompt_messages, mcp_prompts, mcp_resources, read_mcp_resource};
use crate::mcp::tools::mcp_tools;
use crate::version::APP_VERSION;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpScope {
    Admin,
    Readonly,
}

#[derive(Debug, Clone)]
pub struct McpRpcError {
    pub code: i32,
    pub message: String,
}

impl McpRpcError {
    pub(super) fn new(code: i32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl From<anyhow::Error> for McpRpcError {
    fn from(err: anyhow::Error) -> Self {
        Self::new(-32603, err.to_string())
    }
}

impl From<AppError> for McpRpcError {
    fn from(err: AppError) -> Self {
        Self::new(-32603, err.to_string())
    }
}

pub(super) const WRITE_TOOLS: &[&str] = &[
    "upsert_service",
    "add_service",
    "remove_service",
    "manage_log_source",
    "add_log_source",
    "update_alert_rule",
    "send_test_alert",
];

pub async fn process_jsonrpc_message(
    ctx: &AppContext,
    req: Value,
    scope: McpScope,
) -> Option<Value> {
    if !req.is_object() {
        return Some(json!({
            "jsonrpc": "2.0",
            "id": Value::Null,
            "error": { "code": -32600, "message": "Invalid Request" }
        }));
    }
    let id = req.get("id").cloned().unwrap_or(Value::Null);
    if id.is_null() {
        // Notification expects no response
        return None;
    }
    let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
    let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

    let result: std::result::Result<Value, McpRpcError> = match method {
        "initialize" => {
            let proto = params
                .get("protocolVersion")
                .and_then(|v| v.as_str())
                .unwrap_or("2025-03-26");
            Ok(json!({
                "protocolVersion": proto,
                "capabilities": { "tools": {}, "prompts": {}, "resources": {} },
                "serverInfo": { "name": "mac-host-monitor", "version": APP_VERSION }
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => {
            let tools: Vec<Value> = mcp_tools()
                .into_iter()
                .filter(|t| scope == McpScope::Admin || t.annotations.read_only_hint)
                .map(|t| t.to_json())
                .collect();
            Ok(json!({ "tools": tools }))
        }
        "tools/call" => {
            let tool_name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let tool_args = params
                .get("arguments")
                .filter(|v| v.is_object())
                .cloned()
                .unwrap_or_else(|| json!({}));
            match handle_mcp_tool_call(ctx, tool_name, &tool_args, scope).await {
                Ok(data) => Ok(json!({
                    "content": [{
                        "type": "text",
                        "text": serde_json::to_string_pretty(&data).unwrap_or_else(|_| "{}".to_string()),
                    }],
                    "isError": false,
                })),
                Err(e) if e.code == -32603 => Ok(json!({
                    "content": [{
                        "type": "text",
                        "text": json!({ "error": e.message }).to_string(),
                    }],
                    "isError": true,
                })),
                Err(e) => Err(e),
            }
        }
        "prompts/list" => Ok(json!({ "prompts": mcp_prompts() })),
        "prompts/get" => {
            let p_name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let p_args = params
                .get("arguments")
                .filter(|v| v.is_object())
                .cloned()
                .unwrap_or_else(|| json!({}));
            build_prompt_messages(p_name, &p_args)
        }
        "resources/list" => Ok(json!({ "resources": mcp_resources() })),
        "resources/read" => {
            let uri = params.get("uri").and_then(|v| v.as_str()).unwrap_or("");
            read_mcp_resource(ctx, uri).await
        }
        other => Err(McpRpcError::new(
            -32601,
            format!("Method not found: {other}"),
        )),
    };

    match result {
        Ok(res) => Some(json!({ "jsonrpc": "2.0", "id": id, "result": res })),
        Err(err) => Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": err.code, "message": err.message },
        })),
    }
}

pub async fn run_mcp_stdio_server(ctx: AppContext) -> Result<()> {
    let stdin = tokio::io::stdin();
    let mut stdout = tokio::io::stdout();
    let mut lines = BufReader::new(stdin).lines();

    while let Some(line) = lines.next_line().await? {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(req) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if let Some(resp) = process_jsonrpc_message(&ctx, req, McpScope::Admin).await {
            let mut encoded = serde_json::to_string(&resp)?;
            encoded.push('\n');
            stdout.write_all(encoded.as_bytes()).await?;
            stdout.flush().await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::MonitorStore;
    use std::path::Path;

    fn test_ctx(dir: &Path) -> AppContext {
        let cfg = crate::config::test_config(dir);
        let store = MonitorStore::open(&cfg.data_dir).unwrap();
        AppContext::standalone(cfg, store)
    }

    #[tokio::test]
    async fn mcp_protocol_counts_and_guardrails() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_ctx(dir.path());

        let init = process_jsonrpc_message(
            &ctx,
            json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-03-26" } }),
            McpScope::Admin,
        )
        .await
        .unwrap();
        assert_eq!(init["result"]["serverInfo"]["name"], "mac-host-monitor");

        assert!(process_jsonrpc_message(
            &ctx,
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
            McpScope::Admin,
        )
        .await
        .is_none());

        let ping = process_jsonrpc_message(
            &ctx,
            json!({ "jsonrpc": "2.0", "id": 2, "method": "ping" }),
            McpScope::Readonly,
        )
        .await
        .unwrap();
        assert_eq!(ping["result"], json!({}));

        let admin_tools = process_jsonrpc_message(
            &ctx,
            json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/list" }),
            McpScope::Admin,
        )
        .await
        .unwrap();
        assert_eq!(admin_tools["result"]["tools"].as_array().unwrap().len(), 20);

        let ro_tools = process_jsonrpc_message(
            &ctx,
            json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/list" }),
            McpScope::Readonly,
        )
        .await
        .unwrap();
        assert_eq!(ro_tools["result"]["tools"].as_array().unwrap().len(), 15);

        let prompts = process_jsonrpc_message(
            &ctx,
            json!({ "jsonrpc": "2.0", "id": 5, "method": "prompts/list" }),
            McpScope::Admin,
        )
        .await
        .unwrap();
        assert_eq!(prompts["result"]["prompts"].as_array().unwrap().len(), 3);

        let p_get = process_jsonrpc_message(
            &ctx,
            json!({ "jsonrpc": "2.0", "id": 6, "method": "prompts/get", "params": { "name": "triage-service", "arguments": { "service": "api" } } }),
            McpScope::Admin,
        )
        .await
        .unwrap();
        assert!(p_get["result"]["messages"][0]["content"]["text"]
            .as_str()
            .unwrap()
            .contains("api"));

        let resources = process_jsonrpc_message(
            &ctx,
            json!({ "jsonrpc": "2.0", "id": 7, "method": "resources/list" }),
            McpScope::Admin,
        )
        .await
        .unwrap();
        assert_eq!(
            resources["result"]["resources"].as_array().unwrap().len(),
            4
        );

        let r_read = process_jsonrpc_message(
            &ctx,
            json!({ "jsonrpc": "2.0", "id": 8, "method": "resources/read", "params": { "uri": "monitor://nodes/list" } }),
            McpScope::Admin,
        )
        .await
        .unwrap();
        assert!(r_read["result"]["contents"][0]["text"].is_string());

        // Readonly scope rejects write tools with -32003
        let ro_deny = process_jsonrpc_message(
            &ctx,
            json!({ "jsonrpc": "2.0", "id": 9, "method": "tools/call", "params": { "name": "update_alert_rule", "arguments": { "id": "cpu_high", "enabled": false } } }),
            McpScope::Readonly,
        )
        .await
        .unwrap();
        assert_eq!(ro_deny["error"]["code"], -32003);

        // Remote mutation guardrail rejects non-local host with -32003
        let remote_deny = process_jsonrpc_message(
            &ctx,
            json!({ "jsonrpc": "2.0", "id": 10, "method": "tools/call", "params": { "name": "upsert_service", "arguments": { "name": "x", "host": "other-mac", "checks": [] } } }),
            McpScope::Admin,
        )
        .await
        .unwrap();
        assert_eq!(remote_deny["error"]["code"], -32003);

        let unknown_tool = process_jsonrpc_message(
            &ctx,
            json!({ "jsonrpc": "2.0", "id": 11, "method": "tools/call", "params": { "name": "does_not_exist", "arguments": {} } }),
            McpScope::Admin,
        )
        .await
        .unwrap();
        assert_eq!(unknown_tool["error"]["code"], -32601);

        let unknown_method = process_jsonrpc_message(
            &ctx,
            json!({ "jsonrpc": "2.0", "id": 12, "method": "foo/bar" }),
            McpScope::Admin,
        )
        .await
        .unwrap();
        assert_eq!(unknown_method["error"]["code"], -32601);

        // Guardrail also blocks host="all" and unknown host names
        for bad_host in ["all", "ghost-node"] {
            let deny = process_jsonrpc_message(
                &ctx,
                json!({
                    "jsonrpc": "2.0",
                    "id": 13,
                    "method": "tools/call",
                    "params": { "name": "upsert_service", "arguments": { "name": "x", "host": bad_host, "checks": [] } }
                }),
                McpScope::Admin,
            )
            .await
            .unwrap();
            assert_eq!(
                deny["error"]["code"], -32003,
                "expected -32003 for host={bad_host}"
            );
        }
    }
}
