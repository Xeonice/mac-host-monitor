use chrono::Utc;
use regex::Regex;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::process::Stdio;
use std::sync::LazyLock;
use std::time::Duration;
use tokio::process::Command;

use crate::beszel::get_local_host_name;
use crate::config::{detect_docker_socket, AppConfig};
use crate::docker::unix_socket_get_json;
use crate::telemetry::LocalMachineMeta;

static IGNORED_PROC_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(ControlCe|rapportd|AirPlayXP|sharingd|identitys|mDNSRespo|remoted|loginwind|WindowSer|launchd)")
        .unwrap()
});
static K8S_POD_SUFFIX_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"-[a-z0-9]{5,10}(-[a-z0-9]{5})?$").unwrap());
static NON_ID_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^a-z0-9-_]+").unwrap());

fn is_ignored_port(port: u16) -> bool {
    matches!(port, 8090 | 8095 | 8096 | 9428 | 45876 | 5000 | 7000)
}

fn well_known_port(port: u16) -> Option<(&'static str, &'static str, Option<&'static str>)> {
    match port {
        1234 => Some(("LM Studio", "http", Some("/v1/models"))),
        3000 => Some(("Web / Grafana", "http", Some("/"))),
        3306 => Some(("MySQL", "tcp", None)),
        5432 => Some(("PostgreSQL", "tcp", None)),
        6379 => Some(("Redis", "tcp", None)),
        8080 => Some(("HTTP Service :8080", "http", Some("/"))),
        8088 => Some(("API Gateway :8088", "http", Some("/v1/models"))),
        9090 => Some(("Prometheus", "http", Some("/-/healthy"))),
        11434 => Some(("Ollama", "http", Some("/api/tags"))),
        27017 => Some(("MongoDB", "tcp", None)),
        _ => None,
    }
}

fn safe_id(raw: &str) -> String {
    let lower = raw.to_lowercase();
    let replaced = NON_ID_RE.replace_all(&lower, "-");
    let trimmed = replaced.trim_matches('-');
    let out: String = trimmed.chars().take(42).collect();
    if out.is_empty() {
        "service".to_string()
    } else {
        out
    }
}

fn unescape_lsof_proc(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 3 < bytes.len() && bytes[i + 1] == b'x' {
            if let Ok(hex_str) = std::str::from_utf8(&bytes[i + 2..i + 4]) {
                if let Ok(val) = u8::from_str_radix(hex_str, 16) {
                    out.push(val as char);
                    i += 4;
                    continue;
                }
            }
        }
        out.push(bytes[i] as char);
        i += 1;
    }
    out
}

pub async fn discover_local_services(existing_blob: &str) -> Value {
    let lower_blob = existing_blob.to_lowercase();
    let (ports, containers, agents) = tokio::join!(
        discover_listening_ports(&lower_blob),
        discover_docker_containers(&lower_blob),
        discover_launch_agents(&lower_blob),
    );
    let mut candidates = Vec::with_capacity(ports.len() + containers.len() + agents.len());
    candidates.extend(ports);
    candidates.extend(containers);
    candidates.extend(agents);
    json!({
        "scannedAt": Utc::now().timestamp_millis(),
        "candidates": candidates,
    })
}

async fn run_stdout(bin: &str, args: &[&str], timeout_ms: u64) -> Option<String> {
    let mut cmd = Command::new(bin);
    cmd.args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_millis(timeout_ms), cmd.output())
        .await
        .ok()?
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

