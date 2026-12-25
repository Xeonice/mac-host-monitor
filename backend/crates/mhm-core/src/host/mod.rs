pub mod beszel;
pub mod collector;
pub mod identity;
pub(crate) mod mac;
pub mod macmon;
pub(crate) mod metrics;
pub mod overview;
pub mod system;
pub mod workloads;

pub fn normalize_host_status(raw: &str) -> String {
    match raw.trim().to_lowercase().as_str() {
        "up" | "online" => "up".to_string(),
        _ => "off".to_string(),
    }
}
