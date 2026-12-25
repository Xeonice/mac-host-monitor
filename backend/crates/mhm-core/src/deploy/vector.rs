use anyhow::Result;
use serde_json::{json, Value};
use std::path::Path;

use crate::config::{detect_docker_socket, should_skip_launchd, AppConfig, NodeRoleConfig};
use crate::deploy::launchd;
use crate::deploy::paths::DeployPaths;
use crate::deploy::plist::LABEL_VECTOR;
use crate::logs::victoria_logs_ingest_url;
use crate::util::{list_yaml_files, write_file_atomic};

const VECTOR_TEMPLATE: &str = include_str!("../../../../../config/vector.yaml");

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

/// Builds a Vector HTTP sink configuration object shared by both the main `vector.yaml`
/// and drop-in `vector.d/cli-*.yaml` files.
///
/// - Hub mode sends to VictoriaLogs `/insert/jsonline`.
/// - Node mode sends to `<hub_url>/api/node/logs/ingest` with Bearer auth and optional
///   Cloudflare Access headers placed under `request.headers` (Vector HTTP sink schema).
pub fn build_http_sink_config(
    cfg: &AppConfig,
    node_cfg: Option<&NodeRoleConfig>,
    inputs: Vec<String>,
) -> Value {
    let uri = match node_cfg {
        Some(n) => format!("{}/api/node/logs/ingest", n.hub_url),
        None => victoria_logs_ingest_url(&cfg.victoria_logs_url),
    };

    let mut sink = json!({
        "type": "http",
        "inputs": inputs,
        "uri": uri,
        "compression": "gzip",
        "encoding": { "codec": "json" },
        "framing": { "method": "newline_delimited" },
        "batch": { "max_events": 500, "timeout_secs": 2 },
        "healthcheck": { "enabled": false },
    });

    if let Some(n) = node_cfg {
        sink["auth"] = json!({
            "strategy": "bearer",
            "token": n.node_token,
        });
        if let (Some(cid), Some(csec)) = (&n.cf_client_id, &n.cf_client_secret) {
            if !cid.is_empty() && !csec.is_empty() {
                sink["request"] = json!({
                    "headers": {
                        "CF-Access-Client-Id": cid,
                        "CF-Access-Client-Secret": csec,
                    }
                });
            }
        }
    }

    sink
}

fn quote_yaml_str(raw: &str) -> String {
    serde_json::to_string(raw).unwrap_or_else(|_| "\"\"".to_string())
}

