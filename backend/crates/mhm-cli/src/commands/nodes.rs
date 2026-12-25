use anyhow::Result;
use serde_json::{json, Value};

use mhm_core::app::nodes::list_managed_hosts;
use mhm_core::app::onboarding::get_node_onboarding_info;
use mhm_core::config::AppConfig;
use mhm_core::deploy::plist::LABEL_NODE;
use mhm_core::host::system::collect_local_machine_meta;
use mhm_core::node::agent::run_node_agent;
use mhm_core::node::membership::{join_hub, leave_hub, JoinHubOpts};
use mhm_core::store::MonitorStore;

use super::open_standalone_ctx;
use crate::args::JoinArgs;
use crate::output::print_json;

pub(crate) async fn run_join(cfg: &AppConfig, args: JoinArgs) -> Result<()> {
    let http = reqwest::Client::new();
    let res = join_hub(
        &http,
        cfg,
        JoinHubOpts {
            hub_url: args.hub,
            token: args.token,
            name: args.name,
            cf_client_id: args.cf_client_id,
            cf_client_secret: args.cf_client_secret,
            keep_local_web: args.keep_local_web,
            skip_launchd: args.skip_launchd,
        },
    )
    .await?;
    if args.json {
        print_json(&res)?;
    } else {
        println!(
            "[OK] 已配对至 Hub {} ({}) — 节点 {} (id={})",
            res.hub_name, res.hub_url, res.node_name, res.node_id
        );
        println!("  配置:   {}", res.node_env_file);
        if !res.node_plist.is_empty() {
            println!("  Agent:  {} ({})", LABEL_NODE, res.node_plist);
        }
        if res.vector_configured {
            println!("  Vector: 已配置转发日志至 Hub (/api/node/logs/ingest)");
        }
    }
    Ok(())
}

pub(crate) async fn run_leave(cfg: &AppConfig, skip_launchd: bool, as_json: bool) -> Result<()> {
    let res = leave_hub(cfg, skip_launchd).await;
    if as_json {
        print_json(&res)?;
    } else {
        println!(
            "[OK] 已退出配对（原节点：{}）",
            res.previous_node.as_deref().unwrap_or("none")
        );
    }
    Ok(())
}

pub(crate) async fn run_node_agent_cmd(cfg: AppConfig) -> Result<()> {
    let store = MonitorStore::open(&cfg.data_dir)?;
    let http = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(5))
        .build()?;
    run_node_agent(http, cfg, store).await
}

pub(crate) async fn run_nodes(cfg: AppConfig, as_json: bool) -> Result<()> {
    if let Some(node) = cfg.load_node_config() {
        let payload = json!({
            "role": "node",
            "node": {
                "id": node.node_id,
                "name": node.node_name,
                "hubUrl": node.hub_url,
            }
        });
        if as_json {
            print_json(&payload)?;
        } else {
            println!(
                "Role: sub-node ({}, id={}) -> Hub {}",
                node.node_name, node.node_id, node.hub_url
            );
        }
    } else {
        let ctx = open_standalone_ctx(cfg)?;
        let hosts = list_managed_hosts(&ctx).await;
        if as_json {
            print_json(&json!({
                "role": "hub",
                "total": hosts.len(),
                "hosts": hosts,
            }))?;
        } else {
            println!("Managed Nodes ({}):", hosts.len());
            for h in &hosts {
                let status = h.status.to_uppercase();
                let role = h.role.as_deref().unwrap_or("host");
                let ver = h.agent_version.as_deref().unwrap_or("");
                let cpu = h
                    .cpu_pct
                    .map(|c| format!("{c:.1}%"))
                    .unwrap_or_else(|| "-".to_string());
                println!(
                    "  [{status:<3}] {:<24} ({role:<6})  CPU={cpu:<6}  {ver}",
                    h.name
                );
            }
        }
    }
    Ok(())
}

pub(crate) async fn run_onboarding(cfg: &AppConfig, as_json: bool) -> Result<()> {
    let (meta, info) = build_onboarding_payload(cfg).await;
    if as_json {
        print_json(&info)?;
    } else {
        println!(
            "Host: {}  Hub IP: {}  Beszel Key: {}",
            meta.hostname,
            meta.preferred_ip().unwrap_or(""),
            if info["beszelPublicKey"].as_str().unwrap_or("").is_empty() {
                "not configured"
            } else {
                "present"
            }
        );
    }
    Ok(())
}

async fn build_onboarding_payload(cfg: &AppConfig) -> (mhm_core::models::MachineMeta, Value) {
    let meta = collect_local_machine_meta().await;
    let mut info = get_node_onboarding_info(cfg, &meta).await;
    info["vectorDDir"] = json!(cfg.vector_d_dir().to_string_lossy());
    (meta, info)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn onboarding_does_not_create_database_file() {
        let base = std::env::temp_dir().join(format!(
            "mhm-onboarding-no-db-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&base).unwrap();
        let mut cfg = AppConfig::with_dirs(base.clone(), base.join("data"));
        cfg.victoria_logs_url = "http://127.0.0.1:9".into();

        let (_meta, info) = build_onboarding_payload(&cfg).await;
        let db_exists = cfg.data_dir.join("monitor.db").exists();
        let data_dir_exists = cfg.data_dir.exists();
        let _ = std::fs::remove_dir_all(&base);

        assert!(info.get("recommendedGatewayUrl").is_some());
        assert!(!db_exists, "onboarding must not create monitor.db");
        assert!(!data_dir_exists, "onboarding must not create data_dir");
    }
}
