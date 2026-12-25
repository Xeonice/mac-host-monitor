use anyhow::{anyhow, Result};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

use crate::config::{should_skip_launchd, AppConfig, NodeRoleConfig};
use crate::deploy::launchd;
use crate::deploy::paths::DeployPaths;
use crate::deploy::plist::LABEL_VECTOR;
use crate::deploy::vector::{
    is_managed_node_vector_raw, resolve_vector_target, ResolvedVectorTarget, LEVEL_CLASSIFY_VRL,
    NODE_VECTOR_HEADER,
};
use crate::logs::victoria_logs_ingest_url;
use crate::util::write_file_atomic;

const VECTOR_TEMPLATE: &str = include_str!("../../../../../../config/vector.yaml");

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

/// Extracts the Docker socket path from an existing `vector.yaml` if it defines
/// `sources.docker_logs.docker_host` (so full regeneration preserves `docker_logs`
/// even when Docker is temporarily stopped).
pub fn extract_docker_socket_from_yaml(raw: &str) -> Option<PathBuf> {
    let doc = serde_yaml::from_str::<serde_yaml::Value>(raw).ok()?;
    let docker_host = doc
        .get("sources")?
        .get("docker_logs")?
        .get("docker_host")?
        .as_str()?
        .trim();
    let stripped = docker_host.strip_prefix("unix://").unwrap_or(docker_host);
    (!stripped.is_empty()).then(|| PathBuf::from(stripped))
}

fn flow_brace_delta(line: &str) -> i32 {
    let mut delta = 0i32;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if in_double {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_double = false;
            }
        } else if in_single {
            if b == b'\'' {
                if bytes.get(i + 1) == Some(&b'\'') {
                    i += 1;
                } else {
                    in_single = false;
                }
            }
        } else {
            match b {
                b'"' => in_double = true,
                b'\'' => in_single = true,
                b'#' => break,
                b'{' => delta += 1,
                b'}' => delta -= 1,
                _ => {}
            }
        }
        i += 1;
    }
    delta
}

fn find_top_level_sinks_span(raw: &str) -> Option<(usize, usize)> {
    let mut start: Option<usize> = None;
    let mut flow_depth = 0i32;
    let mut last_content_end = 0usize;
    let mut offset = 0usize;

    for segment in raw.split_inclusive('\n') {
        let line_no_nl = segment.trim_end_matches(['\r', '\n']);
        let trimmed = line_no_nl.trim_start();
        let indent = line_no_nl.len() - trimmed.len();

        if let Some(s) = start {
            if flow_depth > 0 {
                last_content_end = offset + segment.len();
                flow_depth += flow_brace_delta(line_no_nl);
                if flow_depth <= 0 {
                    return Some((s, last_content_end));
                }
            } else if !trimmed.is_empty() && !trimmed.starts_with('#') {
                if indent == 0 {
                    return Some((s, last_content_end));
                }
                last_content_end = offset + segment.len();
            } else if indent > 0 && trimmed.starts_with('#') {
                last_content_end = offset + segment.len();
            }
        } else if indent == 0 {
            if let Some(rest) = trimmed.strip_prefix("sinks:") {
                let rest = rest.trim_start();
                if rest.is_empty() || rest.starts_with('#') || rest.starts_with('{') {
                    start = Some(offset);
                    last_content_end = offset + segment.len();
                    if rest.starts_with('{') {
                        flow_depth = flow_brace_delta(rest);
                        if flow_depth <= 0 {
                            return Some((offset, last_content_end));
                        }
                    }
                }
            }
        }

        offset += segment.len();
    }

    start.map(|s| (s, last_content_end))
}