async fn discover_listening_ports(existing_blob: &str) -> Vec<Value> {
    let Some(stdout) = run_stdout("lsof", &["-nP", "-iTCP", "-sTCP:LISTEN"], 4000).await else {
        return Vec::new();
    };
    let mut by_port: BTreeMap<u16, (String, String, String)> = BTreeMap::new();
    for line in stdout.lines().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 9 {
            continue;
        }
        let proc = unescape_lsof_proc(cols[0]);
        let pid = cols[1].to_string();
        let name_col = cols[8];
        let Some((addr, port_str)) = name_col.rsplit_once(':') else {
            continue;
        };
        let Ok(port) = port_str.parse::<u16>() else {
            continue;
        };
        if port == 0 || port > 49000 || is_ignored_port(port) || IGNORED_PROC_RE.is_match(&proc) {
            continue;
        }
        by_port
            .entry(port)
            .or_insert_with(|| (proc, pid, addr.to_string()));
    }

    let mut out = Vec::new();
    for (port, (proc, pid, addr)) in by_port {
        let known = well_known_port(port);
        let title = match known {
            Some((name, _, _)) => format!("{name} (:{port})"),
            None => format!("{proc} (:{port})"),
        };
        let already = existing_blob.contains(&format!(":{port}"))
            || existing_blob.contains(&format!("\"port\":{port}"))
            || existing_blob.contains(&format!("\"local_port\":{port}"));
        let check = match known {
            Some((_, "http", path)) => json!({
                "type": "http",
                "url": format!("http://127.0.0.1:{port}{}", path.unwrap_or("/")),
                "label": format!("HTTP :{port}"),
                "severity": "critical",
            }),
            _ => json!({
                "type": "tcp",
                "host": "127.0.0.1",
                "port": port,
                "label": format!("TCP :{port}"),
                "severity": "critical",
            }),
        };
        let draft_name = match known {
            Some((name, _, _)) => name.to_string(),
            None => format!("{proc} :{port}"),
        };
        out.push(json!({
            "key": format!("port-{port}"),
            "kind": "port",
            "title": title,
            "subtitle": format!("进程 {proc} (PID {pid}) · 监听 {addr}:{port}"),
            "alreadyMonitored": already,
            "draft": {
                "id": safe_id(&format!("{proc}-{port}")),
                "host": "local",
                "group": "host",
                "name": draft_name,
                "type": "composite",
                "checks": [check],
                "log_service": "all",
            }
        }));
    }
    out
}

async fn discover_docker_containers(existing_blob: &str) -> Vec<Value> {
    let Some(sock) = detect_docker_socket() else {
        return Vec::new();
    };
    let Some(val) = unix_socket_get_json(&sock, "/containers/json", Duration::from_secs(3)).await
    else {
        return Vec::new();
    };
    let Some(list) = val.as_array() else {
        return Vec::new();
    };

    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for c in list {
        let raw_name = c
            .get("Names")
            .and_then(|v| v.as_array())
            .and_then(|a| a.first())
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim_start_matches('/');
        if raw_name.is_empty() || raw_name.starts_with("k8s_POD_") {
            continue;
        }
        let labels = c.get("Labels").and_then(|v| v.as_object());
        let k8s_ns = labels
            .and_then(|m| m.get("io.kubernetes.pod.namespace"))
            .and_then(|v| v.as_str());
        let k8s_pod = labels
            .and_then(|m| m.get("io.kubernetes.pod.name"))
            .and_then(|v| v.as_str());
        let k8s_ctr = labels
            .and_then(|m| m.get("io.kubernetes.container.name"))
            .and_then(|v| v.as_str());
        let status = c
            .get("Status")
            .and_then(|v| v.as_str())
            .unwrap_or("Running");
        let image: String = c
            .get("Image")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .chars()
            .take(48)
            .collect();

        if let (Some(ns), Some(pod), Some(ctr)) = (k8s_ns, k8s_pod, k8s_ctr) {
            let stripped = K8S_POD_SUFFIX_RE.replace(pod, "");
            let prefix = if stripped.is_empty() {
                pod.to_string()
            } else {
                stripped.into_owned()
            };
            let key = format!("k8s:{ns}:{prefix}");
            if !seen.insert(key.clone()) {
                continue;
            }
            let already = existing_blob.contains(&prefix.to_lowercase());
            out.push(json!({
                "key": key,
                "kind": "container",
                "title": format!("{prefix} ({ns})"),
                "subtitle": format!("K8s Pod · 容器 {ctr} · {status}"),
                "alreadyMonitored": already,
                "draft": {
                    "id": safe_id(&format!("k8s-{ns}-{prefix}")),
                    "host": "local",
                    "group": "k8s",
                    "name": prefix,
                    "type": "composite",
                    "checks": [{
                        "type": "k8s_pod",
                        "namespace": ns,
                        "prefix": prefix,
                        "label": format!("{prefix} Pod"),
                        "severity": "critical",
                    }],
                    "log_service": format!("{ns}/{ctr}"),
                }
            }));
        } else {
            let key = format!("docker:{raw_name}");
            if !seen.insert(key.clone()) {
                continue;
            }
            let already = existing_blob.contains(&raw_name.to_lowercase());
            out.push(json!({
                "key": key,
                "kind": "container",
                "title": raw_name,
                "subtitle": format!("Docker 容器 · {image} · {status}"),
                "alreadyMonitored": already,
                "draft": {
                    "id": safe_id(&format!("docker-{raw_name}")),
                    "host": "local",
                    "group": "k8s",
                    "name": raw_name,
                    "type": "composite",
                    "checks": [{
                        "type": "docker",
                        "container": raw_name,
                        "label": raw_name,
                        "severity": "critical",
                    }],
                    "log_service": raw_name,
                }
            }));
        }
    }
    out
}

