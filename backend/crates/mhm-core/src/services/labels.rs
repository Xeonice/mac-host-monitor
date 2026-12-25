use serde_json::Value;
use std::collections::{BTreeMap, HashSet};

use crate::config::AppConfig;
use crate::services::batch::{collect_shared_batch, SharedBatchContext};
use crate::services::definitions::{
    load_services_config, parse_tcp_target, sanitize_id, AtomicCheckDef, ServiceConfigIssue,
    ServiceDef,
};
use crate::util::strip_k8s_pod_suffix;

pub(super) fn json_string_map(v: Option<&Value>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    if let Some(Value::Object(map)) = v {
        for (k, val) in map {
            if let Some(s) = val.as_str() {
                out.insert(k.clone(), s.to_string());
            }
        }
    }
    out
}

fn push_http_check(checks: &mut Vec<AtomicCheckDef>, url: String, label: String) {
    checks.push(AtomicCheckDef {
        check_type: "http".to_string(),
        url: Some(url),
        label: Some(label),
        severity: Some("critical".to_string()),
        ..Default::default()
    });
}

fn push_tcp_check(checks: &mut Vec<AtomicCheckDef>, host: String, port: u16) {
    checks.push(AtomicCheckDef {
        check_type: "tcp".to_string(),
        host: Some(host),
        port: Some(port),
        label: Some(format!(":{port}")),
        severity: Some("warn".to_string()),
        ..Default::default()
    });
}

fn append_label_tcp_check(checks: &mut Vec<AtomicCheckDef>, labels: &BTreeMap<String, String>) {
    if let Some(raw_tcp) = labels.get("monitor.tcp") {
        if let Some((host, port)) = parse_tcp_target(raw_tcp) {
            push_tcp_check(checks, host, port);
        }
    }
}

