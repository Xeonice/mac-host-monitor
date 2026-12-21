use chrono::{Duration, Utc};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::AppConfig;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BeszelHost {
    pub id: String,
    pub name: String,
    pub host: String,
    pub port: String,
    pub status: String,
    pub is_local: bool,
    pub info: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BeszelContainer {
    pub id: String,
    pub name: String,
    pub image: String,
    pub status: String,
    pub health: i64,
    pub cpu: f64,
    pub memory: f64,
    pub net: f64,
    pub updated: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BeszelHistoryPoint {
    pub ts: i64,
    pub cpu: f64,
    pub mem: f64,
    pub gpu: f64,
    pub temp: f64,
    pub disk_mb: f64,
    pub disk_read_mb: f64,
    pub disk_write_mb: f64,
    pub net_in_mb: f64,
    pub net_out_mb: f64,
}

fn open_read_only(cfg: &AppConfig) -> Option<Connection> {
    if !cfg.beszel_db_path.exists() {
        return None;
    }
    Connection::open_with_flags(
        &cfg.beszel_db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()
}

pub fn list_beszel_hosts(cfg: &AppConfig) -> Vec<BeszelHost> {
    let Some(conn) = open_read_only(cfg) else {
        return Vec::new();
    };
    let default_local = cfg.get_default_hostname();
    let Ok(mut stmt) =
        conn.prepare("SELECT id, name, host, port, status, info FROM systems ORDER BY created ASC")
    else {
        return Vec::new();
    };
    let Ok(rows) = stmt.query_map([], |r| {
        let id: String = r.get(0)?;
        let name: String = r.get(1)?;
        let host: String = r.get(2)?;
        let port: String = r.get(3)?;
        let status: String = r.get::<_, Option<String>>(4)?.unwrap_or_default();
        let info_str: String = r.get::<_, Option<String>>(5)?.unwrap_or_default();
        let info: Value =
            serde_json::from_str(&info_str).unwrap_or_else(|_| Value::Object(Default::default()));
        let is_local =
            host == "127.0.0.1" || host == "localhost" || host == "::1" || name == default_local;
        Ok(BeszelHost {
            id,
            name,
            host,
            port,
            status: if status.is_empty() {
                "unknown".to_string()
            } else {
                status
            },
            is_local,
            info,
        })
    }) else {
        return Vec::new();
    };
    rows.flatten().collect()
}

pub fn get_local_host_name(cfg: &AppConfig) -> String {
    let hosts = list_beszel_hosts(cfg);
    hosts
        .into_iter()
        .find(|h| h.is_local)
        .map(|h| h.name)
        .unwrap_or_else(|| cfg.get_default_hostname())
}

pub fn get_beszel_latest_stats(cfg: &AppConfig, system_id: &str) -> Option<Value> {
    let conn = open_read_only(cfg)?;
    let row: Option<(String, String)> = conn
        .query_row(
            "SELECT stats, created FROM system_stats WHERE system = ?1 AND type = '1m' ORDER BY created DESC LIMIT 1",
            params![system_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .ok()
        .flatten()
        .or_else(|| {
            conn.query_row(
                "SELECT stats, created FROM system_stats WHERE system = ?1 ORDER BY created DESC LIMIT 1",
                params![system_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .ok()
            .flatten()
        });
    let (stats_str, created) = row?;
    let mut parsed: Value = serde_json::from_str(&stats_str).ok()?;
    if let Some(obj) = parsed.as_object_mut() {
        obj.insert("created".to_string(), Value::String(created));
    }
    Some(parsed)
}

pub fn get_beszel_history(
    cfg: &AppConfig,
    system_id: &str,
    range: &str,
) -> Vec<BeszelHistoryPoint> {
    let Some(conn) = open_read_only(cfg) else {
        return Vec::new();
    };
    let (types, secs): (&[&str], i64) = match range {
        "24h" => (&["10m", "20m", "1m"], 24 * 3600),
        "7d" => (&["120m", "20m", "10m", "1m"], 7 * 24 * 3600),
        "30d" => (&["480m", "120m", "20m", "1m"], 30 * 24 * 3600),
        _ => (&["1m"], 3600),
    };
    let since_iso = (Utc::now() - Duration::seconds(secs))
        .format("%Y-%m-%d %H:%M:%S%.3fZ")
        .to_string();

    let mut rows: Vec<(String, String)> = Vec::new();
    for t in types {
        if let Ok(mut stmt) = conn.prepare(
            "SELECT created, stats FROM system_stats WHERE system = ?1 AND type = ?2 AND created >= ?3 ORDER BY created ASC LIMIT 240",
        ) {
            if let Ok(iter) = stmt.query_map(params![system_id, t, since_iso], |r| {
                Ok((r.get(0)?, r.get(1)?))
            }) {
                rows = iter.flatten().collect();
                if rows.len() >= 4 {
                    break;
                }
            }
        }
    }
    if rows.is_empty() {
        if let Ok(mut stmt) = conn.prepare(
            "SELECT created, stats FROM system_stats WHERE system = ?1 ORDER BY created DESC LIMIT 60",
        ) {
            if let Ok(iter) = stmt.query_map(params![system_id], |r| Ok((r.get(0)?, r.get(1)?))) {
                rows = iter.flatten().collect();
                rows.reverse();
            }
        }
    }

    rows.into_iter()
        .filter_map(|(created, stats_str)| {
            let s: Value = serde_json::from_str(&stats_str).ok()?;
            let temp = s
                .get("t")
                .and_then(|v| v.as_object())
                .map(|m| {
                    m.values()
                        .filter_map(|v| v.as_f64())
                        .fold(0.0_f64, f64::max)
                })
                .unwrap_or(0.0);
            let gpu = s
                .get("g")
                .and_then(|v| v.as_object())
                .and_then(|m| m.values().next())
                .and_then(|g| g.get("u"))
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);
            let disk_read = s
                .get("dios")
                .and_then(|a| a.get(0))
                .and_then(|v| v.as_f64())
                .or_else(|| {
                    s.get("dio")
                        .and_then(|a| a.get(0))
                        .and_then(|v| v.as_f64())
                        .map(|v| v / (1024.0 * 1024.0))
                })
                .unwrap_or(0.0);
            let disk_write = s
                .get("dios")
                .and_then(|a| a.get(1))
                .and_then(|v| v.as_f64())
                .or_else(|| {
                    s.get("dio")
                        .and_then(|a| a.get(1))
                        .and_then(|v| v.as_f64())
                        .map(|v| v / (1024.0 * 1024.0))
                })
                .unwrap_or(0.0);
            let net_in = s
                .get("nr")
                .and_then(|v| v.as_f64())
                .or_else(|| {
                    s.get("b")
                        .and_then(|a| a.get(1))
                        .and_then(|v| v.as_f64())
                        .map(|v| v / (1024.0 * 1024.0))
                })
                .unwrap_or(0.0);
            let net_out = s
                .get("ns")
                .and_then(|v| v.as_f64())
                .or_else(|| {
                    s.get("b")
                        .and_then(|a| a.get(0))
                        .and_then(|v| v.as_f64())
                        .map(|v| v / (1024.0 * 1024.0))
                })
                .unwrap_or(0.0);
            let ts = chrono::DateTime::parse_from_rfc3339(&created.replace(' ', "T"))
                .map(|dt| dt.timestamp_millis())
                .unwrap_or_else(|_| Utc::now().timestamp_millis());
            let r2 = |v: f64| (v * 100.0).round() / 100.0;
            Some(BeszelHistoryPoint {
                ts,
                cpu: s.get("cpu").and_then(|v| v.as_f64()).unwrap_or(0.0),
                mem: s.get("mp").and_then(|v| v.as_f64()).unwrap_or(0.0),
                gpu,
                temp,
                disk_mb: r2(disk_read + disk_write),
                disk_read_mb: r2(disk_read),
                disk_write_mb: r2(disk_write),
                net_in_mb: r2(net_in),
                net_out_mb: r2(net_out),
            })
        })
        .collect()
}

pub fn get_beszel_containers(cfg: &AppConfig, system_id: &str) -> Vec<BeszelContainer> {
    let Some(conn) = open_read_only(cfg) else {
        return Vec::new();
    };
    let Ok(mut stmt) = conn.prepare(
        "SELECT id, name, image, status, health, cpu, memory, net, updated
         FROM containers WHERE system = ?1 ORDER BY cpu DESC, memory DESC",
    ) else {
        return Vec::new();
    };
    let Ok(rows) = stmt.query_map(params![system_id], |r| {
        Ok(BeszelContainer {
            id: r.get(0)?,
            name: r.get(1)?,
            image: r.get(2)?,
            status: r.get(3)?,
            health: r.get(4)?,
            cpu: r.get(5)?,
            memory: r.get(6)?,
            net: r.get(7)?,
            updated: r.get(8)?,
        })
    }) else {
        return Vec::new();
    };
    rows.flatten()
        .filter(|c| !c.name.starts_with("k8s_POD_"))
        .collect()
}
