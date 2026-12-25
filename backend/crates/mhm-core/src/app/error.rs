use std::fmt;

use crate::fleet::{FleetRpcError, RpcErrorKind};

/// Unified application-layer error shared across Web, CLI, MCP, and Node RPC.
#[derive(Debug)]
pub enum AppError {
    UnknownHost {
        host: String,
        available: Vec<String>,
    },
    UnsupportedHostOp(String),
    InvalidInput(String),
    NotFound(String),
    Upstream(String),
    Internal(anyhow::Error),
}

impl AppError {
    pub fn unknown_host(host: impl Into<String>, available: Vec<String>) -> Self {
        Self::UnknownHost {
            host: host.into(),
            available,
        }
    }

    pub fn unsupported(msg: impl Into<String>) -> Self {
        Self::UnsupportedHostOp(msg.into())
    }

    pub fn beszel_unsupported(host: &str, op: &str) -> Self {
        Self::UnsupportedHostOp(format!(
            "主机「{host}」是 Beszel/NAS 节点，未安装 mhm，不支持{op}"
        ))
    }

    pub fn invalid_input(msg: impl Into<String>) -> Self {
        Self::InvalidInput(msg.into())
    }

    pub fn not_found(msg: impl Into<String>) -> Self {
        Self::NotFound(msg.into())
    }

    pub fn upstream(msg: impl Into<String>) -> Self {
        Self::Upstream(msg.into())
    }

    /// Single source of truth for HTTP status code <-> `AppError` category mapping.
    pub fn http_status_code(&self) -> u16 {
        match self {
            Self::UnknownHost { .. } | Self::NotFound(_) => 404,
            Self::UnsupportedHostOp(_) | Self::InvalidInput(_) => 400,
            Self::Upstream(_) => 502,
            Self::Internal(_) => 500,
        }
    }

    pub fn from_http_status(status: u16, message: String) -> Self {
        match status {
            404 => Self::NotFound(message),
            400 => Self::InvalidInput(message),
            502 => Self::Upstream(message),
            _ => Self::Internal(anyhow::anyhow!("{message}")),
        }
    }

    pub fn to_rpc_error_kind(&self) -> RpcErrorKind {
        match self {
            Self::UnknownHost { .. } | Self::NotFound(_) => RpcErrorKind::NotFound,
            Self::UnsupportedHostOp(_) => RpcErrorKind::UnsupportedHostOp,
            Self::InvalidInput(_) => RpcErrorKind::InvalidInput,
            Self::Upstream(_) => RpcErrorKind::Upstream,
            Self::Internal(_) => RpcErrorKind::Internal,
        }
    }
}

impl From<FleetRpcError> for AppError {
    fn from(err: FleetRpcError) -> Self {
        match err {
            e @ FleetRpcError::NotFound(_) => Self::not_found(e.to_string()),
            e @ (FleetRpcError::Offline(_) | FleetRpcError::Timeout { .. }) => {
                Self::upstream(e.to_string())
            }
            FleetRpcError::Remote { kind, message } => match kind {
                Some(RpcErrorKind::InvalidInput) => Self::InvalidInput(message),
                Some(RpcErrorKind::NotFound) => Self::NotFound(message),
                Some(RpcErrorKind::UnsupportedHostOp) => Self::UnsupportedHostOp(message),
                Some(RpcErrorKind::Internal) => Self::Internal(anyhow::anyhow!("{message}")),
                Some(RpcErrorKind::Upstream) | None => Self::Upstream(message),
            },
            FleetRpcError::Store(e) => Self::Internal(e),
        }
    }
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownHost { host, available } => {
                if available.is_empty() {
                    write!(f, "未找到主机：{host}")
                } else {
                    write!(f, "未找到主机：{host}（可用：{}）", available.join("、"))
                }
            }
            Self::UnsupportedHostOp(msg)
            | Self::InvalidInput(msg)
            | Self::NotFound(msg)
            | Self::Upstream(msg) => write!(f, "{msg}"),
            Self::Internal(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for AppError {}

impl From<anyhow::Error> for AppError {
    fn from(err: anyhow::Error) -> Self {
        Self::Internal(err)
    }
}

pub type AppResult<T> = std::result::Result<T, AppError>;