async fn discover_launch_agents(existing_blob: &str) -> Vec<Value> {
    let Some(home) = dirs::home_dir() else {
        return Vec::new();
    };
    let dir = home.join("Library/LaunchAgents");
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };

    let mut pid_map: HashMap<String, String> = HashMap::new();
    if let Some(stdout) = run_stdout("launchctl", &["list"], 3000).await {
        for line in stdout.lines().skip(1) {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() >= 3 {
                pid_map.insert(parts[2].to_string(), parts[0].to_string());
            }
        }
    }

    let mut files: Vec<String> = rd
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.ends_with(".plist"))
        .collect();
    files.sort();

    let mut out = Vec::new();
    for file in files {
        let label = file.trim_end_matches(".plist");
        if label.starts_with("local.monitor.") || label.starts_with("com.apple.") {
            continue;
        }
        let pid = pid_map.get(label).map(String::as_str);
        let parts: Vec<&str> = label.split('.').collect();
        let short_name = if parts.len() >= 2 {
            parts[parts.len() - 2..].join(".")
        } else {
            label.to_string()
        };
        let already = existing_blob.contains(&label.to_lowercase())
            || existing_blob.contains(&short_name.to_lowercase());
        let subtitle = match pid {
            Some(p) if p != "-" => format!("LaunchAgent · 运行中 (PID {p})"),
            _ => "LaunchAgent · 已安装（当前未常驻）".to_string(),
        };
        out.push(json!({
            "key": format!("launchd-{label}"),
            "kind": "launchagent",
            "title": label,
            "subtitle": subtitle,
            "alreadyMonitored": already,
            "draft": {
                "id": safe_id(&short_name),
                "host": "local",
                "group": "host",
                "name": short_name,
                "type": "composite",
                "checks": [{
                    "type": "launchd",
                    "launchd_label": label,
                    "label": short_name,
                    "severity": "critical",
                }],
                "log_service": "all",
            }
        }));
    }
    out
}

pub async fn get_node_onboarding_info(cfg: &AppConfig, meta: &LocalMachineMeta) -> Value {
    let pub_file = cfg.data_dir.join("beszel/id_ed25519.pub");
    let priv_file = cfg.data_dir.join("beszel/id_ed25519");
    let beszel_public_key = if let Ok(s) = std::fs::read_to_string(&pub_file) {
        s.trim().to_string()
    } else if priv_file.exists() {
        let priv_str = priv_file.to_string_lossy().into_owned();
        run_stdout("ssh-keygen", &["-y", "-f", &priv_str], 3000)
            .await
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    } else {
        String::new()
    };

    let hub_ip = if !meta.tailscale_ip.is_empty() {
        meta.tailscale_ip.as_str()
    } else if !meta.lan_ip.is_empty() {
        meta.lan_ip.as_str()
    } else {
        "<HUB_IP>"
    };
    let gw_port: u16 = std::env::var("NODE_GATEWAY_PORT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(8096);
    let rec_host = if hub_ip == "<HUB_IP>" {
        "127.0.0.1"
    } else {
        hub_ip
    };

    json!({
        "localHostName": get_local_host_name(cfg),
        "hubIp": hub_ip,
        "tailscaleIp": meta.tailscale_ip,
        "lanIp": meta.lan_ip,
        "nodeGatewayPort": gw_port,
        "recommendedGatewayUrl": format!("http://{rec_host}:{gw_port}"),
        "pairingEndpoint": "/api/nodes/pair",
        "beszelOptional": true,
        "beszelPublicKey": beszel_public_key,
        "beszelAgentPort": 45876,
        "victorialogsEndpoint": format!("http://{hub_ip}:9428/insert/jsonline?_stream_fields=host,source_type,service&_msg_field=message&_time_field=timestamp"),
        "servicesDDir": cfg.config_dir.join("services.d").to_string_lossy(),
        "hostLogDirConvention": "~/logs/<service-name>/*.log",
    })
}
