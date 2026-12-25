use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Notify;

use crate::alerts::engine::{AlertEngine, DispatchNotificationOpts, HardwareAlertMetrics};
use crate::alerts::state::SERVICE_MISSING_GRACE_MS;
use crate::app::alerts::{evaluate_hardware_alerts_once, update_alert_rule_in_store};
use crate::app::error::AppError;
use crate::config::{test_config, AppConfig};
use crate::fleet::registry::NodeRegistry;
use crate::models::{AlertRulePatch, ServiceStatusSnapshot};
use crate::services::scheduler::ProbeScheduler;
use crate::store::MonitorStore;
use crate::test_support::{make_hub_ctx, pair_test_node};

fn patch_rule(
    enabled: Option<bool>,
    threshold: Option<f64>,
    duration_mins: Option<i64>,
) -> AlertRulePatch {
    AlertRulePatch {
        enabled,
        threshold,
        duration_mins,
    }
}

fn seed_legacy_temp_rule_db(db_path: &std::path::Path, threshold: f64, desc: &str) {
    let conn = rusqlite::Connection::open(db_path).unwrap();
    conn.execute_batch(
        "CREATE TABLE alert_rules (
          id TEXT PRIMARY KEY, name TEXT NOT NULL, kind TEXT NOT NULL,
          threshold REAL NOT NULL, duration_mins INTEGER NOT NULL,
          channel TEXT NOT NULL, enabled INTEGER NOT NULL DEFAULT 1,
          description TEXT NOT NULL DEFAULT ''
        );",
    )
    .unwrap();
    conn.execute(
        "INSERT INTO alert_rules (id, name, kind, threshold, duration_mins, channel, enabled, description)
         VALUES ('temp_high', '芯片 / GPU 高温', 'temperature', ?1, 5, 'hermes_with_fallback', 1, ?2)",
        rusqlite::params![threshold, desc],
    )
    .unwrap();
}

struct MockWebhookState {
    fail: AtomicBool,
    hits: AtomicUsize,
    delay_ms: AtomicUsize,
    gate_enabled: AtomicBool,
    request_arrived: Notify,
    release_response: Notify,
    bodies: std::sync::Mutex<Vec<String>>,
}

async fn read_http_body(socket: &mut tokio::net::TcpStream) -> Option<String> {
    let mut raw = Vec::new();
    let mut tmp = [0u8; 4096];
    let mut header_end = None;
    let mut content_len = 0usize;
    loop {
        let n = socket.read(&mut tmp).await.ok()?;
        if n == 0 {
            break;
        }
        raw.extend_from_slice(&tmp[..n]);
        if header_end.is_none() {
            if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                let hdr_str = String::from_utf8_lossy(&raw[..pos]);
                for line in hdr_str.lines() {
                    if let Some((k, v)) = line.split_once(':') {
                        if k.trim().eq_ignore_ascii_case("content-length") {
                            content_len = v.trim().parse().unwrap_or(0);
                        }
                    }
                }
                header_end = Some(pos + 4);
            }
        }
        if let Some(end) = header_end {
            if raw.len() >= end + content_len {
                break;
            }
        }
    }
    if raw.is_empty() {
        return None;
    }
    let body = header_end
        .map(|end| {
            let slice = &raw[end..(end + content_len).min(raw.len())];
            String::from_utf8_lossy(slice).into_owned()
        })
        .unwrap_or_default();
    Some(body)
}

async fn spawn_toggle_server() -> (String, Arc<MockWebhookState>, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let st = Arc::new(MockWebhookState {
        fail: AtomicBool::new(false),
        hits: AtomicUsize::new(0),
        delay_ms: AtomicUsize::new(0),
        gate_enabled: AtomicBool::new(false),
        request_arrived: Notify::new(),
        release_response: Notify::new(),
        bodies: std::sync::Mutex::new(Vec::new()),
    });
    let st_loop = Arc::clone(&st);
    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let st_req = Arc::clone(&st_loop);
            tokio::spawn(async move {
                let Some(body) = read_http_body(&mut socket).await else {
                    return;
                };
                if st_req.gate_enabled.load(Ordering::SeqCst) {
                    st_req.request_arrived.notify_one();
                    st_req.release_response.notified().await;
                } else {
                    let delay = st_req.delay_ms.load(Ordering::SeqCst);
                    if delay > 0 {
                        tokio::time::sleep(Duration::from_millis(delay as u64)).await;
                    }
                }
                st_req.bodies.lock().unwrap().push(body);
                st_req.hits.fetch_add(1, Ordering::SeqCst);
                let resp = if st_req.fail.load(Ordering::SeqCst) {
                    "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 3\r\nConnection: close\r\n\r\nerr"
                } else {
                    "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                };
                let _ = socket.write_all(resp.as_bytes()).await;
            });
        }
    });
    (format!("http://{}", addr), st, handle)
}

async fn spawn_mock_alert_server(webhook_ok: bool) -> (String, Arc<AtomicUsize>, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let webhook_hits = Arc::new(AtomicUsize::new(0));
    let tg_hits = Arc::new(AtomicUsize::new(0));
    let wh_c = Arc::clone(&webhook_hits);
    let tg_c = Arc::clone(&tg_hits);

    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let wh = Arc::clone(&wh_c);
            let tg = Arc::clone(&tg_c);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let n = socket.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    return;
                }
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("");
                let resp = if first_line.contains("/webhook") {
                    wh.fetch_add(1, Ordering::SeqCst);
                    if webhook_ok {
                        "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                    } else {
                        "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 3\r\nConnection: close\r\n\r\nerr"
                    }
                } else if first_line.contains("/sendMessage") {
                    tg.fetch_add(1, Ordering::SeqCst);
                    "HTTP/1.1 200 OK\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"ok\":true}"
                } else {
                    "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                };
                let _ = socket.write_all(resp.as_bytes()).await;
            });
        }
    });

    (format!("http://{}", addr), webhook_hits, tg_hits)
}

