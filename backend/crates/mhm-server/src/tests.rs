use axum::{http::header, Router};
use chrono::Utc;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Instant;

use mhm_core::alerts::engine::AlertEngine;
use mhm_core::app::context::{AppContext, HubRuntime, LocalRuntime};
use mhm_core::config::AppConfig;
use mhm_core::deploy::release::ReleaseWatcher;
use mhm_core::fleet::hub_ipc::ensure_hub_local_token;
use mhm_core::fleet::registry::NodeRegistry;
use mhm_core::fleet::{CompletePairingInput, RpcResponse, RpcStreamMsg};
use mhm_core::host::collector::LocalCollector;
use mhm_core::host::overview::HostOverview;
use mhm_core::services::scheduler::ProbeScheduler;
use mhm_core::store::MonitorStore;
use mhm_core::version::BuildMeta;

use crate::auth::AuthState;
use crate::router::{build_management_router, build_node_gateway_router};
use crate::state::AppState;

async fn spawn_router(router: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    format!("http://{}", addr)
}

fn make_test_state(dir: &std::path::Path, cfg: AppConfig) -> AppState {
    let meta = BuildMeta {
        version: "2.0.3".into(),
        tag: "v2.0.3".into(),
        commit: "test".into(),
        built_at: "".into(),
        source: "local-build".into(),
    };
    let _ = ensure_hub_local_token(&cfg.data_dir);
    let release_watcher = ReleaseWatcher::new(&cfg.data_dir, &meta);
    let store = MonitorStore::open(&cfg.data_dir).unwrap();
    let http = reqwest::Client::new();
    let alerts = AlertEngine::new(http.clone(), cfg.clone(), store.clone());
    let app = Arc::new(AppContext::hub(
        cfg,
        store,
        http,
        LocalRuntime {
            collector: LocalCollector::new(),
            probes: ProbeScheduler::new(),
        },
        HubRuntime {
            fleet: NodeRegistry::new(),
            alerts,
            boot_meta: meta,
        },
    ));
    AppState {
        app,
        release_watcher,
        auth: AuthState::default(),
        started_at: Instant::now(),
        web_dir: dir.to_path_buf(),
    }
}

fn make_test_config(dir: &std::path::Path) -> AppConfig {
    let mut cfg = AppConfig::with_dirs(dir.to_path_buf(), dir.join("data"));
    cfg.victoria_logs_url = "http://127.0.0.1:9".into();
    cfg.beszel_db_path = dir.join("beszel.db");
    cfg
}

struct TestServer {
    _dir: tempfile::TempDir,
    cfg: AppConfig,
    state: AppState,
    base: String,
    client: reqwest::Client,
}

impl TestServer {
    async fn spawn_management_with(
        configure: impl FnOnce(&std::path::Path, &mut AppConfig),
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = make_test_config(dir.path());
        configure(dir.path(), &mut cfg);
        let state = make_test_state(dir.path(), cfg.clone());
        let base = spawn_router(build_management_router(state.clone(), &[])).await;
        Self {
            _dir: dir,
            cfg,
            state,
            base,
            client: reqwest::Client::new(),
        }
    }

    async fn spawn_management() -> Self {
        Self::spawn_management_with(|_, _| {}).await
    }

    async fn spawn_gateway() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let cfg = make_test_config(dir.path());
        let state = make_test_state(dir.path(), cfg.clone());
        let base = spawn_router(build_node_gateway_router(state.clone())).await;
        Self {
            _dir: dir,
            cfg,
            state,
            base,
            client: reqwest::Client::new(),
        }
    }

    async fn pair_node(
        &self,
        name: &str,
        agent_version: Option<&str>,
    ) -> mhm_core::fleet::CompletePairingOutput {
        let issued = self
            .state
            .fleet()
            .create_pairing_token(self.state.store(), "http://127.0.0.1:8096", Some(15))
            .unwrap();
        self.state
            .fleet()
            .complete_pairing(
                &self.cfg,
                self.state.store(),
                CompletePairingInput {
                    token: issued.code,
                    name: Some(name.into()),
                    agent_version: agent_version.map(String::from),
                    ..Default::default()
                },
            )
            .await
            .unwrap()
    }

    fn seed_beszel_systems(&self, rows: &[(&str, &str, &str)]) {
        let conn = rusqlite::Connection::open(&self.cfg.beszel_db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS systems (id TEXT PRIMARY KEY, name TEXT NOT NULL, host TEXT NOT NULL, port TEXT NOT NULL, status TEXT, info TEXT, created TEXT NOT NULL DEFAULT '');",
        )
        .unwrap();
        for (id, name, host) in rows {
            conn.execute(
                "INSERT INTO systems (id, name, host, port, status, info, created) VALUES (?1, ?2, ?3, '45876', 'up', '{}', '2025-01-01 00:00:01Z')",
                rusqlite::params![id, name, host],
            )
            .unwrap();
        }
    }
}

#[tokio::test]
async fn node_gateway_isolates_non_node_routes() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = make_test_config(dir.path());
    let base = spawn_router(build_node_gateway_router(make_test_state(dir.path(), cfg))).await;
    let client = reqwest::Client::new();

    let ping = client
        .get(format!("{base}/api/node/ping"))
        .send()
        .await
        .unwrap();
    assert_eq!(ping.status(), 200);
    let body: Value = ping.json().await.unwrap();
    assert_eq!(body["role"], "node-gateway");

    let denied = client
        .get(format!("{base}/api/hosts"))
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), 404);

    let denied_nodes = client
        .get(format!("{base}/api/nodes"))
        .send()
        .await
        .unwrap();
    assert_eq!(denied_nodes.status(), 404);
}

#[tokio::test]
async fn cf_access_middleware_enforces_jwt_and_loopback_rules() {
    let srv = TestServer::spawn_management_with(|dir, cfg| {
            std::fs::write(
                &cfg.access_env_file,
                "CF_ACCESS_TEAM_DOMAIN=example.cloudflareaccess.com\nCF_ACCESS_AUD=test-aud-123\nCF_ACCESS_ENFORCE=true\n",
            )
            .unwrap();
            cfg.data_dir = dir.to_path_buf();
            cfg.victoria_logs_url = "http://127.0.0.1:9428".into();
        })
        .await;
    let base = &srv.base;
    let client = &srv.client;

    let health = client
        .get(format!("{base}/api/health"))
        .send()
        .await
        .unwrap();
    assert_eq!(health.status(), 200);

    let unauth = client
        .get(format!("{base}/api/hosts"))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), 401);

    let bad_jwt = client
        .get(format!("{base}/api/hosts"))
        .header("cf-access-jwt-assertion", "not-a-jwt")
        .send()
        .await
        .unwrap();
    assert_eq!(bad_jwt.status(), 403);

    let cf_internal = client
        .get(format!("{base}/api/internal/nodes"))
        .header("cf-ray", "abc123")
        .send()
        .await
        .unwrap();
    assert_eq!(cf_internal.status(), 403);
}

