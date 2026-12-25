//! Core library for Mac Host Monitor.
//!
//! Module layers (bottom to top):
//! 1. `util`, `version`, `docker`: generic helpers, semver/build metadata, and Docker socket client.
//! 2. `config`, `models`: configuration loading and shared data models.
//! 3. `store`, `logs`, `hub_client`: SQLite storage, VictoriaLogs queries, and Hub HTTP request helpers.
//! 4. `alerts`, `deploy`: alert channels/engine and deployment/plist/Vector/update mechanics.
//! 5. `host`: single-machine hardware telemetry, metrics, and overview modeling.
//! 6. `services`: service definitions, probes, SLA history, scheduler, and local discovery.
//! 7. `fleet`: Hub-side sub-node registry, pairing, telemetry cache, and reverse RPC.
//! 8. `app`: business entrypoints, host dispatch, and `AppContext`.
//! 9. `node`, `mcp`: sub-node daemon/RPC handler and MCP JSON-RPC protocol.
//!
//! Each layer may only use the layers below it.

pub mod alerts;
pub mod app;
pub mod config;
pub mod deploy;
pub(crate) mod docker;
pub mod fleet;
pub mod host;
pub(crate) mod hub_client;
pub mod logs;
pub mod mcp;
pub mod models;
pub mod node;
pub mod services;
pub mod store;
#[cfg(test)]
pub(crate) mod test_support;
pub(crate) mod util;
pub mod version;

pub use util::shutdown_signal;