struct TestEngineHarness {
    _dir: tempfile::TempDir,
    cfg: AppConfig,
    store: MonitorStore,
    engine: Arc<AlertEngine>,
    base: String,
    srv_st: Arc<MockWebhookState>,
    srv: tokio::task::JoinHandle<()>,
}

impl Drop for TestEngineHarness {
    fn drop(&mut self) {
        self.srv.abort();
    }
}

async fn setup_toggle_engine(fail_initial: bool) -> TestEngineHarness {
    let dir = tempfile::tempdir().unwrap();
    let cfg = test_config(dir.path());
    let (base, srv_st, srv) = spawn_toggle_server().await;
    srv_st.fail.store(fail_initial, Ordering::SeqCst);
    std::fs::write(
        &cfg.alerts_env_file,
        format!("ALERT_WEBHOOK_URL={base}/webhook\n"),
    )
    .unwrap();
    let store = MonitorStore::open(&cfg.data_dir).unwrap();
    let engine = AlertEngine::with_telegram_api_base(
        reqwest::Client::new(),
        cfg.clone(),
        store.clone(),
        &base,
    );
    TestEngineHarness {
        _dir: dir,
        cfg,
        store,
        engine,
        base,
        srv_st,
        srv,
    }
}

fn sample_service(host: &str, id: &str, status: &str) -> ServiceStatusSnapshot {
    ServiceStatusSnapshot {
        id: id.into(),
        name: format!("Svc {id}"),
        host: host.into(),
        group: "host".into(),
        status: status.into(),
        latency_ms: 5,
        summary: status.into(),
        layers: vec![],
        log_service: "all".into(),
        badge: String::new(),
        source: "yaml".into(),
        editable: false,
        checked_at: 1000,
        uptime_24h: Some(100.0),
        range: None,
        uptime_pct: None,
        strip: vec![],
        buckets: None,
        force_direct_telegram: false,
    }
}

#[tokio::test]
async fn webhook_delivery_and_telegram_fallback_persist_events() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = test_config(dir.path());
    let (base, wh_hits, tg_hits) = spawn_mock_alert_server(false).await;
    std::fs::write(
        &cfg.alerts_env_file,
        format!(
            "ALERT_WEBHOOK_URL={base}/webhook\nALERT_WEBHOOK_SECRET=sec\nTELEGRAM_BOT_TOKEN=tok123\nTELEGRAM_CHAT_ID=987654321\n"
        ),
    )
    .unwrap();

    let store = MonitorStore::open(&cfg.data_dir).unwrap();
    let engine = AlertEngine::with_telegram_api_base(
        reqwest::Client::new(),
        cfg.clone(),
        store.clone(),
        base,
    );

    let res = engine
        .dispatch_notification(DispatchNotificationOpts {
            host_id: "hub-mac",
            rule_id: "manual_test",
            target: "Test",
            severity: "info",
            title: "Test Alert",
            message: "hello",
            force_direct: false,
        })
        .await;
    assert!(res.delivered);
    assert_eq!(res.channel, "telegram_direct_fallback");
    assert_eq!(wh_hits.load(Ordering::SeqCst), 1);
    assert_eq!(tg_hits.load(Ordering::SeqCst), 1);

    let events = store.get_recent_alert_events(10).unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].channel_used, "telegram_direct_fallback");
    assert_eq!(events[0].delivered, 1);
}

#[tokio::test]
async fn service_debounce_and_hardware_sustain_windows() {
    let h = setup_toggle_engine(false).await;

    let down_snap = vec![sample_service("hub-mac", "api", "down")];
    let up_snap = vec![sample_service("hub-mac", "api", "up")];

    h.engine.evaluate_service_alerts(&down_snap).await;
    assert_eq!(h.srv_st.hits.load(Ordering::SeqCst), 0);
    h.engine.evaluate_service_alerts(&down_snap).await;
    assert_eq!(h.srv_st.hits.load(Ordering::SeqCst), 1);
    h.engine.evaluate_service_alerts(&down_snap).await;
    assert_eq!(h.srv_st.hits.load(Ordering::SeqCst), 1);
    h.engine.evaluate_service_alerts(&up_snap).await;
    assert_eq!(h.srv_st.hits.load(Ordering::SeqCst), 2);

    let high = HardwareAlertMetrics {
        host_id: "hub-mac".into(),
        cpu_pct: Some(95.0),
        mem_pct: Some(50.0),
        max_temp: Some(60.0),
        disk_pct: Some(40.0),
    };
    let normal = HardwareAlertMetrics {
        cpu_pct: Some(40.0),
        ..high.clone()
    };
    let t0 = 1_000_000_i64;
    h.engine.evaluate_hardware_alerts_at(&high, t0).await;
    assert_eq!(h.srv_st.hits.load(Ordering::SeqCst), 2);
    h.engine
        .evaluate_hardware_alerts_at(&high, t0 + 4 * 60_000)
        .await;
    assert_eq!(h.srv_st.hits.load(Ordering::SeqCst), 2);
    h.engine
        .evaluate_hardware_alerts_at(&high, t0 + 5 * 60_000)
        .await;
    assert_eq!(h.srv_st.hits.load(Ordering::SeqCst), 3);
    h.engine
        .evaluate_hardware_alerts_at(&normal, t0 + 6 * 60_000)
        .await;
    assert_eq!(h.srv_st.hits.load(Ordering::SeqCst), 4);
}

