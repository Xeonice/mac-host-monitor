use crate::config::expand_home;
use crate::models::ProbeLayer;
use crate::services::batch::SharedBatchContext;
use crate::services::checks::check_unix_socket_http;
use crate::services::definitions::ServiceDef;
use crate::services::probe::ProbeOutcome;

pub(in crate::services) async fn run_colima_probe(
    def: &ServiceDef,
    ctx: &SharedBatchContext,
) -> ProbeOutcome {
    let sock = def
        .extra_str("docker_socket")
        .map(expand_home)
        .unwrap_or_default();
    let (sock_ok, sock_ms) = if sock.as_os_str().is_empty() {
        (false, 0)
    } else {
        check_unix_socket_http(&sock, "/_ping", 3000).await
    };
    let layers = vec![
        ProbeLayer {
            text: if sock_ok {
                "docker.sock OK"
            } else {
                "docker.sock 不可达"
            }
            .to_string(),
            state: if sock_ok { "ok" } else { "down" }.to_string(),
        },
        ProbeLayer {
            text: if ctx.k8s_ready {
                format!("K8s Node Ready ({})", ctx.k8s_node_count)
            } else {
                "K8s Node 未就绪".to_string()
            },
            state: if ctx.k8s_ready { "ok" } else { "down" }.to_string(),
        },
    ];
    let status = if sock_ok && ctx.k8s_ready {
        "up"
    } else if sock_ok || ctx.k8s_ready {
        "warn"
    } else {
        "down"
    };
    ProbeOutcome {
        status: status.to_string(),
        latency_ms: sock_ms,
        summary: if status == "up" {
            "Docker 与 k3s 均正常"
        } else {
            "Colima/k3s 异常"
        }
        .to_string(),
        layers,
    }
}
