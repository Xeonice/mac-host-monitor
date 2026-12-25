use reqwest::Url;
use std::collections::HashSet;

use crate::config::AppConfig;
use crate::docker::DockerContainerInfo;
use crate::services::checks::{find_matching_docker_container, launchd_label_matches, pod_matches};
use crate::services::definitions::ServiceDef;
use crate::services::integrations::{hermes, lm_studio, monitor_stack};

#[derive(Debug, Clone, Default)]
pub struct LocalHostIdentity {
    pub host_name: String,
    pub lan_ip: String,
    pub tailscale_ip: String,
}

impl LocalHostIdentity {
    pub fn is_local_host(&self, host: &str) -> bool {
        let h = host.trim().trim_matches(|c| c == '[' || c == ']');
        if h.is_empty()
            || h.eq_ignore_ascii_case("localhost")
            || h == "127.0.0.1"
            || h == "::1"
            || h == "0.0.0.0"
            || h == "::"
            || h.eq_ignore_ascii_case("local")
        {
            return true;
        }
        if !self.host_name.is_empty() && h.eq_ignore_ascii_case(&self.host_name) {
            return true;
        }
        if !self.lan_ip.is_empty() && h == self.lan_ip {
            return true;
        }
        if !self.tailscale_ip.is_empty() && h == self.tailscale_ip {
            return true;
        }
        false
    }
}

#[derive(Debug, Clone, Default)]
pub struct MonitoredTargets {
    pub local_ports: HashSet<u16>,
    pub containers: HashSet<String>,
    pub k8s_pods: Vec<(String, String)>, // (namespace, prefix)
    pub launchd_labels: HashSet<String>,
}

impl MonitoredTargets {
    pub(in crate::services) fn add_local_port(
        &mut self,
        host: &str,
        port: u16,
        local: &LocalHostIdentity,
    ) {
        if port > 0 && local.is_local_host(host) {
            self.local_ports.insert(port);
        }
    }

    pub(in crate::services) fn add_url(&mut self, raw_url: &str, local: &LocalHostIdentity) {
        let trimmed = raw_url.trim();
        if trimmed.is_empty() {
            return;
        }
        if let Ok(url) = Url::parse(trimmed) {
            if let (Some(host), Some(port)) = (url.host_str(), url.port_or_known_default()) {
                self.add_local_port(host, port, local);
            }
        }
    }

    pub(in crate::services) fn add_container(&mut self, target: &str) {
        let clean = target.trim().trim_start_matches('/');
        if !clean.is_empty() {
            self.containers.insert(clean.to_string());
        }
    }

    pub(in crate::services) fn add_k8s_pod(&mut self, ns: &str, prefix: &str) {
        self.k8s_pods
            .push((ns.trim().to_string(), prefix.trim().to_string()));
    }

    pub(in crate::services) fn add_launchd_label(&mut self, label: &str) {
        let clean = label.trim();
        if !clean.is_empty() {
            self.launchd_labels.insert(clean.to_string());
        }
    }

    pub fn from_definitions(
        cfg: &AppConfig,
        defs: &[ServiceDef],
        local: &LocalHostIdentity,
    ) -> Self {
        let mut out = Self::default();
        for def in defs {
            out.collect_service(cfg, def, local);
        }
        out
    }

