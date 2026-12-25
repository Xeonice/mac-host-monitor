use std::time::Duration;

use crate::config::NodeRoleConfig;

pub(crate) fn apply_cf_access_headers(
    mut req: reqwest::RequestBuilder,
    cf_client_id: Option<&str>,
    cf_client_secret: Option<&str>,
) -> reqwest::RequestBuilder {
    if let (Some(cid), Some(csec)) = (cf_client_id, cf_client_secret) {
        if !cid.is_empty() && !csec.is_empty() {
            req = req
                .header("CF-Access-Client-Id", cid)
                .header("CF-Access-Client-Secret", csec);
        }
    }
    req
}

pub(crate) fn build_hub_headers(
    node: &NodeRoleConfig,
    req: reqwest::RequestBuilder,
) -> reqwest::RequestBuilder {
    let req = req.header("Authorization", format!("Bearer {}", node.node_token));
    apply_cf_access_headers(
        req,
        node.cf_client_id.as_deref(),
        node.cf_client_secret.as_deref(),
    )
}

pub(crate) fn build_hub_ping_request(
    http: &reqwest::Client,
    node: &NodeRoleConfig,
    timeout: Duration,
) -> reqwest::RequestBuilder {
    build_hub_headers(
        node,
        http.get(format!("{}/api/node/ping", node.hub_url))
            .timeout(timeout),
    )
}