pub(super) fn discover_label_services(
    ctx: &SharedBatchContext,
    existing_ids: &HashSet<String>,
) -> Vec<ServiceDef> {
    let mut discovered = Vec::new();
    let mut seen_ids = existing_ids.clone();

    // 1. Docker containers with label monitor.enable=true
    for ctr in &ctx.docker_containers {
        if !ctr
            .labels
            .get("monitor.enable")
            .map(|v| v.eq_ignore_ascii_case("true"))
            .unwrap_or(false)
        {
            continue;
        }
        if ctr.name.starts_with("k8s_POD_") {
            continue;
        }
        let k8s_ns = ctr.labels.get("io.kubernetes.pod.namespace");
        let k8s_ctr = ctr.labels.get("io.kubernetes.container.name");
        let clean_name = match (k8s_ns, k8s_ctr) {
            (Some(ns), Some(c)) => format!("{ns}/{c}"),
            _ => ctr.name.trim_start_matches('/').to_string(),
        };
        let id = sanitize_id(
            ctr.labels
                .get("monitor.id")
                .map(String::as_str)
                .unwrap_or(&format!("auto-{clean_name}")),
        );
        if !seen_ids.insert(id.clone()) {
            continue;
        }

        let mut checks = vec![AtomicCheckDef {
            check_type: "docker".to_string(),
            container: Some(ctr.name.clone()),
            label: Some("容器运行中".to_string()),
            severity: Some("critical".to_string()),
            ..Default::default()
        }];
        if let Some(url) = ctr.labels.get("monitor.http").filter(|s| !s.is_empty()) {
            let label = ctr
                .labels
                .get("monitor.http_label")
                .cloned()
                .unwrap_or_else(|| "HTTP 健康".to_string());
            push_http_check(&mut checks, url.clone(), label);
        } else if let Some(port_str) = ctr.labels.get("monitor.port") {
            if let Ok(port) = port_str.trim().parse::<u16>() {
                if port > 0 {
                    if let Some(hp) = ctr
                        .labels
                        .get("monitor.health_path")
                        .filter(|s| !s.trim().is_empty())
                    {
                        let p = if hp.starts_with('/') {
                            hp.clone()
                        } else {
                            format!("/{hp}")
                        };
                        push_http_check(
                            &mut checks,
                            format!("http://127.0.0.1:{port}{p}"),
                            format!("HTTP :{port}"),
                        );
                    } else if !ctr.labels.contains_key("monitor.tcp") {
                        push_tcp_check(&mut checks, "127.0.0.1".to_string(), port);
                    }
                }
            }
        }
        append_label_tcp_check(&mut checks, &ctr.labels);

        let group = ctr
            .labels
            .get("monitor.group")
            .filter(|g| matches!(g.as_str(), "host" | "k8s" | "monitor"))
            .cloned()
            .unwrap_or_else(|| {
                if k8s_ns.is_some() {
                    "k8s".to_string()
                } else {
                    "host".to_string()
                }
            });

        discovered.push(ServiceDef {
            id,
            badge: Some("AUTO".to_string()),
            host: Some("local".to_string()),
            group: Some(group),
            name: ctr
                .labels
                .get("monitor.name")
                .cloned()
                .unwrap_or_else(|| clean_name.clone()),
            svc_type: Some("composite".to_string()),
            checks: Some(checks),
            log_service: Some(
                ctr.labels
                    .get("monitor.log_service")
                    .cloned()
                    .unwrap_or(clean_name),
            ),
            source: Some("discovered".to_string()),
            ..Default::default()
        });
    }

    // 2. K8s Pods with annotation/label monitor.enable=true
    for pod in &ctx.pods {
        let mut meta = pod.labels.clone();
        for (k, v) in &pod.annotations {
            meta.insert(k.clone(), v.clone());
        }
        if !meta
            .get("monitor.enable")
            .map(|v| v.eq_ignore_ascii_case("true"))
            .unwrap_or(false)
        {
            continue;
        }
        let base_prefix = strip_k8s_pod_suffix(&pod.name);
        let id = sanitize_id(
            meta.get("monitor.id")
                .map(String::as_str)
                .unwrap_or(&format!("auto-k8s-{}-{base_prefix}", pod.namespace)),
        );
        if !seen_ids.insert(id.clone()) {
            continue;
        }

        let mut checks = vec![AtomicCheckDef {
            check_type: "k8s_pod".to_string(),
            namespace: Some(pod.namespace.clone()),
            prefix: Some(base_prefix.clone()),
            label: Some(format!("{base_prefix} Pod")),
            severity: Some("critical".to_string()),
            ..Default::default()
        }];
        if let Some(url) = meta.get("monitor.http").filter(|s| !s.is_empty()) {
            push_http_check(&mut checks, url.clone(), "HTTP 健康".to_string());
        }
        append_label_tcp_check(&mut checks, &meta);

        let full_name = format!("{}/{base_prefix}", pod.namespace);
        discovered.push(ServiceDef {
            id,
            badge: Some("AUTO".to_string()),
            host: Some("local".to_string()),
            group: Some("k8s".to_string()),
            name: meta
                .get("monitor.name")
                .cloned()
                .unwrap_or_else(|| full_name.clone()),
            svc_type: Some("composite".to_string()),
            checks: Some(checks),
            log_service: Some(
                meta.get("monitor.log_service")
                    .cloned()
                    .unwrap_or(full_name),
            ),
            source: Some("discovered".to_string()),
            ..Default::default()
        });
    }

    discovered
}

pub(super) fn merge_effective_definitions(
    mut configured: Vec<ServiceDef>,
    ctx: &SharedBatchContext,
) -> Vec<ServiceDef> {
    let existing_ids: HashSet<String> = configured.iter().map(|s| s.id.clone()).collect();
    let auto = discover_label_services(ctx, &existing_ids);
    configured.extend(auto);
    configured
}