#[tokio::test]
async fn retry_backoff_updates_same_event_row_without_duplication() {
    let h = setup_toggle_engine(true).await;

    let t0 = 10_000_000_i64;
    let down = vec![sample_service("hub-mac", "api", "down")];
    h.engine
        .evaluate_service_alerts_for_source_at("hub", &down, true, t0)
        .await;
    h.engine
        .evaluate_service_alerts_for_source_at("hub", &down, true, t0 + 10_000)
        .await;
    assert_eq!(h.srv_st.hits.load(Ordering::SeqCst), 1);

    let events = h.store.get_recent_alert_events(10).unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].delivered, 0);
    let states = h.store.list_alert_states().unwrap();
    assert_eq!(states.len(), 1);
    assert_eq!(states[0].attempts, 1);
    assert_eq!(states[0].next_retry_at, Some(t0 + 10_000 + 60_000));

    h.engine.process_retries_at(t0 + 10_000 + 59_000).await;
    assert_eq!(h.srv_st.hits.load(Ordering::SeqCst), 1);

    let t1 = t0 + 10_000 + 60_000;
    h.engine.process_retries_at(t1).await;
    assert_eq!(h.srv_st.hits.load(Ordering::SeqCst), 2);
    let states = h.store.list_alert_states().unwrap();
    assert_eq!(states[0].attempts, 2);
    assert_eq!(states[0].next_retry_at, Some(t1 + 2 * 60_000));

    let t2 = t1 + 2 * 60_000;
    h.engine.process_retries_at(t2).await;
    assert_eq!(h.srv_st.hits.load(Ordering::SeqCst), 3);
    let states = h.store.list_alert_states().unwrap();
    assert_eq!(states[0].attempts, 3);
    assert_eq!(states[0].next_retry_at, Some(t2 + 5 * 60_000));

    let t3 = t2 + 5 * 60_000;
    h.engine.process_retries_at(t3).await;
    assert_eq!(h.srv_st.hits.load(Ordering::SeqCst), 4);
    let states = h.store.list_alert_states().unwrap();
    assert_eq!(states[0].attempts, 4);
    assert_eq!(states[0].next_retry_at, Some(t3 + 10 * 60_000));

    h.srv_st.fail.store(false, Ordering::SeqCst);
    let t4 = t3 + 10 * 60_000;
    h.engine.process_retries_at(t4).await;
    assert_eq!(h.srv_st.hits.load(Ordering::SeqCst), 5);

    let events = h.store.get_recent_alert_events(10).unwrap();
    assert_eq!(events.len(), 1, "retry must update existing event row");
    assert_eq!(events[0].delivered, 1);
    assert_eq!(events[0].channel_used, "custom_webhook");
    let states = h.store.list_alert_states().unwrap();
    assert!(states[0].delivered);
    assert!(states[0].ever_delivered);
    assert_eq!(states[0].next_retry_at, None);
}

#[tokio::test]
async fn restart_preserves_state_dedup_recovery_and_pending_retries() {
    let h = setup_toggle_engine(false).await;
    let t0 = 20_000_000_i64;
    let svc_a_down = sample_service("hub-mac", "svc-a", "down");
    h.engine
        .evaluate_service_alerts_for_source_at("hub", std::slice::from_ref(&svc_a_down), true, t0)
        .await;
    h.engine
        .evaluate_service_alerts_for_source_at(
            "hub",
            std::slice::from_ref(&svc_a_down),
            true,
            t0 + 1000,
        )
        .await;
    assert_eq!(h.srv_st.hits.load(Ordering::SeqCst), 1);

    h.srv_st.fail.store(true, Ordering::SeqCst);
    let svc_b_down = sample_service("hub-mac", "svc-b", "down");
    let both_down = vec![svc_a_down.clone(), svc_b_down.clone()];
    h.engine
        .evaluate_service_alerts_for_source_at("hub", &both_down, true, t0 + 2000)
        .await;
    h.engine
        .evaluate_service_alerts_for_source_at("hub", &both_down, true, t0 + 3000)
        .await;
    assert_eq!(h.srv_st.hits.load(Ordering::SeqCst), 2);

    h.srv_st.fail.store(false, Ordering::SeqCst);
    let engine2 = AlertEngine::with_telegram_api_base(
        reqwest::Client::new(),
        h.cfg.clone(),
        h.store.clone(),
        &h.base,
    );
    engine2
        .evaluate_service_alerts_for_source_at("hub", &both_down, true, t0 + 10_000)
        .await;
    engine2
        .evaluate_service_alerts_for_source_at("hub", &both_down, true, t0 + 20_000)
        .await;
    assert_eq!(
        h.srv_st.hits.load(Ordering::SeqCst),
        2,
        "restarted engine must not re-alert ongoing faults"
    );

    engine2.process_retries_at(t0 + 3000 + 60_000).await;
    assert_eq!(h.srv_st.hits.load(Ordering::SeqCst), 3);

    let both_up = vec![
        sample_service("hub-mac", "svc-a", "up"),
        sample_service("hub-mac", "svc-b", "up"),
    ];
    engine2
        .evaluate_service_alerts_for_source_at("hub", &both_up, true, t0 + 70_000)
        .await;
    assert_eq!(h.srv_st.hits.load(Ordering::SeqCst), 5);
    assert!(h.store.list_alert_states().unwrap().is_empty());
}

#[tokio::test]
async fn suppressed_recovery_when_never_delivered() {
    let h = setup_toggle_engine(true).await;
    let t0 = 30_000_000_i64;
    let down = vec![sample_service("hub-mac", "api", "down")];
    h.engine
        .evaluate_service_alerts_for_source_at("hub", &down, true, t0)
        .await;
    h.engine
        .evaluate_service_alerts_for_source_at("hub", &down, true, t0 + 1000)
        .await;
    assert_eq!(h.srv_st.hits.load(Ordering::SeqCst), 1);

    h.srv_st.fail.store(false, Ordering::SeqCst);
    let up = vec![sample_service("hub-mac", "api", "up")];
    h.engine
        .evaluate_service_alerts_for_source_at("hub", &up, true, t0 + 5000)
        .await;
    assert_eq!(h.srv_st.hits.load(Ordering::SeqCst), 1);
    assert!(h.store.list_alert_states().unwrap().is_empty());

    let events = h.store.get_recent_alert_events(10).unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].severity, "resolved");
    assert_eq!(events[0].delivered, 0);
    assert_eq!(events[0].channel_used, "suppressed");
}

