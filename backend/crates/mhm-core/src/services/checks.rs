use regex::Regex;
use serde_json::Value;
use std::path::Path;
use std::sync::LazyLock;
use std::time::{Duration, Instant};
use tokio::net::TcpStream;

use crate::config::expand_home;
use crate::docker::{unix_socket_http_get, DockerContainerInfo};
use crate::models::ProbeLayer;
use crate::services::batch::{K8sPodSummary, SharedBatchContext};
use crate::services::definitions::{AtomicCheckDef, JsonAssertion};
use crate::util::run_cmd_stdout;

static UNHEALTHY_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\(unhealthy\)").unwrap());

pub(super) async fn check_tcp(host: &str, port: u16, timeout_ms: u64) -> (bool, i64) {
    let t0 = Instant::now();
    if port == 0 {
        return (false, 0);
    }
    let addr = format!("{host}:{port}");
    let ok = matches!(
        tokio::time::timeout(Duration::from_millis(timeout_ms), TcpStream::connect(addr)).await,
        Ok(Ok(_))
    );
    (ok, t0.elapsed().as_millis() as i64)
}

pub(super) async fn check_http(
    http: &reqwest::Client,
    url: &str,
    timeout_ms: u64,
    method: &str,
    auth_bearer: Option<&str>,
) -> (bool, u16, i64, String) {
    let t0 = Instant::now();
    if url.trim().is_empty() {
        return (false, 0, 0, String::new());
    }
    let m = reqwest::Method::from_bytes(method.trim().to_uppercase().as_bytes())
        .unwrap_or(reqwest::Method::GET);
    let mut req = http
        .request(m, url)
        .timeout(Duration::from_millis(timeout_ms));
    if let Some(tok) = auth_bearer {
        if !tok.is_empty() {
            req = req.header("Authorization", format!("Bearer {tok}"));
        }
    }
    match req.send().await {
        Ok(res) => {
            let ok = res.status().is_success();
            let status = res.status().as_u16();
            let text = res.text().await.unwrap_or_default();
            (ok, status, t0.elapsed().as_millis() as i64, text)
        }
        Err(_) => (false, 0, t0.elapsed().as_millis() as i64, String::new()),
    }
}

pub(super) async fn check_unix_socket_http(
    sock_path: &Path,
    req_path: &str,
    timeout_ms: u64,
) -> (bool, i64) {
    let t0 = Instant::now();
    if !sock_path.exists() {
        return (false, 0);
    }
    match unix_socket_http_get(sock_path, req_path, Duration::from_millis(timeout_ms)).await {
        Ok((status, _)) => (status < 400, t0.elapsed().as_millis() as i64),
        Err(_) => (false, t0.elapsed().as_millis() as i64),
    }
}

pub fn resolve_json_path<'a>(obj: &'a Value, dot_path: &str) -> Option<Value> {
    let mut cur: std::borrow::Cow<'a, Value> = std::borrow::Cow::Borrowed(obj);
    for seg in dot_path.split('.').filter(|s| !s.is_empty()) {
        match cur.as_ref() {
            Value::Array(arr) if seg == "length" => {
                cur = std::borrow::Cow::Owned(Value::from(arr.len() as u64));
            }
            Value::String(s) if seg == "length" => {
                cur = std::borrow::Cow::Owned(Value::from(s.chars().count() as u64));
            }
            Value::Object(map) => {
                let next = map.get(seg)?;
                cur = std::borrow::Cow::Owned(next.clone());
            }
            _ => return None,
        }
    }
    Some(cur.into_owned())
}

fn value_as_js_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::Null => "null".to_string(),
        other => other.to_string(),
    }
}

