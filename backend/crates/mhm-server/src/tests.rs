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
    let issued = srv
        .state
        .fleet()
        .create_pairing_token(srv.state.store(), "http://127.0.0.1:8096", Some(15))
        .unwrap();
    let paired = srv
        .state
        .fleet()
        .complete_pairing(
            &srv.cfg,
            srv.state.store(),
            CompletePairingInput {
                token: issued.code,
                name: Some("air-test".into()),
                agent_version: Some("v1.3.1".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();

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
    let issued = srv
        .state
        .fleet()
        .create_pairing_token(srv.state.store(), "http://127.0.0.1:8096", Some(15))
        .unwrap();
    let paired = srv
        .state
        .fleet()
        .complete_pairing(
            &srv.cfg,
            srv.state.store(),
            CompletePairingInput {
                token: issued.code,
                name: Some("offline-mac".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(paired.node_name, "offline-mac");

    let base = &srv.base;
    let client = &srv.client;

    // 1. Refresh -> 502
    let refresh = client
        .post(format!("{base}/api/services/refresh?host=offline-mac"))
        .send()
        .await
        .unwrap();
    assert_eq!(refresh.status(), 502);

    // 2. Definitions -> 502 with empty definitions & services arrays
    let defs = client
        .get(format!("{base}/api/services/definitions?host=offline-mac"))
        .send()
        .await
        .unwrap();
    assert_eq!(defs.status(), 502);
    let defs_body: Value = defs.json().await.unwrap();
    assert_eq!(defs_body["definitions"], json!([]));
    assert_eq!(defs_body["services"], json!([]));

    // 3. Discover -> 502 with scannedAt and empty candidates
    let disc = client
        .get(format!("{base}/api/services/discover?host=offline-mac"))
        .send()
        .await
        .unwrap();
    assert_eq!(disc.status(), 502);
    let disc_body: Value = disc.json().await.unwrap();
    assert!(disc_body["scannedAt"].as_i64().is_some());
    assert_eq!(disc_body["candidates"], json!([]));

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

    // 5. Upsert (save) -> 400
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
    assert_eq!(save_res.status(), 400);

    // 6. Delete -> 400
    let del_res = client
        .delete(format!("{base}/api/services/demo?host=offline-mac"))
        .send()
        .await
        .unwrap();
    assert_eq!(del_res.status(), 400);
}

#[tokio::test]
async fn web_save_nas_host_returns_all_services_and_paired_host_forwards_rpc() {
    let srv = TestServer::spawn_management().await;
    std::fs::create_dir_all(&srv.cfg.config_dir).unwrap();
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
    let tok = srv
        .state
        .fleet()
        .create_pairing_token(srv.state.store(), "", Some(15))
        .unwrap();
    let paired = srv
        .state
        .fleet()
        .complete_pairing(
            srv.state.config(),
            srv.state.store(),
            CompletePairingInput {
                token: tok.code,
                name: Some("Sub-Mac".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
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
    let tok = srv
        .state
        .fleet()
        .create_pairing_token(srv.state.store(), "", Some(15))
        .unwrap();
    let paired = srv
        .state
        .fleet()
        .complete_pairing(
            srv.state.config(),
            srv.state.store(),
            CompletePairingInput {
                token: tok.code,
                name: Some("auth-mac".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();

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