#[tokio::test]
async fn refault_during_pending_recovery_cancels_recovery_without_realert() {
    let h = setup_toggle_engine(false).await;
    let t0 = 40_000_000_i64;
    let down = vec![sample_service("hub-mac", "api", "down")];
    let up = vec![sample_service("hub-mac", "api", "up")];

    h.engine
        .evaluate_service_alerts_for_source_at("hub", &down, true, t0)
        .await;
    h.engine
        .evaluate_service_alerts_for_source_at("hub", &down, true, t0 + 1000)
        .await;
    assert_eq!(h.srv_st.hits.load(Ordering::SeqCst), 1);

    h.srv_st.fail.store(true, Ordering::SeqCst);
    h.engine
        .evaluate_service_alerts_for_source_at("hub", &up, true, t0 + 2000)
        .await;
    assert_eq!(h.srv_st.hits.load(Ordering::SeqCst), 2);
    let st = h.store.list_alert_states().unwrap();
    assert_eq!(st.len(), 1);
    assert_eq!(st[0].phase, "recovering");

    h.srv_st.fail.store(false, Ordering::SeqCst);
    h.engine
        .evaluate_service_alerts_for_source_at("hub", &down, true, t0 + 3000)
        .await;
    assert_eq!(h.srv_st.hits.load(Ordering::SeqCst), 2);
    let st = h.store.list_alert_states().unwrap();
    assert_eq!(st.len(), 1);
    assert_eq!(st[0].phase, "firing");
    assert_eq!(st[0].next_retry_at, None);

    h.engine.process_retries_at(t0 + 200_000).await;
    assert_eq!(h.srv_st.hits.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn disabling_rule_and_unpairing_node_clear_state_silently() {
    let h = setup_toggle_engine(false).await;
    let t0 = 50_000_000_i64;
    let down = vec![sample_service("hub-mac", "api", "down")];
    h.engine
        .evaluate_service_alerts_for_source_at("hub", &down, true, t0)
        .await;
    h.engine
        .evaluate_service_alerts_for_source_at("hub", &down, true, t0 + 1000)
        .await;
    assert_eq!(h.srv_st.hits.load(Ordering::SeqCst), 1);

    h.store
        .update_alert_rule("core_services", &patch_rule(Some(false), None, None))
        .unwrap();
    h.engine.clear_rule("core_services").await;
    assert!(h.store.list_alert_states().unwrap().is_empty());
    assert_eq!(h.srv_st.hits.load(Ordering::SeqCst), 1);

    h.store
        .update_alert_rule("core_services", &patch_rule(Some(true), None, None))
        .unwrap();
    h.engine
        .evaluate_service_alerts_for_source_at(
            "hub",
            &[sample_service("hub-mac", "api", "up")],
            true,
            t0 + 2000,
        )
        .await;
    assert_eq!(h.srv_st.hits.load(Ordering::SeqCst), 1);

    let fleet = NodeRegistry::new();
    let paired = pair_test_node(&fleet, &h.cfg, &h.store, "sub-mac").await;
    h.engine
        .evaluate_node_offline_alerts_at("sub-mac", false, t0, t0 + 5 * 60_000)
        .await;
    let sub_down = vec![sample_service("sub-mac", "sub-svc", "down")];
    h.engine
        .evaluate_service_alerts_for_source_at(&paired.node_id, &sub_down, true, t0 + 5 * 60_000)
        .await;
    h.engine
        .evaluate_service_alerts_for_source_at(
            &paired.node_id,
            &sub_down,
            true,
            t0 + 5 * 60_000 + 1000,
        )
        .await;
    assert_eq!(h.srv_st.hits.load(Ordering::SeqCst), 3);
    assert_eq!(h.store.list_alert_states().unwrap().len(), 2);

    let unpair_res = fleet
        .unpair_node(&h.store, &h.engine, &paired.node_id)
        .await
        .unwrap();
    assert!(unpair_res.deleted);
    assert!(h.store.list_alert_states().unwrap().is_empty());
    assert_eq!(h.srv_st.hits.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn cleanup_during_in_flight_send_does_not_resurrect_state_in_memory_or_db() {
    let h = setup_toggle_engine(true).await;
    h.srv_st.gate_enabled.store(true, Ordering::SeqCst);
    h.store
        .update_alert_rule("core_services", &patch_rule(Some(true), Some(1.0), None))
        .unwrap();

    // Case 1: unpairing node while its service alert HTTP send is in flight
    let fleet = NodeRegistry::new();
    let paired = pair_test_node(&fleet, &h.cfg, &h.store, "sub-race").await;

    let eng = Arc::clone(&h.engine);
    let src_id = paired.node_id.clone();
    let send_task = tokio::spawn(async move {
        let down = vec![sample_service("sub-race", "svc-race", "down")];
        eng.evaluate_service_alerts_for_source_at(&src_id, &down, true, 90_000_000)
            .await;
    });
    // Wait deterministically until the mock server actually receives the HTTP request
    h.srv_st.request_arrived.notified().await;
    fleet
        .unpair_node(&h.store, &h.engine, &paired.node_id)
        .await
        .unwrap();
    h.srv_st.release_response.notify_one();
    send_task.await.unwrap();

    assert!(
        h.store.list_alert_states().unwrap().is_empty(),
        "in-flight send must not resurrect alert_states row after unpair"
    );
    let hits_before_retry = h.srv_st.hits.load(Ordering::SeqCst);
    h.srv_st.gate_enabled.store(false, Ordering::SeqCst);
    h.engine.process_retries_at(90_000_000 + 600_000).await;
    assert_eq!(
        h.srv_st.hits.load(Ordering::SeqCst),
        hits_before_retry,
        "cleared in-flight alert must never retry"
    );

    // Case 2: disabling rule while alert HTTP send is in flight
    h.srv_st.gate_enabled.store(true, Ordering::SeqCst);
    let eng2 = Arc::clone(&h.engine);
    let send_task2 = tokio::spawn(async move {
        let down = vec![sample_service("hub-mac", "svc-rule-race", "down")];
        eng2.evaluate_service_alerts_for_source_at("hub", &down, true, 91_000_000)
            .await;
    });
    h.srv_st.request_arrived.notified().await;
    h.store
        .update_alert_rule("core_services", &patch_rule(Some(false), None, None))
        .unwrap();
    h.engine.clear_rule("core_services").await;
    h.srv_st.release_response.notify_one();
    send_task2.await.unwrap();

    assert!(h.store.list_alert_states().unwrap().is_empty());
    let hits_after_disable = h.srv_st.hits.load(Ordering::SeqCst);
    h.srv_st.gate_enabled.store(false, Ordering::SeqCst);
    h.engine.process_retries_at(91_000_000 + 600_000).await;
    assert_eq!(h.srv_st.hits.load(Ordering::SeqCst), hits_after_disable);
}

#[tokio::test]
async fn transient_beszel_read_failure_does_not_clear_nas_alert_state() {
    let h = setup_toggle_engine(false).await;
    // Seed a valid Beszel DB with one NAS host
    std::fs::create_dir_all(h.cfg.beszel_db_path.parent().unwrap()).unwrap();
    let seed_beszel = |cpu: f64| {
        let conn = rusqlite::Connection::open(&h.cfg.beszel_db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS systems (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                host TEXT NOT NULL,
                port TEXT NOT NULL,
                status TEXT,
                info TEXT,
                created TEXT NOT NULL DEFAULT ''
            );
            CREATE TABLE IF NOT EXISTS system_stats (
                id TEXT PRIMARY KEY,
                system TEXT NOT NULL,
                type TEXT NOT NULL,
                stats TEXT NOT NULL,
                created TEXT NOT NULL
            );
            DELETE FROM systems;
            DELETE FROM system_stats;",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO systems (id, name, host, port, status, info, created) VALUES ('bz-nas', 'nas-box', '192.168.1.99', '45876', 'up', '{\"u\":3600}', '2026-01-01 00:00:00Z')",
            [],
        )
        .unwrap();
        let stats_json = format!(r#"{{"cpu":{cpu},"m":16,"mu":8,"mp":50}}"#);
        conn.execute(
            "INSERT INTO system_stats (id, system, type, stats, created) VALUES ('s1', 'bz-nas', '1m', ?1, '2026-01-01 00:00:00Z')",
            rusqlite::params![stats_json],
        )
        .unwrap();
    };
    seed_beszel(95.0);

    let ctx = make_hub_ctx(
        h.cfg.clone(),
        h.store.clone(),
        reqwest::Client::new(),
        ProbeScheduler::new(),
        NodeRegistry::new(),
        Arc::clone(&h.engine),
    );

    // Fire cpu_high on nas-box
    let high = HardwareAlertMetrics {
        host_id: "nas-box".into(),
        cpu_pct: Some(95.0),
        mem_pct: Some(50.0),
        max_temp: None,
        disk_pct: None,
    };
    let t0 = 50_000_000_i64;
    h.engine.evaluate_hardware_alerts_at(&high, t0).await;
    h.engine
        .evaluate_hardware_alerts_at(&high, t0 + 5 * 60_000)
        .await;
    assert_eq!(h.srv_st.hits.load(Ordering::SeqCst), 1);
    assert_eq!(h.store.list_alert_states().unwrap().len(), 1);

    // Corrupt Beszel DB temporarily and run hardware alert pass -> must NOT clear nas-box state!
    let backup = std::fs::read(&h.cfg.beszel_db_path).unwrap();
    std::fs::write(&h.cfg.beszel_db_path, b"corrupted-not-sqlite").unwrap();
    evaluate_hardware_alerts_once(&ctx).await;
    assert_eq!(
        h.store.list_alert_states().unwrap().len(),
        1,
        "Beszel DB read failure must preserve NAS alert state"
    );

    // Restore Beszel DB: ongoing high CPU does NOT duplicate alert; recovery DOES fire!
    std::fs::write(&h.cfg.beszel_db_path, &backup).unwrap();
    h.engine
        .evaluate_hardware_alerts_at(&high, t0 + 10 * 60_000)
        .await;
    assert_eq!(h.srv_st.hits.load(Ordering::SeqCst), 1);

    let normal = HardwareAlertMetrics {
        cpu_pct: Some(25.0),
        ..high
    };
    h.engine
        .evaluate_hardware_alerts_at(&normal, t0 + 11 * 60_000)
        .await;
    assert_eq!(
        h.srv_st.hits.load(Ordering::SeqCst),
        2,
        "recovered NAS must send resolved notification"
    );
    assert!(h.store.list_alert_states().unwrap().is_empty());
}

#[tokio::test]
async fn ensure_loaded_retries_after_initial_db_read_failure() {
    let h = setup_toggle_engine(false).await;
    let t0 = 60_000_000_i64;
    let down = vec![sample_service("hub-mac", "api", "down")];
    h.engine
        .evaluate_service_alerts_for_source_at("hub", &down, true, t0)
        .await;
    h.engine
        .evaluate_service_alerts_for_source_at("hub", &down, true, t0 + 1000)
        .await;
    assert_eq!(h.srv_st.hits.load(Ordering::SeqCst), 1);

    // Rename alert_states table temporarily so a fresh engine fails initial load
    let db_path = h.cfg.data_dir.join("monitor.db");
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute("ALTER TABLE alert_states RENAME TO alert_states_bak", [])
            .unwrap();
    }
    let engine2 = AlertEngine::with_telegram_api_base(
        reqwest::Client::new(),
        h.cfg.clone(),
        h.store.clone(),
        &h.base,
    );
    // While table is unavailable, engine2 skips round without setting loaded=true or re-alerting
    engine2
        .evaluate_service_alerts_for_source_at("hub", &down, true, t0 + 2000)
        .await;
    engine2
        .evaluate_service_alerts_for_source_at("hub", &down, true, t0 + 3000)
        .await;
    assert_eq!(h.srv_st.hits.load(Ordering::SeqCst), 1);

    // Restore table -> next round loads persisted state and still does NOT re-alert!
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute("ALTER TABLE alert_states_bak RENAME TO alert_states", [])
            .unwrap();
    }
    engine2
        .evaluate_service_alerts_for_source_at("hub", &down, true, t0 + 4000)
        .await;
    engine2
        .evaluate_service_alerts_for_source_at("hub", &down, true, t0 + 5000)
        .await;
    assert_eq!(
        h.srv_st.hits.load(Ordering::SeqCst),
        1,
        "engine must reload alert_states once DB recovers and deduplicate ongoing fault"
    );
}

#[tokio::test]
async fn missing_service_pauses_retries_clears_pending_and_clears_active_after_10_mins() {
    let h = setup_toggle_engine(true).await;
    let t0 = 60_000_000_i64;
    let hub_svc = vec![sample_service("hub-mac", "ephemeral", "down")];
    let sub_svc = vec![sample_service("sub-mac", "other-svc", "down")];
    let pre_thresh = vec![sample_service("hub-mac", "one-fail", "down")];

    // one-fail has only 1 failure (< threshold 2), then disappears and is re-added
    h.engine
        .evaluate_service_alerts_for_source_at("hub", &pre_thresh, true, t0)
        .await;
    h.engine
        .evaluate_service_alerts_for_source_at("hub", &[], true, t0 + 500)
        .await;
    // Re-adding one-fail with 1 failure must NOT fire immediately (old count was cleared!)
    h.engine
        .evaluate_service_alerts_for_source_at("hub", &pre_thresh, true, t0 + 600)
        .await;
    assert_eq!(h.srv_st.hits.load(Ordering::SeqCst), 0);

    h.engine
        .evaluate_service_alerts_for_source_at("hub", &hub_svc, true, t0)
        .await;
    h.engine
        .evaluate_service_alerts_for_source_at("hub", &hub_svc, true, t0 + 1000)
        .await;
    h.engine
        .evaluate_service_alerts_for_source_at("node-1", &sub_svc, true, t0)
        .await;
    h.engine
        .evaluate_service_alerts_for_source_at("node-1", &sub_svc, true, t0 + 1000)
        .await;
    assert_eq!(h.srv_st.hits.load(Ordering::SeqCst), 2);

    // Incomplete list does NOT mark missing
    h.engine
        .evaluate_service_alerts_for_source_at("node-1", &[], false, t0 + 2000)
        .await;

    // Hub complete list drops "ephemeral" -> pauses retries for hub's service
    h.engine
        .evaluate_service_alerts_for_source_at("hub", &[], true, t0 + 2000)
        .await;
    h.engine.process_retries_at(t0 + 120_000).await;
    assert_eq!(h.srv_st.hits.load(Ordering::SeqCst), 3);

    h.engine
        .evaluate_service_alerts_for_source_at(
            "hub",
            &[],
            true,
            t0 + 2000 + SERVICE_MISSING_GRACE_MS - 1000,
        )
        .await;
    assert_eq!(h.store.list_alert_states().unwrap().len(), 2);

    h.engine
        .evaluate_service_alerts_for_source_at(
            "hub",
            &[],
            true,
            t0 + 2000 + SERVICE_MISSING_GRACE_MS,
        )
        .await;
    let remaining = h.store.list_alert_states().unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].source, "node-1");
}

#[tokio::test]
async fn unconfigured_channel_records_event_without_scheduling_retry() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = test_config(dir.path());
    let store = MonitorStore::open(&cfg.data_dir).unwrap();
    let engine = AlertEngine::new(reqwest::Client::new(), cfg, store.clone());

    let t0 = 70_000_000_i64;
    let down = vec![sample_service("hub-mac", "api", "down")];
    engine
        .evaluate_service_alerts_for_source_at("hub", &down, true, t0)
        .await;
    engine
        .evaluate_service_alerts_for_source_at("hub", &down, true, t0 + 1000)
        .await;

    let events = store.get_recent_alert_events(10).unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].delivered, 0);
    let states = store.list_alert_states().unwrap();
    assert_eq!(states.len(), 1);
    assert_eq!(states[0].next_retry_at, None);
}

