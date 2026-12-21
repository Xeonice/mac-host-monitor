use axum::{
    extract::{Request, State},
    http::{header, HeaderValue, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    Json,
};
use jsonwebtoken::{decode, decode_header, Algorithm, DecodingKey, Validation};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::RwLock;

use mhm_core::config::AccessConfig;

use crate::AppState;

#[derive(Debug, Clone, Deserialize)]
struct JwksDoc {
    #[serde(default)]
    keys: Vec<JwkEntry>,
}

#[derive(Debug, Clone, Deserialize)]
struct JwkEntry {
    kid: Option<String>,
    kty: Option<String>,
    n: Option<String>,
    e: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CfClaims {
    aud: Option<AudienceClaim>,
    iss: Option<String>,
    exp: Option<i64>,
    nbf: Option<i64>,
    email: Option<String>,
    sub: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
enum AudienceClaim {
    Single(String),
    List(Vec<String>),
}

#[derive(Default)]
struct JwksCache {
    team_domain: String,
    fetched_at: Option<Instant>,
    keys: Vec<JwkEntry>,
}

#[derive(Clone, Default)]
pub struct AuthState {
    cache: Arc<RwLock<JwksCache>>,
}

impl AuthState {
    async fn fetch_jwks(
        &self,
        client: &reqwest::Client,
        cfg: &AccessConfig,
        force: bool,
    ) -> Result<Vec<JwkEntry>, reqwest::Error> {
        if !force {
            let guard = self.cache.read().await;
            if guard.team_domain == cfg.team_domain && !guard.keys.is_empty() {
                if let Some(at) = guard.fetched_at {
                    if at.elapsed() < Duration::from_secs(3600) {
                        return Ok(guard.keys.clone());
                    }
                }
            }
        }

        let url = cfg
            .certs_url_override
            .clone()
            .unwrap_or_else(|| format!("https://{}/cdn-cgi/access/certs", cfg.team_domain));
        let doc: JwksDoc = client
            .get(&url)
            .timeout(Duration::from_secs(6))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;

        let mut guard = self.cache.write().await;
        guard.team_domain = cfg.team_domain.clone();
        guard.fetched_at = Some(Instant::now());
        guard.keys = doc.keys.clone();
        Ok(doc.keys)
    }

    pub async fn verify_jwt(
        &self,
        client: &reqwest::Client,
        token: &str,
        cfg: &AccessConfig,
    ) -> Result<Option<String>, VerifyError> {
        let header = decode_header(token).map_err(|_| VerifyError::Forbidden("malformed_jwt"))?;
        if header.alg != Algorithm::RS256 {
            return Err(VerifyError::Forbidden("unsupported_alg"));
        }
        let Some(kid) = header.kid.filter(|s| !s.is_empty()) else {
            return Err(VerifyError::Forbidden("unsupported_alg"));
        };

        let mut keys = self
            .fetch_jwks(client, cfg, false)
            .await
            .map_err(|_| VerifyError::Unavailable)?;
        let mut matched = keys.iter().find(|k| k.kid.as_deref() == Some(kid.as_str()));
        if matched.is_none() {
            keys = self
                .fetch_jwks(client, cfg, true)
                .await
                .map_err(|_| VerifyError::Unavailable)?;
            matched = keys.iter().find(|k| k.kid.as_deref() == Some(kid.as_str()));
        }
        let Some(jwk) = matched else {
            return Err(VerifyError::Forbidden("unknown_kid"));
        };
        if jwk.kty.as_deref() != Some("RSA") {
            return Err(VerifyError::Forbidden("invalid_jwk"));
        }
        let (Some(n), Some(e)) = (jwk.n.as_deref(), jwk.e.as_deref()) else {
            return Err(VerifyError::Forbidden("invalid_jwk"));
        };
        let key = DecodingKey::from_rsa_components(n, e)
            .map_err(|_| VerifyError::Forbidden("invalid_jwk"))?;

        let mut validation = Validation::new(Algorithm::RS256);
        validation.set_audience(&[cfg.aud.as_str()]);
        validation.set_issuer(&[format!("https://{}", cfg.team_domain)]);
        validation.leeway = 30;
        validation.validate_nbf = true;

        let data = decode::<CfClaims>(token, &key, &validation).map_err(|err| {
            let reason = match err.kind() {
                jsonwebtoken::errors::ErrorKind::ExpiredSignature => "token_expired",
                jsonwebtoken::errors::ErrorKind::ImmatureSignature => "token_not_yet_valid",
                jsonwebtoken::errors::ErrorKind::InvalidIssuer => "issuer_mismatch",
                jsonwebtoken::errors::ErrorKind::InvalidAudience => "audience_mismatch",
                jsonwebtoken::errors::ErrorKind::InvalidSignature => "invalid_signature",
                _ => "invalid_access_token",
            };
            VerifyError::Forbidden(reason)
        })?;

        let email = data
            .claims
            .email
            .map(|s| s.trim().to_lowercase())
            .filter(|s| !s.is_empty());

        if !cfg.allowed_emails.is_empty() {
            let allowed = email
                .as_deref()
                .map(|em| cfg.allowed_emails.iter().any(|a| a == em))
                .unwrap_or(false);
            if !allowed {
                return Err(VerifyError::Forbidden("email_not_allowed"));
            }
        }

        Ok(email)
    }
}

pub enum VerifyError {
    Forbidden(&'static str),
    Unavailable,
}

fn extract_cookie_token(cookie_header: Option<&str>) -> Option<String> {
    let raw = cookie_header?;
    for part in raw.split(';') {
        if let Some((k, v)) = part.split_once('=') {
            if k.trim() == "CF_Authorization" {
                let val = v.trim();
                if !val.is_empty() {
                    return Some(val.to_string());
                }
            }
        }
    }
    None
}

pub async fn cf_access_middleware(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Response {
    let cfg = state.config.load_access_config();
    if !cfg.enabled {
        return next.run(req).await;
    }

    let path = req.uri().path().to_string();
    let headers = req.headers();
    let via_cf = headers.contains_key("cf-ray") || headers.contains_key("cf-connecting-ip");

    if path == "/api/health" && !via_cf {
        return next.run(req).await;
    }

    if path.starts_with("/api/internal/") {
        if via_cf {
            return (
                StatusCode::FORBIDDEN,
                Json(json!({ "error": "Forbidden: internal loopback endpoint" })),
            )
                .into_response();
        }
        return next.run(req).await;
    }

    if path == "/api/nodes/pair/complete" || path.starts_with("/api/node/") {
        return next.run(req).await;
    }

    if path == "/mcp" {
        let mcp_cfg = state.config.load_mcp_http_config();
        if mcp_cfg.enabled && !mcp_cfg.require_cf_access {
            return next.run(req).await;
        }
    }

    if !cfg.enforce_all && !via_cf {
        return next.run(req).await;
    }

    let token = headers
        .get("cf-access-jwt-assertion")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            extract_cookie_token(headers.get(header::COOKIE).and_then(|v| v.to_str().ok()))
        });

    let Some(token) = token else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "Unauthorized: Cloudflare Access authentication required" })),
        )
            .into_response();
    };

    match state.auth.verify_jwt(&state.http, &token, &cfg).await {
        Ok(email) => {
            let mut resp = next.run(req).await;
            if let Some(em) = email {
                if let Ok(hv) = HeaderValue::from_str(&em) {
                    resp.headers_mut().insert("X-Authenticated-User", hv);
                }
            }
            resp
        }
        Err(VerifyError::Forbidden(reason)) => (
            StatusCode::FORBIDDEN,
            Json(json!({ "error": format!("Forbidden: {reason}") })),
        )
            .into_response(),
        Err(VerifyError::Unavailable) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": "Authentication verification temporarily unavailable" })),
        )
            .into_response(),
    }
}
