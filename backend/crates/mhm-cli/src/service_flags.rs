use anyhow::{anyhow, Result};
use serde_json::{json, Value};
use std::path::Path;

use mhm_core::config::expand_home;
use mhm_core::services::definitions::{
    normalize_service_def, parse_tcp_target, AtomicCheckDef, JsonAssertion, ServiceDef,
};

use crate::args::ProbeFlags;

fn parse_assertion(raw: &str) -> JsonAssertion {
    let Some((path, val_raw)) = raw.split_once('=') else {
        return JsonAssertion {
            path: raw.trim().to_string(),
            equals: None,
            exists: None,
            not_empty: Some(true),
        };
    };
    let trimmed = val_raw.trim();
    let val = if trimmed == "true" {
        Value::Bool(true)
    } else if trimmed == "false" {
        Value::Bool(false)
    } else if let Ok(i) = trimmed.parse::<i64>() {
        json!(i)
    } else if let Ok(f) = trimmed.parse::<f64>() {
        json!(f)
    } else {
        Value::String(trimmed.to_string())
    };
    JsonAssertion {
        path: path.trim().to_string(),
        equals: Some(val),
        exists: None,
        not_empty: None,
    }
}

pub(crate) fn build_service_from_flags(flags: &ProbeFlags) -> Result<ServiceDef> {
    if let Some(file_flag) = flags.file.as_deref() {
        let p = expand_home(file_flag);
        let raw = std::fs::read_to_string(&p)?;
        let def: ServiceDef = serde_yaml::from_str(&raw)?;
        return Ok(def);
    }

    let severity = if flags.severity.as_deref() == Some("warn") {
        "warn"
    } else {
        "critical"
    }
    .to_string();
    let assertions: Vec<JsonAssertion> = flags
        .assertions
        .iter()
        .map(|s| parse_assertion(s))
        .collect();
    let mut checks: Vec<AtomicCheckDef> = Vec::new();

    for url in &flags.http {
        let short: String = url
            .trim_start_matches("https://")
            .trim_start_matches("http://")
            .chars()
            .take(28)
            .collect();
        checks.push(AtomicCheckDef {
            check_type: "http".to_string(),
            url: Some(url.clone()),
            label: Some(
                flags
                    .label
                    .clone()
                    .unwrap_or_else(|| format!("HTTP {short}")),
            ),
            severity: Some(severity.clone()),
            expect_status: flags.expect_status,
            assert_json: if assertions.is_empty() {
                None
            } else {
                Some(assertions.clone())
            },
            ..Default::default()
        });
    }

    for tcp_spec in &flags.tcp {
        let (host, port) = parse_tcp_target(tcp_spec)
            .ok_or_else(|| anyhow!("Invalid --tcp target: {tcp_spec}"))?;
        checks.push(AtomicCheckDef {
            check_type: "tcp".to_string(),
            host: Some(host),
            port: Some(port),
            label: Some(format!("TCP :{port}")),
            severity: Some(severity.clone()),
            ..Default::default()
        });
    }

    for sock in &flags.unix_socket {
        let expanded = expand_home(sock);
        let base = Path::new(sock)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| sock.clone());
        checks.push(AtomicCheckDef {
            check_type: "unix_socket".to_string(),
            path: Some(expanded.to_string_lossy().into_owned()),
            http_path: flags.socket_http_path.clone(),
            label: Some(format!("Socket {base}")),
            severity: Some(severity.clone()),
            ..Default::default()
        });
    }

    for m in &flags.process {
        checks.push(AtomicCheckDef {
            check_type: "process".to_string(),
            match_pattern: Some(m.clone()),
            exact: Some(flags.exact),
            label: Some(format!("进程 {m}")),
            severity: Some(severity.clone()),
            ..Default::default()
        });
    }

    for label in &flags.launchd {
        let short = label.rsplit('.').next().unwrap_or(label);
        checks.push(AtomicCheckDef {
            check_type: "launchd".to_string(),
            launchd_label: Some(label.clone()),
            label: Some(format!("Launchd {short}")),
            severity: Some(severity.clone()),
            ..Default::default()
        });
    }

    for ctr in &flags.docker {
        checks.push(AtomicCheckDef {
            check_type: "docker".to_string(),
            container: Some(ctr.clone()),
            label: Some(format!("Docker {ctr}")),
            severity: Some(severity.clone()),
            ..Default::default()
        });
    }

    for pod_spec in &flags.k8s_pod {
        let (ns, prefix) = if let Some((n, p)) = pod_spec.split_once('/') {
            (n, p)
        } else {
            ("default", pod_spec.as_str())
        };
        checks.push(AtomicCheckDef {
            check_type: "k8s_pod".to_string(),
            namespace: Some(ns.to_string()),
            prefix: Some(prefix.to_string()),
            label: Some(format!("Pod {ns}/{prefix}")),
            severity: Some(severity.clone()),
            ..Default::default()
        });
    }

    if checks.is_empty() {
        return Err(anyhow!(
            "至少需要提供一个检查参数：--http <url> | --tcp <host:port> | --unix-socket <path> | --process <match> | --launchd <label> | --docker <name> | --k8s-pod <ns/prefix> 或 --file <yaml>"
        ));
    }

    let name = flags
        .name
        .clone()
        .or_else(|| flags.id.clone())
        .unwrap_or_else(|| "Custom Service".to_string());

    normalize_service_def(&ServiceDef {
        id: flags.id.clone().unwrap_or_default(),
        name,
        badge: flags.badge.clone(),
        host: flags.host.clone(),
        group: flags.group.clone(),
        checks: Some(checks),
        log_service: flags.log_service.clone(),
        force_direct_telegram: Some(flags.force_direct_telegram),
        ..Default::default()
    })
}