/// Loads effective service definitions (config + drop-ins + container/Pod label-discovered
/// services) along with effective probe interval and config issues.
pub async fn load_effective_service_definitions(
    cfg: &AppConfig,
) -> (u64, Vec<ServiceDef>, Vec<ServiceConfigIssue>) {
    let scfg = load_services_config(cfg);
    let ctx = collect_shared_batch(&[]).await;
    let defs = merge_effective_definitions(scfg.services, &ctx);
    (scfg.interval_seconds, defs, scfg.config_issues)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::docker::DockerContainerInfo;
    use crate::services::batch::{collect_docker_containers, K8sPodSummary};
    use serde_json::json;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::UnixListener;

    #[test]
    fn discovers_docker_and_k8s_label_services() {
        let mut docker_labels = BTreeMap::new();
        docker_labels.insert("monitor.enable".to_string(), "true".to_string());
        docker_labels.insert("monitor.name".to_string(), "Redis Cache".to_string());
        docker_labels.insert("monitor.port".to_string(), "6379".to_string());

        let mut pod_ann = BTreeMap::new();
        pod_ann.insert("monitor.enable".to_string(), "true".to_string());
        pod_ann.insert(
            "monitor.http".to_string(),
            "http://127.0.0.1:8080/health".to_string(),
        );

        let ctx = SharedBatchContext {
            docker_containers: vec![
                DockerContainerInfo {
                    short_id: "abc".to_string(),
                    name: "redis-1".to_string(),
                    image: String::new(),
                    state: Some("running".to_string()),
                    status: Some("Up 2 hours".to_string()),
                    labels: docker_labels,
                },
                DockerContainerInfo {
                    short_id: "pause".to_string(),
                    name: "k8s_POD_skip".to_string(),
                    image: String::new(),
                    state: Some("running".to_string()),
                    status: Some("Up".to_string()),
                    labels: BTreeMap::new(),
                },
            ],
            pods: vec![K8sPodSummary {
                namespace: "default".to_string(),
                name: "web-api-6d49f87c9b-xk2z4".to_string(),
                ready: true,
                waiting_reason: None,
                labels: BTreeMap::new(),
                annotations: pod_ann,
            }],
            ..Default::default()
        };

        let found = discover_label_services(&ctx, &HashSet::new());
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].id, "auto-redis-1");
        assert_eq!(found[0].checks.as_ref().unwrap().len(), 2);
        assert_eq!(found[1].id, "auto-k8s-default-web-api");
        assert_eq!(found[1].group.as_deref(), Some("k8s"));
    }

    #[tokio::test]
    async fn effective_definitions_include_label_discovered_mark_monitored_and_prefer_config() {
        let dir = tempfile::tempdir().unwrap();
        let sock_path = dir.path().join("docker.sock");
        let u_listener = UnixListener::bind(&sock_path).unwrap();
        let body = json!([
            {
                "Id": "aaa111222333444",
                "Names": ["/caddy-edge"],
                "Image": "caddy:2",
                "State": "running",
                "Status": "Up 3 hours",
                "Labels": {
                    "monitor.enable": "true",
                    "monitor.name": "Auto Caddy"
                }
            },
            {
                "Id": "bbb111222333444",
                "Names": ["/redis-main"],
                "Image": "redis:7",
                "State": "running",
                "Status": "Up 5 hours",
                "Labels": {
                    "monitor.enable": "true",
                    "monitor.name": "Discovered Redis"
                }
            }
        ])
        .to_string();
        let body_clone = body.clone();
        let u_srv = tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = u_listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 512];
                let _ = s.read(&mut buf).await;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body_clone.len(),
                    body_clone
                );
                let _ = s.write_all(resp.as_bytes()).await;
            }
        });

        let docker_containers = collect_docker_containers(Some(&sock_path)).await;
        let ctx = SharedBatchContext {
            docker_containers,
            ..Default::default()
        };

        // Config defines the same ID `auto-redis-main` as the label-discovered service
        let configured = vec![ServiceDef {
            id: "auto-redis-main".to_string(),
            name: "Configured Redis".to_string(),
            svc_type: Some("composite".to_string()),
            source: Some("config".to_string()),
            checks: Some(vec![AtomicCheckDef {
                check_type: "tcp".to_string(),
                host: Some("127.0.0.1".to_string()),
                port: Some(6379),
                ..Default::default()
            }]),
            ..Default::default()
        }];

        let effective = merge_effective_definitions(configured, &ctx);
        assert_eq!(effective.len(), 2);

        let redis_def = effective
            .iter()
            .find(|d| d.id == "auto-redis-main")
            .unwrap();
        assert_eq!(redis_def.name, "Configured Redis");
        assert_eq!(redis_def.source.as_deref(), Some("config"));

        let caddy_def = effective
            .iter()
            .find(|d| d.id == "auto-caddy-edge")
            .unwrap();
        assert_eq!(caddy_def.name, "Auto Caddy");
        assert_eq!(caddy_def.source.as_deref(), Some("discovered"));

        // Discovery uses exact MonitoredTargets from effective definitions, so auto-discovered caddy-edge is alreadyMonitored=true
        let test_cfg = crate::config::test_config(dir.path());
        let monitored = crate::services::targets::MonitoredTargets::from_definitions(
            &test_cfg,
            &effective,
            &crate::services::targets::LocalHostIdentity::default(),
        );
        let candidates = crate::services::discovery::discover_docker_containers_from_socket(
            &sock_path, &monitored,
        )
        .await;
        let caddy_cand = candidates
            .iter()
            .find(|c| c["key"] == "docker:caddy-edge")
            .unwrap();
        assert_eq!(caddy_cand["alreadyMonitored"], json!(true));

        u_srv.abort();
    }
}
