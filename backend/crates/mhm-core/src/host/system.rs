use chrono::Utc;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::LazyLock;

use crate::models::MachineMeta;
use crate::util::{find_binary, round_to, run_cmd_stdout, GIB, MIB};

static MEM_USAGE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^([\d.]+)\s*([KMGTP]?i?B)$").unwrap());
static PAGE_SIZE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"page size of (\d+) bytes").unwrap());
static IFACE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(en|utun|bridge|eth)\d+").unwrap());
static ROUTE_IFACE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"interface:\s+(\S+)").unwrap());
static TOP_CPU_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)CPU usage:\s+([\d.]+)%\s+user,\s+([\d.]+)%\s+sys,\s+([\d.]+)%\s+idle").unwrap()
});
static LOADAVG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"([\d.]+)\s+([\d.]+)\s+([\d.]+)").unwrap());

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct MemoryBreakdown {
    pub app_gb: f64,
    pub wired_gb: f64,
    pub compressed_gb: f64,
    pub cached_gb: f64,
    pub free_gb: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeDiskStats {
    pub total_gb: f64,
    pub used_gb: f64,
    pub pct: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NativeNetInterface {
    pub name: String,
    pub tx_rate_mb: f64,
    pub rx_rate_mb: f64,
    pub tx_total_gb: f64,
    pub rx_total_gb: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CpuBreakdownFallback {
    pub pct: f64,
    pub user: f64,
    pub system: f64,
    pub idle: f64,
}

pub fn parse_mem_usage_to_mb(raw: &str) -> f64 {
    let first = raw.split('/').next().unwrap_or("").trim();
    let Some(caps) = MEM_USAGE_RE.captures(first) else {
        return 0.0;
    };
    let val = caps[1].parse::<f64>().unwrap_or(0.0);
    let unit = caps[2].to_uppercase();
    if unit.starts_with('G') {
        round_to(val * 1024.0, 1)
    } else if unit.starts_with('K') {
        round_to(val / 1024.0, 1)
    } else if unit.starts_with('T') {
        round_to(val * MIB, 1)
    } else if unit == "B" {
        round_to(val / MIB, 2)
    } else {
        round_to(val, 1)
    }
}

pub fn parse_vm_stat_output(stdout: &str) -> Option<MemoryBreakdown> {
    if stdout.trim().is_empty() {
        return None;
    }
    let page_size: f64 = PAGE_SIZE_RE
        .captures(stdout)
        .and_then(|c| c[1].parse::<f64>().ok())
        .unwrap_or(16384.0);
    let grab = |key: &str| -> f64 {
        let needle = format!("{key}:");
        for line in stdout.lines() {
            if let Some(rest) = line.trim().strip_prefix(&needle) {
                let num_str = rest.trim().trim_end_matches('.');
                if let Ok(v) = num_str.parse::<f64>() {
                    return v * page_size;
                }
            }
        }
        0.0
    };
    let gb = |b: f64| round_to(b / GIB, 2);
    let wired = grab("Pages wired down");
    let compressed = grab("Pages occupied by compressor");
    let anonymous = grab("Anonymous pages");
    let purgeable = grab("Pages purgeable");
    let file_backed = grab("File-backed pages");
    let free = grab("Pages free") + grab("Pages speculative");
    let app_bytes = (anonymous - purgeable).max(0.0);

    Some(MemoryBreakdown {
        app_gb: gb(app_bytes),
        wired_gb: gb(wired),
        compressed_gb: gb(compressed),
        cached_gb: gb(file_backed + purgeable),
        free_gb: gb(free),
    })
}

pub fn parse_df_root_output(stdout: &str) -> Option<NativeDiskStats> {
    let last = stdout.lines().rev().find(|l| !l.trim().is_empty())?;
    let cols: Vec<&str> = last.split_whitespace().collect();
    if cols.len() < 4 {
        return None;
    }
    let total_kb = cols[1].parse::<f64>().ok()?;
    let avail_kb = cols[3].parse::<f64>().ok()?;
    if total_kb <= 0.0 {
        return None;
    }
    // Use total - available so APFS reported usage matches statfs(blocks - bavail).
    let used_kb = (total_kb - avail_kb).max(0.0);
    Some(NativeDiskStats {
        total_gb: round_to(total_kb / MIB, 1),
        used_gb: round_to(used_kb / MIB, 1),
        pct: round_to((used_kb / total_kb) * 100.0, 1),
    })
}

pub fn parse_netstat_ibn(stdout: &str) -> HashMap<String, (u64, u64)> {
    let mut by_iface: HashMap<String, (u64, u64)> = HashMap::new();
    for line in stdout.lines().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 10 {
            continue;
        }
        let name = cols[0];
        if !IFACE_RE.is_match(name) {
            continue;
        }
        let Some(link_idx) = cols.iter().position(|c| c.starts_with("<Link#")) else {
            continue;
        };
        let nums: Vec<u64> = cols[link_idx + 1..]
            .iter()
            .filter_map(|v| {
                if !v.is_empty() && v.chars().all(|ch| ch.is_ascii_digit()) {
                    v.parse::<u64>().ok()
                } else {
                    None
                }
            })
            .collect();
        if nums.len() < 6 {
            continue;
        }
        let ibytes = nums[2];
        let obytes = nums[5];
        match by_iface.get(name) {
            Some(&(prev_rx, prev_tx)) if ibytes + obytes <= prev_rx + prev_tx => {}
            _ => {
                by_iface.insert(name.to_string(), (ibytes, obytes));
            }
        }
    }
    by_iface
}

pub fn parse_sysctl_loadavg(stdout: &str) -> [f64; 3] {
    if let Some(caps) = LOADAVG_RE.captures(stdout) {
        let a = caps[1].parse::<f64>().unwrap_or(0.0);
        let b = caps[2].parse::<f64>().unwrap_or(0.0);
        let c = caps[3].parse::<f64>().unwrap_or(0.0);
        [round_to(a, 2), round_to(b, 2), round_to(c, 2)]
    } else {
        [0.0, 0.0, 0.0]
    }
}

pub fn parse_kern_boottime_uptime(stdout: &str) -> Option<f64> {
    let rest = stdout.split("sec = ").nth(1)?;
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    let boot_sec = digits.parse::<i64>().ok()?;
    Some((Utc::now().timestamp() - boot_sec).max(0) as f64)
}

pub struct SystemReadings {
    pub mem_breakdown: Option<MemoryBreakdown>,
    pub disk_stats: Option<NativeDiskStats>,
    pub cpu_breakdown_fallback: Option<CpuBreakdownFallback>,
    pub load_avg: Option<[f64; 3]>,
    pub uptime_sec: Option<f64>,
}

pub(super) async fn sample_cpu_breakdown_fallback() -> Option<CpuBreakdownFallback> {
    let stdout = run_cmd_stdout("top", &["-l", "1", "-n", "0"], 3500, &[]).await?;
    let caps = TOP_CPU_RE.captures(&stdout)?;
    let user = caps[1].parse::<f64>().ok()?;
    let system = caps[2].parse::<f64>().ok()?;
    let idle = caps[3].parse::<f64>().ok()?;
    Some(CpuBreakdownFallback {
        pct: round_to(user + system, 1),
        user: round_to(user, 1),
        system: round_to(system, 1),
        idle: round_to(idle, 1),
    })
}

pub async fn collect_system_readings(include_cpu_fallback: bool) -> SystemReadings {
    let (vm, disk, cpu_fb, load_out, boot_out) = tokio::join!(
        run_cmd_stdout("vm_stat", &[], 2500, &[]),
        run_cmd_stdout("df", &["-k", "/"], 2500, &[]),
        async {
            if include_cpu_fallback {
                sample_cpu_breakdown_fallback().await
            } else {
                None
            }
        },
        run_cmd_stdout("sysctl", &["-n", "vm.loadavg"], 2000, &[]),
        run_cmd_stdout("sysctl", &["-n", "kern.boottime"], 2000, &[]),
    );
    SystemReadings {
        mem_breakdown: vm.as_deref().and_then(parse_vm_stat_output),
        disk_stats: disk.as_deref().and_then(parse_df_root_output),
        cpu_breakdown_fallback: cpu_fb,
        load_avg: load_out.as_deref().map(parse_sysctl_loadavg),
        uptime_sec: boot_out.as_deref().and_then(parse_kern_boottime_uptime),
    }
}

pub async fn collect_local_machine_meta() -> MachineMeta {
    let ts_bin = find_binary("tailscale");
    let (chip_out, os_out, mem_out, ncpu_out, lan_ip, ts_ip) = tokio::join!(
        run_cmd_stdout("sysctl", &["-n", "machdep.cpu.brand_string"], 2500, &[]),
        run_cmd_stdout("sw_vers", &["-productVersion"], 2500, &[]),
        run_cmd_stdout("sysctl", &["-n", "hw.memsize"], 2500, &[]),
        run_cmd_stdout("sysctl", &["-n", "hw.ncpu"], 2500, &[]),
        detect_lan_ip(),
        async {
            let Some(bin) = ts_bin else {
                return String::new();
            };
            run_cmd_stdout(
                bin,
                &["ip", "-4"],
                4000,
                &[("TAILSCALE_BE_CLI", "1"), ("TERM", "xterm-256color")],
            )
            .await
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
        }
    );

    let memory_gb = mem_out
        .and_then(|s| s.trim().parse::<f64>().ok())
        .map(|bytes| round_to(bytes / GIB, 1))
        .unwrap_or(0.0);
    let core_count = ncpu_out
        .and_then(|s| s.trim().parse::<i64>().ok())
        .unwrap_or_else(|| {
            std::thread::available_parallelism()
                .map(|n| n.get() as i64)
                .unwrap_or(1)
        });

    MachineMeta {
        hostname: hostname::get()
            .ok()
            .and_then(|s| s.into_string().ok())
            .unwrap_or_else(|| "local-mac".to_string()),
        chip: chip_out
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Mac".to_string()),
        os_version: os_out
            .map(|s| format!("macOS {}", s.trim()))
            .unwrap_or_else(|| "macOS".to_string()),
        arch: std::env::consts::ARCH.to_string(),
        core_count,
        memory_gb,
        lan_ip,
        tailscale_ip: ts_ip,
    }
}

async fn detect_lan_ip() -> String {
    if let Some(stdout) = run_cmd_stdout("route", &["-n", "get", "default"], 2000, &[]).await {
        if let Some(caps) = ROUTE_IFACE_RE.captures(&stdout) {
            let iface = caps[1].trim();
            if let Some(ip) = run_cmd_stdout("ipconfig", &["getifaddr", iface], 2000, &[]).await {
                let t = ip.trim();
                if !t.is_empty() {
                    return t.to_string();
                }
            }
        }
    }
    for iface in ["en0", "en1"] {
        if let Some(ip) = run_cmd_stdout("ipconfig", &["getifaddr", iface], 2000, &[]).await {
            let t = ip.trim();
            if !t.is_empty() {
                return t.to_string();
            }
        }
    }
    "127.0.0.1".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_vm_stat_df_mem_and_loadavg() {
        let vm = "\
Mach Virtual Memory Statistics: (page size of 16384 bytes)
Pages free:                               10240.
Pages speculative:                         2048.
Pages wired down:                        131072.
Pages occupied by compressor:             65536.
Pages purgeable:                          16384.
File-backed pages:                       131072.
Anonymous pages:                         262144.
";
        let mb = parse_vm_stat_output(vm).unwrap();
        assert_eq!(mb.wired_gb, 2.0);
        assert_eq!(mb.compressed_gb, 1.0);
        assert_eq!(mb.app_gb, 3.75);
        assert_eq!(mb.cached_gb, 2.25);

        let df = "Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/disk3s1s1 971350180 10240000 300000000 4% /\n";
        let disk = parse_df_root_output(df).unwrap();
        assert!(disk.total_gb > 900.0);
        assert!(disk.used_gb > 600.0);

        assert_eq!(parse_mem_usage_to_mb("1.5GiB / 8GiB"), 1536.0);
        assert_eq!(parse_mem_usage_to_mb("512MiB / 2GiB"), 512.0);
        assert_eq!(
            parse_sysctl_loadavg("{ 2.41 2.18 1.94 }"),
            [2.41, 2.18, 1.94]
        );
    }

    #[test]
    fn parses_netstat_ibn_link_rows() {
        let sample = "\
Name       Mtu   Network       Address            Ipkts Ierrs     Ibytes    Opkts Oerrs     Obytes  Coll
en0        1500  <Link#14>     aa:bb:cc:dd:ee:ff   1000     0   10485760      800     0    5242880     0
lo0        16384 <Link#1>      127.0.0.1           5000     0    9999999     5000     0    9999999     0
utun4      1280  <Link#20>                         100      0    2097152      90      0    1048576     0
";
        let parsed = parse_netstat_ibn(sample);
        assert_eq!(parsed.get("en0"), Some(&(10_485_760, 5_242_880)));
        assert_eq!(parsed.get("utun4"), Some(&(2_097_152, 1_048_576)));
        assert!(!parsed.contains_key("lo0"));
    }
}