/// Replaces ONLY the top-level `sinks:` section of a managed Vector YAML file
/// (shared by both main `vector.yaml` where `sinks:` is at the end and
/// `vector.d/cli-*.yaml` where `sinks:` is at the top).
///
/// Preserves sources, transforms, comments, and all bytes outside `sinks:` verbatim.
/// Returns `Ok(false)` without writing to disk when all sinks already match the target.
/// Re-parses and validates the spliced result before writing so a malformed splice never
/// corrupts disk state.
pub fn replace_managed_sinks_section(
    cfg: &AppConfig,
    path: &Path,
    node_cfg: Option<&NodeRoleConfig>,
) -> Result<bool> {
    let raw = std::fs::read_to_string(path)?;
    let doc = serde_yaml::from_str::<serde_yaml::Value>(&raw)
        .map_err(|e| anyhow!("YAML 解析失败：{e}"))?;
    let sinks = doc
        .get("sinks")
        .and_then(|v| v.as_mapping())
        .filter(|m| !m.is_empty())
        .ok_or_else(|| anyhow!("缺少有效的 sinks 映射"))?;

    let mut new_sinks = serde_json::Map::new();
    let mut changed = false;
    for (k, sink) in sinks {
        let sink_name = k.as_str().ok_or_else(|| anyhow!("sink 名称无效"))?;
        let inputs: Vec<String> = sink
            .get("inputs")
            .and_then(|v| v.as_sequence())
            .map(|seq| {
                seq.iter()
                    .filter_map(|item| item.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        let next_sink_json = build_http_sink_config(cfg, node_cfg, inputs);
        let next_sink_yaml = serde_yaml::to_value(&next_sink_json)?;
        if *sink != next_sink_yaml {
            changed = true;
        }
        new_sinks.insert(sink_name.to_string(), next_sink_json);
    }

    if !changed {
        return Ok(false);
    }

    let (start, end) =
        find_top_level_sinks_span(&raw).ok_or_else(|| anyhow!("未能定位顶层 sinks 段"))?;
    let expected_sinks_val = Value::Object(new_sinks);
    let mut block = serde_yaml::to_string(&json!({ "sinks": &expected_sinks_val }))?;
    if !block.ends_with('\n') {
        block.push('\n');
    }
    if raw.contains("\r\n") {
        block = block.replace('\n', "\r\n");
    }

    let mut updated = String::with_capacity(raw.len() - (end - start) + block.len());
    updated.push_str(&raw[..start]);
    updated.push_str(&block);
    updated.push_str(&raw[end..]);

    // Validate the spliced YAML before touching disk: `sinks` must match expected and all other
    // top-level keys/values must stay identical to the original document.
    let reparsed = serde_yaml::from_str::<serde_yaml::Value>(&updated)
        .map_err(|e| anyhow!("替换 sinks 段后 YAML 校验失败：{e}"))?;
    let mut expected_doc = doc.clone();
    let expected_sinks_yaml = serde_yaml::to_value(&expected_sinks_val)?;
    if let Some(map) = expected_doc.as_mapping_mut() {
        map.insert(
            serde_yaml::Value::String("sinks".into()),
            expected_sinks_yaml,
        );
    }
    if reparsed != expected_doc {
        return Err(anyhow!("替换 sinks 段后内容校验不一致，已中止写入"));
    }

    let mode = if node_cfg.is_some() { 0o600 } else { 0o644 };
    write_file_atomic(path, updated.as_bytes(), Some(mode))?;
    Ok(true)
}

/// Repairs legacy broken sub-node `vector.yaml` files that placed Cloudflare Access headers
/// under `sinks.hub_logs.headers` (rejected by Vector) instead of `sinks.hub_logs.request.headers`.
///
/// Uses `resolve_vector_target` and `replace_managed_sinks_section` so `sources` (including
/// `docker_logs`) and `transforms` are preserved byte-for-byte even when Docker is stopped.
pub async fn repair_broken_node_vector_config_if_needed(
    cfg: &AppConfig,
    reload: bool,
) -> Result<bool> {
    let ResolvedVectorTarget::Hub(node_cfg) = resolve_vector_target(cfg) else {
        return Ok(false);
    };
    let main_yaml = cfg.vector_config_file();
    let Ok(raw) = std::fs::read_to_string(&main_yaml) else {
        return Ok(false);
    };
    if !is_managed_node_vector_raw(&raw) {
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

    let updated = replace_managed_sinks_section(cfg, &main_yaml, Some(&node_cfg))?;
    if updated && reload && !should_skip_launchd(false, &cfg.config_dir) {
        let _ = launchd::kickstart_ok(LABEL_VECTOR).await;
    }
    Ok(updated)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{set_env_file_value, test_config};
    use crate::deploy::vector::MANAGED_DROPIN_HEADER_PREFIX;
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
            assert!(yaml.contains("# Vector 日志采集通用模板"));
            assert!(yaml.contains("# 约定目录"));

            let parsed: serde_yaml::Value = serde_yaml::from_str(&yaml)
                .unwrap_or_else(|e| panic!("{label} invalid YAML: {e}\n{yaml}"));
            assert_eq!(
                parsed["data_dir"].as_str(),
                Some(cfg.data_dir.join("vector").to_string_lossy().as_ref())
            );
            let has_docker = docker.is_some();
            assert_eq!(parsed["sources"].get("docker_logs").is_some(), has_docker);
            assert_eq!(
                parsed["transforms"].get("normalize_docker").is_some(),
                has_docker
            );
            assert!(parsed["transforms"]["normalize_host"]["source"]
                .as_str()
                .unwrap()
                .contains("parse_json(msg)"));

            if let Some(n) = &node {
                assert!(yaml.starts_with(NODE_VECTOR_HEADER));
                let sink = &parsed["sinks"]["hub_logs"];
                assert_eq!(
                    sink["uri"].as_str(),
                    Some("https://hub.example.com/api/node/logs/ingest")
                );
                assert_eq!(sink["auth"]["token"].as_str(), Some(n.node_token.as_str()));
                assert!(sink.get("headers").is_none());
                if n.cf_client_id.is_some() {
                    assert_eq!(
                        sink["request"]["headers"]["CF-Access-Client-Id"].as_str(),
                        Some("cf-id-123")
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
                    "vector validate failed for {label}: {}",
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
        std::fs::write(
            &cfg.node_env_file,
            "MONITOR_HUB_URL=https://hub.example.com\nMONITOR_NODE_ID=node-1\nMONITOR_NODE_NAME=sub-mac\nMONITOR_NODE_TOKEN=mhm_node_secret_old_123\nMONITOR_CF_CLIENT_ID=cf-id-123\nMONITOR_CF_CLIENT_SECRET=cf-secret-456\n",
        )
        .unwrap();
        let main_yaml = cfg.config_dir.join("vector.yaml");

        // 1. Legacy broken managed node config (with docker_logs & custom comment & sinks.hub_logs.headers) -> repaired in-place
        let custom_prefix = format!(
            "{NODE_VECTOR_HEADER}\n# Keep my custom comment\ndata_dir: \"/tmp/v\"\nsources:\n  docker_logs:\n    type: docker_logs\n    docker_host: \"unix:///tmp/offline-docker.sock\"\ntransforms:\n  normalize_docker:\n    type: remap\n"
        );
        let broken = format!(
            "{custom_prefix}sinks:\n  hub_logs:\n    type: http\n    inputs:\n      - normalize_docker\n      - normalize_host\n    uri: \"https://hub.example.com/api/node/logs/ingest\"\n    headers:\n      CF-Access-Client-Id: \"cf-id-123\"\n      CF-Access-Client-Secret: \"cf-secret-456\"\n"
        );
        std::fs::write(&main_yaml, &broken).unwrap();
        let repaired = repair_broken_node_vector_config_if_needed(&cfg, false)
            .await
            .unwrap();
        assert!(repaired);
        let after = std::fs::read_to_string(&main_yaml).unwrap();
        assert!(
            after.starts_with(&custom_prefix),
            "repair must preserve sources/docker_logs/comments byte-for-byte, got:\n{after}"
        );
        let parsed: serde_yaml::Value = serde_yaml::from_str(&after).unwrap();
        assert!(parsed["sinks"]["hub_logs"].get("headers").is_none());
        assert_eq!(
            parsed["sinks"]["hub_logs"]["inputs"],
            serde_yaml::to_value(vec!["normalize_docker", "normalize_host"]).unwrap()
        );
        assert_eq!(
            parsed["sinks"]["hub_logs"]["request"]["headers"]["CF-Access-Client-Id"].as_str(),
            Some("cf-id-123")
        );
        assert_eq!(
            std::fs::metadata(&main_yaml).unwrap().permissions().mode() & 0o777,
            0o600
        );

        // 2. Healthy managed node config -> untouched byte-for-byte
        let before_healthy = std::fs::read(&main_yaml).unwrap();
        assert!(!repair_broken_node_vector_config_if_needed(&cfg, false)
            .await
            .unwrap());
        assert_eq!(std::fs::read(&main_yaml).unwrap(), before_healthy);

        // 3. User-edited config (without managed node header) -> untouched byte-for-byte
        let user_custom =
            b"# My custom vector config\nsinks:\n  hub_logs:\n    headers:\n      X-Custom: 1\n";
        std::fs::write(&main_yaml, user_custom).unwrap();
        assert!(!repair_broken_node_vector_config_if_needed(&cfg, false)
            .await
            .unwrap());
        assert_eq!(std::fs::read(&main_yaml).unwrap(), user_custom);

        // 4. Hub config -> untouched byte-for-byte
        let hub_yaml = render_vector_yaml(&cfg, &paths, None, None);
        std::fs::write(&main_yaml, &hub_yaml).unwrap();
        assert!(!repair_broken_node_vector_config_if_needed(&cfg, false)
            .await
            .unwrap());
        assert_eq!(std::fs::read_to_string(&main_yaml).unwrap(), hub_yaml);
    }

    #[test]
    fn replace_managed_sinks_handles_multiline_flow_and_never_writes_corrupt_yaml() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = test_config(dir.path());
        cfg.victoria_logs_url = "http://127.0.0.1:19428".into();
        let node = sample_node(true);

        // 1. Multiline flow `sinks: {\n  ...\n}` followed by `sources:` -> cleanly spliced, no stray `}`
        let flow_dropin = dir.path().join("cli-flow.yaml");
        let multiline_flow = format!(
            "{MANAGED_DROPIN_HEADER_PREFIX} (flow)\nsinks: {{\n  cli_vl_app: {{type: http, inputs: [cli_norm_app], uri: \"http://127.0.0.1:9428/insert/jsonline\"}}\n}}\nsources:\n  cli_src_app:\n    type: file\n    include:\n      - /var/log/app.log\n"
        );
        std::fs::write(&flow_dropin, &multiline_flow).unwrap();
        let changed = replace_managed_sinks_section(&cfg, &flow_dropin, Some(&node)).unwrap();
        assert!(changed);
        let after = std::fs::read_to_string(&flow_dropin).unwrap();
        let parsed: serde_yaml::Value = serde_yaml::from_str(&after)
            .unwrap_or_else(|e| panic!("spliced multiline flow must be valid YAML: {e}\n{after}"));
        assert_eq!(
            parsed["sinks"]["cli_vl_app"]["uri"].as_str(),
            Some("https://hub.example.com/api/node/logs/ingest")
        );
        assert_eq!(
            parsed["sources"]["cli_src_app"]["include"][0].as_str(),
            Some("/var/log/app.log")
        );

        // 2. Multiline flow with an inner `{...}` on the first line -> still consumes through closing `}`
        let flow_nested = dir.path().join("cli-flow-nested.yaml");
        let nested_raw = format!(
            "{MANAGED_DROPIN_HEADER_PREFIX} (nested)\nsinks: {{ cli_vl_a: {{type: http, inputs: [norm_a], uri: \"http://127.0.0.1:9428/insert/jsonline\"}},\n  cli_vl_b: {{type: http, inputs: [norm_b], uri: \"http://127.0.0.1:9428/insert/jsonline\"}}\n}}\nsources:\n  src_a:\n    type: file\n"
        );
        std::fs::write(&flow_nested, &nested_raw).unwrap();
        assert!(replace_managed_sinks_section(&cfg, &flow_nested, None).unwrap());
        let parsed_nested: serde_yaml::Value =
            serde_yaml::from_str(&std::fs::read_to_string(&flow_nested).unwrap()).unwrap();
        assert_eq!(
            parsed_nested["sinks"]["cli_vl_a"]["uri"].as_str(),
            Some("http://127.0.0.1:19428/insert/jsonline?_stream_fields=host,source_type,service&_msg_field=message&_time_field=timestamp")
        );
        assert_eq!(
            parsed_nested["sinks"]["cli_vl_b"]["inputs"][0].as_str(),
            Some("norm_b")
        );
        assert_eq!(
            parsed_nested["sources"]["src_a"]["type"].as_str(),
            Some("file")
        );

        // 3. Un-spliceable whole-document flow YAML -> returns Err and leaves file 100% untouched on disk
        let whole_flow = dir.path().join("cli-whole-flow.yaml");
        let whole_raw = format!(
            "{MANAGED_DROPIN_HEADER_PREFIX} (whole-flow)\n{{sinks: {{cli_vl_x: {{type: http, inputs: [norm_x], uri: \"http://127.0.0.1:9428/insert/jsonline\"}}}}, sources: {{src_x: {{type: file}}}}}}\n"
        );
        std::fs::write(&whole_flow, &whole_raw).unwrap();
        assert!(replace_managed_sinks_section(&cfg, &whole_flow, Some(&node)).is_err());
        assert_eq!(std::fs::read_to_string(&whole_flow).unwrap(), whole_raw);

        // 4. Exotic multiline quoted string with `}}` inside flow sinks -> scanner stops early,
        // and the post-splice YAML validation guard catches the broken splice and aborts without writing
        let tricky_flow = dir.path().join("cli-tricky-flow.yaml");
        let tricky_raw = format!(
            "{MANAGED_DROPIN_HEADER_PREFIX} (tricky)\nsinks: {{\n  cli_vl_x: {{type: http, inputs: [norm_x], uri: \"http://127.0.0.1:9428/insert/jsonline\", note: \"line1\n}}}} line2\"}}\n}}\nsources:\n  src_x:\n    type: file\n"
        );
        assert!(serde_yaml::from_str::<serde_yaml::Value>(&tricky_raw).is_ok());
        std::fs::write(&tricky_flow, &tricky_raw).unwrap();
        let err = replace_managed_sinks_section(&cfg, &tricky_flow, Some(&node)).unwrap_err();
        assert!(
            err.to_string().contains("校验失败") || err.to_string().contains("校验不一致"),
            "expected post-splice validation guard error, got: {err}"
        );
        assert_eq!(std::fs::read_to_string(&tricky_flow).unwrap(), tricky_raw);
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
        assert!(out.status.success());

        let lines: Vec<&str> = std::str::from_utf8(&out.stdout)
            .unwrap()
            .lines()
            .filter(|l| !l.trim().is_empty())
            .collect();
        assert_eq!(lines.len(), cases.len());
        for (line, (_, expected)) in lines.iter().zip(cases.iter()) {
            let parsed: Value = serde_json::from_str(line).unwrap();
            assert_eq!(parsed["level"].as_str(), Some(*expected));
        }
    }
}
