mod hub_uri;
mod render;
mod retarget;

use crate::config::{AppConfig, NodeRoleConfig};

pub use render::{
    build_http_sink_config, extract_docker_socket_from_yaml, render_vector_yaml,
    repair_broken_node_vector_config_if_needed, replace_managed_sinks_section, write_vector_config,
};
pub use retarget::{
    classify_join_vector_status, retarget_managed_vector_configs, sync_vector_sinks,
    user_managed_hub_warning, VectorFileError, VectorRetargetIntent, VectorRetargetReport,
    VectorSetupStatus,
};

pub const NODE_VECTOR_HEADER: &str = "# Managed by Mac Host Monitor Node Agent";
pub const MANAGED_DROPIN_HEADER_PREFIX: &str = "# Managed by mhm CLI/MCP";

/// Single VRL snippet for log level classification shared by Hub, Node, and CLI/MCP drop-in sources.
/// Parses JSON `level` / `severity` first, then falls back to message text; always emits one of the
/// five canonical levels: `fatal`, `error`, `warn`, `info`, `debug`.
pub const LEVEL_CLASSIFY_VRL: &str = r#"msg = string(.message) ?? ""
level_text = ""
parsed, err = parse_json(msg)
if err == null && is_object(parsed) {
  level_text = string(parsed.level) ?? ""
  if level_text == "" {
    level_text = string(parsed.severity) ?? ""
  }
}
if level_text == "" {
  level_text = msg
}
if match(level_text, r'(?i)\b(fatal|panic|crit|critical)\b') {
  .level = "fatal"
} else if match(level_text, r'(?i)\b(error|err|exception|traceback)\b') {
  .level = "error"
} else if match(level_text, r'(?i)\b(warn|warning)\b') {
  .level = "warn"
} else if match(level_text, r'(?i)\b(debug|trace)\b|\blevel\(-\d+\)') {
  .level = "debug"
} else {
  .level = "info"
}"#;

/// Single target representation for where Vector sends logs (Hub or local VictoriaLogs).
#[derive(Debug, Clone)]
pub enum ResolvedVectorTarget {
    Hub(NodeRoleConfig),
    LocalVictoriaLogs,
}

impl ResolvedVectorTarget {
    pub fn node_config(&self) -> Option<&NodeRoleConfig> {
        match self {
            Self::Hub(n) => Some(n),
            Self::LocalVictoriaLogs => None,
        }
    }

    pub fn is_hub(&self) -> bool {
        matches!(self, Self::Hub(_))
    }
}

/// Single authoritative rule for where Vector should send logs:
/// if `node.env` is configured -> that parent Hub; otherwise -> local VictoriaLogs.
pub fn resolve_vector_target(cfg: &AppConfig) -> ResolvedVectorTarget {
    match cfg.load_node_config() {
        Some(node) => ResolvedVectorTarget::Hub(node),
        None => ResolvedVectorTarget::LocalVictoriaLogs,
    }
}

/// Returns true iff `raw` carries our generated sub-node `vector.yaml` header.
pub fn is_managed_node_vector_raw(raw: &str) -> bool {
    raw.lines()
        .next()
        .is_some_and(|l| l.starts_with(NODE_VECTOR_HEADER))
}

/// Returns true iff a `vector.d/` file is a CLI/MCP-managed drop-in (`cli-*.yaml` + managed header).
pub fn is_managed_dropin_file(file_name: &str, raw: &str) -> bool {
    file_name.starts_with("cli-")
        && raw
            .lines()
            .next()
            .is_some_and(|l| l.starts_with(MANAGED_DROPIN_HEADER_PREFIX))
}