pub fn evaluate_json_assertion(obj: &Value, a: &JsonAssertion) -> (bool, String) {
    let val = resolve_json_path(obj, &a.path);
    let segs: Vec<&str> = a.path.split('.').filter(|s| !s.is_empty()).collect();
    let short_path = if segs.len() > 2 {
        segs[segs.len() - 2..].join(".")
    } else {
        segs.join(".")
    };

    if let Some(expected) = &a.equals {
        let actual_str = val.as_ref().map(value_as_js_string);
        let expected_str = value_as_js_string(expected);
        let ok = actual_str.as_deref() == Some(expected_str.as_str());
        let desc = if ok {
            format!(
                "{short_path}={}",
                actual_str.unwrap_or_else(|| "undefined".to_string())
            )
        } else {
            format!("{short_path}≠{expected_str}")
        };
        return (ok, desc);
    }

    if a.not_empty == Some(true) {
        let ok = match &val {
            Some(Value::Array(arr)) => !arr.is_empty(),
            Some(Value::String(s)) => !s.trim().is_empty(),
            Some(Value::Object(map)) => !map.is_empty(),
            Some(Value::Bool(b)) => *b,
            Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0) != 0.0,
            Some(Value::Null) | None => false,
        };
        let desc = if ok {
            format!("{short_path} OK")
        } else {
            format!("{short_path} 为空")
        };
        return (ok, desc);
    }

    let ok = matches!(&val, Some(v) if !v.is_null());
    let desc = if ok {
        format!("{short_path} 存在")
    } else {
        format!("缺少 {short_path}")
    };
    (ok, desc)
}

pub(super) fn pod_matches(pod_ns: &str, pod_name: &str, ns: &str, prefix: &str) -> bool {
    let pf = prefix.trim();
    pod_ns == ns && (pf.is_empty() || pod_name.starts_with(pf))
}

/// Finds the single Docker container that `target` will match: exact name or
/// short ID match always takes precedence over substring name match.
/// Shared by Docker probes and service discovery.
pub(super) fn find_matching_docker_container<'a>(
    containers: &'a [DockerContainerInfo],
    target: &str,
) -> Option<&'a DockerContainerInfo> {
    let t = target.trim().trim_start_matches('/');
    if t.is_empty() {
        return None;
    }
    containers
        .iter()
        .find(|c| {
            c.name.trim_start_matches('/') == t || (!c.short_id.is_empty() && c.short_id == t)
        })
        .or_else(|| {
            containers
                .iter()
                .find(|c| c.name.trim_start_matches('/').contains(t))
        })
}

pub(super) fn launchd_label_matches(candidate_label: &str, target_label: &str) -> bool {
    let t = target_label.trim();
    !t.is_empty() && candidate_label == t
}

pub(super) fn match_pods<'a>(
    pods: &'a [K8sPodSummary],
    ns: &str,
    prefix: &str,
) -> Vec<&'a K8sPodSummary> {
    pods.iter()
        .filter(|p| pod_matches(&p.namespace, &p.name, ns, prefix))
        .collect()
}