#[tokio::test]
async fn internal_ipc_enforces_token_and_readonly_rpc_allowlist() {
    let srv = TestServer::spawn_management().await;
    let token = ensure_hub_local_token(&srv.cfg.data_dir).unwrap();
    let base = &srv.base;
    let client = &srv.client;

    let no_tok = client
        .get(format!("{base}/api/internal/nodes"))
        .send()
        .await
        .unwrap();
    assert_eq!(no_tok.status(), 401);

    let cf_hdr = client
        .get(format!("{base}/api/internal/nodes"))
        .header("cf-ray", "xyz")
        .header("x-hub-local-token", &token)
        .send()
        .await
        .unwrap();
    assert_eq!(cf_hdr.status(), 403);

    let ok_nodes = client
        .get(format!("{base}/api/internal/nodes"))
        .header("x-hub-local-token", &token)
        .send()
        .await
        .unwrap();
    assert_eq!(ok_nodes.status(), 200);

    // /api/internal/nodes/overview now supports local (and any host)
    let ok_local_ov = client
        .get(format!("{base}/api/internal/nodes/overview?range=1h"))
        .header("x-hub-local-token", &token)
        .send()
        .await
        .unwrap();
    assert_eq!(ok_local_ov.status(), 200);
    let local_ov: HostOverview = ok_local_ov.json().await.unwrap();
    assert_eq!(local_ov.host.id, "local");
    assert!(local_ov.host.is_local);

    let forbidden_rpc = client
        .post(format!("{base}/api/internal/nodes/node-1/rpc"))
        .header("x-hub-local-token", &token)
        .json(&json!({ "method": "upsert_service", "params": {} }))
        .send()
        .await
        .unwrap();
    assert_eq!(forbidden_rpc.status(), 403);
}

