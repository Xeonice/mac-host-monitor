pub(crate) mod alerts;
pub(crate) mod hosts;
pub(crate) mod internal;
pub(crate) mod logs;
pub(crate) mod nodes;
pub(crate) mod services;
pub(crate) mod system;

use serde::Deserialize;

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
    pub(crate) fn normalized_version(body: Option<axum::Json<Self>>) -> Option<String> {
        body.and_then(|axum::Json(b)| b.version)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }
}
