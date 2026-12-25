use anyhow::Result;
use serde_json::Value;
use std::time::{Duration, Instant};

use crate::config::AppConfig;
use crate::deploy::job::is_pid_alive;
use crate::deploy::launchd;
use crate::deploy::plist::{LABEL_NODE, LABEL_WEB};
use crate::version::normalize_version;

pub(crate) async fn kickstart_runtime_service(node_mode: bool) -> Result<()> {
    let label = if node_mode { LABEL_NODE } else { LABEL_WEB };
    launchd::kickstart(label, Some(Duration::from_secs(15))).await
}

pub(crate) async fn wait_for_node_agent_healthy(
    timeout_ms: u64,
) -> (bool, Option<u32>, Option<String>) {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let mut last_err = "Node agent PID not ready".to_string();
    while Instant::now() < deadline {
        let status = launchd::print_status(LABEL_NODE, Duration::from_secs(3)).await;
        if let Some(pid) = status.pid {
            tokio::time::sleep(Duration::from_millis(1200)).await;
            if is_pid_alive(pid) {
                return (true, Some(pid), None);
            }
            last_err = format!("Process {pid} exited immediately");
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    (false, None, Some(last_err))
}

/// Polls `/api/health` until the restarted web process reports the expected version/build.
/// Resolves `cfg.effective_web_base_url()` on EVERY iteration so it picks up the live
/// `.web-endpoint` written by the newly started `mhm serve` process even if `WEB_PORT`
/// was edited before restart or an older plist bound a different port.
pub(crate) async fn wait_for_health(
    http: &reqwest::Client,
    cfg: &AppConfig,
    expected_version: Option<&str>,
    expected_built_at: Option<&str>,
    timeout_ms: u64,
) -> (bool, Option<Value>, Option<String>) {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let mut last_err = "No response".to_string();
    while Instant::now() < deadline {
        let base_url = cfg.effective_web_base_url();
        let url = format!("{}/api/health", base_url.trim_end_matches('/'));
        match http
            .get(&url)
            .timeout(Duration::from_millis(2500))
            .send()
            .await
        {
            Ok(res) if res.status().is_success() => {
                if let Ok(body) = res.json::<Value>().await {
                    if body.get("status").and_then(|v| v.as_str()) == Some("ok") {
                        let built_ok = match expected_built_at.filter(|s| !s.is_empty()) {
                            Some(eb) => body.get("builtAt").and_then(|v| v.as_str()) == Some(eb),
                            None => true,
                        };
                        let ver_ok = match expected_version.filter(|s| !s.is_empty()) {
                            Some(ev) => {
                                let got =
                                    body.get("version").and_then(|v| v.as_str()).unwrap_or("");
                                normalize_version(got) == normalize_version(ev)
                            }
                            None => true,
                        };
                        if built_ok && ver_ok {
                            return (true, Some(body), None);
                        }
                        last_err = format!(
                            "Waiting for new build (got version={}, builtAt={})",
                            body.get("version").and_then(|v| v.as_str()).unwrap_or("?"),
                            body.get("builtAt").and_then(|v| v.as_str()).unwrap_or("?"),
                        );
                    }
                }
            }
            Ok(res) => last_err = format!("HTTP {}", res.status().as_u16()),
            Err(err) => last_err = err.to_string(),
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    (false, None, Some(last_err))
}