    fn collect_service(&mut self, cfg: &AppConfig, def: &ServiceDef, local: &LocalHostIdentity) {
        let svc_type = def.svc_type.as_deref().unwrap_or("").trim();
        let is_composite = svc_type.is_empty() || svc_type.eq_ignore_ascii_case("composite");

        if is_composite {
            for chk in def.checks.as_deref().unwrap_or(&[]) {
                match chk.check_type.as_str() {
                    "http" => {
                        if let Some(url) = chk.url.as_deref() {
                            self.add_url(url, local);
                        }
                    }
                    "tcp" => {
                        let host = chk.host.as_deref().unwrap_or("127.0.0.1");
                        if let Some(port) = chk.port {
                            self.add_local_port(host, port, local);
                        }
                    }
                    "docker" => {
                        if let Some(ctr) = chk.container.as_deref() {
                            self.add_container(ctr);
                        }
                    }
                    "k8s_pod" => {
                        let ns = chk.namespace.as_deref().unwrap_or("default");
                        let pf = chk.prefix.as_deref().unwrap_or("");
                        self.add_k8s_pod(ns, pf);
                    }
                    "launchd" => {
                        if let Some(lbl) = chk
                            .launchd_label
                            .as_deref()
                            .or(chk.match_pattern.as_deref())
                        {
                            self.add_launchd_label(lbl);
                        }
                    }
                    _ => {}
                }
            }
            return;
        }

        match svc_type {
            "http" | "http_json" => {
                if let Some(url) = def.extra_str("url") {
                    self.add_url(url, local);
                }
                if let Some(extra_url) = def.extra_str("extra_url") {
                    self.add_url(extra_url, local);
                }
            }
            "tcp" => {
                let host = def.extra_str("tcp_host").unwrap_or("127.0.0.1");
                let port = def.extra_u64("tcp_port").unwrap_or(0) as u16;
                self.add_local_port(host, port, local);
            }
            "hermes_health" => hermes::collect_monitored_targets(def, local, self),
            "http_plus_tcp" => lm_studio::collect_monitored_targets(def, local, self),
            "monitor_stack" => monitor_stack::collect_monitored_targets(cfg, def, local, self),
            "k8s_dual" => {
                let ns = def.extra_str("namespace").unwrap_or("default");
                for pf in def.extra_str_list("pod_prefixes").unwrap_or_default() {
                    self.add_k8s_pod(ns, &pf);
                }
                let local_port = def.extra_u64("local_port").unwrap_or(0) as u16;
                self.add_local_port("127.0.0.1", local_port, local);
            }
            "k8s_pods" => {
                if let Some(checks) = def.checks.as_ref().filter(|c| !c.is_empty()) {
                    for c in checks {
                        let ns = c.namespace.as_deref().unwrap_or("default");
                        let pf = c.prefix.as_deref().unwrap_or("");
                        self.add_k8s_pod(ns, pf);
                    }
                } else {
                    let ns = def.extra_str("namespace").unwrap_or("default");
                    for pf in def.extra_str_list("pod_prefixes").unwrap_or_default() {
                        self.add_k8s_pod(ns, &pf);
                    }
                }
            }
            "k8s_multi_port" => {
                for c in def.checks.as_deref().unwrap_or(&[]) {
                    let ns = c.namespace.as_deref().unwrap_or("default");
                    if let Some(pf) = c.prefix.as_deref() {
                        self.add_k8s_pod(ns, pf);
                    }
                    if let Some(port) = c.port {
                        self.add_local_port("127.0.0.1", port, local);
                    }
                }
            }
            _ => {}
        }
    }

    pub fn matches_local_port(&self, port: u16) -> bool {
        self.local_ports.contains(&port)
    }

    /// Returns true if any monitored Docker target resolves to `candidate`
    /// when evaluated against the full `containers` list (matching probe rules).
    pub fn matches_docker_in_list(
        &self,
        candidate: &DockerContainerInfo,
        containers: &[DockerContainerInfo],
    ) -> bool {
        self.containers.iter().any(|t| {
            find_matching_docker_container(containers, t)
                .is_some_and(|hit| hit.name == candidate.name && hit.short_id == candidate.short_id)
        })
    }

    pub fn matches_k8s_pod(&self, ns: &str, pod_name: &str) -> bool {
        self.k8s_pods
            .iter()
            .any(|(t_ns, t_pf)| pod_matches(ns, pod_name, t_ns, t_pf))
    }

    pub fn matches_launchd(&self, label: &str) -> bool {
        self.launchd_labels
            .iter()
            .any(|t| launchd_label_matches(label, t))
    }
}
