use reqwest::Url;

use crate::models::ProbeLayer;
use crate::services::checks::{check_http, check_tcp};
use crate::services::definitions::ServiceDef;
use crate::services::probe::ProbeOutcome;
use crate::services::targets::{LocalHostIdentity, MonitoredTargets};

struct HttpPlusTcpParams<'a> {
    url: &'a str,
    tcp_host: &'a str,
    tcp_port: u16,
    tcp_label: &'a str,
}

fn resolve_params(def: &ServiceDef) -> HttpPlusTcpParams<'_> {
    let tcp_port = def
        .extra_u64("tcp_port")
        .and_then(|p| u16::try_from(p).ok())
        .unwrap_or(0);
    HttpPlusTcpParams {
        url: def.extra_str("url").unwrap_or(""),
        tcp_host: def.extra_str("tcp_host").unwrap_or("127.0.0.1"),
        tcp_port,
        tcp_label: def.extra_str("tcp_label").unwrap_or("TCP"),
    }
}

fn api_label_from_url(url: &str) -> String {
    Url::parse(url.trim())
        .ok()
        .and_then(|u| u.port_or_known_default())
        .map(|port| format!("API :{port}"))
        .unwrap_or_else(|| "API".to_string())
}

pub(in crate::services) fn collect_monitored_targets(
    def: &ServiceDef,
    local: &LocalHostIdentity,
    out: &mut MonitoredTargets,
) {
    let p = resolve_params(def);
    out.add_url(p.url, local);
    out.add_local_port(p.tcp_host, p.tcp_port, local);
}

pub(in crate::services) async fn run_http_plus_tcp_probe(
    http: &reqwest::Client,
    def: &ServiceDef,
) -> ProbeOutcome {
    let p = resolve_params(def);
    let ((h_ok, _, h_ms, _), (t_ok, _)) = tokio::join!(
        check_http(http, p.url, 3500, "GET", None),
        check_tcp(p.tcp_host, p.tcp_port, 2500),
    );
    let api_label = api_label_from_url(p.url);
    let tcp_label = p.tcp_label;
    let layers = vec![
        ProbeLayer {
            text: if h_ok {
                format!("{api_label} OK")
            } else {
                format!("{api_label} 异常")
            },
            state: if h_ok { "ok" } else { "down" }.to_string(),
        },
        ProbeLayer {
            text: if t_ok {
                format!("{tcp_label} OK")
            } else {
                format!("{tcp_label} 断开")
            },
            state: if t_ok { "ok" } else { "warn" }.to_string(),
        },
    ];
    let status = if h_ok && t_ok {
        "up"
    } else if h_ok || t_ok {
        "warn"
    } else {
        "down"
    };
    let summary = if status == "up" {
        format!("正常 ({h_ms} ms)")
    } else if h_ok {
        "lmlink 端口异常".to_string()
    } else {
        "LM Studio API 不可达".to_string()
    };
    ProbeOutcome {
        status: status.to_string(),
        latency_ms: h_ms,
        summary,
        layers,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn api_label_tracks_url_port_and_rejects_out_of_range_tcp_port() {
        assert_eq!(
            api_label_from_url("http://127.0.0.1:8888/v1/models"),
            "API :8888"
        );
        assert_eq!(api_label_from_url("http://127.0.0.1/v1/models"), "API :80");
        assert_eq!(api_label_from_url("not-a-url"), "API");

        let def = ServiceDef {
            extra: [
                ("url".into(), json!("http://127.0.0.1:8888/v1/models")),
                ("tcp_port".into(), json!(70000)),
            ]
            .into_iter()
            .collect(),
            ..Default::default()
        };
        let p = resolve_params(&def);
        assert_eq!(
            p.tcp_port, 0,
            "out-of-range tcp_port must not wrap via as u16"
        );
    }
}
