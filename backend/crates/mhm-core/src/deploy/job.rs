use anyhow::Result;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::deploy::launchd;
use crate::deploy::plist::LABEL_UPDATER;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateJobState {
    pub job_id: String,
    pub phase: String,
    pub progress: u8,
    pub from_version: String,
    pub target_version: String,
    pub target_tag: String,
    pub release_url: String,
    pub method: String,
    pub started_at: String,
    pub updated_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new_built_at: Option<String>,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub logs: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateLockFile {
    pid: u32,
    job_id: String,
    started_at: String,
}

pub(super) fn state_file_path(data_dir: &Path) -> PathBuf {
    data_dir.join("update-state.json")
}

fn lock_file_path(data_dir: &Path) -> PathBuf {
    data_dir.join("update.lock")
}

pub(super) fn updater_plist_path(data_dir: &Path) -> PathBuf {
    data_dir.join(format!("{LABEL_UPDATER}.plist"))
}

/// Boots out the one-shot launchd updater job and deletes its plist from `data_dir`.
/// The updater plist lives in `data_dir` rather than `~/Library/LaunchAgents`, and launchd
/// keeps the job registered after exit until `bootout`.
pub(crate) async fn remove_updater_job(data_dir: &Path) {
    launchd::bootout_and_wait(LABEL_UPDATER, 20, Duration::from_millis(100)).await;
    let plist_path = updater_plist_path(data_dir);
    match std::fs::remove_file(&plist_path) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            tracing::warn!(
                "failed to remove updater plist {}: {err}",
                plist_path.display()
            );
        }
    }
}

pub fn job_signature(job: Option<&UpdateJobState>) -> String {
    match job {
        Some(j) => format!("{}|{}|{}|{}", j.job_id, j.phase, j.progress, j.updated_at),
        None => String::new(),
    }
}

pub fn is_update_active_phase(phase: &str) -> bool {
    matches!(
        phase,
        "queued" | "downloading" | "preparing" | "staging" | "restarting"
    )
}

pub fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
    if rc == 0 {
        return true;
    }
    let err = std::io::Error::last_os_error();
    err.raw_os_error() == Some(libc::EPERM)
}

pub(super) fn write_json_atomic<T: Serialize>(file_path: &Path, data: &T) -> Result<()> {
    let mut json_str = serde_json::to_string_pretty(data)?;
    json_str.push('\n');
    crate::util::write_file_atomic(file_path, json_str.as_bytes(), None)
}

pub fn read_update_job_state(data_dir: &Path) -> Option<UpdateJobState> {
    let fp = state_file_path(data_dir);
    let raw = std::fs::read_to_string(&fp).ok()?;
    let mut state: UpdateJobState = serde_json::from_str(&raw).ok()?;

    if is_update_active_phase(&state.phase) {
        let updated_ms = chrono::DateTime::parse_from_rfc3339(&state.updated_at)
            .or_else(|_| chrono::DateTime::parse_from_rfc3339(&state.started_at))
            .map(|d| d.timestamp_millis())
            .unwrap_or_else(|_| Utc::now().timestamp_millis());
        let age_ms = (Utc::now().timestamp_millis() - updated_ms).max(0);
        let pid_dead = match state.pid {
            Some(pid) => !is_pid_alive(pid),
            None => age_ms > 90_000,
        };
        if (state.phase != "queued" && pid_dead) || age_ms > 10 * 60_000 {
            state.phase = "failed".to_string();
            state.updated_at = Utc::now().to_rfc3339();
            state.message = "Updater process exited unexpectedly before completion".to_string();
            if state.error.is_none() {
                state.error = Some("Updater process terminated unexpectedly".to_string());
            }
            let _ = write_json_atomic(&fp, &state);
        }
    }
    Some(state)
}

pub(super) fn acquire_update_lock(data_dir: &Path, job_id: &str) -> bool {
    let fp = lock_file_path(data_dir);
    if let Some(parent) = fp.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(raw) = std::fs::read_to_string(&fp) {
        if let Ok(existing) = serde_json::from_str::<UpdateLockFile>(&raw) {
            if existing.pid != 0 && existing.pid != std::process::id() && is_pid_alive(existing.pid)
            {
                return false;
            }
        }
    }
    let payload = UpdateLockFile {
        pid: std::process::id(),
        job_id: job_id.to_string(),
        started_at: Utc::now().to_rfc3339(),
    };
    write_json_atomic(&fp, &payload).is_ok()
}

pub(super) fn release_update_lock(data_dir: &Path, job_id: &str) {
    let fp = lock_file_path(data_dir);
    if !fp.exists() {
        return;
    }
    if let Ok(raw) = std::fs::read_to_string(&fp) {
        if let Ok(existing) = serde_json::from_str::<UpdateLockFile>(&raw) {
            if !existing.job_id.is_empty()
                && existing.job_id != job_id
                && existing.pid != std::process::id()
            {
                return;
            }
        }
    }
    let _ = std::fs::remove_file(&fp);
}
