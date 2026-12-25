use chrono::Utc;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use std::time::Duration;

use crate::config::detect_docker_socket;
use crate::docker::{list_docker_containers, DockerContainerInfo};
use crate::host::system::parse_mem_usage_to_mb;
use crate::util::{find_binary, round_to, run_cmd_stdout};

static MACOS_APP_BIN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"/Contents/MacOS/([^/\n]+?)(?:\s+--|\s+-\S|\s+/|$)").unwrap());
static PS_LINE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\d+)\s+([\d.]+)\s+([\d.]+)\s+(\d+)\s+(.*)$").unwrap());
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostProcess {
    pub pid: u32,
    pub cpu: f64,
    pub mem_pct: f64,
    pub rss_mb: f64,
    pub name: String,
    pub args: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct NativeContainerRow {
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

fn cmp_by_cpu_or_mem(
    a_cpu: f64,
    a_mem: f64,
    b_cpu: f64,
    b_mem: f64,
    sort_by_memory: bool,
) -> std::cmp::Ordering {
    let ((a1, b1), (a2, b2)) = if sort_by_memory {
        ((a_mem, b_mem), (a_cpu, b_cpu))
    } else {
        ((a_cpu, b_cpu), (a_mem, b_mem))
    };
    b1.partial_cmp(&a1)
        .unwrap_or(std::cmp::Ordering::Equal)
        .then_with(|| b2.partial_cmp(&a2).unwrap_or(std::cmp::Ordering::Equal))
}

pub fn cmp_containers(
    a: &NativeContainerRow,
    b: &NativeContainerRow,
    sort_by_memory: bool,
) -> std::cmp::Ordering {
    cmp_by_cpu_or_mem(a.cpu, a.memory, b.cpu, b.memory, sort_by_memory)
}

pub fn cmp_processes(a: &HostProcess, b: &HostProcess, sort_by_memory: bool) -> std::cmp::Ordering {
    cmp_by_cpu_or_mem(a.cpu, a.rss_mb, b.cpu, b.rss_mb, sort_by_memory)
}

pub fn extract_process_name(args: &str) -> String {
    if let Some(caps) = MACOS_APP_BIN_RE.captures(args) {
        if let Some(m) = caps.get(1) {
            let trimmed = m.as_str().trim();
            if !trimmed.is_empty() {
                return trimmed.chars().take(48).collect();
            }
        }
    }
    let first_tok = args.split_whitespace().next().unwrap_or(args);
    let base = first_tok.rsplit('/').next().unwrap_or(first_tok);
    base.chars().take(48).collect()
}

pub fn parse_ps_output(stdout: &str, min_filter: bool, max_args_len: usize) -> Vec<HostProcess> {
    let mut out = Vec::new();
    for line in stdout.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        let Some(caps) = PS_LINE_RE.captures(t) else {
            continue;
        };
        let Ok(pid) = caps[1].parse::<u32>() else {
            continue;
        };
        let cpu = caps[2].parse::<f64>().unwrap_or(0.0);
        let mem_pct = caps[3].parse::<f64>().unwrap_or(0.0);
        let rss_kb = caps[4].parse::<f64>().unwrap_or(0.0);
        let rss_mb = round_to(rss_kb / 1024.0, 1);
        let args = caps[5].trim();
        if args.is_empty() {
            continue;
        }
        if min_filter && rss_mb < 10.0 && cpu < 0.2 {
            continue;
        }
        out.push(HostProcess {
            pid,
            cpu: round_to(cpu, 1),
            mem_pct: round_to(mem_pct, 1),
            rss_mb,
            name: extract_process_name(args),
            args: args.chars().take(max_args_len).collect(),
        });
    }
    out
}
/// Samples ALL running host processes (no low-PID truncation!) for accurate CPU/memory ranking.
pub async fn sample_all_host_processes() -> Vec<HostProcess> {
    let Some(stdout) =
        run_cmd_stdout("ps", &["-axo", "pid=,pcpu=,pmem=,rss=,args="], 4000, &[]).await
    else {
        return Vec::new();
    };
    parse_ps_output(&stdout, false, 180)
}

pub(crate) fn docker_containers_to_telemetry_rows(
    list: &[DockerContainerInfo],
    stats_by_id: &HashMap<String, (f64, f64)>,
    now_iso: &str,
) -> Vec<NativeContainerRow> {
    let mut rows = Vec::new();
    for c in list {
        if c.should_skip() {
            continue;
        }
        let (cpu, mem_mb) = stats_by_id.get(&c.short_id).copied().unwrap_or((0.0, 0.0));
        let state_str = c.state.as_deref().unwrap_or("").to_lowercase();
        let status_str = c
            .status
            .as_deref()
            .or(c.state.as_deref())
            .unwrap_or("running");
        rows.push(NativeContainerRow {
            id: if c.short_id.is_empty() {
                c.name.clone()
            } else {
                c.short_id.clone()
            },
            name: c.name.clone(),
            image: c.image.clone(),
            status: status_str.to_string(),
            health: i64::from(state_str == "running"),
            cpu: round_to(cpu, 2),
            memory: round_to(mem_mb, 1),
            net: 0.0,
            updated: now_iso.to_string(),
        });
    }
    rows.sort_by(|a, b| cmp_containers(a, b, false));
    rows
}

pub async fn sample_docker_containers() -> Vec<NativeContainerRow> {
    let Some(sock) = detect_docker_socket() else {
        return Vec::new();
    };
    let Some(list) = list_docker_containers(&sock, Duration::from_millis(2500)).await else {
        return Vec::new();
    };

    let mut stats_by_id: HashMap<String, (f64, f64)> = HashMap::new();
    let docker_bin = find_binary("docker");
    if let (Some(bin), false) = (docker_bin, list.is_empty()) {
        if let Some(stdout) = run_cmd_stdout(
            &bin,
            &[
                "stats",
                "--no-stream",
                "--format",
                "{{.ID}}\t{{.CPUPerc}}\t{{.MemUsage}}",
            ],
            3500,
            &[],
        )
        .await
        {
            for line in stdout.lines() {
                let mut parts = line.split('\t');
                let Some(cid) = parts.next().map(str::trim).filter(|s| !s.is_empty()) else {
                    continue;
                };
                let cpu_raw = parts.next().unwrap_or("0").trim().trim_end_matches('%');
                let mem_raw = parts.next().unwrap_or("");
                let cpu = cpu_raw.parse::<f64>().unwrap_or(0.0);
                let mem_mb = parse_mem_usage_to_mb(mem_raw);
                let short: String = cid.chars().take(12).collect();
                stats_by_id.insert(short, (cpu, mem_mb));
            }
        }
    }

    let now_iso = Utc::now().to_rfc3339();
    docker_containers_to_telemetry_rows(&list, &stats_by_id, &now_iso)
}

pub(super) async fn refresh_top_processes() -> Option<Vec<HostProcess>> {
    let stdout = run_cmd_stdout(
        "ps",
        &["-axo", "pid=,pcpu=,pmem=,rss=,args=", "-r"],
        4000,
        &[],
    )
    .await?;
    let all = parse_ps_output(&stdout, true, 140);

    let mut top_cpu = all.clone();
    top_cpu.sort_by(|a, b| cmp_processes(a, b, false));
    top_cpu.truncate(40);

    let mut top_mem = all;
    top_mem.sort_by(|a, b| cmp_processes(a, b, true));
    top_mem.truncate(40);

    let mut seen = HashSet::new();
    let mut merged = Vec::new();
    for p in top_cpu.into_iter().chain(top_mem) {
        if seen.insert(p.pid) {
            merged.push(p);
        }
    }
    Some(merged)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ps_without_low_pid_truncation() {
        let sample = "\
  100  0.5  0.2  25600 /System/Library/Frameworks/CoreServices.framework/mds_stores\n\
98432 14.2 12.8 8388608 /Applications/LM Studio.app/Contents/MacOS/LM Studio --headless\n\
54321  0.0  0.0   2048 /usr/sbin/tiny-daemon\n";
        let all = parse_ps_output(sample, false, 180);
        assert_eq!(all.len(), 3);
        assert_eq!(all[1].pid, 98432);
        assert_eq!(all[1].name, "LM Studio");
        assert_eq!(all[1].rss_mb, 8192.0);

        let filtered = parse_ps_output(sample, true, 140);
        assert_eq!(filtered.len(), 2);
        assert!(filtered.iter().any(|p| p.pid == 98432));
    }
}