pub(super) async fn run_atomic_check(
    http: &reqwest::Client,
    chk: &AtomicCheckDef,
    ctx: &SharedBatchContext,
) -> (bool, i64, ProbeLayer) {
    let fail_state = if chk.severity.as_deref() == Some("warn") {
        "warn"
    } else {
        "down"
    };

    match chk.check_type.as_str() {
        "http" => {
            let url = chk.url.as_deref().unwrap_or("");
            let method = chk.method.as_deref().unwrap_or("GET");
            let (ok, status, ms, text) =
                check_http(http, url, chk.timeout_ms.unwrap_or(3500), method, None).await;
            let status_ok = match chk.expect_status {
                Some(expected) if expected > 0 => status == expected,
                _ => ok,
            };
            let lbl = chk.label.as_deref().unwrap_or("HTTP");
            if !status_ok {
                let status_str = if status == 0 {
                    "ERR".to_string()
                } else {
                    status.to_string()
                };
                return (
                    false,
                    ms,
                    ProbeLayer {
                        text: format!("{lbl} {status_str}"),
                        state: fail_state.to_string(),
                    },
                );
            }

            if let Some(assertions) = chk.assert_json.as_ref().filter(|a| !a.is_empty()) {
                let Ok(parsed) = serde_json::from_str::<Value>(&text) else {
                    return (
                        false,
                        ms,
                        ProbeLayer {
                            text: format!("{lbl} 非 JSON"),
                            state: fail_state.to_string(),
                        },
                    );
                };
                for a in assertions {
                    let (a_ok, desc) = evaluate_json_assertion(&parsed, a);
                    if !a_ok {
                        let prefix = chk
                            .label
                            .as_deref()
                            .filter(|s| !s.is_empty())
                            .map(|l| format!("{l}: "))
                            .unwrap_or_default();
                        return (
                            false,
                            ms,
                            ProbeLayer {
                                text: format!("{prefix}{desc}"),
                                state: fail_state.to_string(),
                            },
                        );
                    }
                }
                let ok_text = chk
                    .label
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .map(|l| format!("{l} OK"))
                    .unwrap_or_else(|| format!("HTTP {status} OK"));
                return (
                    true,
                    ms,
                    ProbeLayer {
                        text: ok_text,
                        state: "ok".to_string(),
                    },
                );
            }

            let ok_text = chk
                .label
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(|l| format!("{l} {status}"))
                .unwrap_or_else(|| format!("HTTP {status}"));
            (
                true,
                ms,
                ProbeLayer {
                    text: ok_text,
                    state: "ok".to_string(),
                },
            )
        }
        "tcp" => {
            let host = chk.host.as_deref().unwrap_or("127.0.0.1");
            let port = chk.port.unwrap_or(0);
            let (ok, ms) = check_tcp(host, port, chk.timeout_ms.unwrap_or(2500)).await;
            let default_lbl = if host == "127.0.0.1" {
                format!(":{port}")
            } else {
                format!("{host}:{port}")
            };
            let lbl = chk
                .label
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or(&default_lbl);
            (
                ok,
                ms,
                ProbeLayer {
                    text: if ok {
                        format!("{lbl} OK")
                    } else {
                        format!("{lbl} 断开")
                    },
                    state: if ok { "ok" } else { fail_state }.to_string(),
                },
            )
        }
        "unix_socket" => {
            let raw_path = chk.path.as_deref().unwrap_or("");
            let sock_path = if raw_path.is_empty() {
                None
            } else {
                Some(expand_home(raw_path))
            };
            let (ok, ms) = match (
                &sock_path,
                chk.http_path.as_deref().filter(|s| !s.is_empty()),
            ) {
                (Some(sp), Some(hp)) => {
                    check_unix_socket_http(sp, hp, chk.timeout_ms.unwrap_or(2500)).await
                }
                (Some(sp), None) => (sp.exists(), 1),
                (None, _) => (false, 0),
            };
            let fallback_lbl = sock_path
                .as_ref()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "socket".to_string());
            let lbl = chk
                .label
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or(&fallback_lbl);
            (
                ok,
                ms,
                ProbeLayer {
                    text: if ok {
                        format!("{lbl} OK")
                    } else {
                        format!("{lbl} 不可达")
                    },
                    state: if ok { "ok" } else { fail_state }.to_string(),
                },
            )
        }
        "process" => {
            let pattern = chk.match_pattern.as_deref().unwrap_or("").trim();
            let ok = if !pattern.is_empty() {
                let flag = if chk.exact == Some(true) { "-x" } else { "-f" };
                run_cmd_stdout(Path::new("pgrep"), &[flag, pattern], 2500, &[])
                    .await
                    .map(|s| !s.trim().is_empty())
                    .unwrap_or(false)
            } else {
                false
            };
            let lbl =
                chk.label
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .unwrap_or(if pattern.is_empty() {
                        "进程"
                    } else {
                        pattern
                    });
            (
                ok,
                2,
                ProbeLayer {
                    text: if ok {
                        format!("{lbl} 运行中")
                    } else {
                        format!("{lbl} 未运行")
                    },
                    state: if ok { "ok" } else { fail_state }.to_string(),
                },
            )
        }
        "launchd" => {
            let target = chk
                .launchd_label
                .as_deref()
                .or(chk.match_pattern.as_deref())
                .unwrap_or("")
                .trim();
            let pid = ctx.launchctl_loaded.get(target).map(String::as_str);
            let ok = matches!(pid, Some(p) if !p.is_empty() && p != "-");
            let lbl = chk
                .label
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or(target);
            (
                ok,
                1,
                ProbeLayer {
                    text: if ok {
                        format!("{lbl} PID {}", pid.unwrap_or(""))
                    } else {
                        format!("{lbl} 未运行")
                    },
                    state: if ok { "ok" } else { fail_state }.to_string(),
                },
            )
        }
        "docker" => {
            let target = chk.container.as_deref().unwrap_or("").trim();
            let matched = find_matching_docker_container(&ctx.docker_containers, target);
            let running = matched
                .map(|c| c.state.as_deref() == Some("running"))
                .unwrap_or(false);
            let unhealthy = matched
                .and_then(|c| c.status.as_deref())
                .map(|s| UNHEALTHY_RE.is_match(s))
                .unwrap_or(false);
            let final_ok = running && !unhealthy;
            let lbl = chk
                .label
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or(if target.is_empty() { "容器" } else { target });
            let text = if final_ok {
                format!("{lbl} Running")
            } else if unhealthy {
                format!("{lbl} Unhealthy")
            } else {
                format!("{lbl} 未运行")
            };
            (
                final_ok,
                2,
                ProbeLayer {
                    text,
                    state: if final_ok { "ok" } else { fail_state }.to_string(),
                },
            )
        }
        "k8s_pod" => {
            let ns = chk.namespace.as_deref().unwrap_or("default");
            let prefix = chk.prefix.as_deref().unwrap_or("").trim();
            let matched = match_pods(&ctx.pods, ns, prefix);
            let rdy = matched.iter().filter(|p| p.ready).count();
            let ok = !matched.is_empty() && rdy == matched.len();
            let crash = matched.iter().find_map(|p| p.waiting_reason.as_deref());
            let lbl = chk
                .label
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or(if prefix.is_empty() { "Pod" } else { prefix });
            let text = if let Some(reason) = crash {
                format!("{lbl}: {reason}")
            } else if !matched.is_empty() {
                format!("{lbl} {rdy}/{}", matched.len())
            } else {
                format!("{lbl} 未找到")
            };
            (
                ok,
                1,
                ProbeLayer {
                    text,
                    state: if ok { "ok" } else { fail_state }.to_string(),
                },
            )
        }
        other => (
            false,
            0,
            ProbeLayer {
                text: format!("未知检查: {other}"),
                state: "warn".to_string(),
            },
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::test_config;
    use crate::services::definitions::ServiceDef;
    use crate::services::probe::test_service_definition;
    use serde_json::json;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, UnixListener};

    #[test]
    fn evaluates_json_paths_and_assertions() {
        let val = json!({
            "status": "ok",
            "ready": true,
            "data": [{ "id": "m1" }, { "id": "m2" }],
            "empty": "",
            "nested": { "state": "connected" }
        });
        assert_eq!(resolve_json_path(&val, "data.length"), Some(json!(2)));
        assert_eq!(
            resolve_json_path(&val, "nested.state"),
            Some(json!("connected"))
        );
        assert!(
            evaluate_json_assertion(
                &val,
                &JsonAssertion {
                    path: "status".to_string(),
                    equals: Some(json!("ok")),
                    exists: None,
                    not_empty: None
                }
            )
            .0
        );
        assert!(
            evaluate_json_assertion(
                &val,
                &JsonAssertion {
                    path: "ready".to_string(),
                    equals: Some(json!("true")),
                    exists: None,
                    not_empty: None
                }
            )
            .0
        );
        assert!(
            !evaluate_json_assertion(
                &val,
                &JsonAssertion {
                    path: "empty".to_string(),
                    equals: None,
                    exists: None,
                    not_empty: Some(true)
                }
            )
            .0
        );
        assert!(
            evaluate_json_assertion(
                &val,
                &JsonAssertion {
                    path: "data".to_string(),
                    equals: None,
                    exists: None,
                    not_empty: Some(true)
                }
            )
            .0
        );
        assert!(
            !evaluate_json_assertion(
                &val,
                &JsonAssertion {
                    path: "missing.key".to_string(),
                    equals: None,
                    exists: Some(true),
                    not_empty: None
                }
            )
            .0
        );
    }

    #[tokio::test]
    async fn executes_http_tcp_and_unix_socket_atomic_checks() {
        // Mock HTTP + TCP listener
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let http_srv = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 1024];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                if n > 0 {
                    let body = r#"{"status":"ok"}"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                }
            }
        });

        // Mock Unix socket HTTP listener
        let dir = tempfile::tempdir().unwrap();
        let sock_path = dir.path().join("mock.sock");
        let u_listener = UnixListener::bind(&sock_path).unwrap();
        let u_srv = tokio::spawn(async move {
            let (mut s, _) = u_listener.accept().await.unwrap();
            let mut buf = [0u8; 512];
            let _ = s.read(&mut buf).await;
            let _ = s
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nOK")
                .await;
        });

        let http = reqwest::Client::new();
        let cfg = test_config(dir.path());
        let def = ServiceDef {
            id: "mock".to_string(),
            name: "Mock".to_string(),
            svc_type: Some("composite".to_string()),
            checks: Some(vec![
                AtomicCheckDef {
                    check_type: "http".to_string(),
                    url: Some(format!("http://127.0.0.1:{port}/health")),
                    label: Some("API".to_string()),
                    assert_json: Some(vec![JsonAssertion {
                        path: "status".to_string(),
                        equals: Some(json!("ok")),
                        exists: None,
                        not_empty: None,
                    }]),
                    ..Default::default()
                },
                AtomicCheckDef {
                    check_type: "tcp".to_string(),
                    host: Some("127.0.0.1".to_string()),
                    port: Some(port),
                    label: Some("Port".to_string()),
                    ..Default::default()
                },
                AtomicCheckDef {
                    check_type: "unix_socket".to_string(),
                    path: Some(sock_path.to_string_lossy().into_owned()),
                    http_path: Some("/_ping".to_string()),
                    label: Some("Sock".to_string()),
                    ..Default::default()
                },
            ]),
            ..Default::default()
        };

        let out = test_service_definition(&http, &cfg, &def).await;
        assert_eq!(out.status, "up");
        assert_eq!(out.layers.len(), 3);
        assert!(out.layers.iter().all(|l| l.state == "ok"));

        http_srv.abort();
        u_srv.abort();
    }

    #[tokio::test]
    async fn docker_and_k8s_probes_match_keywords_exact_precedence_and_empty_prefix() {
        let http = reqwest::Client::new();
        let mk_ctr = |name: &str, short_id: &str, state: &str| DockerContainerInfo {
            short_id: short_id.into(),
            name: name.into(),
            image: "img:latest".into(),
            state: Some(state.into()),
            status: Some(state.into()),
            labels: Default::default(),
        };
        let ctx = SharedBatchContext {
            docker_containers: vec![
                mk_ctr("proj-web-1", "w111", "running"),
                mk_ctr("api-old", "old1", "exited"),
                mk_ctr("api", "cur1", "running"),
            ],
            pods: vec![
                K8sPodSummary {
                    namespace: "prod".into(),
                    name: "worker-a".into(),
                    ready: true,
                    waiting_reason: None,
                    labels: Default::default(),
                    annotations: Default::default(),
                },
                K8sPodSummary {
                    namespace: "prod".into(),
                    name: "worker-b".into(),
                    ready: true,
                    waiting_reason: None,
                    labels: Default::default(),
                    annotations: Default::default(),
                },
                K8sPodSummary {
                    namespace: "other".into(),
                    name: "worker-c".into(),
                    ready: false,
                    waiting_reason: Some("CrashLoopBackOff".into()),
                    labels: Default::default(),
                    annotations: Default::default(),
                },
            ],
            ..Default::default()
        };

        // 1. Keyword "web" hits compose container "proj-web-1"
        let (ok_web, _, layer_web) = run_atomic_check(
            &http,
            &AtomicCheckDef {
                check_type: "docker".into(),
                container: Some("web".into()),
                ..Default::default()
            },
            &ctx,
        )
        .await;
        assert!(ok_web, "layer={layer_web:?}");

        // 2. Exact match "api" takes precedence over earlier exited "api-old"
        let (ok_api, _, layer_api) = run_atomic_check(
            &http,
            &AtomicCheckDef {
                check_type: "docker".into(),
                container: Some("api".into()),
                ..Default::default()
            },
            &ctx,
        )
        .await;
        assert!(ok_api, "layer={layer_api:?}");

        // 3. K8s empty prefix checks entire "prod" namespace (2/2 ready), ignoring "other"
        let (ok_ns, _, layer_ns) = run_atomic_check(
            &http,
            &AtomicCheckDef {
                check_type: "k8s_pod".into(),
                namespace: Some("prod".into()),
                prefix: Some(String::new()),
                ..Default::default()
            },
            &ctx,
        )
        .await;
        assert!(ok_ns, "layer={layer_ns:?}");
        assert_eq!(layer_ns.text, "Pod 2/2");
    }
}
