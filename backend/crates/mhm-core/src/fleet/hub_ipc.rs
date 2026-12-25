use anyhow::Result;
use serde_json::Value;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;
use subtle::ConstantTimeEq;

use crate::config::AppConfig;
use crate::fleet::random_bytes;
use crate::util::write_file_atomic;

#[derive(Debug, Clone)]
pub struct HubIpcError {
    pub status: u16,
    pub message: String,
}

impl fmt::Display for HubIpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for HubIpcError {}

pub fn hub_local_token_path(data_dir: &Path) -> PathBuf {
    data_dir.join(".hub-local-token")
}

pub fn ensure_hub_local_token(data_dir: &Path) -> Result<String> {
    let p = hub_local_token_path(data_dir);
    if let Ok(existing) = std::fs::read_to_string(&p) {
        let trimmed = existing.trim();
        if trimmed.len() >= 32 {
            return Ok(trimmed.to_string());
        }
    }
    let token = hex::encode(random_bytes(32));
    write_file_atomic(&p, format!("{token}\n").as_bytes(), Some(0o600))?;
    Ok(token)
}

pub fn verify_hub_local_token(data_dir: &Path, supplied: Option<&str>) -> bool {
    let clean = supplied.unwrap_or("").trim();
    if clean.is_empty() {
        return false;
    }
    let Ok(expected_raw) = std::fs::read_to_string(hub_local_token_path(data_dir)) else {
        return false;
    };
    let expected = expected_raw.trim();
    if expected.is_empty() || expected.len() != clean.len() {
        return false;
    }
    bool::from(expected.as_bytes().ct_eq(clean.as_bytes()))
}

pub async fn query_hub_internal(
    cfg: &AppConfig,
    http: &reqwest::Client,
    api_path: &str,
    method: &str,
    body: Option<&Value>,
    timeout_ms: u64,
) -> std::result::Result<Option<Value>, HubIpcError> {
    if cfg.is_node_mode() {
        return Ok(None);
    }
    let Ok(raw_tok) = std::fs::read_to_string(hub_local_token_path(&cfg.data_dir)) else {
        return Ok(None);
    };
    let token = raw_tok.trim();
    if token.is_empty() {
        return Ok(None);
    }
    let url = format!("{}{api_path}", cfg.effective_web_base_url());
    let m = reqwest::Method::from_bytes(method.as_bytes()).unwrap_or(reqwest::Method::GET);
    let mut req = http
        .request(m, &url)
        .timeout(Duration::from_millis(timeout_ms))
        .header("X-Hub-Local-Token", token);
    if let Some(b) = body {
        req = req.json(b);
    }
    match req.send().await {
        Ok(res) if res.status().is_success() => Ok(res.json::<Value>().await.ok()),
        Ok(res) => {
            let status = res.status().as_u16();
            if let Ok(err_val) = res.json::<Value>().await {
                if let Some(msg) = err_val.get("error").and_then(|v| v.as_str()) {
                    return Err(HubIpcError {
                        status,
                        message: msg.to_string(),
                    });
                }
            }
            if status == 400 || status == 404 || status == 502 {
                return Err(HubIpcError {
                    status,
                    message: format!("Hub 内部接口返回 HTTP {status}"),
                });
            }
            Ok(None)
        }
        Err(_) => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hub_local_ipc_token_create_and_verify() {
        let dir = tempfile::tempdir().unwrap();
        let tok = ensure_hub_local_token(dir.path()).unwrap();
        assert_eq!(tok.len(), 64);
        assert!(verify_hub_local_token(dir.path(), Some(&tok)));
        assert!(!verify_hub_local_token(dir.path(), Some("wrong")));
        assert!(!verify_hub_local_token(dir.path(), None));
    }
}
