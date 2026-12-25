use crate::config::AppConfig;
use crate::deploy::vector::{is_managed_dropin_file, is_managed_node_vector_raw, VectorFileError};
use crate::util::{list_yaml_files, write_file_atomic};

struct ParsedVlUri {
    origin: String,
    path_and_query: String,
    is_loopback: bool,
    is_vl_insert: bool,
}

fn is_loopback_host(host: &str) -> bool {
    let clean = host
        .trim()
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host.trim());
    clean == "127.0.0.1" || clean == "::1" || clean.eq_ignore_ascii_case("localhost")
}

fn classify_vl_sink_uri(uri_str: &str) -> Option<ParsedVlUri> {
    let parsed = reqwest::Url::parse(uri_str).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let host = parsed.host_str()?;
    let port = parsed.port_or_known_default()?;
    let origin = format!("{}://{}:{}", parsed.scheme(), host, port);
    let path_and_query = match parsed.query() {
        Some(q) => format!("{}?{q}", parsed.path()),
        None => parsed.path().to_string(),
    };
    Some(ParsedVlUri {
        origin,
        path_and_query,
        is_loopback: is_loopback_host(host),
        is_vl_insert: parsed.path().starts_with("/insert/"),
    })
}

/// Replaces ONLY the single literal `old_uri` inside the `sinks:` -> `victorialogs:` block's `uri:`
/// line so comments, indentation, quotes, CRLF, and every other byte in `vector.yaml` stay identical.
fn replace_victorialogs_uri_in_place(raw: &str, old_uri: &str, new_uri: &str) -> Option<String> {
    let mut in_sinks = false;
    let mut sinks_indent = 0usize;
    let mut in_vl_sink = false;
    let mut vl_indent = 0usize;

    let mut byte_offset = 0usize;
    let mut target_span: Option<(usize, usize)> = None;

    for segment in raw.split_inclusive('\n') {
        let line_no_nl = segment.trim_end_matches(['\r', '\n']);
        let trimmed = line_no_nl.trim_start();
        let indent = line_no_nl.len() - trimmed.len();

        if !trimmed.is_empty() && !trimmed.starts_with('#') {
            if !in_sinks {
                if trimmed == "sinks:" || trimmed.starts_with("sinks:") {
                    in_sinks = true;
                    sinks_indent = indent;
                }
            } else if indent <= sinks_indent {
                in_sinks = false;
                in_vl_sink = false;
            } else if !in_vl_sink {
                if trimmed == "victorialogs:" || trimmed.starts_with("victorialogs:") {
                    in_vl_sink = true;
                    vl_indent = indent;
                }
            } else if indent <= vl_indent {
                in_vl_sink = false;
            } else if trimmed.starts_with("uri:") {
                if let Some(rel) = segment.find(old_uri) {
                    let start = byte_offset + rel;
                    let end = start + old_uri.len();
                    target_span = Some((start, end));
                    break;
                }
                return None;
            }
        }

        byte_offset += segment.len();
    }

    let (start, end) = target_span?;
    let mut out = String::with_capacity(raw.len() - (end - start) + new_uri.len());
    out.push_str(&raw[..start]);
    out.push_str(new_uri);
    out.push_str(&raw[end..]);
    Some(out)
}

#[derive(Default)]
struct HubMainInspect {
    replacement: Option<(String, String)>,
    old_origins: Vec<String>,
    warnings: Vec<String>,
}

/// Pure inspection of a Hub `vector.yaml`: decides which loopback `sinks.victorialogs.uri`
/// should be updated, collects old loopback VL origins, and prepares warnings for non-auto-updated cases.
fn inspect_hub_main_vector_uri(raw: &str, target_base: &str) -> HubMainInspect {
    let mut inspect = HubMainInspect::default();
    if is_managed_node_vector_raw(raw) {
        return inspect;
    }

    let doc = match serde_yaml::from_str::<serde_yaml::Value>(raw) {
        Ok(d) => d,
        Err(err) => {
            inspect.warnings.push(format!(
                "vector.yaml 无法解析（{err}），未自动修改，当前配置地址为 {target_base}，请手工核对"
            ));
            return inspect;
        }
    };

    let Some(sinks) = doc.get("sinks").and_then(|v| v.as_mapping()) else {
        return inspect;
    };

    for (k, sink) in sinks {
        let Some(sink_name) = k.as_str() else {
            continue;
        };
        let Some(old_uri) = sink.get("uri").and_then(|v| v.as_str()) else {
            continue;
        };

        if sink_name == "victorialogs" {
            if let Some(info) = classify_vl_sink_uri(old_uri) {
                if info.origin == target_base {
                    continue;
                }
                if info.is_loopback && info.is_vl_insert {
                    if !inspect.old_origins.contains(&info.origin) {
                        inspect.old_origins.push(info.origin);
                    }
                    let new_uri = format!("{target_base}{}", info.path_and_query);
                    if new_uri != old_uri {
                        inspect.replacement = Some((old_uri.to_string(), new_uri));
                    }
                } else {
                    inspect.warnings.push(format!(
                        "vector.yaml 的 sinks.victorialogs 当前发往 {old_uri}（当前配置地址为 {target_base}），未自动修改"
                    ));
                }
            } else if old_uri.contains('$') {
                inspect.warnings.push(format!(
                    "vector.yaml 的 sinks.victorialogs 当前发往动态地址 {old_uri}（当前配置地址为 {target_base}），未自动修改，请手工确认"
                ));
            }
        } else if let Some(info) = classify_vl_sink_uri(old_uri) {
            if info.is_loopback && info.is_vl_insert && info.origin != target_base {
                if !inspect.old_origins.contains(&info.origin) {
                    inspect.old_origins.push(info.origin);
                }
                inspect.warnings.push(format!(
                    "vector.yaml 的 sinks.{sink_name} 当前发往本机 {old_uri}（当前配置地址为 {target_base}），因 sink 名称非 victorialogs 未自动修改，请按需手工更新"
                ));
            }
        }
    }

    inspect
}

