pub(crate) mod alerts;
pub(crate) mod hosts;
pub(crate) mod internal;
pub(crate) mod logs;
pub(crate) mod nodes;
pub(crate) mod services;
pub(crate) mod system;

use axum::{
    body::Bytes,
    extract::{FromRequest, Request},
    http::StatusCode,
    response::Response,
};
use serde::{de::DeserializeOwned, Deserialize};

use crate::response::json_error;

const INVALID_JSON_BODY_MSG: &str = "无效的 JSON 请求体";

fn parse_json_bytes<T: DeserializeOwned>(
    bytes: &[u8],
    allow_empty: bool,
) -> Result<Option<T>, Response> {
    if allow_empty && bytes.iter().all(|b| b.is_ascii_whitespace()) {
        return Ok(None);
    }
    serde_json::from_slice::<T>(bytes)
        .map(Some)
        .map_err(|_| json_error(StatusCode::BAD_REQUEST, INVALID_JSON_BODY_MSG))
}

/// Unified JSON request-body extractor for required JSON payloads.
/// Rejects malformed JSON or mismatched types with `400 {"error": "无效的 JSON 请求体"}`.
pub(crate) struct JsonBody<T>(pub(crate) T);

impl<S, T> FromRequest<S> for JsonBody<T>
where
    S: Send + Sync,
    T: DeserializeOwned,
{
    type Rejection = Response;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let bytes = Bytes::from_request(req, state)
            .await
            .map_err(|_| json_error(StatusCode::BAD_REQUEST, INVALID_JSON_BODY_MSG))?;
        let parsed = parse_json_bytes::<T>(&bytes, false)?
            .ok_or_else(|| json_error(StatusCode::BAD_REQUEST, INVALID_JSON_BODY_MSG))?;
        Ok(Self(parsed))
    }
}

/// Unified JSON request-body extractor for endpoints where an absent or empty/whitespace-only
/// body falls back to `T::default()`, while any non-empty invalid JSON or wrong type returns
/// `400 {"error": "无效的 JSON 请求体"}`.
pub(crate) struct OptionalJsonBody<T>(pub(crate) T);

impl<S, T> FromRequest<S> for OptionalJsonBody<T>
where
    S: Send + Sync,
    T: DeserializeOwned + Default,
{
    type Rejection = Response;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let bytes = Bytes::from_request(req, state)
            .await
            .map_err(|_| json_error(StatusCode::BAD_REQUEST, INVALID_JSON_BODY_MSG))?;
        let parsed = parse_json_bytes::<T>(&bytes, true)?.unwrap_or_default();
        Ok(Self(parsed))
    }
}

#[derive(Deserialize)]
pub(crate) struct OverviewQuery {
    pub(crate) host: Option<String>,
    pub(crate) range: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct HostOnlyQuery {
    pub(crate) host: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct ServicesQuery {
    pub(crate) host: Option<String>,
    pub(crate) range: Option<String>,
}

#[derive(Deserialize, Default)]
pub(crate) struct UpdateStartBody {
    version: Option<String>,
}

impl UpdateStartBody {
    pub(crate) fn into_version(self) -> Option<String> {
        self.version
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }
}