fn indent_block(text: &str, spaces: usize) -> String {
    let prefix = " ".repeat(spaces);
    text.lines()
        .map(|line| {
            if line.is_empty() {
                String::new()
            } else {
                format!("{prefix}{line}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn strip_section(content: &str, start_marker: &str, end_marker: &str) -> String {
    if let Some(start_idx) = content.find(start_marker) {
        if let Some(rel_end) = content[start_idx..].find(end_marker) {
            let mut out = String::with_capacity(content.len());
            out.push_str(&content[..start_idx]);
            out.push_str(&content[start_idx + rel_end..]);
            return out;
        }
    }
    content.to_string()
}

/// Renders the main `vector.yaml` from the compiled-in `config/vector.yaml` template
/// for either Hub (`node_cfg == None`) or Sub-node (`node_cfg == Some(...)`).
///
/// Preserves all template comments and properly escapes paths, host names, and tokens.
pub fn render_vector_yaml(
    cfg: &AppConfig,
    paths: &DeployPaths,
    docker_sock: Option<&Path>,
    node_cfg: Option<&NodeRoleConfig>,
) -> String {
    let host_name = node_cfg
        .map(|n| n.node_name.clone())
        .unwrap_or_else(|| cfg.local_host_name());

    let mut rendered = if node_cfg.is_some() {
        format!("{NODE_VECTOR_HEADER}\n{VECTOR_TEMPLATE}")
    } else {
        VECTOR_TEMPLATE.to_string()
    };

    let has_docker = docker_sock.is_some();
    if let Some(sock) = docker_sock {
        let docker_host = format!("unix://{}", sock.display());
        rendered = rendered.replace("{{DOCKER_HOST_QUOTED}}", &quote_yaml_str(&docker_host));
    } else {
        rendered = strip_section(
            &rendered,
            "  # 1. 容器日志",
            "  # 2. 宿主机监控与自定义日志",
        );
        rendered = strip_section(&rendered, "  filter_docker:", "  normalize_host:");
    }

    let data_dir = cfg.data_dir.join("vector");
    let log_dir_glob = format!("{}/*.log", paths.log_dir.display());
    let user_logs_glob = format!("{}/logs/**/*.log", paths.home_dir.display());
    let vector_exclude_glob = format!("{}/vector*.log", paths.log_dir.display());
    let vl_exclude_glob = format!("{}/victorialogs*.log", paths.log_dir.display());

    let inputs = if has_docker {
        vec!["normalize_docker".to_string(), "normalize_host".to_string()]
    } else {
        vec!["normalize_host".to_string()]
    };

    let sink_name = if node_cfg.is_some() {
        "hub_logs"
    } else {
        "victorialogs"
    };
    let sink_val = build_http_sink_config(cfg, node_cfg, inputs);
    let sinks_block = serde_yaml::to_string(&json!({ "sinks": { sink_name: sink_val } }))
        .unwrap_or_else(|_| "sinks: {}\n".to_string());

    rendered = rendered
        .replace(
            "{{DATA_DIR_QUOTED}}",
            &quote_yaml_str(&data_dir.to_string_lossy()),
        )
        .replace("{{LOG_DIR_GLOB_QUOTED}}", &quote_yaml_str(&log_dir_glob))
        .replace(
            "{{USER_LOGS_GLOB_QUOTED}}",
            &quote_yaml_str(&user_logs_glob),
        )
        .replace(
            "{{VECTOR_EXCLUDE_GLOB_QUOTED}}",
            &quote_yaml_str(&vector_exclude_glob),
        )
        .replace(
            "{{VL_EXCLUDE_GLOB_QUOTED}}",
            &quote_yaml_str(&vl_exclude_glob),
        )
        .replace("{{HOST_NAME_QUOTED}}", &quote_yaml_str(&host_name))
        .replace(
            "{{LEVEL_CLASSIFY_VRL}}",
            &indent_block(LEVEL_CLASSIFY_VRL, 6),
        )
        .replace("{{SINKS_BLOCK}}", sinks_block.trim_end());

    if !rendered.ends_with('\n') {
        rendered.push('\n');
    }
    rendered
}

/// Writes `vector.yaml` into `cfg.config_dir` (creating `vector.d/` and `data_dir/vector`).
/// If `vector.yaml` already exists and `force == false`, leaves it untouched and returns `Ok(false)`.
/// Node-mode configs are written atomically with mode `0600`.
pub fn write_vector_config(
    cfg: &AppConfig,
    paths: &DeployPaths,
    docker_sock: Option<&Path>,
    node_cfg: Option<&NodeRoleConfig>,
    force: bool,
) -> Result<bool> {
    std::fs::create_dir_all(&cfg.config_dir)?;
    std::fs::create_dir_all(cfg.vector_d_dir())?;
    std::fs::create_dir_all(cfg.data_dir.join("vector"))?;

    let main_yaml = cfg.vector_config_file();
    if main_yaml.exists() && !force {
        return Ok(false);
    }

    let content = render_vector_yaml(cfg, paths, docker_sock, node_cfg);
    let mode = if node_cfg.is_some() { 0o600 } else { 0o644 };
    write_file_atomic(&main_yaml, content.as_bytes(), Some(mode))?;
    Ok(true)
}

/// Repairs legacy broken sub-node `vector.yaml` files that placed Cloudflare Access headers
/// under `sinks.hub_logs.headers` (rejected by Vector) instead of `sinks.hub_logs.request.headers`.
///
/// Only regenerates when `vector.yaml` starts with `NODE_VECTOR_HEADER` AND parses with
/// `sinks.hub_logs.headers` present. All other files (healthy node configs, user-edited configs,
/// Hub configs) are left completely untouched.
pub async fn repair_broken_node_vector_config_if_needed(
    cfg: &AppConfig,
    paths: &DeployPaths,
    node_cfg: &NodeRoleConfig,
    reload: bool,
) -> Result<bool> {
    let main_yaml = cfg.vector_config_file();
    let Ok(raw) = std::fs::read_to_string(&main_yaml) else {
        return Ok(false);
    };

    let first_line = raw.lines().next().unwrap_or("");
    if !first_line.starts_with(NODE_VECTOR_HEADER) {
        return Ok(false);
    }

    let Ok(parsed) = serde_yaml::from_str::<serde_yaml::Value>(&raw) else {
        return Ok(false);
    };
    let has_legacy_headers = parsed
        .get("sinks")
        .and_then(|s| s.get("hub_logs"))
        .and_then(|h| h.get("headers"))
        .is_some();
    if !has_legacy_headers {
        return Ok(false);
    }

    let sock = detect_docker_socket();
    write_vector_config(cfg, paths, sock.as_deref(), Some(node_cfg), true)?;
    if reload && !should_skip_launchd(false, &cfg.config_dir) {
        let _ = launchd::kickstart_ok(LABEL_VECTOR).await;
    }
    Ok(true)
}

/// Updates the bearer token inside managed `vector.d/cli-*.yaml` drop-in files after
/// sub-node token rotation. Leaves all user-authored YAML files byte-for-byte untouched.
pub fn rotate_managed_dropin_tokens(cfg: &AppConfig, new_token: &str) -> Result<usize> {
    let vec_d = cfg.vector_d_dir();
    let mut updated_count = 0usize;

    for (name, path) in list_yaml_files(&vec_d) {
        if !name.starts_with("cli-") {
            continue;
        }
        let Ok(raw) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Some(first_line) = raw.lines().next() else {
            continue;
        };
        if !first_line.starts_with(MANAGED_DROPIN_HEADER_PREFIX) {
            continue;
        }
        let Ok(mut doc) = serde_yaml::from_str::<serde_yaml::Value>(&raw) else {
            continue;
        };

        let mut changed = false;
        if let Some(sinks) = doc.get_mut("sinks").and_then(|v| v.as_mapping_mut()) {
            for (_, sink) in sinks.iter_mut() {
                if let Some(auth) = sink.get_mut("auth").and_then(|v| v.as_mapping_mut()) {
                    let is_bearer = auth
                        .get(serde_yaml::Value::String("strategy".to_string()))
                        .and_then(|v| v.as_str())
                        == Some("bearer");
                    let tok_key = serde_yaml::Value::String("token".to_string());
                    if is_bearer && auth.contains_key(&tok_key) {
                        auth.insert(tok_key, serde_yaml::Value::String(new_token.to_string()));
                        changed = true;
                    }
                }
            }
        }

        if changed {
            let rendered = format!("{first_line}\n{}", serde_yaml::to_string(&doc)?);
            write_file_atomic(&path, rendered.as_bytes(), Some(0o600))?;
            updated_count += 1;
        }
    }

    Ok(updated_count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{set_env_file_value, test_config};
    use crate::util::find_binary;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;

    fn sample_node(with_cf: bool) -> NodeRoleConfig {
        NodeRoleConfig {
            hub_url: "https://hub.example.com".to_string(),
            node_id: "node-1".to_string(),
            node_name: "Studio & Lab \"A\"".to_string(),
            node_token: "mhm_node_secret_old_123".to_string(),
            cf_client_id: with_cf.then(|| "cf-id-123".to_string()),
            cf_client_secret: with_cf.then(|| "cf-secret-456".to_string()),
        }
    }

    #[test]
    fn vector_configs_cover_hub_node_docker_and_cf_access_matrix() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = test_config(dir.path());
        std::fs::create_dir_all(&cfg.config_dir).unwrap();
        set_env_file_value(
            &cfg.config_dir.join("monitor.env"),
            "LOCAL_HOST_NAME",
            "Mac Mini 'Hub' & <1>",
        )
        .unwrap();
        let paths = DeployPaths::for_test(dir.path());
        let sock = PathBuf::from("/tmp/mock-docker.sock");
        let vector_bin = find_binary("vector");

        let cases: Vec<(&str, Option<&Path>, Option<NodeRoleConfig>)> = vec![
            ("hub-docker", Some(sock.as_path()), None),
            ("hub-nodocker", None, None),
            (
                "node-docker-nocf",
                Some(sock.as_path()),
                Some(sample_node(false)),
            ),
            (
                "node-docker-cf",
                Some(sock.as_path()),
                Some(sample_node(true)),
            ),
            ("node-nodocker-nocf", None, Some(sample_node(false))),
            ("node-nodocker-cf", None, Some(sample_node(true))),
        ];

        for (label, docker, node) in cases {
            let yaml = render_vector_yaml(&cfg, &paths, docker, node.as_ref());

            // Comments from template must be preserved
            assert!(
                yaml.contains("# Vector 日志采集通用模板"),
                "{label}: missing template header comment"
            );
            assert!(
                yaml.contains("# 约定目录"),
                "{label}: missing host log directory comment"
            );

            let parsed: serde_yaml::Value = serde_yaml::from_str(&yaml)
                .unwrap_or_else(|e| panic!("{label} invalid YAML: {e}\n{yaml}"));

            // Actual data_dir used, never hardcoded ~/.local/share
            assert_eq!(
                parsed["data_dir"].as_str(),
                Some(cfg.data_dir.join("vector").to_string_lossy().as_ref()),
                "{label}: data_dir must match cfg.data_dir/vector"
            );

            // Docker source/transform presence matches flag
            let has_docker = docker.is_some();
            assert_eq!(
                parsed["sources"].get("docker_logs").is_some(),
                has_docker,
                "{label}: docker_logs mismatch"
            );
            assert_eq!(
                parsed["transforms"].get("normalize_docker").is_some(),
                has_docker,
                "{label}: normalize_docker mismatch"
            );

            // Unified JSON + text level classification VRL in normalize_host (and normalize_docker)
            let host_vrl = parsed["transforms"]["normalize_host"]["source"]
                .as_str()
                .unwrap();
            assert!(
                host_vrl.contains("parse_json(msg)"),
                "{label}: host VRL missing JSON parse"
            );
            if has_docker {
                let doc_vrl = parsed["transforms"]["normalize_docker"]["source"]
                    .as_str()
                    .unwrap();
                assert!(
                    doc_vrl.contains("parse_json(msg)"),
                    "{label}: docker VRL missing JSON parse"
                );
            }

            if let Some(n) = &node {
                assert!(
                    yaml.starts_with(NODE_VECTOR_HEADER),
                    "{label}: missing node header"
                );
                let sink = &parsed["sinks"]["hub_logs"];
                assert_eq!(
                    sink["uri"].as_str(),
                    Some("https://hub.example.com/api/node/logs/ingest")
                );
                assert_eq!(sink["auth"]["strategy"].as_str(), Some("bearer"));
                assert_eq!(sink["auth"]["token"].as_str(), Some(n.node_token.as_str()));
                // Must NEVER emit top-level `headers` under sinks.hub_logs
                assert!(
                    sink.get("headers").is_none(),
                    "{label}: legacy invalid sinks.hub_logs.headers must not exist"
                );
                if n.cf_client_id.is_some() {
                    assert_eq!(
                        sink["request"]["headers"]["CF-Access-Client-Id"].as_str(),
                        Some("cf-id-123")
                    );
                    assert_eq!(
                        sink["request"]["headers"]["CF-Access-Client-Secret"].as_str(),
                        Some("cf-secret-456")
                    );
                } else {
                    assert!(sink.get("request").is_none());
                }
            } else {
                let sink = &parsed["sinks"]["victorialogs"];
                assert!(sink["uri"]
                    .as_str()
                    .unwrap()
                    .starts_with(&cfg.victoria_logs_url));
            }

            // If `vector` binary is installed locally, run `vector validate --no-environment`
            if let Some(vbin) = &vector_bin {
                let case_dir = dir.path().join(format!("validate-{label}"));
                let vec_data = cfg.data_dir.join("vector");
                std::fs::create_dir_all(&case_dir).unwrap();
                std::fs::create_dir_all(&vec_data).unwrap();
                let fpath = case_dir.join("vector.yaml");
                std::fs::write(&fpath, &yaml).unwrap();
                let out = std::process::Command::new(vbin)
                    .args(["validate", "--no-environment", "--config-yaml"])
                    .arg(&fpath)
                    .output()
                    .unwrap();
                assert!(
                    out.status.success(),
                    "vector validate failed for {label}:\nstdout: {}\nstderr: {}\nyaml:\n{yaml}",
                    String::from_utf8_lossy(&out.stdout),
                    String::from_utf8_lossy(&out.stderr)
                );
            }
        }
    }

    #[tokio::test]
    async fn node_startup_repair_fixes_only_broken_managed_node_config() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = test_config(dir.path());
        std::fs::create_dir_all(&cfg.config_dir).unwrap();
        let paths = DeployPaths::for_test(dir.path());
        let node = sample_node(true);
        let main_yaml = cfg.config_dir.join("vector.yaml");

        // 1. Legacy broken managed node config (has sinks.hub_logs.headers) -> repaired
        let broken = format!(
            "{NODE_VECTOR_HEADER}\ndata_dir: \"/tmp/v\"\nsinks:\n  hub_logs:\n    type: http\n    inputs:\n      - normalize_host\n    uri: \"https://hub.example.com/api/node/logs/ingest\"\n    headers:\n      CF-Access-Client-Id: \"cf-id-123\"\n      CF-Access-Client-Secret: \"cf-secret-456\"\n"
        );
        std::fs::write(&main_yaml, &broken).unwrap();
        let repaired = repair_broken_node_vector_config_if_needed(&cfg, &paths, &node, false)
            .await
            .unwrap();
        assert!(repaired, "broken managed node config must be repaired");
        let after = std::fs::read_to_string(&main_yaml).unwrap();
        let parsed: serde_yaml::Value = serde_yaml::from_str(&after).unwrap();
        assert!(parsed["sinks"]["hub_logs"].get("headers").is_none());
        assert_eq!(
            parsed["sinks"]["hub_logs"]["request"]["headers"]["CF-Access-Client-Id"].as_str(),
            Some("cf-id-123")
        );
        let mode = std::fs::metadata(&main_yaml).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);

        // 2. Healthy managed node config -> untouched byte-for-byte
        let before_healthy = std::fs::read(&main_yaml).unwrap();
        let repaired2 = repair_broken_node_vector_config_if_needed(&cfg, &paths, &node, false)
            .await
            .unwrap();
        assert!(!repaired2);
        assert_eq!(std::fs::read(&main_yaml).unwrap(), before_healthy);

        // 3. User-edited config (without managed node header) -> untouched byte-for-byte
        let user_custom =
            b"# My custom vector config\nsinks:\n  hub_logs:\n    headers:\n      X-Custom: 1\n";
        std::fs::write(&main_yaml, user_custom).unwrap();
        let repaired3 = repair_broken_node_vector_config_if_needed(&cfg, &paths, &node, false)
            .await
            .unwrap();
        assert!(!repaired3);
        assert_eq!(std::fs::read(&main_yaml).unwrap(), user_custom);

        // 4. Hub config -> untouched byte-for-byte
        let hub_yaml = render_vector_yaml(&cfg, &paths, None, None);
        std::fs::write(&main_yaml, &hub_yaml).unwrap();
        let repaired4 = repair_broken_node_vector_config_if_needed(&cfg, &paths, &node, false)
            .await
            .unwrap();
        assert!(!repaired4);
        assert_eq!(std::fs::read_to_string(&main_yaml).unwrap(), hub_yaml);
    }

    #[test]
    fn level_classify_vrl_emits_only_five_canonical_levels_under_vector_vrl() {
        let Some(vbin) = find_binary("vector") else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let prog_path = dir.path().join("classify.vrl");
        let input_path = dir.path().join("events.ndjson");
        std::fs::write(&prog_path, LEVEL_CLASSIFY_VRL).unwrap();

        let cases: Vec<(Value, &str)> = vec![
            (
                json!({"message": r#"{"level":"WARNING","msg":"disk ok"}"#}),
                "warn",
            ),
            (
                json!({"message": r#"{"level":"critical","msg":"boom"}"#}),
                "fatal",
            ),
            (
                json!({"message": r#"{"level":"err","msg":"failed"}"#}),
                "error",
            ),
            (
                json!({"message": r#"{"level":"trace","msg":"step 1"}"#}),
                "debug",
            ),
            (
                json!({"message": r#"{"level":"Level(-5)","msg":"verbose"}"#}),
                "debug",
            ),
            (
                json!({"message": r#"{"level":"INFO","msg":"error happened"}"#}),
                "info",
            ),
            (
                json!({"message": r#"{"level":50,"msg":"something failed with error"}"#}),
                "error",
            ),
            (
                json!({"message": r#"{"severity":"WARNING","msg":"all good"}"#}),
                "warn",
            ),
            (
                json!({"message": r#"{"level":"","severity":"CRITICAL","msg":"ok"}"#}),
                "fatal",
            ),
            (
                json!({"message": "2026-01-01 WARN connection slow"}),
                "warn",
            ),
            (
                json!({"message": "2026-01-01 started successfully"}),
                "info",
            ),
            (json!({}), "info"),
        ];

        let ndjson = cases
            .iter()
            .map(|(ev, _)| ev.to_string())
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        std::fs::write(&input_path, ndjson).unwrap();

        let out = std::process::Command::new(vbin)
            .args(["vrl", "--print-object", "--input"])
            .arg(&input_path)
            .arg("--program")
            .arg(&prog_path)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "vector vrl failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );

        let lines: Vec<&str> = std::str::from_utf8(&out.stdout)
            .unwrap()
            .lines()
            .filter(|l| !l.trim().is_empty())
            .collect();
        assert_eq!(lines.len(), cases.len(), "output line count mismatch");

        for (idx, (line, (input, expected))) in lines.iter().zip(cases.iter()).enumerate() {
            let parsed: Value = serde_json::from_str(line).unwrap();
            assert_eq!(
                parsed["level"].as_str(),
                Some(*expected),
                "case {idx} failed for input {input}: got {parsed}"
            );
        }
    }
}