#[tokio::test]
async fn concurrent_evaluations_only_send_once() {
    let h = setup_toggle_engine(false).await;
    h.srv_st.delay_ms.store(60, Ordering::SeqCst);
    h.store
        .update_alert_rule("core_services", &patch_rule(Some(true), Some(1.0), None))
        .unwrap();

    let down = vec![sample_service("hub-mac", "api", "down")];
    tokio::join!(
        h.engine
            .evaluate_service_alerts_for_source_at("hub", &down, true, 80_000_000),
        h.engine
            .evaluate_service_alerts_for_source_at("hub", &down, true, 80_000_000),
        h.engine
            .evaluate_service_alerts_for_source_at("hub", &down, true, 80_000_000),
    );
    assert_eq!(h.srv_st.hits.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn prune_old_data_and_rename_host_and_unknown_hardware_metrics() {
    let h = setup_toggle_engine(true).await;

    let old_ts = chrono::Utc::now().timestamp_millis() - 40 * 86_400_000;
    let high = HardwareAlertMetrics {
        host_id: "old-name".into(),
        cpu_pct: Some(95.0),
        mem_pct: None,
        max_temp: None,
        disk_pct: None,
    };
    h.engine.evaluate_hardware_alerts_at(&high, old_ts).await;
    h.engine
        .evaluate_hardware_alerts_at(&high, old_ts + 5 * 60_000)
        .await;
    assert_eq!(h.srv_st.hits.load(Ordering::SeqCst), 1);

    h.store.rename_host("old-name", "new-name").unwrap();
    let states = h.store.list_alert_states().unwrap();
    assert_eq!(states.len(), 1);
    assert_eq!(states[0].host_id, "new-name");

    h.store.prune_old_data().unwrap();
    let engine2 = AlertEngine::with_telegram_api_base(
        reqwest::Client::new(),
        h.cfg.clone(),
        h.store.clone(),
        &h.base,
    );
    engine2.process_retries_at(old_ts + 10 * 60_000).await;
    let states = h.store.list_alert_states().unwrap();
    assert_eq!(states[0].next_retry_at, None);

    let unknown = HardwareAlertMetrics {
        host_id: "new-name".into(),
        cpu_pct: None,
        mem_pct: None,
        max_temp: None,
        disk_pct: None,
    };
    engine2
        .evaluate_hardware_alerts_at(&unknown, old_ts + 20 * 60_000)
        .await;
    assert_eq!(h.store.list_alert_states().unwrap().len(), 1);
}

#[test]
fn alert_rule_validation_rejects_invalid_ranges_and_unsupported_fields() {
    let dir = tempfile::tempdir().unwrap();
    let store = MonitorStore::open(dir.path()).unwrap();

    for id in ["cpu_high", "mem_high", "disk_high"] {
        assert!(matches!(
            update_alert_rule_in_store(&store, id, &patch_rule(None, Some(0.0), None)),
            Err(AppError::InvalidInput(_))
        ));
        assert!(matches!(
            update_alert_rule_in_store(&store, id, &patch_rule(None, Some(101.0), None)),
            Err(AppError::InvalidInput(_))
        ));
        assert!(
            update_alert_rule_in_store(&store, id, &patch_rule(None, Some(88.5), Some(10))).is_ok()
        );
    }

    for bad in [29.9, 121.0, f64::NAN] {
        assert!(matches!(
            update_alert_rule_in_store(&store, "temp_high", &patch_rule(None, Some(bad), None)),
            Err(AppError::InvalidInput(_))
        ));
    }

    for id in ["core_services", "hermes_telegram"] {
        assert!(matches!(
            update_alert_rule_in_store(&store, id, &patch_rule(None, Some(2.5), None)),
            Err(AppError::InvalidInput(_))
        ));
        assert!(matches!(
            update_alert_rule_in_store(&store, id, &patch_rule(None, Some(61.0), None)),
            Err(AppError::InvalidInput(_))
        ));
        assert!(matches!(
            update_alert_rule_in_store(&store, id, &patch_rule(None, None, Some(5))),
            Err(AppError::InvalidInput(_))
        ));
        assert!(
            update_alert_rule_in_store(&store, id, &patch_rule(Some(true), Some(3.0), None))
                .is_ok()
        );
    }

    assert!(matches!(
        update_alert_rule_in_store(&store, "node_offline", &patch_rule(None, Some(5.0), None)),
        Err(AppError::InvalidInput(_))
    ));
    for bad_dur in [0, 1441] {
        assert!(matches!(
            update_alert_rule_in_store(
                &store,
                "node_offline",
                &patch_rule(None, None, Some(bad_dur))
            ),
            Err(AppError::InvalidInput(_))
        ));
    }
    assert!(update_alert_rule_in_store(
        &store,
        "node_offline",
        &patch_rule(Some(true), None, Some(10))
    )
    .is_ok());

    assert!(matches!(
        update_alert_rule_in_store(
            &store,
            "does_not_exist",
            &patch_rule(Some(false), None, None)
        ),
        Err(AppError::NotFound(_))
    ));
}

#[test]
fn temp_high_default_and_v203_db_migration_are_one_time_and_respect_user_version() {
    let fresh_dir = tempfile::tempdir().unwrap();
    let fresh = MonitorStore::open(fresh_dir.path()).unwrap();
    let rule = fresh.get_alert_rule("temp_high").unwrap().unwrap();
    assert_eq!(rule.threshold, 85.0);
    assert_eq!(rule.duration_mins, 5);
    assert_eq!(
        rule.description,
        "CPU 与 GPU 平均温度中较高的一个持续高于阈值"
    );

    let legacy_dir = tempfile::tempdir().unwrap();
    let db_path = legacy_dir.path().join("monitor.db");
    seed_legacy_temp_rule_db(&db_path, 92.0, "CPU 或 GPU 最高温度持续高于阈值");

    let migrated = MonitorStore::open(legacy_dir.path()).unwrap();
    let r = migrated.get_alert_rule("temp_high").unwrap().unwrap();
    assert_eq!(r.threshold, 85.0);
    assert_eq!(r.duration_mins, 5);
    assert_eq!(r.description, "CPU 与 GPU 平均温度中较高的一个持续高于阈值");

    let uv: i64 = rusqlite::Connection::open(&db_path)
        .unwrap()
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    assert_eq!(uv, 0, "migration must not touch PRAGMA user_version");

    migrated
        .update_alert_rule("temp_high", &patch_rule(None, Some(92.0), None))
        .unwrap();
    drop(migrated);
    let reopened = MonitorStore::open(legacy_dir.path()).unwrap();
    assert_eq!(
        reopened
            .get_alert_rule("temp_high")
            .unwrap()
            .unwrap()
            .threshold,
        92.0
    );

    let custom_dir = tempfile::tempdir().unwrap();
    seed_legacy_temp_rule_db(
        &custom_dir.path().join("monitor.db"),
        95.0,
        "自定义温度说明",
    );
    let custom = MonitorStore::open(custom_dir.path()).unwrap();
    let cr = custom.get_alert_rule("temp_high").unwrap().unwrap();
    assert_eq!(cr.threshold, 95.0);
    assert_eq!(cr.description, "自定义温度说明");
}

#[tokio::test]
async fn repeated_fault_and_recovery_emit_distinct_webhook_bodies_with_unique_event_ids() {
    let h = setup_toggle_engine(false).await;
    let down = vec![sample_service("hub-mac", "api", "down")];
    let up = vec![sample_service("hub-mac", "api", "up")];
    let t0 = 20_000_000_i64;

    // Cycle 1: fault -> recovery
    h.engine
        .evaluate_service_alerts_for_source_at("hub", &down, true, t0)
        .await;
    h.engine
        .evaluate_service_alerts_for_source_at("hub", &down, true, t0 + 10_000)
        .await;
    h.engine
        .evaluate_service_alerts_for_source_at("hub", &up, true, t0 + 20_000)
        .await;

    // Cycle 2: identical fault -> identical recovery
    h.engine
        .evaluate_service_alerts_for_source_at("hub", &down, true, t0 + 30_000)
        .await;
    h.engine
        .evaluate_service_alerts_for_source_at("hub", &down, true, t0 + 40_000)
        .await;
    h.engine
        .evaluate_service_alerts_for_source_at("hub", &up, true, t0 + 50_000)
        .await;

    let bodies = h.srv_st.bodies.lock().unwrap().clone();
    assert_eq!(bodies.len(), 4);
    let unique_raw: std::collections::HashSet<&String> = bodies.iter().collect();
    assert_eq!(
        unique_raw.len(),
        4,
        "all four webhook bodies must be distinct"
    );

    let parsed: Vec<serde_json::Value> = bodies
        .iter()
        .map(|b| serde_json::from_str(b).unwrap())
        .collect();
    for p in &parsed {
        let obj = p.as_object().unwrap();
        let mut keys: Vec<&str> = obj.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, vec!["event_id", "message", "title"]);
        assert!(!obj["event_id"].as_str().unwrap().is_empty());
    }
    assert_eq!(parsed[0]["title"], parsed[2]["title"]);
    assert_eq!(parsed[0]["message"], parsed[2]["message"]);
    assert_ne!(parsed[0]["event_id"], parsed[2]["event_id"]);
    assert_eq!(parsed[1]["title"], parsed[3]["title"]);
    assert_eq!(parsed[1]["message"], parsed[3]["message"]);
    assert_ne!(parsed[1]["event_id"], parsed[3]["event_id"]);
}

#[tokio::test]
async fn retry_sends_byte_identical_webhook_body() {
    let h = setup_toggle_engine(true).await;
    let down = vec![sample_service("hub-mac", "api", "down")];
    let t0 = 30_000_000_i64;

    h.engine
        .evaluate_service_alerts_for_source_at("hub", &down, true, t0)
        .await;
    h.engine
        .evaluate_service_alerts_for_source_at("hub", &down, true, t0 + 10_000)
        .await;
    assert_eq!(h.srv_st.hits.load(Ordering::SeqCst), 1);

    h.srv_st.fail.store(false, Ordering::SeqCst);
    h.engine.process_retries_at(t0 + 10_000 + 60_000).await;
    assert_eq!(h.srv_st.hits.load(Ordering::SeqCst), 2);

    let bodies = h.srv_st.bodies.lock().unwrap().clone();
    assert_eq!(bodies.len(), 2);
    assert_eq!(
        bodies[0], bodies[1],
        "retried webhook body must be byte-for-byte identical to the initial attempt"
    );

    let events = h.store.get_recent_alert_events(10).unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].delivered, 1);
    assert_eq!(events[0].channel_used, "custom_webhook");
    let parsed: serde_json::Value = serde_json::from_str(&bodies[0]).unwrap();
    assert_eq!(
        parsed["event_id"].as_str(),
        Some(format!("{}-{}", events[0].ts, events[0].id).as_str())
    );
}

