use anyhow::Result;

use mhm_core::config::AppConfig;
use mhm_core::deploy::release::check_for_updates;
use mhm_core::deploy::update::{run_atomic_update, RunAtomicUpdateOptions};
use mhm_core::version::get_build_meta;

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

pub(crate) async fn run_update(cfg: &AppConfig, args: UpdateArgs) -> Result<()> {
    let http = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(10))
        .build()?;
    if args.check && !args.run_job && args.local_tarball.is_none() {
        let res = check_for_updates(&http, cfg, args.force, None).await;
        if args.json {
            print_json(&res)?;
        } else if let Some(latest) = &res.latest {
            let note = if res.update_available {
                "UPDATE AVAILABLE"
            } else {
                "UP TO DATE"
            };
            println!(
                "Current: {}  Latest: {}  [{note}]",
                res.current.tag, latest.tag
            );
        } else if let Some(err) = &res.error {
            println!("Current: {}  Check failed: {err}", res.current.tag);
        } else {
            println!("Current: {}  No releases found", res.current.tag);
        }
        if !res.ok {
            std::process::exit(1);
        }
    } else {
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
    }
    Ok(())
}
