use crate::models::ProbeLayer;
use crate::services::checks::{check_http, check_tcp};
use crate::services::definitions::ServiceDef;
use crate::services::probe::ProbeOutcome;

pub(in crate::services) async fn run_http_plus_tcp_probe(
    http: &reqwest::Client,
    def: &ServiceDef,
) -> ProbeOutcome {
    let url = def.extra_str("url").unwrap_or("");
    let tcp_host = def.extra_str("tcp_host").unwrap_or("127.0.0.1");
    let tcp_port = def.extra_u64("tcp_port").unwrap_or(0) as u16;
    let tcp_label = def.extra_str("tcp_label").unwrap_or("TCP");
    let ((h_ok, _, h_ms, _), (t_ok, _)) = tokio::join!(
        check_http(http, url, 3500, "GET", None),
        check_tcp(tcp_host, tcp_port, 2500),
    );
    let layers = vec![
        ProbeLayer {
            text: if h_ok {
                "API :1234 OK"
            } else {
                "API :1234 异常"
            }
            .to_string(),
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
