use anyhow::{anyhow, Result};
use regex::Regex;
use std::collections::HashMap;
use std::path::Path;
use std::sync::LazyLock;
use std::time::Duration;
use tokio::process::Command;

use crate::util::run_cmd_stdout;

const LAUNCHCTL_BIN: &str = "launchctl";

static LAUNCHCTL_PID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\bpid\s*=\s*(\d+)").unwrap());

pub fn current_uid() -> u32 {
    unsafe { libc::getuid() }
}

fn gui_domain() -> String {
    format!("gui/{}", current_uid())
}

fn service_target(label: &str) -> String {
    format!("gui/{}/{label}", current_uid())
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LaunchdStatus {
    pub loaded: bool,
    pub pid: Option<u32>,
}

/// Restarts a LaunchAgent (`launchctl kickstart -k`), returning an error if the
/// command fails or times out.
pub async fn kickstart(label: &str, timeout: Option<Duration>) -> Result<()> {
    let target = service_target(label);
    let fut = Command::new(LAUNCHCTL_BIN)
        .args(["kickstart", "-k", &target])
        .output();
    let out = match timeout {
        Some(dur) => tokio::time::timeout(dur, fut).await??,
        None => fut.await?,
    };
    if !out.status.success() {
        return Err(anyhow!(
            "launchctl kickstart failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(())
}

/// Best-effort `launchctl kickstart -k`, returning whether the command succeeded.
pub async fn kickstart_ok(label: &str) -> bool {
    kickstart(label, None).await.is_ok()
}

/// Boots out a LaunchAgent and polls `launchctl print` until it is unloaded or
/// `max_polls` attempts have elapsed.
pub async fn bootout_and_wait(label: &str, max_polls: usize, poll_interval: Duration) {
    let target = service_target(label);
    let _ = Command::new(LAUNCHCTL_BIN)
        .args(["bootout", &target])
        .output()
        .await;
    for _ in 0..max_polls {
        let chk = Command::new(LAUNCHCTL_BIN)
            .args(["print", &target])
            .output()
            .await;
        if !matches!(chk, Ok(o) if o.status.success()) {
            break;
        }
        tokio::time::sleep(poll_interval).await;
    }
}

/// Loads a LaunchAgent plist via `launchctl bootstrap gui/<uid> <plist>`.
pub async fn bootstrap(label: &str, plist_path: &Path) -> Result<()> {
    let domain = gui_domain();
    let out = Command::new(LAUNCHCTL_BIN)
        .args(["bootstrap", &domain, &plist_path.to_string_lossy()])
        .output()
        .await?;
    if !out.status.success() {
        return Err(anyhow!(
            "launchctl bootstrap {label} failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(())
}

/// Boots out any existing instance, bootstraps the plist, and kickstarts it.
pub async fn reload_plist(label: &str, plist_path: &Path) -> Result<()> {
    bootout_and_wait(label, 20, Duration::from_millis(150)).await;
    bootstrap(label, plist_path).await?;
    let _ = kickstart_ok(label).await;
    Ok(())
}

/// Queries whether a LaunchAgent is loaded and extracts its running PID if present.
pub async fn print_status(label: &str, timeout: Duration) -> LaunchdStatus {
    let target = service_target(label);
    let out = tokio::time::timeout(
        timeout,
        Command::new(LAUNCHCTL_BIN)
            .args(["print", &target])
            .output(),
    )
    .await;
    if let Ok(Ok(o)) = out {
        if o.status.success() {
            let stdout = String::from_utf8_lossy(&o.stdout);
            let pid = LAUNCHCTL_PID_RE
                .captures(&stdout)
                .and_then(|c| c[1].parse::<u32>().ok());
            return LaunchdStatus { loaded: true, pid };
        }
    }
    LaunchdStatus::default()
}

/// Runs `launchctl list` and returns a `label -> pid_column` map (`"-"` when not running).
pub async fn list_services() -> HashMap<String, String> {
    let mut map = HashMap::new();
    if let Some(stdout) = run_cmd_stdout(LAUNCHCTL_BIN, &["list"], 3000, &[]).await {
        for line in stdout.lines().skip(1) {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() >= 3 {
                map.insert(parts[2].to_string(), parts[0].to_string());
            }
        }
    }
    map
}
