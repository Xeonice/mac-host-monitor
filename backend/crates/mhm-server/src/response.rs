use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use mhm_core::app::error::AppError;
use serde_json::json;

pub(crate) fn json_error(status: StatusCode, message: impl Into<String>) -> Response {
    (status, Json(json!({ "error": message.into() }))).into_response()
}

pub(crate) fn app_error_response(err: AppError) -> Response {
    let status =
        StatusCode::from_u16(err.http_status_code()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    json_error(status, err.to_string())
}