#[tokio::test]
async fn repeated_test_alerts_emit_distinct_bodies_and_record_actual_channel() {
    let h = setup_toggle_engine(false).await;
    let opts = DispatchNotificationOpts {
        host_id: "hub-mac",
        rule_id: "manual_test",
        target: "Test",
        severity: "info",
        title: "Test Alert",
        message: "same copy",
        force_direct: false,
    };

    let r1 = h.engine.dispatch_notification(opts.clone()).await;
    let r2 = h.engine.dispatch_notification(opts.clone()).await;
    assert!(r1.delivered && r1.channel == "custom_webhook");
    assert!(r2.delivered && r2.channel == "custom_webhook");

    let bodies = h.srv_st.bodies.lock().unwrap().clone();
    assert_eq!(bodies.len(), 2);
    assert_ne!(bodies[0], bodies[1]);
    let p1: serde_json::Value = serde_json::from_str(&bodies[0]).unwrap();
    let p2: serde_json::Value = serde_json::from_str(&bodies[1]).unwrap();
    assert_eq!(p1["title"], p2["title"]);
    assert_eq!(p1["message"], p2["message"]);
    assert_ne!(p1["event_id"], p2["event_id"]);

    let events = h.store.get_recent_alert_events(10).unwrap();
    assert_eq!(events.len(), 2);
    for ev in &events {
        assert_eq!(ev.delivered, 1);
        assert_eq!(ev.channel_used, "custom_webhook");
    }

    // Even when recording the pending event to SQLite fails, dispatch still sends the alert.
    {
        let conn = rusqlite::Connection::open(h.cfg.data_dir.join("monitor.db")).unwrap();
        conn.execute("DROP TABLE alert_events", []).unwrap();
    }
    let r3 = h.engine.dispatch_notification(opts).await;
    assert!(r3.delivered && r3.channel == "custom_webhook");
    let bodies_after = h.srv_st.bodies.lock().unwrap().clone();
    assert_eq!(bodies_after.len(), 3);
    let p3: serde_json::Value = serde_json::from_str(&bodies_after[2]).unwrap();
    assert!(p3["event_id"].as_str().unwrap().ends_with("-0"));
}