#[derive(Default)]
pub(super) struct MainHubSyncOutcome {
    pub(super) updated: bool,
    pub(super) warnings: Vec<String>,
    pub(super) errors: Vec<VectorFileError>,
}

/// Applies the inspected loopback `sinks.victorialogs.uri` update back to `vector.yaml` in place.
pub(super) fn apply_hub_main_vector_uri(cfg: &AppConfig, raw: &str) -> MainHubSyncOutcome {
    let target_base = cfg.victoria_logs_url.trim_end_matches('/');
    let inspect = inspect_hub_main_vector_uri(raw, target_base);
    let mut out = MainHubSyncOutcome {
        updated: false,
        warnings: inspect.warnings,
        errors: Vec::new(),
    };

    if let Some((old_uri, new_uri)) = inspect.replacement {
        match replace_victorialogs_uri_in_place(raw, &old_uri, &new_uri) {
            Some(updated) => {
                match write_file_atomic(&cfg.vector_config_file(), updated.as_bytes(), None) {
                    Ok(()) => out.updated = true,
                    Err(err) => out.errors.push(VectorFileError {
                        file: "vector.yaml".to_string(),
                        error: err.to_string(),
                    }),
                }
            }
            None => {
                out.warnings.push(format!(
                    "vector.yaml 的 sinks.victorialogs 当前发往 {old_uri}（原文未找到字面地址，无法原地替换；当前配置地址为 {target_base}），未自动修改，请手工核对"
                ));
            }
        }
    }

    out
}

/// Reads `vector.yaml` and applies `apply_hub_main_vector_uri` (used after restoring `vector.hub.yaml`).
pub(super) fn sync_hub_main_vector_uri(cfg: &AppConfig) -> MainHubSyncOutcome {
    match std::fs::read_to_string(cfg.vector_config_file()) {
        Ok(raw) => apply_hub_main_vector_uri(cfg, &raw),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => MainHubSyncOutcome::default(),
        Err(err) => MainHubSyncOutcome {
            updated: false,
            warnings: Vec::new(),
            errors: vec![VectorFileError {
                file: "vector.yaml".to_string(),
                error: err.to_string(),
            }],
        },
    }
}

/// Collects old loopback VictoriaLogs origins referenced in `vector.yaml` or `vector.d/cli-*.yaml`
/// so `SyncLocal` can warn about unmanaged user drop-ins that still mention those old origins.
pub(super) fn collect_old_local_vl_origins(cfg: &AppConfig) -> Vec<String> {
    let target_base = cfg.victoria_logs_url.trim_end_matches('/');
    let mut origins = Vec::new();

    if let Ok(raw) = std::fs::read_to_string(cfg.vector_config_file()) {
        for o in inspect_hub_main_vector_uri(&raw, target_base).old_origins {
            if !origins.contains(&o) {
                origins.push(o);
            }
        }
    }

    for (name, path) in list_yaml_files(&cfg.vector_d_dir()) {
        let Ok(raw) = std::fs::read_to_string(&path) else {
            continue;
        };
        if !is_managed_dropin_file(&name, &raw) {
            continue;
        }
        let Ok(doc) = serde_yaml::from_str::<serde_yaml::Value>(&raw) else {
            continue;
        };
        let Some(sinks) = doc.get("sinks").and_then(|v| v.as_mapping()) else {
            continue;
        };
        for (_, sink) in sinks {
            if let Some(uri_str) = sink.get("uri").and_then(|v| v.as_str()) {
                if let Some(info) = classify_vl_sink_uri(uri_str) {
                    if info.is_loopback
                        && info.is_vl_insert
                        && info.origin != target_base
                        && !origins.contains(&info.origin)
                    {
                        origins.push(info.origin);
                    }
                }
            }
        }
    }

    origins
}
