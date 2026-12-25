use anyhow::Result;
use serde_json::Value;

use mhm_core::app::hosts::format_offline_node_notice;
use mhm_core::services::definitions::ServiceConfigIssue;

pub(crate) const UNKNOWN_DISPLAY: &str = "—";

pub(crate) fn print_json<T: serde::Serialize + ?Sized>(val: &T) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(val)?);
    Ok(())
}

/// Formats a numeric JSON value with an optional unit suffix, returning `"—"` when null/missing.
pub(crate) fn fmt_json_num(val: &Value, unit: &str) -> String {
    val.as_f64()
        .map(|n| format!("{n}{unit}"))
        .unwrap_or_else(|| UNKNOWN_DISPLAY.to_string())
}

/// Formats an optional `f64` with fixed decimal precision and unit suffix, returning `"—"` when `None`.
pub(crate) fn fmt_opt_f64(val: Option<f64>, decimals: usize, unit: &str) -> String {
    val.map(|n| format!("{n:.decimals$}{unit}"))
        .unwrap_or_else(|| UNKNOWN_DISPLAY.to_string())
}

pub(crate) fn print_offline_host_notices(offline_hosts: &Value) {
    if let Some(hosts) = offline_hosts.as_array() {
        for h in hosts {
            let name = h["name"].as_str().unwrap_or("");
            if !name.is_empty() {
                println!(
                    "Note: {}",
                    format_offline_node_notice(
                        name,
                        h["lastSeenAt"].as_str(),
                        "data below is from before it went offline",
                    )
                );
            }
        }
    }
}

pub(crate) fn print_config_issues_stderr(issues: &[ServiceConfigIssue]) {
    for issue in issues {
        eprintln!("{}", issue.format_line());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn cli_formatting_shows_dash_for_unknown_and_preserves_top_column_alignment() {
        assert_eq!(fmt_json_num(&json!(12), ""), "12");
        assert_eq!(fmt_json_num(&Value::Null, ""), "—");
        assert_eq!(fmt_json_num(&json!(99.5), "%"), "99.5%");
        assert_eq!(fmt_json_num(&Value::Null, "%"), "—");

        let known_row = format!(
            "  {:>7} CPU  {:>10}  app (Up)",
            fmt_opt_f64(Some(12.3), 1, "%"),
            fmt_opt_f64(Some(128.0), 1, " MB"),
        );
        let unknown_row = format!(
            "  {:>7} CPU  {:>10}  app (Up)",
            fmt_opt_f64(None, 1, "%"),
            fmt_opt_f64(None, 1, " MB"),
        );
        assert_eq!(known_row, "    12.3% CPU    128.0 MB  app (Up)");
        assert_eq!(unknown_row.chars().count(), known_row.chars().count());
        assert!(unknown_row.contains("— CPU"));
        assert!(!unknown_row.contains("0.0%"));
        assert!(!unknown_row.contains("0.0 MB"));
    }
}
