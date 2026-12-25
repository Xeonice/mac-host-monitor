use anyhow::{anyhow, Result};
use serde_json::{json, Value};

use mhm_core::app::updates::check_updates;
use mhm_core::config::AppConfig;
use mhm_core::deploy::release::check_for_updates;
use mhm_core::deploy::update::{run_atomic_update, RunAtomicUpdateOptions};
use mhm_core::version::get_build_meta;

use super::open_standalone_ctx;
use crate::args::UpdateArgs;
use crate::output::print_json;

pub(crate) fn run_version(cfg: &AppConfig, json: bool) -> Result<()> {
    let meta = get_build_meta(&cfg.data_dir);
    if json {
        print_json(&meta)?;
    } else {
        println!("{} ({}, {})", meta.tag, meta.commit, meta.source);
    }
    Ok(())
}

async fn check_updates_for_cli(cfg: &AppConfig, host: Option<&str>, force: bool) -> Result<Value> {
    if host.map(str::trim).filter(|s| !s.is_empty()).is_none() {
        // Read-only local update check must NOT open or create monitor.db.
        let http = reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(10))
            .build()?;
        let res = check_for_updates(&http, cfg, force, None).await;
        return Ok(json!(res));
    }
    let ctx = open_standalone_ctx(cfg.clone())?;
    Ok(check_updates(&ctx, host, force, false).await?)
}

pub(crate) async fn run_update(cfg: &AppConfig, args: UpdateArgs) -> Result<()> {
    if args.check && !args.run_job && args.local_tarball.is_none() {
        let res = check_updates_for_cli(cfg, args.host.as_deref(), args.force).await?;
        if args.json {
            print_json(&res)?;
        } else {
            let cur_tag = res["current"]["tag"].as_str().unwrap_or("");
            if let Some(latest_tag) = res["latest"]["tag"].as_str() {
                let note = if res["updateAvailable"].as_bool() == Some(true) {
                    "UPDATE AVAILABLE"
                } else {
                    "UP TO DATE"
                };
                println!("Current: {cur_tag}  Latest: {latest_tag}  [{note}]");
            } else if let Some(err) = res["error"].as_str() {
                println!("Current: {cur_tag}  Check failed: {err}");
            } else {
                println!("Current: {cur_tag}  No releases found");
            }
            if let Some(nodes) = res["nodes"].as_array() {
                for n in nodes {
                    let note = if n["updateAvailable"].as_bool() == Some(true) {
                        "UPDATE AVAILABLE"
                    } else {
                        "UP TO DATE"
                    };
                    println!(
                        "  Node {:<20} {} ({}) [{note}]",
                        n["name"].as_str().unwrap_or(""),
                        n["agentVersion"].as_str().unwrap_or("—"),
                        n["status"].as_str().unwrap_or(""),
                    );
                }
            }
        }
        if res["ok"].as_bool() != Some(true) {
            std::process::exit(1);
        }
        return Ok(());
    }

    if args.host.is_some() {
        return Err(anyhow!(
            "--host 仅支持配合 --check 查询更新，不支持直接对远程主机执行升级"
        ));
    }

    let http = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(10))
        .build()?;
    let st = run_atomic_update(
        &http,
        cfg,
        RunAtomicUpdateOptions {
            target_version: args.version,
            job_id: args.job_id,
            force: args.force,
            local_dist_tarball: args.local_tarball,
            skip_restart: args.skip_restart,
        },
    )
    .await?;
    if args.run_job {
        println!("{}", serde_json::to_string(&st)?);
        return Ok(());
    }
    if args.json {
        print_json(&st)?;
    } else {
        println!(
            "[{}] {} ({}%)",
            st.phase.to_uppercase(),
            st.message,
            st.progress
        );
    }
    if st.phase != "completed" {
        std::process::exit(1);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn local_update_check_does_not_create_database_file() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = AppConfig::with_dirs(dir.path().join("cfg"), dir.path().join("data"));
        // Seed a fresh cache so check_for_updates returns immediately without network I/O
        std::fs::create_dir_all(&cfg.data_dir).unwrap();
        let now = chrono::Utc::now().timestamp_millis();
        std::fs::write(
            cfg.data_dir.join("release-cache.json"),
            serde_json::json!({
                "checkedAt": now,
                "release": {
                    "tag": "v2.0.3",
                    "version": "2.0.3",
                    "name": "v2.0.3",
                    "publishedAt": "2026-01-01T00:00:00Z",
                    "htmlUrl": "https://example.com",
                    "notes": "",
                    "assets": []
                }
            })
            .to_string(),
        )
        .unwrap();

        let _ = check_updates_for_cli(&cfg, None, false).await.unwrap();
        assert!(
            !cfg.data_dir.join("monitor.db").exists(),
            "read-only local `mhm update --check` must NOT create monitor.db"
        );
    }
}
