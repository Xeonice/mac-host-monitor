use chrono::Utc;
use regex::Regex;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::sync::LazyLock;
use std::time::Duration;

use crate::config::{detect_docker_socket, AppConfig, DEFAULT_BESZEL_AGENT_PORT};
use crate::deploy::launchd;
use crate::deploy::paths::DeployPaths;
use crate::docker::{list_docker_containers, DockerContainerInfo};
use crate::services::targets::MonitoredTargets;
use crate::util::{run_cmd_stdout, sanitize_service_id, strip_k8s_pod_suffix};

static IGNORED_PROC_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(ControlCe|rapportd|AirPlayXP|sharingd|identitys|mDNSRespo|remoted|loginwind|WindowSer|launchd)")
        .unwrap()
});

fn is_ignored_port(port: u16, cfg: &AppConfig) -> bool {
    port == cfg.port
        || port == cfg.gateway_port
        || port == cfg.victoria_logs_port()
        || port == cfg.beszel_port()
        || matches!(port, DEFAULT_BESZEL_AGENT_PORT | 5000 | 7000)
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
    sanitize_service_id(raw, 42, || "service".to_string())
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

pub async fn discover_local_services(cfg: &AppConfig, monitored: &MonitoredTargets) -> Value {
    let (ports, containers, agents) = tokio::join!(
        discover_listening_ports(cfg, monitored),
        discover_docker_containers(monitored),
        discover_launch_agents(monitored),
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

async fn discover_listening_ports(cfg: &AppConfig, monitored: &MonitoredTargets) -> Vec<Value> {
    let Some(stdout) = run_cmd_stdout("lsof", &["-nP", "-iTCP", "-sTCP:LISTEN"], 4000, &[]).await
    else {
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
        if port == 0
            || port > 49000
            || is_ignored_port(port, cfg)
            || IGNORED_PROC_RE.is_match(&proc)
        {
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
        let already = monitored.matches_local_port(port);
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

async fn discover_docker_containers(monitored: &MonitoredTargets) -> Vec<Value> {
    let Some(sock) = detect_docker_socket() else {
        return Vec::new();
    };
    discover_docker_containers_from_socket(&sock, monitored).await
}

pub(crate) fn docker_containers_to_discovery_candidates(
    list: &[DockerContainerInfo],
    monitored: &MonitoredTargets,
) -> Vec<Value> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for c in list {
        if c.should_skip() {
            continue;
        }
        let raw_name = c.name.as_str();
        let k8s_ns = c
            .labels
            .get("io.kubernetes.pod.namespace")
            .map(String::as_str);
        let k8s_pod = c.labels.get("io.kubernetes.pod.name").map(String::as_str);
        let k8s_ctr = c
            .labels
            .get("io.kubernetes.container.name")
            .map(String::as_str);
        let status = c.status.as_deref().unwrap_or("Running");
        let image: String = c.image.chars().take(48).collect();

        if let (Some(ns), Some(pod), Some(ctr)) = (k8s_ns, k8s_pod, k8s_ctr) {
            let prefix = strip_k8s_pod_suffix(pod);
            let key = format!("k8s:{ns}:{prefix}");
            if !seen.insert(key.clone()) {
                continue;
            }
            let already = monitored.matches_k8s_pod(ns, pod);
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
            let already = monitored.matches_docker_in_list(c, list);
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

pub(crate) async fn discover_docker_containers_from_socket(
    sock: &std::path::Path,
    monitored: &MonitoredTargets,
) -> Vec<Value> {
    let Some(list) = list_docker_containers(sock, Duration::from_secs(3)).await else {
        return Vec::new();
    };
    docker_containers_to_discovery_candidates(&list, monitored)
}

async fn discover_launch_agents(monitored: &MonitoredTargets) -> Vec<Value> {
    let dir = DeployPaths::from_home().launch_agents_dir;
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };

    let pid_map = launchd::list_services().await;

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
        let already = monitored.matches_launchd(label);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::test_config;
    use crate::docker::parse_docker_containers;
    use crate::services::definitions::{AtomicCheckDef, ServiceDef};
    use crate::services::targets::LocalHostIdentity;

    #[test]
    fn exact_monitored_target_matching_rejects_substrings_and_remote_ports() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = test_config(dir.path());
        let local = LocalHostIdentity {
            host_name: "hub-mac".into(),
            lan_ip: "192.168.1.10".into(),
            tailscale_ip: "100.64.0.10".into(),
        };
        let defs = vec![
            ServiceDef {
                id: "svc-ports".into(),
                name: "Ports".into(),
                checks: Some(vec![
                    // Local port 18080 and invalid port 80801 must NOT match 8080
                    AtomicCheckDef {
                        check_type: "tcp".into(),
                        host: Some("127.0.0.1".into()),
                        port: Some(18080),
                        ..Default::default()
                    },
                    AtomicCheckDef {
                        check_type: "http".into(),
                        url: Some("http://127.0.0.1:80801/health".into()),
                        ..Default::default()
                    },
                    AtomicCheckDef {
                        check_type: "tcp".into(),
                        host: Some("127.0.0.1".into()),
                        port: Some(8081),
                        ..Default::default()
                    },
                    // Remote NAS port 8080 must NOT match local 8080
                    AtomicCheckDef {
                        check_type: "tcp".into(),
                        host: Some("192.168.1.99".into()),
                        port: Some(8080),
                        ..Default::default()
                    },
                    // Local LAN IP port 3000 DOES match local 3000
                    AtomicCheckDef {
                        check_type: "http".into(),
                        url: Some("http://192.168.1.10:3000/health".into()),
                        ..Default::default()
                    },
                    // Container "my-api-server" must NOT match container "api"
                    AtomicCheckDef {
                        check_type: "docker".into(),
                        container: Some("my-api-server".into()),
                        ..Default::default()
                    },
                    // K8s pod prefix in default namespace
                    AtomicCheckDef {
                        check_type: "k8s_pod".into(),
                        namespace: Some("default".into()),
                        prefix: Some("web-app".into()),
                        ..Default::default()
                    },
                    // Launchd exact label
                    AtomicCheckDef {
                        check_type: "launchd".into(),
                        launchd_label: Some("com.example.sync-worker".into()),
                        ..Default::default()
                    },
                ]),
                ..Default::default()
            },
            // Built-in hermes_health exposes its launchd_label + local url port
            ServiceDef {
                id: "hermes".into(),
                name: "Hermes".into(),
                svc_type: Some("hermes_health".into()),
                extra: [
                    ("url".into(), json!("http://127.0.0.1:8642/health/detailed")),
                    ("launchd_label".into(), json!("ai.hermes.gateway")),
                ]
                .into_iter()
                .collect(),
                ..Default::default()
            },
        ];

        let targets = MonitoredTargets::from_definitions(&cfg, &defs, &local);
        // Port 18080/80801/8081 vs 8080/808 & remote port 8080
        assert!(targets.matches_local_port(18080));
        assert!(targets.matches_local_port(8081));
        assert!(!targets.matches_local_port(8080));
        assert!(!targets.matches_local_port(808));
        assert!(targets.matches_local_port(3000));
        assert!(targets.matches_local_port(8642));

        // Docker keyword matching + exact-match precedence
        let mk_ctr = |name: &str, short_id: &str, state: &str| DockerContainerInfo {
            short_id: short_id.into(),
            name: name.into(),
            image: "img:latest".into(),
            state: Some(state.into()),
            status: Some(state.into()),
            labels: Default::default(),
        };
        let list_basic = vec![
            mk_ctr("my-api-server", "aaa", "running"),
            mk_ctr("api", "bbb", "running"),
            mk_ctr("my-api-server-2", "ccc", "running"),
        ];
        // Exact match "my-api-server" wins over substring "my-api-server-2", and "api" is not hit
        assert!(targets.matches_docker_in_list(&list_basic[0], &list_basic));
        assert!(!targets.matches_docker_in_list(&list_basic[1], &list_basic));
        assert!(!targets.matches_docker_in_list(&list_basic[2], &list_basic));

        // Keyword target "web" matches compose-generated "proj-web-1" (both probe & discovery)
        let mut kw_targets = MonitoredTargets::default();
        kw_targets.add_container("web");
        let list_web = vec![mk_ctr("proj-web-1", "w111", "running")];
        assert!(kw_targets.matches_docker_in_list(&list_web[0], &list_web));
        let web_disc = docker_containers_to_discovery_candidates(&list_web, &kw_targets);
        assert_eq!(web_disc[0]["alreadyMonitored"], json!(true));

        // Exact match "api" takes precedence over earlier exited "api-old"
        let mut api_targets = MonitoredTargets::default();
        api_targets.add_container("api");
        let list_api = vec![
            mk_ctr("api-old", "old1", "exited"),
            mk_ctr("api", "cur1", "running"),
        ];
        assert!(!api_targets.matches_docker_in_list(&list_api[0], &list_api));
        assert!(api_targets.matches_docker_in_list(&list_api[1], &list_api));
        let api_disc = docker_containers_to_discovery_candidates(&list_api, &api_targets);
        let disc_by_title: std::collections::HashMap<_, _> = api_disc
            .iter()
            .map(|v| {
                (
                    v["title"].as_str().unwrap(),
                    v["alreadyMonitored"].as_bool().unwrap(),
                )
            })
            .collect();
        assert!(disc_by_title["api"]);
        assert!(!disc_by_title["api-old"]);

        // K8s pod namespace + prefix match, AND empty prefix matches whole namespace only
        assert!(targets.matches_k8s_pod("default", "web-app-6d49f-x1"));
        assert!(!targets.matches_k8s_pod("kube-system", "web-app-6d49f-x1"));
        assert!(!targets.matches_k8s_pod("default", "other-web-app-1"));

        let mut ns_only_targets = MonitoredTargets::default();
        ns_only_targets.add_k8s_pod("prod", "");
        assert!(ns_only_targets.matches_k8s_pod("prod", "any-pod-123"));
        assert!(!ns_only_targets.matches_k8s_pod("staging", "any-pod-123"));

        // Launchd exact label match (short suffix or prefix does not match)
        assert!(targets.matches_launchd("com.example.sync-worker"));
        assert!(targets.matches_launchd("ai.hermes.gateway"));
        assert!(!targets.matches_launchd("com.example.sync-worker.extra"));
        assert!(!targets.matches_launchd("sync-worker"));
    }

    #[test]
    fn parsed_docker_containers_preserve_all_three_consumer_semantics() {
        let sample = serde_json::json!([
            {
                "Id": "11112222333344445555",
                "Names": ["/api-server"],
                "Image": "nginx:1.27",
                "State": "running",
                "Status": "Up 2 hours",
                "Labels": { "monitor.enable": "true" }
            },
            {
                "Id": "aaaabbbbccccddddeeee",
                "Names": ["/worker-no-status"],
                "Image": "worker:latest",
                "State": "running"
            },
            {
                "Id": "ffff0000111122223333",
                "Names": ["/bare-no-state-or-status"],
                "Image": "alpine:3"
            },
            {
                "Id": "99998888777766665555",
                "Names": [],
                "Image": "unnamed:1",
                "State": "running",
                "Status": "Up 5 minutes"
            },
            {
                "Id": "55554444333322221111",
                "Names": ["/k8s_POD_web-123"],
                "Image": "registry.k8s.io/pause:3.9",
                "State": "running",
                "Status": "Up 1 day"
            }
        ]);

        let parsed = parse_docker_containers(&sample).unwrap();
        assert_eq!(parsed.len(), 5);
        assert_eq!(parsed[0].short_id, "111122223333");
        assert_eq!(parsed[0].name, "api-server");
        assert!(!parsed[0].should_skip());
        assert!(parsed[3].should_skip());
        assert!(parsed[4].should_skip());

        let tel_rows = crate::host::workloads::docker_containers_to_telemetry_rows(
            &parsed,
            &std::collections::HashMap::new(),
            "2026-01-01T00:00:00Z",
        );
        assert_eq!(tel_rows.len(), 3);
        let tel_by_name: std::collections::HashMap<_, _> =
            tel_rows.iter().map(|r| (r.name.as_str(), r)).collect();
        assert_eq!(tel_by_name["api-server"].status, "Up 2 hours");
        assert_eq!(tel_by_name["api-server"].health, 1);
        assert_eq!(tel_by_name["worker-no-status"].status, "running");
        assert_eq!(tel_by_name["worker-no-status"].health, 1);
        assert_eq!(tel_by_name["bare-no-state-or-status"].status, "running");
        assert_eq!(tel_by_name["bare-no-state-or-status"].health, 0);

        let disc = docker_containers_to_discovery_candidates(&parsed, &MonitoredTargets::default());
        assert_eq!(disc.len(), 3);
        let worker_disc = disc
            .iter()
            .find(|v| v["title"] == "worker-no-status")
            .unwrap();
        assert!(worker_disc["subtitle"]
            .as_str()
            .unwrap()
            .ends_with("Running"));
        let bare_disc = disc
            .iter()
            .find(|v| v["title"] == "bare-no-state-or-status")
            .unwrap();
        assert!(bare_disc["subtitle"].as_str().unwrap().ends_with("Running"));

        assert_eq!(parsed.len(), 5);
        assert_eq!(parsed[1].name, "worker-no-status");
        assert_eq!(parsed[1].state.as_deref(), Some("running"));
        assert_eq!(parsed[1].status, None);
        assert_eq!(parsed[2].name, "bare-no-state-or-status");
        assert_eq!(parsed[2].state, None);
        assert_eq!(parsed[2].status, None);
        assert_eq!(parsed[3].name, "");
        assert_eq!(parsed[4].name, "k8s_POD_web-123");
    }
}
