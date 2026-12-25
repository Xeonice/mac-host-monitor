use std::path::Path;
use std::sync::Arc;
use tokio::net::TcpListener;

use crate::alerts::engine::AlertEngine;
use crate::app::context::{AppContext, HubRuntime, LocalRuntime};
use crate::config::AppConfig;
use crate::fleet::registry::NodeRegistry;
use crate::fleet::{CompletePairingInput, CompletePairingOutput};
use crate::host::collector::LocalCollector;
use crate::services::scheduler::ProbeScheduler;
use crate::store::MonitorStore;

pub(crate) fn seed_beszel_systems(db_path: &Path, rows: &[(&str, &str, &str)]) {
    if let Some(parent) = db_path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    let conn = rusqlite::Connection::open(db_path).unwrap();
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS systems (
            id TEXT PRIMARY KEY, name TEXT NOT NULL, host TEXT NOT NULL,
            port TEXT NOT NULL, status TEXT, info TEXT, created TEXT NOT NULL DEFAULT ''
        );",
    )
    .unwrap();
    for (idx, (id, name, host)) in rows.iter().enumerate() {
        let created = format!("2025-01-01 00:00:{:02}Z", idx + 1);
        conn.execute(
            "INSERT INTO systems (id, name, host, port, status, info, created) VALUES (?1, ?2, ?3, '45876', 'up', '{}', ?4)",
            rusqlite::params![id, name, host, created],
        )
        .unwrap();
    }
}

pub(crate) async fn spawn_tcp_accept_stub() -> (u16, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = tokio::spawn(async move {
        loop {
            let Ok((_s, _)) = listener.accept().await else {
                break;
            };
        }
    });
    (port, handle)
}

pub(crate) async fn pair_test_node(
    fleet: &NodeRegistry,
    cfg: &AppConfig,
    store: &MonitorStore,
    name: &str,
) -> CompletePairingOutput {
    let tok = fleet.create_pairing_token(store, "", Some(15)).unwrap();
    fleet
        .complete_pairing(
            cfg,
            store,
            CompletePairingInput {
                token: tok.code,
                name: Some(name.into()),
                ..Default::default()
            },
        )
        .await
        .unwrap()
}

pub(crate) fn make_hub_ctx(
    cfg: AppConfig,
    store: MonitorStore,
    http: reqwest::Client,
    probes: Arc<ProbeScheduler>,
    fleet: Arc<NodeRegistry>,
    alerts: Arc<AlertEngine>,
) -> AppContext {
    let boot_meta = crate::version::get_build_meta(&cfg.data_dir);
    AppContext::hub(
        cfg,
        store,
        http,
        LocalRuntime {
            collector: LocalCollector::new(),
            probes,
        },
        HubRuntime {
            fleet,
            alerts,
            boot_meta,
        },
    )
}
