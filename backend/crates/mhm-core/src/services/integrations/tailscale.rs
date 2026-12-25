use crate::models::ProbeLayer;
use crate::services::batch::SharedBatchContext;
use crate::services::probe::ProbeOutcome;

pub(in crate::services) fn run_tailscale_probe(ctx: &SharedBatchContext) -> ProbeOutcome {
    let ok = ctx.ts_backend_state == "Running" && ctx.ts_online;
    let layers = vec![
        ProbeLayer {
            text: format!(
                "{}{}",
                ctx.ts_backend_state,
                if ctx.ts_online { " · Online" } else { "" }
            ),
            state: if ok { "ok" } else { "down" }.to_string(),
        },
        ProbeLayer {
            text: if ctx.ts_serve_count > 0 {
                format!("Serve 规则 {} 条", ctx.ts_serve_count)
            } else {
                "Tailnet 组网模式".to_string()
            },
            state: "ok".to_string(),
        },
    ];
    ProbeOutcome {
        status: if ok { "up" } else { "down" }.to_string(),
        latency_ms: 2,
        summary: if ok {
            format!("{} 在线", ctx.ts_ip)
        } else {
            format!("Tailscale {}", ctx.ts_backend_state)
        },
        layers,
    }
}
