use axum::{
    extract::{DefaultBodyLimit, Request, State},
    http::{HeaderValue, Method, StatusCode},
    middleware::{self, Next},
    response::{Redirect, Response},
    routing::{any, delete, get, patch, post},
    Router,
};
use tower_http::{
    cors::{AllowOrigin, Any, CorsLayer},
    services::ServeDir,
};

use mhm_core::fleet::hub_ipc::verify_hub_local_token;

use crate::auth::cf_access_middleware;
use crate::gateway::{
    node_logs_ingest_handler, node_ping_handler, node_rpc_result_handler, node_rpc_stream_handler,
    node_telemetry_handler, nodes_pair_complete_handler,
};
use crate::mcp_http::{mcp_delete_handler, mcp_get_handler, mcp_post_handler};
use crate::proxy::{spa_fallback_handler, victoria_proxy_handler};
use crate::response::json_error;
use crate::routes::alerts::{alerts_handler, alerts_rule_patch_handler, alerts_test_handler};
use crate::routes::hosts::{containers_handler, hosts_handler, overview_handler};
use crate::routes::internal::{
    internal_node_rpc_handler, internal_nodes_handler, internal_nodes_overview_handler,
    internal_nodes_services_handler, internal_nodes_workloads_handler,
};
use crate::routes::logs::{
    logs_hosts_handler, logs_query_handler, logs_services_handler, logs_tail_handler,
};
use crate::routes::nodes::{
    nodes_list_handler, nodes_onboarding_handler, nodes_pair_create_handler,
    nodes_pair_revoke_handler, nodes_rotate_token_handler, nodes_trigger_update_handler,
    nodes_unpair_handler, nodes_update_status_handler,
};
use crate::routes::services::{
    services_definitions_handler, services_delete_handler, services_discover_handler,
    services_get_handler, services_refresh_handler, services_test_handler, services_upsert_handler,
};
use crate::routes::system::{
    health_handler, update_start_handler, update_status_handler, version_handler,
};
use crate::state::AppState;
use crate::stream::stream_handler;

pub fn build_cors_layer(origins: &[String]) -> Option<CorsLayer> {
    if origins.is_empty() {
        return None;
    }
    let layer = CorsLayer::new()
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PATCH,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers(Any);
    if origins.iter().any(|o| o == "*") {
        Some(layer.allow_origin(Any))
    } else {
        let parsed: Vec<HeaderValue> = origins
            .iter()
            .filter_map(|o| HeaderValue::from_str(o).ok())
            .collect();
        if parsed.is_empty() {
            None
        } else {
            Some(layer.allow_origin(AllowOrigin::list(parsed)))
        }
    }
}

fn register_node_protocol_routes(router: Router<AppState>) -> Router<AppState> {
    router
        .route("/api/node/ping", get(node_ping_handler))
        .route(
            "/api/nodes/pair/complete",
            post(nodes_pair_complete_handler),
        )
        .route("/api/node/telemetry", post(node_telemetry_handler))
        .route(
            "/api/node/logs/ingest",
            post(node_logs_ingest_handler).layer(DefaultBodyLimit::max(32 * 1024 * 1024)),
        )
        .route("/api/node/rpc/stream", get(node_rpc_stream_handler))
        .route("/api/node/rpc/result", post(node_rpc_result_handler))
}

async fn internal_ipc_guard(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let headers = req.headers();
    let via_cf = headers.contains_key("cf-ray") || headers.contains_key("cf-connecting-ip");
    if via_cf {
        return json_error(
            StatusCode::FORBIDDEN,
            "Forbidden: internal loopback endpoint",
        );
    }
    let supplied = headers
        .get("x-hub-local-token")
        .and_then(|v| v.to_str().ok());
    if !verify_hub_local_token(&state.config().data_dir, supplied) {
        return json_error(StatusCode::UNAUTHORIZED, "Unauthorized internal IPC call");
    }
    next.run(req).await
}

pub fn build_management_router(state: AppState, cors_origins: &[String]) -> Router {
    let assets_dir = state.web_dir.join("assets");
    let internal_router = Router::new()
        .route("/nodes", get(internal_nodes_handler))
        .route("/nodes/overview", get(internal_nodes_overview_handler))
        .route("/nodes/workloads", get(internal_nodes_workloads_handler))
        .route("/nodes/services", get(internal_nodes_services_handler))
        .route("/nodes/{id}/rpc", post(internal_node_rpc_handler))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            internal_ipc_guard,
        ));

    let base_router = Router::new()
        .route("/api/health", get(health_handler))
        .route("/api/version", get(version_handler))
        .route("/api/update/status", get(update_status_handler))
        .route("/api/update/start", post(update_start_handler))
        .route("/api/nodes", get(nodes_list_handler))
        .route("/api/nodes/pair", post(nodes_pair_create_handler))
        .route("/api/nodes/pair/{id}", delete(nodes_pair_revoke_handler))
        .route(
            "/api/nodes/{id}/rotate-token",
            post(nodes_rotate_token_handler),
        )
        .route("/api/nodes/{id}/update", post(nodes_trigger_update_handler))
        .route(
            "/api/nodes/{id}/update-status",
            get(nodes_update_status_handler),
        )
        .route("/api/nodes/{id}", delete(nodes_unpair_handler))
        .route("/api/hosts", get(hosts_handler))
        .route("/api/overview", get(overview_handler))
        .route("/api/stream", get(stream_handler))
        .route("/api/containers", get(containers_handler))
        .route(
            "/api/services",
            get(services_get_handler).post(services_upsert_handler),
        )
        .route("/api/services/refresh", post(services_refresh_handler))
        .route(
            "/api/services/definitions",
            get(services_definitions_handler),
        )
        .route("/api/services/discover", get(services_discover_handler))
        .route("/api/services/test", post(services_test_handler))
        .route("/api/services/{id}", delete(services_delete_handler))
        .route("/api/nodes/onboarding", get(nodes_onboarding_handler))
        .route("/api/logs/services", get(logs_services_handler))
        .route("/api/logs/hosts", get(logs_hosts_handler))
        .route("/api/logs/query", get(logs_query_handler))
        .route("/api/logs/tail", get(logs_tail_handler))
        .route("/api/alerts", get(alerts_handler))
        .route("/api/alerts/rules/{id}", patch(alerts_rule_patch_handler))
        .route("/api/alerts/test", post(alerts_test_handler))
        .route(
            "/mcp",
            post(mcp_post_handler)
                .get(mcp_get_handler)
                .delete(mcp_delete_handler),
        )
        .route(
            "/vmui",
            get(|| async { Redirect::temporary("/select/vmui/") }),
        )
        .route(
            "/vmui/",
            get(|| async { Redirect::temporary("/select/vmui/") }),
        )
        .route("/select/{*path}", any(victoria_proxy_handler))
        .nest("/api/internal", internal_router)
        .nest_service("/assets", ServeDir::new(assets_dir))
        .fallback(spa_fallback_handler);

    let router = register_node_protocol_routes(base_router)
        .layer(middleware::from_fn_with_state(
            state.clone(),
            cf_access_middleware,
        ))
        .with_state(state);

    if let Some(cors) = build_cors_layer(cors_origins) {
        router.layer(cors)
    } else {
        router
    }
}

pub fn build_node_gateway_router(state: AppState) -> Router {
    register_node_protocol_routes(Router::new())
        .fallback(|| async {
            json_error(
                StatusCode::NOT_FOUND,
                "Mac Host Monitor Node Gateway: only /api/nodes/pair/complete and /api/node/* are exposed here",
            )
        })
        .with_state(state)
}