#[tokio::test]
async fn streamable_http_mcp_enforces_tokens_scopes_and_batch() {
    let srv = TestServer::spawn_management().await;
    let mcp_file = srv.cfg.mcp_env_file.clone();
    let base = &srv.base;
    let client = &srv.client;

    // Disabled by default -> 404
    let off = client
        .post(format!("{base}/mcp"))
        .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }))
        .send()
        .await
        .unwrap();
    assert_eq!(off.status(), 404);

    // Enable admin & readonly tokens dynamically via mcp.env
    std::fs::write(
            &mcp_file,
            "MCP_HTTP_ENABLED=true\nMCP_API_TOKEN=adm_secret_123456\nMCP_READONLY_TOKEN=ro_secret_123456\n",
        )
        .unwrap();

    let get_res = client.get(format!("{base}/mcp")).send().await.unwrap();
    assert_eq!(get_res.status(), 405);
    assert_eq!(
        get_res.headers().get("allow").unwrap().to_str().unwrap(),
        "POST, DELETE"
    );

    let del_res = client.delete(format!("{base}/mcp")).send().await.unwrap();
    assert_eq!(del_res.status(), 204);

    let unauth = client
        .post(format!("{base}/mcp"))
        .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), 401);

    let bad_json = client
        .post(format!("{base}/mcp"))
        .bearer_auth("ro_secret_123456")
        .body("{not-json")
        .send()
        .await
        .unwrap();
    assert_eq!(bad_json.status(), 400);
    let bj: Value = bad_json.json().await.unwrap();
    assert_eq!(bj["error"]["code"], -32700);

    // Notification -> 202
    let notif = client
        .post(format!("{base}/mcp"))
        .bearer_auth("ro_secret_123456")
        .json(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
        .send()
        .await
        .unwrap();
    assert_eq!(notif.status(), 202);

    // Readonly batch: tools/list (15) + blocked write (-32003) + notification omitted
    let batch = client
            .post(format!("{base}/mcp"))
            .bearer_auth("ro_secret_123456")
            .json(&json!([
                { "jsonrpc": "2.0", "id": 1, "method": "tools/list" },
                { "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": { "name": "update_alert_rule", "arguments": { "id": "cpu_high" } } },
                { "jsonrpc": "2.0", "method": "notifications/initialized" }
            ]))
            .send()
            .await
            .unwrap();
    assert_eq!(batch.status(), 200);
    let b_arr: Vec<Value> = batch.json().await.unwrap();
    assert_eq!(b_arr.len(), 2);
    assert_eq!(b_arr[0]["result"]["tools"].as_array().unwrap().len(), 15);
    assert_eq!(b_arr[1]["error"]["code"], -32003);

    // Admin: 20 tools + remote mutation guardrail (-32003)
    let adm_tools = client
        .post(format!("{base}/mcp"))
        .bearer_auth("adm_secret_123456")
        .json(&json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/list" }))
        .send()
        .await
        .unwrap();
    assert_eq!(adm_tools.status(), 200);
    let at: Value = adm_tools.json().await.unwrap();
    assert_eq!(at["result"]["tools"].as_array().unwrap().len(), 20);

    let adm_remote = client
        .post(format!("{base}/mcp"))
        .bearer_auth("adm_secret_123456")
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": { "name": "remove_service", "arguments": { "id": "x", "host": "sub-mac" } }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(adm_remote.status(), 200);
    let ar: Value = adm_remote.json().await.unwrap();
    assert_eq!(ar["error"]["code"], -32003);
}

#[test]
fn normalizes_paired_node_status_strings() {
    use mhm_core::host::normalize_host_status;
    assert_eq!(normalize_host_status("online"), "up");
    assert_eq!(normalize_host_status("up"), "up");
    assert_eq!(normalize_host_status("offline"), "off");
    assert_eq!(normalize_host_status(""), "off");
}

#[tokio::test]
async fn phase3_services_and_alerts_routes_validate_and_persist() {
    let srv = TestServer::spawn_management().await;
    let base = &srv.base;
    let client = &srv.client;

    // PATCH /api/alerts/rules/{id} returns { rule: ... }
    let patched = client
        .patch(format!("{base}/api/alerts/rules/cpu_high"))
        .json(&json!({ "enabled": false, "threshold": 82.0 }))
        .send()
        .await
        .unwrap();
    assert_eq!(patched.status(), 200);
    let p_body: Value = patched.json().await.unwrap();
    assert_eq!(p_body["rule"]["id"], "cpu_high");
    assert_eq!(p_body["rule"]["enabled"], 0);
    assert_eq!(p_body["rule"]["threshold"], 82.0);

    // PATCH /api/alerts/rules/{id} returns 400 on out-of-range threshold / unsupported field, 404 on unknown id
    let bad_cpu = client
        .patch(format!("{base}/api/alerts/rules/cpu_high"))
        .json(&json!({ "threshold": 150.0 }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_cpu.status(), 400);

    let bad_node = client
        .patch(format!("{base}/api/alerts/rules/node_offline"))
        .json(&json!({ "threshold": 10.0 }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_node.status(), 400);

    let missing_rule = client
        .patch(format!("{base}/api/alerts/rules/no_such_rule"))
        .json(&json!({ "enabled": false }))
        .send()
        .await
        .unwrap();
    assert_eq!(missing_rule.status(), 404);

    // POST /api/services/test rejects empty definition
    let bad_test = client
        .post(format!("{base}/api/services/test"))
        .json(&json!({ "id": "empty", "name": "Empty" }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_test.status(), 400);

    // DELETE /api/services/{id} returns 404 on non-dropin service
    let bad_del = client
        .delete(format!("{base}/api/services/monitor-stack"))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_del.status(), 404);
}

#[tokio::test]
async fn node_update_status_route_handles_unknown_and_paired_nodes() {
    let srv = TestServer::spawn_management().await;
    let paired = srv.pair_node("air-test", Some("v1.3.1")).await;

    let base = &srv.base;
    let client = &srv.client;

    let missing = client
        .get(format!("{base}/api/nodes/nonexistent/update-status"))
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), 404);

    let ok_res = client
        .get(format!("{base}/api/nodes/{}/update-status", paired.node_id))
        .send()
        .await
        .unwrap();
    assert_eq!(ok_res.status(), 200);
    let body: Value = ok_res.json().await.unwrap();
    assert_eq!(body["nodeId"], paired.node_id);
    assert_eq!(body["nodeName"], "air-test");
    assert_eq!(body["agentVersion"], "v1.3.1");
    assert_eq!(body["rpcConnected"], false);
    assert_eq!(body["legacyNode"], false);
    assert!(body["job"].is_null());
}

#[tokio::test]
async fn web_services_routes_return_expected_status_codes_when_paired_node_offline() {
    let srv = TestServer::spawn_management().await;
    let paired = srv.pair_node("offline-mac", None).await;
    assert_eq!(paired.node_name, "offline-mac");

    let base = &srv.base;
    let client = &srv.client;

    // 1. Refresh -> 502 with unified {"error": ...}
    let refresh = client
        .post(format!("{base}/api/services/refresh?host=offline-mac"))
        .send()
        .await
        .unwrap();
    assert_eq!(refresh.status(), 502);
    let r_body: Value = refresh.json().await.unwrap();
    assert!(r_body["error"].as_str().is_some_and(|s| !s.is_empty()));

    // 2. Definitions -> 502 with unified {"error": ...}
    let defs = client
        .get(format!("{base}/api/services/definitions?host=offline-mac"))
        .send()
        .await
        .unwrap();
    assert_eq!(defs.status(), 502);
    let defs_body: Value = defs.json().await.unwrap();
    assert!(defs_body["error"].as_str().is_some_and(|s| !s.is_empty()));

    // 3. Discover -> 502 with unified {"error": ...}
    let disc = client
        .get(format!("{base}/api/services/discover?host=offline-mac"))
        .send()
        .await
        .unwrap();
    assert_eq!(disc.status(), 502);
    let disc_body: Value = disc.json().await.unwrap();
    assert!(disc_body["error"].as_str().is_some_and(|s| !s.is_empty()));

    // 4. Test -> 502
    let test_res = client
        .post(format!("{base}/api/services/test?host=offline-mac"))
        .json(&json!({
            "id": "demo",
            "name": "Demo",
            "checks": [{ "type": "tcp", "host": "127.0.0.1", "port": 80 }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(test_res.status(), 502);

    // 5. Upsert (save) -> 502 (upstream node offline)
    let save_res = client
        .post(format!("{base}/api/services?host=offline-mac"))
        .json(&json!({
            "id": "demo",
            "name": "Demo",
            "checks": [{ "type": "tcp", "host": "127.0.0.1", "port": 80 }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(save_res.status(), 502);

    // 6. Delete -> 502 (upstream node offline)
    let del_res = client
        .delete(format!("{base}/api/services/demo?host=offline-mac"))
        .send()
        .await
        .unwrap();
    assert_eq!(del_res.status(), 502);
}

#[tokio::test]
async fn web_save_nas_host_returns_all_services_and_paired_host_forwards_rpc() {
    let srv = TestServer::spawn_management().await;
    std::fs::create_dir_all(&srv.cfg.config_dir).unwrap();
    srv.seed_beszel_systems(&[("bz-nas", "nas-linux", "192.168.1.99")]);
    std::fs::write(
        srv.cfg.config_dir.join("services.yaml"),
        r#"
interval_seconds: 30
services:
  - id: local-existing
    name: Local Existing
    host: local
    group: host
    checks:
      - type: tcp
        host: 127.0.0.1
        port: 1
"#,
    )
    .unwrap();

    // Pair an online sub-node with a mock RPC responder that records upsert_service
    let paired = srv.pair_node("Sub-Mac", None).await;
    let (sid, mut rx) = srv.state.fleet().register_rpc_stream(&paired.node_id).await;
    let fleet_c = Arc::clone(srv.state.fleet());
    let node_id_c = paired.node_id.clone();
    let seen_methods = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let seen_c = Arc::clone(&seen_methods);
    let responder = tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            if let RpcStreamMsg::Request(req) = msg {
                seen_c.lock().unwrap().push(req.method.clone());
                fleet_c
                    .resolve_rpc_result(
                        &node_id_c,
                        RpcResponse {
                            id: req.id,
                            ok: true,
                            result: Some(json!({
                                "saved": req.params,
                                "services": [{
                                    "id": "sub-api",
                                    "name": "Sub API",
                                    "host": "Sub-Mac",
                                    "group": "host",
                                    "status": "up",
                                    "latencyMs": 3,
                                    "summary": "ok",
                                    "layers": [],
                                    "logService": "all",
                                    "source": "dropin",
                                    "editable": true,
                                    "checkedAt": Utc::now().timestamp_millis(),
                                    "uptime24h": 100.0,
                                    "strip": []
                                }]
                            })),
                            error: None,
                            error_kind: None,
                        },
                    )
                    .await;
            }
        }
    });

    let base = &srv.base;
    let client = &srv.client;

    // 1. Body host = NAS ("nas-linux"), empty ?host= -> saves locally and returns ALL services (including local-existing!)
    let nas_save = client
        .post(format!("{base}/api/services"))
        .json(&json!({
            "id": "nas-smb",
            "name": "NAS SMB",
            "host": "nas-linux",
            "checks": [{ "type": "tcp", "host": "127.0.0.1", "port": 1 }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(nas_save.status(), 200);
    let nas_body: Value = nas_save.json().await.unwrap();
    let svcs = nas_body["services"].as_array().unwrap();
    assert!(
        svcs.iter().any(|s| s["id"] == "local-existing"),
        "saving NAS service without ?host= must return all services, got {:?}",
        svcs
    );
    assert!(svcs.iter().any(|s| s["id"] == "nas-smb"));

    // 2. Body host = paired sub-node ("Sub-Mac"), empty ?host= -> forwards via RPC
    let sub_save = client
        .post(format!("{base}/api/services"))
        .json(&json!({
            "id": "sub-api",
            "name": "Sub API",
            "host": "Sub-Mac",
            "checks": [{ "type": "tcp", "host": "127.0.0.1", "port": 8080 }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(sub_save.status(), 200);
    assert!(seen_methods
        .lock()
        .unwrap()
        .iter()
        .any(|m| m == "upsert_service"));

    srv.state
        .fleet()
        .unregister_rpc_stream(&paired.node_id, &sid)
        .await;
    responder.abort();
}

#[tokio::test]
async fn recommended_hub_urls_match_across_nodes_pair_and_onboarding() {
    use mhm_core::models::MachineMeta;

    let srv = TestServer::spawn_management().await;
    let base = &srv.base;
    let client = &srv.client;

    // Case 1: Tailscale + LAN -> prefers Tailscale
    srv.state
        .collector()
        .set_meta(MachineMeta {
            hostname: "hub".into(),
            tailscale_ip: "100.64.0.9".into(),
            lan_ip: "192.168.1.50".into(),
            ..Default::default()
        })
        .await;
    let nodes1: Value = client
        .get(format!("{base}/api/nodes"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        nodes1["gateway"]["recommendedUrl"],
        "http://100.64.0.9:8096"
    );
    let pair1: Value = client
        .post(format!("{base}/api/nodes/pair"))
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(pair1["hubUrl"], "http://100.64.0.9:8096");
    let onb1: Value = client
        .get(format!("{base}/api/nodes/onboarding"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(onb1["hubIp"], "100.64.0.9");
    assert_eq!(onb1["recommendedGatewayUrl"], "http://100.64.0.9:8096");

    // Case 2: LAN only -> uses LAN IP
    srv.state
        .collector()
        .set_meta(MachineMeta {
            hostname: "hub".into(),
            tailscale_ip: String::new(),
            lan_ip: "192.168.1.50".into(),
            ..Default::default()
        })
        .await;
    let nodes2: Value = client
        .get(format!("{base}/api/nodes"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        nodes2["gateway"]["recommendedUrl"],
        "http://192.168.1.50:8096"
    );
    let pair2: Value = client
        .post(format!("{base}/api/nodes/pair"))
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(pair2["hubUrl"], "http://192.168.1.50:8096");
    let onb2: Value = client
        .get(format!("{base}/api/nodes/onboarding"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(onb2["hubIp"], "192.168.1.50");
    assert_eq!(onb2["recommendedGatewayUrl"], "http://192.168.1.50:8096");
    assert_eq!(onb2["nodeGatewayPort"], 8096);

    // Case 3: Gateway disabled -> all three endpoints recommend management port
    let srv_no_gw = TestServer::spawn_management_with(|_, cfg| {
        cfg.port = 18095;
        cfg.gateway_port = 18096;
        cfg.gateway_enabled = false;
    })
    .await;
    srv_no_gw
        .state
        .collector()
        .set_meta(MachineMeta {
            hostname: "hub".into(),
            lan_ip: "192.168.1.50".into(),
            ..Default::default()
        })
        .await;
    let nodes3: Value = srv_no_gw
        .client
        .get(format!("{}/api/nodes", srv_no_gw.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        nodes3["gateway"]["recommendedUrl"],
        "http://192.168.1.50:18095"
    );
    let pair3: Value = srv_no_gw
        .client
        .post(format!("{}/api/nodes/pair", srv_no_gw.base))
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(pair3["hubUrl"], "http://192.168.1.50:18095");
    let onb3: Value = srv_no_gw
        .client
        .get(format!("{}/api/nodes/onboarding", srv_no_gw.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(onb3["nodeGatewayPort"], 18095);
    assert_eq!(onb3["recommendedGatewayUrl"], "http://192.168.1.50:18095");

    // Case 4: Neither -> 127.0.0.1 for recommended URLs, <HUB_IP> for onboarding hubIp
    srv.state
        .collector()
        .set_meta(MachineMeta {
            hostname: "hub".into(),
            tailscale_ip: String::new(),
            lan_ip: String::new(),
            ..Default::default()
        })
        .await;
    let nodes3: Value = client
        .get(format!("{base}/api/nodes"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(nodes3["gateway"]["recommendedUrl"], "http://127.0.0.1:8096");
    let pair3: Value = client
        .post(format!("{base}/api/nodes/pair"))
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(pair3["hubUrl"], "http://127.0.0.1:8096");
    let onb3: Value = client
        .get(format!("{base}/api/nodes/onboarding"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(onb3["hubIp"], "<HUB_IP>");
    assert_eq!(onb3["recommendedGatewayUrl"], "http://127.0.0.1:8096");
}

#[tokio::test]
async fn node_gateway_authenticator_enforces_bearer_before_body_parsing() {
    let srv = TestServer::spawn_gateway().await;
    let paired = srv.pair_node("auth-mac", None).await;

    let url = format!("{}/api/node/telemetry", srv.base);

    // 1. Missing token -> 401
    let r_missing = srv.client.post(&url).json(&json!({})).send().await.unwrap();
    assert_eq!(r_missing.status(), 401);
    let b_missing: Value = r_missing.json().await.unwrap();
    assert_eq!(b_missing["error"], "Unauthorized node token");

    // 2. Wrong token -> 401
    let r_wrong = srv
        .client
        .post(&url)
        .header(header::AUTHORIZATION, "Bearer wrong-token")
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(r_wrong.status(), 401);

    // 3. Wrong token + invalid JSON body -> still 401 (auth runs before Json extractor!)
    let r_wrong_bad_body = srv
        .client
        .post(&url)
        .header(header::AUTHORIZATION, "Bearer wrong-token")
        .header(header::CONTENT_TYPE, "application/json")
        .body("{not valid json")
        .send()
        .await
        .unwrap();
    assert_eq!(r_wrong_bad_body.status(), 401);

    // 4. Valid token -> 200
    let r_ok = srv
        .client
        .post(&url)
        .header(
            header::AUTHORIZATION,
            format!("Bearer {}", paired.node_token),
        )
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(r_ok.status(), 200);
    let b_ok: Value = r_ok.json().await.unwrap();
    assert_eq!(b_ok["ok"], true);
}

#[tokio::test]
async fn alerts_endpoint_returns_500_when_alert_events_read_fails() {
    let srv = TestServer::spawn_management().await;
    let status = std::process::Command::new("sqlite3")
        .arg(srv.cfg.data_dir.join("monitor.db"))
        .arg("DROP TABLE alert_events;")
        .status()
        .expect("sqlite3 must run");
    assert!(status.success());

    let resp = srv
        .client
        .get(format!("{}/api/alerts", srv.base))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 500);
    let body: Value = resp.json().await.unwrap();
    assert!(body.get("error").and_then(|v| v.as_str()).is_some());
}

#[tokio::test]
async fn web_app_error_status_codes_nas_services_interval_floor_and_sse_unknown_host() {
    use futures_util::StreamExt;

    let srv = TestServer::spawn_management().await;
    std::fs::create_dir_all(&srv.cfg.config_dir).unwrap();
    // Write interval_seconds=5 (must floor to 15) and seed Beszel NAS "nas-box"
    std::fs::write(
        srv.cfg.config_dir.join("services.yaml"),
        "interval_seconds: 5\nservices: []\n",
    )
    .unwrap();
    srv.seed_beszel_systems(&[("bz-nas", "nas-box", "192.168.1.99")]);
    srv.state
        .probes()
        .refresh_now(srv.state.http(), srv.state.config(), srv.state.store())
        .await;

    let base = &srv.base;
    let client = &srv.client;

    // 1. GET /api/services exposes real effective intervalSeconds=15 and configIssues=[]
    let svcs_ok = client
        .get(format!("{base}/api/services"))
        .send()
        .await
        .unwrap();
    assert_eq!(svcs_ok.status(), 200);
    let svcs_body: Value = svcs_ok.json().await.unwrap();
    assert_eq!(svcs_body["intervalSeconds"], 15);
    assert_eq!(svcs_body["configIssues"], json!([]));

    // 2. Unknown host -> 404 across overview, containers, services, definitions, discover, refresh
    for path in [
        "/api/overview?host=no-such-host",
        "/api/containers?host=no-such-host",
        "/api/services?host=no-such-host",
        "/api/services/definitions?host=no-such-host",
        "/api/services/discover?host=no-such-host",
    ] {
        let r = client.get(format!("{base}{path}")).send().await.unwrap();
        assert_eq!(r.status(), 404, "GET {path} should return 404");
        let b: Value = r.json().await.unwrap();
        assert!(b["error"]
            .as_str()
            .unwrap_or("")
            .contains("未找到主机：no-such-host"));
    }
    let r_ref = client
        .post(format!("{base}/api/services/refresh?host=no-such-host"))
        .send()
        .await
        .unwrap();
    assert_eq!(r_ref.status(), 404);

    // 3. host=all on single-host overview -> 400
    let r_all = client
        .get(format!("{base}/api/overview?host=all"))
        .send()
        .await
        .unwrap();
    assert_eq!(r_all.status(), 400);
    let b_all: Value = r_all.json().await.unwrap();
    assert!(b_all["error"]
        .as_str()
        .unwrap_or("")
        .contains("此操作需要指定一台主机"));

    // 4. NAS unsupported discover -> 400; NAS save defaults empty host to "nas-box"; definitions filters to "nas-box"
    let r_nas_disc = client
        .get(format!("{base}/api/services/discover?host=nas-box"))
        .send()
        .await
        .unwrap();
    assert_eq!(r_nas_disc.status(), 400);

    let r_nas_save = client
        .post(format!("{base}/api/services?host=nas-box"))
        .json(&json!({
            "id": "nas-web",
            "name": "NAS Web",
            "host": "",
            "checks": [{ "type": "tcp", "host": "127.0.0.1", "port": 1 }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r_nas_save.status(), 200);
    let b_nas_save: Value = r_nas_save.json().await.unwrap();
    assert_eq!(b_nas_save["saved"]["host"], "nas-box");

    let r_nas_defs = client
        .get(format!("{base}/api/services/definitions?host=nas-box"))
        .send()
        .await
        .unwrap();
    assert_eq!(r_nas_defs.status(), 200);
    let b_nas_defs: Value = r_nas_defs.json().await.unwrap();
    assert_eq!(b_nas_defs["interval_seconds"], 15);
    assert_eq!(b_nas_defs["configIssues"], json!([]));
    assert_eq!(b_nas_defs["definitions"].as_array().unwrap().len(), 1);
    assert_eq!(b_nas_defs["definitions"][0]["id"], "nas-web");

    // 5. SSE /api/stream?host=no-such-host stays open and pushes version & nodes without overview
    let sse = client
        .get(format!("{base}/api/stream?host=no-such-host"))
        .send()
        .await
        .unwrap();
    assert_eq!(sse.status(), 200);
    let mut stream = sse.bytes_stream();
    let mut buf = String::new();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(Ok(chunk))) =
            tokio::time::timeout(std::time::Duration::from_millis(500), stream.next()).await
        {
            buf.push_str(&String::from_utf8_lossy(&chunk));
            if buf.contains("event: version") && buf.contains("event: nodes") {
                break;
            }
        }
    }
    assert!(
        buf.contains("event: version"),
        "SSE must push version event, got: {buf}"
    );
    assert!(
        buf.contains("event: nodes"),
        "SSE must push nodes event, got: {buf}"
    );
    assert!(
        !buf.contains("event: overview"),
        "SSE must NOT push overview event for unknown host, got: {buf}"
    );
}

#[tokio::test]
async fn node_management_rpc_error_kinds_logs_and_invalid_json_bodies() {
    use mhm_core::fleet::RpcErrorKind;

    let srv = TestServer::spawn_management().await;
    let base = &srv.base;
    let client = &srv.client;
    let token = ensure_hub_local_token(&srv.cfg.data_dir).unwrap();

    let offline = srv.pair_node("off-node", None).await;
    let online = srv.pair_node("on-node", None).await;

    // 1. Rotate token / trigger update / unpair / update-status / internal IPC on missing node -> 404 + Chinese
    for (method, path) in [
        ("POST", "/api/nodes/no-such-node/rotate-token"),
        ("POST", "/api/nodes/no-such-node/update"),
        ("DELETE", "/api/nodes/no-such-node"),
        ("GET", "/api/nodes/no-such-node/update-status"),
    ] {
        let req = match method {
            "POST" => client.post(format!("{base}{path}")),
            "DELETE" => client.delete(format!("{base}{path}")),
            _ => client.get(format!("{base}{path}")),
        };
        let r = req.send().await.unwrap();
        assert_eq!(r.status(), 404, "{method} {path} should return 404");
        let b: Value = r.json().await.unwrap();
        assert!(
            b["error"]
                .as_str()
                .unwrap_or("")
                .contains("未找到已配对的子节点"),
            "{method} {path} error={b}"
        );
    }
    let int_404 = client
        .get(format!(
            "{base}/api/internal/nodes/services?host=no-such-node"
        ))
        .header("x-hub-local-token", &token)
        .send()
        .await
        .unwrap();
    assert_eq!(int_404.status(), 404);
    let int_body: Value = int_404.json().await.unwrap();
    assert!(int_body["error"]
        .as_str()
        .unwrap_or("")
        .contains("未找到已配对的子节点"));

    // 2. Trigger update on offline node -> 502 + Chinese
    let upd_off = client
        .post(format!("{base}/api/nodes/{}/update", offline.node_id))
        .send()
        .await
        .unwrap();
    assert_eq!(upd_off.status(), 502);
    let upd_off_body: Value = upd_off.json().await.unwrap();
    assert!(upd_off_body["error"]
        .as_str()
        .unwrap_or("")
        .contains("离线"));

    // 3. New sub-node returning errorKind=invalid_input -> 400; old sub-node omitting errorKind -> 502
    let (sid, mut rx) = srv.state.fleet().register_rpc_stream(&online.node_id).await;
    let fleet_c = Arc::clone(srv.state.fleet());
    let id_c = online.node_id.clone();
    let responder = tokio::spawn(async move {
        let mut idx = 0usize;
        while let Some(RpcStreamMsg::Request(req)) = rx.recv().await {
            let kind = if idx == 0 {
                Some(RpcErrorKind::InvalidInput)
            } else {
                None
            };
            idx += 1;
            fleet_c
                .resolve_rpc_result(
                    &id_c,
                    RpcResponse {
                        id: req.id,
                        ok: false,
                        result: None,
                        error: Some("服务至少需要一个检查".into()),
                        error_kind: kind,
                    },
                )
                .await;
        }
    });

    let new_node_400 = client
        .post(format!("{base}/api/services?host=on-node"))
        .json(&json!({ "id": "bad", "name": "Bad", "checks": [] }))
        .send()
        .await
        .unwrap();
    assert_eq!(new_node_400.status(), 400);

    let old_node_502 = client
        .post(format!("{base}/api/services?host=on-node"))
        .json(&json!({ "id": "bad", "name": "Bad", "checks": [] }))
        .send()
        .await
        .unwrap();
    assert_eq!(old_node_502.status(), 502);

    srv.state
        .fleet()
        .unregister_rpc_stream(&online.node_id, &sid)
        .await;
    responder.abort();

    // 4. Unreachable VictoriaLogs -> 502 + Chinese
    let vl_err = client
        .get(format!("{base}/api/logs/query?since=1h"))
        .send()
        .await
        .unwrap();
    assert_eq!(vl_err.status(), 502);
    let vl_body: Value = vl_err.json().await.unwrap();
    assert!(vl_body["error"]
        .as_str()
        .unwrap_or("")
        .contains("无法连接日志库 VictoriaLogs"));

    // 5. Invalid JSON bodies across required & optional JSON routes return 400 + Chinese JSON error
    for (method, path, body, with_ct) in [
        ("PATCH", "/api/alerts/rules/cpu_high", "not-json", true),
        ("POST", "/api/update/start", "not-json", true),
        ("POST", "/api/alerts/test", "{", true),
        ("POST", "/api/alerts/test", "[]", true),
        ("POST", "/api/alerts/test", "\"x\"", false),
        ("POST", "/api/nodes/pair", "{", true),
        ("POST", "/api/nodes/pair", "[]", false),
        ("POST", "/api/nodes/pair", "\"x\"", true),
        ("POST", "/api/services", "{", false),
        ("POST", "/api/services/test", "[]", true),
    ] {
        let mut req = match method {
            "PATCH" => client.patch(format!("{base}{path}")),
            _ => client.post(format!("{base}{path}")),
        };
        if with_ct {
            req = req.header(header::CONTENT_TYPE, "application/json");
        }
        let resp = req.body(body).send().await.unwrap();
        assert_eq!(
            resp.status(),
            400,
            "{method} {path} body={body:?} must return 400"
        );
        let val: Value = resp.json().await.unwrap();
        assert_eq!(val["error"], "无效的 JSON 请求体");
    }

    // Optional JSON routes still accept missing body and empty-string body using defaults
    for path in ["/api/alerts/test", "/api/nodes/pair"] {
        let r_none = client.post(format!("{base}{path}")).send().await.unwrap();
        assert!(
            r_none.status().is_success(),
            "{path} without body: {}",
            r_none.status()
        );
        let r_empty = client
            .post(format!("{base}{path}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body("")
            .send()
            .await
            .unwrap();
        assert!(
            r_empty.status().is_success(),
            "{path} with empty body: {}",
            r_empty.status()
        );
    }
}

#[tokio::test]
async fn origin_check_middleware_enforces_all_csrf_rules_and_exemptions() {
    // 1. Default management server (empty CORS_ORIGINS)
    let srv = TestServer::spawn_management().await;
    let base = &srv.base;
    let client = &srv.client;

    // Safe methods (GET / HEAD) pass even with cross-site Origin or Sec-Fetch-Site: cross-site
    let get_cross = client
        .get(format!("{base}/api/health"))
        .header(header::ORIGIN, "https://evil.example.com")
        .header("sec-fetch-site", "cross-site")
        .send()
        .await
        .unwrap();
    assert_eq!(get_cross.status(), 200);

    // Same-origin POST (Origin matches Host) -> allowed (reaches handler, returns 200)
    let same_origin = client
        .post(format!("{base}/api/alerts/test"))
        .header(header::ORIGIN, base.as_str())
        .send()
        .await
        .unwrap();
    assert_eq!(same_origin.status(), 200);

    // Cross-origin port mismatch -> 403 + Chinese error mentioning CORS_ORIGINS
    let wrong_port = client
        .post(format!("{base}/api/alerts/test"))
        .header(header::ORIGIN, "http://127.0.0.1:3000")
        .send()
        .await
        .unwrap();
    assert_eq!(wrong_port.status(), 403);
    let wp_body: Value = wrong_port.json().await.unwrap();
    let wp_err = wp_body["error"].as_str().unwrap_or("");
    assert!(wp_err.contains("拒绝跨站写请求"));
    assert!(wp_err.contains("CORS_ORIGINS=https://你的域名"));

    // Origin: null -> always 403
    let null_origin = client
        .post(format!("{base}/api/alerts/test"))
        .header(header::ORIGIN, "null")
        .send()
        .await
        .unwrap();
    assert_eq!(null_origin.status(), 403);
    let null_body: Value = null_origin.json().await.unwrap();
    assert!(null_body["error"].as_str().unwrap_or("").contains("null"));

    // No Origin + Sec-Fetch-Site: cross-site -> 403
    let sfs_cross = client
        .post(format!("{base}/api/alerts/test"))
        .header("sec-fetch-site", "cross-site")
        .send()
        .await
        .unwrap();
    assert_eq!(sfs_cross.status(), 403);
    let sfs_body: Value = sfs_cross.json().await.unwrap();
    assert!(sfs_body["error"]
        .as_str()
        .unwrap_or("")
        .contains("cross-site"));

    // No Origin + Sec-Fetch-Site: same-origin -> allowed
    let sfs_same = client
        .post(format!("{base}/api/alerts/test"))
        .header("sec-fetch-site", "same-origin")
        .send()
        .await
        .unwrap();
    assert_eq!(sfs_same.status(), 200);

    // No Origin & no Sec-Fetch-Site (curl/CLI) -> allowed
    let no_headers = client
        .post(format!("{base}/api/alerts/test"))
        .send()
        .await
        .unwrap();
    assert_eq!(no_headers.status(), 200);

    // Reverse proxy: HTTPS Origin + X-Forwarded-Host without explicit :443 (default port normalized) + case insensitivity
    let xfh_https = client
        .post(format!("{base}/api/alerts/test"))
        .header(header::ORIGIN, "https://MON.Example.COM")
        .header("x-forwarded-host", "mon.example.com, proxy.internal")
        .send()
        .await
        .unwrap();
    assert_eq!(xfh_https.status(), 200);

    // Reverse proxy: explicit :443 matches bare X-Forwarded-Host
    let xfh_443 = client
        .post(format!("{base}/api/alerts/test"))
        .header(header::ORIGIN, "https://mon.example.com:443")
        .header("x-forwarded-host", "mon.example.com")
        .send()
        .await
        .unwrap();
    assert_eq!(xfh_443.status(), 200);

    // IPv6 canonicalization + port matching via X-Forwarded-Host
    let ipv6_ok = client
        .post(format!("{base}/api/alerts/test"))
        .header(header::ORIGIN, "http://[::1]:8095")
        .header("x-forwarded-host", "[0:0::1]:8095")
        .send()
        .await
        .unwrap();
    assert_eq!(ipv6_ok.status(), 200);

    let ipv6_https_ok = client
        .post(format!("{base}/api/alerts/test"))
        .header(header::ORIGIN, "https://[2001:DB8::1]")
        .header("x-forwarded-host", "[2001:0db8::1]:443")
        .send()
        .await
        .unwrap();
    assert_eq!(ipv6_https_ok.status(), 200);

    let ipv6_bad_port = client
        .post(format!("{base}/api/alerts/test"))
        .header(header::ORIGIN, "http://[::1]:3000")
        .header("x-forwarded-host", "[::1]:8095")
        .send()
        .await
        .unwrap();
    assert_eq!(ipv6_bad_port.status(), 403);

    // Exempt paths on management router: /mcp, /api/internal/*, /api/node/*, /api/nodes/pair/complete
    // (must NOT return 403 from origin middleware; instead hit their own auth/validation -> 401/400/404)
    let mcp_cross = client
        .post(format!("{base}/mcp"))
        .header(header::ORIGIN, "https://evil.example.com")
        .json(&json!({"jsonrpc":"2.0","id":1,"method":"ping"}))
        .send()
        .await
        .unwrap();
    assert_ne!(mcp_cross.status(), 403);

    let internal_cross = client
        .post(format!("{base}/api/internal/nodes/n1/rpc"))
        .header(header::ORIGIN, "null")
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(internal_cross.status(), 401);

    let node_tel_cross = client
        .post(format!("{base}/api/node/telemetry"))
        .header(header::ORIGIN, "null")
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(node_tel_cross.status(), 401);

    let pair_complete_cross = client
        .post(format!("{base}/api/nodes/pair/complete"))
        .header(header::ORIGIN, "https://evil.example.com")
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_ne!(pair_complete_cross.status(), 403);

    // Dedicated node gateway port is unaffected by cross-site Origin
    let gw = TestServer::spawn_gateway().await;
    let gw_cross = gw
        .client
        .post(format!("{}/api/node/telemetry", gw.base))
        .header(header::ORIGIN, "null")
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(gw_cross.status(), 401);

    // 2. Explicit CORS_ORIGINS allowlist allows listed origin (with default-port normalization), rejects unlisted & null
    let dir_allow = tempfile::tempdir().unwrap();
    let cfg_allow = make_test_config(dir_allow.path());
    let st_allow = make_test_state(dir_allow.path(), cfg_allow);
    let base_allow = spawn_router(build_management_router(
        st_allow,
        &["https://dash.example.com".to_string()],
    ))
    .await;

    let allow_ok = client
        .post(format!("{base_allow}/api/alerts/test"))
        .header(header::ORIGIN, "https://DASH.example.com:443")
        .send()
        .await
        .unwrap();
    assert_eq!(allow_ok.status(), 200);

    let allow_other = client
        .post(format!("{base_allow}/api/alerts/test"))
        .header(header::ORIGIN, "https://other.example.com")
        .send()
        .await
        .unwrap();
    assert_eq!(allow_other.status(), 403);

    // 3. CORS_ORIGINS=* allows arbitrary non-null Origin, still rejects Origin: null
    let dir_star = tempfile::tempdir().unwrap();
    let cfg_star = make_test_config(dir_star.path());
    let st_star = make_test_state(dir_star.path(), cfg_star);
    let base_star = spawn_router(build_management_router(st_star, &["*".to_string()])).await;

    let star_ok = client
        .post(format!("{base_star}/api/alerts/test"))
        .header(header::ORIGIN, "https://any-origin.example.com")
        .send()
        .await
        .unwrap();
    assert_eq!(star_ok.status(), 200);

    let star_null = client
        .post(format!("{base_star}/api/alerts/test"))
        .header(header::ORIGIN, "null")
        .send()
        .await
        .unwrap();
    assert_eq!(star_null.status(), 403);

    // 4. Middleware order: when CF Access is enabled, unauthenticated cross-site POST gets 401 (NOT 403)
    let srv_cf = TestServer::spawn_management_with(|dir, cfg| {
        std::fs::write(
            dir.join("access.env"),
            "CF_ACCESS_TEAM_DOMAIN=demo.cloudflareaccess.com\nCF_ACCESS_AUD=aud-123\nCF_ACCESS_ENFORCE=true\n",
        )
        .unwrap();
        cfg.access_env_file = dir.join("access.env");
    })
    .await;
    let cf_unauth_cross = srv_cf
        .client
        .post(format!("{}/api/alerts/test", srv_cf.base))
        .header(header::ORIGIN, "https://evil.example.com")
        .send()
        .await
        .unwrap();
    assert_eq!(
        cf_unauth_cross.status(),
        401,
        "CF Access must run before origin check so unauthenticated requests still get 401"
    );
}

#[tokio::test]
async fn rotate_token_error_vector_errors_and_exact_service_delete() {
    use std::os::unix::fs::PermissionsExt;

    let srv = TestServer::spawn_management().await;
    let paired = srv.pair_node("rot-node", None).await;
    let base = &srv.base;
    let client = &srv.client;

    let (sid, mut rx) = srv.state.fleet().register_rpc_stream(&paired.node_id).await;
    let fleet_c = Arc::clone(srv.state.fleet());
    let id_c = paired.node_id.clone();
    let responder = tokio::spawn(async move {
        let mut call = 0usize;
        while let Some(RpcStreamMsg::Request(req)) = rx.recv().await {
            let resp = match call {
                0 => RpcResponse {
                    id: req.id,
                    ok: false,
                    result: None,
                    error: Some("写入 node.env 失败：Permission denied".into()),
                    error_kind: Some(mhm_core::fleet::RpcErrorKind::Internal),
                },
                1 => RpcResponse {
                    id: req.id,
                    ok: true,
                    result: Some(json!({
                        "rotated": true,
                        "vectorErrors": [{ "file": "vector.d/cli-broken.yaml", "error": "read-only" }]
                    })),
                    error: None,
                    error_kind: None,
                },
                _ => RpcResponse {
                    id: req.id,
                    ok: true,
                    result: Some(json!({ "rotated": true })),
                    error: None,
                    error_kind: None,
                },
            };
            call += 1;
            fleet_c.resolve_rpc_result(&id_c, resp).await;
        }
    });

    // 1. Sub-node fails node.env write -> 502 with reason, old token still valid!
    let r_fail = client
        .post(format!("{base}/api/nodes/{}/rotate-token", paired.node_id))
        .send()
        .await
        .unwrap();
    assert_eq!(r_fail.status(), 502);
    let b_fail: Value = r_fail.json().await.unwrap();
    let err_msg = b_fail["error"].as_str().unwrap_or("");
    assert!(err_msg.contains("向在线子节点「rot-node」下发新令牌失败："));
    assert!(err_msg.contains("写入 node.env 失败"));
    assert!(srv
        .state
        .fleet()
        .authenticate_node_bearer(
            srv.state.store(),
            Some(&format!("Bearer {}", paired.node_token))
        )
        .is_some());

    // 2. Sub-node succeeds with partial vectorErrors -> 200 carrying vectorErrors
    let r_warn = client
        .post(format!("{base}/api/nodes/{}/rotate-token", paired.node_id))
        .send()
        .await
        .unwrap();
    assert_eq!(r_warn.status(), 200);
    let b_warn: Value = r_warn.json().await.unwrap();
    assert_eq!(b_warn["rotated"], true);
    assert_eq!(
        b_warn["vectorErrors"][0]["file"],
        "vector.d/cli-broken.yaml"
    );

    // 3. Legacy sub-node omitting vectorErrors -> 200 with vectorErrors omitted
    let r_legacy = client
        .post(format!("{base}/api/nodes/{}/rotate-token", paired.node_id))
        .send()
        .await
        .unwrap();
    assert_eq!(r_legacy.status(), 200);
    let b_legacy: Value = r_legacy.json().await.unwrap();
    assert_eq!(b_legacy["rotated"], true);
    assert!(b_legacy.get("vectorErrors").is_none());

    srv.state
        .fleet()
        .unregister_rpc_stream(&paired.node_id, &sid)
        .await;
    responder.abort();

    // DELETE /api/services/{id} never deletes mismatched IDs, and returns 500 on permission error
    std::fs::create_dir_all(&srv.cfg.services_d_dir).unwrap();
    let svc_file = srv.cfg.services_d_dir.join("ui-api.yaml");
    std::fs::write(
        &svc_file,
        "id: api\nname: API\nchecks:\n  - type: tcp\n    port: 80\n",
    )
    .unwrap();
    let r_wrong = client
        .delete(format!("{base}/api/services/%E6%94%AF%E4%BB%98%20api"))
        .send()
        .await
        .unwrap();
    assert_eq!(r_wrong.status(), 404);
    assert!(svc_file.exists());

    std::fs::set_permissions(
        &srv.cfg.services_d_dir,
        std::fs::Permissions::from_mode(0o555),
    )
    .unwrap();
    let r_perm = client
        .delete(format!("{base}/api/services/api"))
        .send()
        .await
        .unwrap();
    std::fs::set_permissions(
        &srv.cfg.services_d_dir,
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    assert_eq!(r_perm.status(), 500);
    assert!(svc_file.exists());
}

#[tokio::test]
async fn exit_ends_event_streams_on_both_listeners() {
    use axum::body::Body;
    use futures_util::{future, stream, StreamExt};
    use std::convert::Infallible;
    use std::time::Duration;
    use tokio::net::TcpListener;
    use tokio::sync::oneshot;

    // VictoriaLogs stand-in whose live tail never ends on its own.
    let vl = spawn_router(Router::new().fallback(|| async {
        let line =
            json!({ "_time": "2025-01-01T00:00:00Z", "_msg": "tail-open", "service": "app" });
        let first = stream::once(future::ready(Ok::<_, Infallible>(format!("{line}\n"))));
        Body::from_stream(first.chain(stream::pending()))
    }))
    .await;
    let srv = TestServer::spawn_management_with(|_, cfg| cfg.victoria_logs_url = vl).await;
    let node = srv.pair_node("sub-mac", None).await;

    let web = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gateway = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let web_addr = web.local_addr().unwrap();
    let gateway_addr = gateway.local_addr().unwrap();
    let (exit_tx, exit_rx) = oneshot::channel();
    let serving = tokio::spawn(crate::serve::serve_until(
        vec![
            (web, build_management_router(srv.state.clone(), &[])),
            (gateway, build_node_gateway_router(srv.state.clone())),
        ],
        async { exit_rx.await.unwrap() },
        Duration::from_secs(30),
    ));

    let urls = [
        (format!("http://{web_addr}/api/stream"), "retry: 1000"),
        (format!("http://{web_addr}/api/logs/tail"), "tail-open"),
        (
            format!("http://{gateway_addr}/api/node/rpc/stream"),
            "event: connected",
        ),
    ];
    let open_streams = tokio::time::timeout(Duration::from_secs(5), async {
        let mut open = Vec::new();
        for (url, marker) in urls {
            let req = srv.client.get(&url).bearer_auth(&node.node_token);
            let mut res = req.send().await.unwrap();
            let mut seen = String::new();
            while !seen.contains(marker) {
                let chunk = res.chunk().await.unwrap();
                seen.push_str(&String::from_utf8_lossy(&chunk.expect("ended before exit")));
            }
            open.push(res);
        }
        open
    })
    .await
    .expect("every event stream must send its first event");

    exit_tx.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        serving.await.unwrap().unwrap();
        for mut res in open_streams {
            while res.chunk().await.expect("must end cleanly").is_some() {}
        }
    })
    .await
    .expect("open event streams must not delay the exit");
}
