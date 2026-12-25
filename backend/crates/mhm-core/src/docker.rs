use anyhow::{anyhow, Context, Result};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

#[derive(Debug, Clone, Default)]
pub struct DockerContainerInfo {
    pub short_id: String,
    pub name: String,
    pub image: String,
    pub state: Option<String>,
    pub status: Option<String>,
    pub labels: BTreeMap<String, String>,
}

impl DockerContainerInfo {
    /// Returns true for unnamed containers and Kubernetes pause/POD infra containers.
    pub fn should_skip(&self) -> bool {
        self.name.is_empty() || self.name.starts_with("k8s_POD_")
    }
}

/// Parses a Docker Engine `/containers/json` array payload into typed container info.
pub fn parse_docker_containers(val: &Value) -> Option<Vec<DockerContainerInfo>> {
    let list = val.as_array()?;
    Some(
        list.iter()
            .map(|c| {
                let short_id: String = c
                    .get("Id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .chars()
                    .take(12)
                    .collect();
                let name = c
                    .get("Names")
                    .and_then(|v| v.as_array())
                    .and_then(|a| a.first())
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim_start_matches('/')
                    .to_string();
                let image = c
                    .get("Image")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let state = c.get("State").and_then(|v| v.as_str()).map(String::from);
                let status = c.get("Status").and_then(|v| v.as_str()).map(String::from);
                let mut labels = BTreeMap::new();
                if let Some(map) = c.get("Labels").and_then(|v| v.as_object()) {
                    for (k, v) in map {
                        if let Some(s) = v.as_str() {
                            labels.insert(k.clone(), s.to_string());
                        }
                    }
                }
                DockerContainerInfo {
                    short_id,
                    name,
                    image,
                    state,
                    status,
                    labels,
                }
            })
            .collect(),
    )
}

/// Fetches and parses `/containers/json` over a Docker-compatible Unix socket.
pub async fn list_docker_containers(
    sock_path: &Path,
    timeout: Duration,
) -> Option<Vec<DockerContainerInfo>> {
    let val = unix_socket_get_json(sock_path, "/containers/json", timeout).await?;
    parse_docker_containers(&val)
}

/// Sends a lightweight HTTP/1.1 GET request over a local Unix domain socket
/// (e.g., Colima / OrbStack / Docker Desktop daemon socket) and returns `(status, body)`.
pub async fn unix_socket_http_get(
    sock_path: &Path,
    http_path: &str,
    timeout: Duration,
) -> Result<(u16, String)> {
    tokio::time::timeout(timeout, async move {
        let mut stream = UnixStream::connect(sock_path)
            .await
            .with_context(|| format!("failed to connect unix socket {}", sock_path.display()))?;

        let req = format!(
            "GET {http_path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nAccept: application/json\r\n\r\n"
        );
        stream.write_all(req.as_bytes()).await?;
        stream.flush().await?;

        let mut raw = Vec::with_capacity(8192);
        stream.read_to_end(&mut raw).await?;

        let Some(header_end) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
            return Err(anyhow!("malformed HTTP response over unix socket"));
        };
        let header_bytes = &raw[..header_end];
        let body_bytes = &raw[header_end + 4..];

        let header_str = String::from_utf8_lossy(header_bytes);
        let mut lines = header_str.split("\r\n");
        let status_line = lines.next().unwrap_or("");
        let status: u16 = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| anyhow!("invalid HTTP status line: {status_line}"))?;

        let is_chunked = lines.any(|line| {
            if let Some((k, v)) = line.split_once(':') {
                k.trim().eq_ignore_ascii_case("transfer-encoding")
                    && v.to_lowercase().contains("chunked")
            } else {
                false
            }
        });

        let decoded = if is_chunked {
            decode_chunked(body_bytes)?
        } else {
            body_bytes.to_vec()
        };

        Ok((status, String::from_utf8_lossy(&decoded).into_owned()))
    })
    .await
    .map_err(|_| anyhow!("unix socket request timed out: {http_path}"))?
}

/// Convenience helper returning parsed JSON when the socket request succeeds with HTTP 2xx.
pub async fn unix_socket_get_json(
    sock_path: &Path,
    http_path: &str,
    timeout: Duration,
) -> Option<Value> {
    let (status, body) = unix_socket_http_get(sock_path, http_path, timeout)
        .await
        .ok()?;
    if !(200..300).contains(&status) {
        return None;
    }
    serde_json::from_str::<Value>(&body).ok()
}

/// Decodes HTTP/1.1 `Transfer-Encoding: chunked` body bytes.
pub fn decode_chunked(input: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len());
    let mut pos = 0;

    while pos < input.len() {
        let Some(rel_crlf) = input[pos..].windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let size_line = std::str::from_utf8(&input[pos..pos + rel_crlf])
            .context("invalid chunk size header")?
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        if size_line.is_empty() {
            pos += rel_crlf + 2;
            continue;
        }
        let chunk_len = usize::from_str_radix(size_line, 16)
            .with_context(|| format!("invalid hex chunk size: {size_line}"))?;
        pos += rel_crlf + 2;
        if chunk_len == 0 {
            break;
        }
        if pos + chunk_len > input.len() {
            return Err(anyhow!("truncated chunked body"));
        }
        out.extend_from_slice(&input[pos..pos + chunk_len]);
        pos += chunk_len;
        if input.get(pos..pos + 2) == Some(b"\r\n") {
            pos += 2;
        }
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::UnixListener;

    #[test]
    fn decodes_chunked_transfer_encoding() {
        let raw = b"4\r\nwiki\r\n5\r\npedia\r\nE\r\n in\r\n\r\nchunks.\r\n0\r\n\r\n";
        let decoded = decode_chunked(raw).unwrap();
        assert_eq!(
            String::from_utf8(decoded).unwrap(),
            "wikipedia in\r\n\r\nchunks."
        );
    }

    #[tokio::test]
    async fn unix_socket_handles_content_length_and_chunked() {
        let dir = tempfile::tempdir().unwrap();
        let sock_path = dir.path().join("docker.sock");
        let listener = UnixListener::bind(&sock_path).unwrap();

        let server = tokio::spawn(async move {
            // Request 1: Content-Length
            let (mut s1, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 512];
            let _ = s1.read(&mut buf).await.unwrap();
            let body1 = r#"[{"Id":"abc123","Names":["/redis"]}]"#;
            let resp1 = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body1.len(),
                body1
            );
            s1.write_all(resp1.as_bytes()).await.unwrap();
            drop(s1);

            // Request 2: Chunked
            let (mut s2, _) = listener.accept().await.unwrap();
            let _ = s2.read(&mut buf).await.unwrap();
            // Valid chunked JSON: [{"ok":true}] (13 bytes = 0xd)
            let valid = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\nd\r\n[{\"ok\":true}]\r\n0\r\n\r\n";
            s2.write_all(valid.as_bytes()).await.unwrap();
        });

        let j1 = unix_socket_get_json(&sock_path, "/containers/json", Duration::from_secs(2))
            .await
            .unwrap();
        assert_eq!(j1[0]["Id"], "abc123");

        let j2 = unix_socket_get_json(&sock_path, "/containers/json", Duration::from_secs(2))
            .await
            .unwrap();
        assert_eq!(j2[0]["ok"], true);

        server.await.unwrap();
    }
}
