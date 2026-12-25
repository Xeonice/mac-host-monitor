use axum::{
    extract::{Request, State},
    http::{header, HeaderValue, Method, StatusCode},
    middleware::Next,
    response::Response,
};
use reqwest::Url;
use std::sync::Arc;
use tower_http::cors::{AllowOrigin, Any, CorsLayer};

use crate::response::json_error;

#[derive(Debug, Clone, PartialEq, Eq)]
struct NormalizedOrigin {
    scheme: String,
    host: String,
    port: u16,
}

#[derive(Debug, Clone, Default)]
pub struct OriginPolicy {
    pub allow_any: bool,
    raw_origins: Vec<String>,
    allowed: Vec<NormalizedOrigin>,
}

fn canonical_host(url: &Url) -> Option<String> {
    let raw = url.host_str()?;
    let trimmed = raw
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(raw);
    if let Ok(ip) = trimmed.parse::<std::net::Ipv6Addr>() {
        Some(ip.to_string())
    } else {
        Some(trimmed.to_ascii_lowercase())
    }
}

fn parse_origin(raw: &str) -> Option<NormalizedOrigin> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("null") {
        return None;
    }
    let url = Url::parse(trimmed).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    if !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    if url.query().is_some() || url.fragment().is_some() {
        return None;
    }
    if url.path() != "/" && !url.path().is_empty() {
        return None;
    }
    let host = canonical_host(&url)?;
    let port = url.port_or_known_default()?;
    Some(NormalizedOrigin {
        scheme: url.scheme().to_string(),
        host,
        port,
    })
}

fn parse_host_header(raw_host: &str, origin_scheme: &str) -> Option<(String, u16)> {
    let trimmed = raw_host.trim();
    if trimmed.is_empty() {
        return None;
    }
    let synthetic = format!("{origin_scheme}://{trimmed}");
    let url = Url::parse(&synthetic).ok()?;
    if !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    if url.path() != "/" || url.query().is_some() || url.fragment().is_some() {
        return None;
    }
    let host = canonical_host(&url)?;
    let port = url.port_or_known_default()?;
    Some((host, port))
}

impl OriginPolicy {
    /// Parses `CORS_ORIGINS` once so both the HTTP `CorsLayer` and the CSRF origin-check
    /// middleware share the exact same allowlist definition.
    pub fn from_origins(origins: &[String]) -> Self {
        let mut allow_any = false;
        let mut raw_origins = Vec::new();
        let mut allowed = Vec::new();
        for item in origins {
            let trimmed = item.trim();
            if trimmed.is_empty() {
                continue;
            }
            if trimmed == "*" {
                allow_any = true;
                continue;
            }
            raw_origins.push(trimmed.to_string());
            if let Some(norm) = parse_origin(trimmed) {
                allowed.push(norm);
            }
        }
        Self {
            allow_any,
            raw_origins,
            allowed,
        }
    }

    pub fn build_cors_layer(&self) -> Option<CorsLayer> {
        if !self.allow_any && self.raw_origins.is_empty() {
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
        if self.allow_any {
            Some(layer.allow_origin(Any))
        } else {
            let parsed: Vec<HeaderValue> = self
                .raw_origins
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

    fn is_explicitly_allowed(&self, origin: &NormalizedOrigin) -> bool {
        self.allow_any || self.allowed.iter().any(|a| a == origin)
    }
}

fn is_origin_exempt_path(path: &str) -> bool {
    path == "/mcp"
        || path.starts_with("/api/internal/")
        || path.starts_with("/api/node/")
        || path == "/api/nodes/pair/complete"
}

/// Protects state-changing management endpoints against cross-site browser requests (CSRF).
///
/// Runs AFTER `cf_access_middleware` so unauthenticated requests still receive 401.
/// Exempts safe methods (`GET`, `HEAD`, `OPTIONS`) and token-authenticated protocol endpoints
/// (`/mcp`, `/api/internal/*`, `/api/node/*`, `/api/nodes/pair/complete`).
pub async fn origin_check_middleware(
    State(policy): State<Arc<OriginPolicy>>,
    req: Request,
    next: Next,
) -> Response {
    if matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS) {
        return next.run(req).await;
    }

    let path = req.uri().path();
    if is_origin_exempt_path(path) {
        return next.run(req).await;
    }

    let headers = req.headers();

    if let Some(origin_hv) = headers.get(header::ORIGIN) {
        let Ok(origin_raw) = origin_hv.to_str() else {
            return json_error(
                StatusCode::FORBIDDEN,
                "拒绝跨站写请求：无效的 Origin 请求头",
            );
        };
        let origin_trimmed = origin_raw.trim();
        if origin_trimmed.eq_ignore_ascii_case("null") {
            return json_error(
                StatusCode::FORBIDDEN,
                "拒绝跨站写请求：来源为 null，出于安全限制已拦截",
            );
        }
        let Some(parsed_origin) = parse_origin(origin_trimmed) else {
            return json_error(
                StatusCode::FORBIDDEN,
                format!("拒绝跨站写请求：无法解析的来源 {origin_trimmed}"),
            );
        };

        if policy.is_explicitly_allowed(&parsed_origin) {
            return next.run(req).await;
        }

        // Prefer X-Forwarded-Host (first entry) when behind a reverse proxy, otherwise Host.
        let target_host_raw = headers
            .get("x-forwarded-host")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.split(',').next())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                headers
                    .get(header::HOST)
                    .and_then(|v| v.to_str().ok())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            });

        let same_origin = target_host_raw
            .and_then(|h| parse_host_header(h, &parsed_origin.scheme))
            .is_some_and(|(host, port)| host == parsed_origin.host && port == parsed_origin.port);

        if same_origin {
            return next.run(req).await;
        }

        return json_error(
            StatusCode::FORBIDDEN,
            format!(
                "拒绝跨站写请求：来源 {origin_trimmed} 与当前主机不匹配；如通过反向代理改写了 Host，请在 monitor.env 中设置 CORS_ORIGINS=https://你的域名"
            ),
        );
    }

    if let Some(sfs) = headers
        .get("sec-fetch-site")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
    {
        if sfs.eq_ignore_ascii_case("cross-site") {
            return json_error(
                StatusCode::FORBIDDEN,
                "拒绝跨站写请求：检测到 cross-site 来源（Sec-Fetch-Site: cross-site）",
            );
        }
    }

    next.run(req).await
}
