use serde_json::{json, Value};

use crate::config::{AppConfig, DEFAULT_BESZEL_AGENT_PORT};
use crate::logs::victoria_logs_ingest_url;
use crate::models::MachineMeta;
use crate::util::run_cmd_stdout;

/// Builds the recommended Hub URL (`http://<host>:<port>`), preferring Tailscale,
/// then LAN IP, and falling back to `127.0.0.1` when neither address is known.
pub fn recommended_hub_url(cfg: &AppConfig, meta: &MachineMeta) -> String {
    let host = meta.preferred_ip().unwrap_or("127.0.0.1");
    let port = cfg.recommended_gateway_port();
    format!("http://{host}:{port}")
}

pub async fn get_node_onboarding_info(cfg: &AppConfig, meta: &MachineMeta) -> Value {
    let pub_file = cfg.data_dir.join("beszel/id_ed25519.pub");
    let priv_file = cfg.data_dir.join("beszel/id_ed25519");
    let beszel_public_key = if let Ok(s) = std::fs::read_to_string(&pub_file) {
        s.trim().to_string()
    } else if priv_file.exists() {
        let priv_str = priv_file.to_string_lossy().into_owned();
        run_cmd_stdout("ssh-keygen", &["-y", "-f", &priv_str], 3000, &[])
            .await
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    } else {
        String::new()
    };

    let hub_ip = meta.preferred_ip().unwrap_or("<HUB_IP>");
    let gw_port = cfg.recommended_gateway_port();
    let vl_port = cfg.victoria_logs_port();
    let recommended_gateway_url = recommended_hub_url(cfg, meta);

    json!({
        "localHostName": cfg.local_host_name(),
        "hubIp": hub_ip,
        "tailscaleIp": meta.tailscale_ip,
        "lanIp": meta.lan_ip,
        "nodeGatewayPort": gw_port,
        "recommendedGatewayUrl": recommended_gateway_url,
        "pairingEndpoint": "/api/nodes/pair",
        "beszelOptional": true,
        "beszelPublicKey": beszel_public_key,
        "beszelAgentPort": DEFAULT_BESZEL_AGENT_PORT,
        "victorialogsEndpoint": victoria_logs_ingest_url(&format!(
            "http://{hub_ip}:{vl_port}"
        )),
        "servicesDDir": cfg.config_dir.join("services.d").to_string_lossy(),
        "hostLogDirConvention": "~/logs/<service-name>/*.log",
    })
}
