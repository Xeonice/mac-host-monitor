use anyhow::Result;
use regex::Regex;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use crate::config::AppConfig;
use crate::deploy::paths::DeployPaths;
use crate::util::{default_search_path, write_file_atomic, xml_escape, xml_unescape};
use crate::version::{get_runtime_app_dir, get_runtime_mhm_bin};

pub const LABEL_WEB: &str = "local.monitor.web";
pub const LABEL_NODE: &str = "local.monitor.node";
pub const LABEL_VECTOR: &str = "local.monitor.vector";
pub const LABEL_UPDATER: &str = "local.monitor.updater";
pub const LABEL_VICTORIALOGS: &str = "local.monitor.victorialogs";
pub const LABEL_BESZEL_HUB: &str = "local.monitor.beszel-hub";
pub const LABEL_BESZEL_AGENT: &str = "local.monitor.beszel-agent";
pub const LABEL_WATCHDOG: &str = "local.monitor.watchdog";
pub const LABEL_CLOUDFLARED: &str = "local.monitor.cloudflared";

const UPDATER_PLIST_PATH: &str = "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin";

static KEY_STRING_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"<key>([^<]+)</key>\s*<string>([^<]*)</string>").unwrap());
static STRING_TAG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"<string>([^<]*)</string>").unwrap());

#[derive(Debug, Clone)]
pub struct LaunchdPlistSpec {
    pub label: String,
    pub program_arguments: Vec<String>,
    pub working_directory: Option<String>,
    pub environment_variables: Vec<(String, String)>,
    pub start_interval: Option<u32>,
    pub run_at_load: bool,
    pub keep_alive: Option<bool>,
    pub throttle_interval: Option<u32>,
    pub standard_out_path: String,
    pub standard_error_path: String,
}

impl LaunchdPlistSpec {
    /// Constructs a persistent LaunchAgent specification with standard daemon defaults
    /// (`RunAtLoad = true`, `KeepAlive = true`, `ThrottleInterval = 5`, shared stdout/stderr).
    pub fn daemon(label: &str, program_arguments: Vec<String>, log_path: String) -> Self {
        Self {
            label: label.to_string(),
            program_arguments,
            working_directory: None,
            environment_variables: Vec::new(),
            start_interval: None,
            run_at_load: true,
            keep_alive: Some(true),
            throttle_interval: Some(5),
            standard_out_path: log_path.clone(),
            standard_error_path: log_path,
        }
    }
}

#[derive(Debug, Clone)]
pub struct HubPlistOptions {
    pub beszel_bin: Option<PathBuf>,
    pub victorialogs_bin: PathBuf,
    pub vector_bin: PathBuf,
    pub search_path: String,
}

fn monitor_env_vars(cfg: &AppConfig, include_services_config: bool) -> Vec<(String, String)> {
    let mut vars = vec![
        (
            "MONITOR_CONFIG_DIR".to_string(),
            cfg.config_dir.to_string_lossy().into_owned(),
        ),
        (
            "MONITOR_DATA_DIR".to_string(),
            cfg.data_dir.to_string_lossy().into_owned(),
        ),
    ];
    if include_services_config {
        vars.push((
            "SERVICES_CONFIG".to_string(),
            cfg.config_dir
                .join("services.yaml")
                .to_string_lossy()
                .into_owned(),
        ));
    }
    vars
}

fn log_path_str(paths: &DeployPaths, file_name: &str) -> String {
    paths.log_dir.join(file_name).to_string_lossy().into_owned()
}

/// Renders a LaunchAgent specification into a standard Apple XML property list.
/// All XML escaping happens here in one place.
pub fn render_plist_xml(spec: &LaunchdPlistSpec) -> String {
    let mut xml = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         <dict>\n",
    );

    xml.push_str(&format!(
        "  <key>Label</key>\n  <string>{}</string>\n",
        xml_escape(&spec.label)
    ));

    xml.push_str("  <key>ProgramArguments</key>\n  <array>\n");
    for arg in &spec.program_arguments {
        xml.push_str(&format!("    <string>{}</string>\n", xml_escape(arg)));
    }
    xml.push_str("  </array>\n");

    if let Some(wd) = &spec.working_directory {
        xml.push_str(&format!(
            "  <key>WorkingDirectory</key>\n  <string>{}</string>\n",
            xml_escape(wd)
        ));
    }

    if !spec.environment_variables.is_empty() {
        xml.push_str("  <key>EnvironmentVariables</key>\n  <dict>\n");
        for (k, v) in &spec.environment_variables {
            xml.push_str(&format!(
                "    <key>{}</key>\n    <string>{}</string>\n",
                xml_escape(k),
                xml_escape(v)
            ));
        }
        xml.push_str("  </dict>\n");
    }

    if let Some(interval) = spec.start_interval {
        xml.push_str(&format!(
            "  <key>StartInterval</key>\n  <integer>{interval}</integer>\n"
        ));
    }

    xml.push_str(&format!(
        "  <key>RunAtLoad</key>\n  {}/>\n",
        if spec.run_at_load { "<true" } else { "<false" }
    ));

    if let Some(ka) = spec.keep_alive {
        xml.push_str(&format!(
            "  <key>KeepAlive</key>\n  {}/>\n",
            if ka { "<true" } else { "<false" }
        ));
    }

    if let Some(throttle) = spec.throttle_interval {
        xml.push_str(&format!(
            "  <key>ThrottleInterval</key>\n  <integer>{throttle}</integer>\n"
        ));
    }

    xml.push_str(&format!(
        "  <key>StandardOutPath</key>\n  <string>{}</string>\n",
        xml_escape(&spec.standard_out_path)
    ));
    xml.push_str(&format!(
        "  <key>StandardErrorPath</key>\n  <string>{}</string>\n",
        xml_escape(&spec.standard_error_path)
    ));
    xml.push_str("</dict>\n</plist>\n");
    xml
}

pub fn write_plist(path: &Path, spec: &LaunchdPlistSpec) -> Result<()> {
    let xml = render_plist_xml(spec);
    write_file_atomic(path, xml.as_bytes(), Some(0o644))
}

pub fn beszel_hub_plist(
    cfg: &AppConfig,
    paths: &DeployPaths,
    beszel_bin: &Path,
) -> LaunchdPlistSpec {
    LaunchdPlistSpec::daemon(
        LABEL_BESZEL_HUB,
        vec![
            beszel_bin.to_string_lossy().into_owned(),
            "serve".to_string(),
            format!("--http={}", cfg.beszel_http),
            format!("--dir={}", cfg.data_dir.join("beszel").display()),
        ],
        log_path_str(paths, "beszel-hub.log"),
    )
}

pub fn victorialogs_plist(
    cfg: &AppConfig,
    paths: &DeployPaths,
    victorialogs_bin: &Path,
) -> LaunchdPlistSpec {
    let mut spec = LaunchdPlistSpec::daemon(
        LABEL_VICTORIALOGS,
        vec![
            victorialogs_bin.to_string_lossy().into_owned(),
            format!("-httpListenAddr={}", cfg.victoria_logs_http),
            format!(
                "-storageDataPath={}",
                cfg.data_dir.join("victorialogs").display()
            ),
            format!("-retentionPeriod={}", cfg.victoria_logs_retention),
            format!(
                "-retention.maxDiskSpaceUsageBytes={}",
                cfg.victoria_logs_max_disk
            ),
        ],
        log_path_str(paths, "victorialogs.log"),
    );
    spec.standard_error_path = log_path_str(paths, "victorialogs.err.log");
    spec
}

pub fn beszel_agent_plist(cfg: &AppConfig, paths: &DeployPaths) -> LaunchdPlistSpec {
    LaunchdPlistSpec::daemon(
        LABEL_BESZEL_AGENT,
        vec![cfg
            .config_dir
            .join("run-beszel-agent.sh")
            .to_string_lossy()
            .into_owned()],
        log_path_str(paths, "beszel-agent.log"),
    )
}

pub fn vector_plist(cfg: &AppConfig, paths: &DeployPaths, vector_bin: &Path) -> LaunchdPlistSpec {
    let mut spec = LaunchdPlistSpec::daemon(
        LABEL_VECTOR,
        vec![
            vector_bin.to_string_lossy().into_owned(),
            "--config-yaml".to_string(),
            cfg.vector_config_file().to_string_lossy().into_owned(),
            "--config-dir".to_string(),
            cfg.vector_d_dir().to_string_lossy().into_owned(),
            "--watch-config".to_string(),
        ],
        log_path_str(paths, "vector.log"),
    );
    spec.standard_error_path = log_path_str(paths, "vector.err.log");
    spec
}

pub fn web_plist(cfg: &AppConfig, paths: &DeployPaths, search_path: &str) -> LaunchdPlistSpec {
    let app_dir = get_runtime_app_dir(&cfg.data_dir);
    let mut env = vec![(
        "WEB_DIR".to_string(),
        app_dir.join("web").to_string_lossy().into_owned(),
    )];
    env.extend(monitor_env_vars(cfg, true));
    env.push((
        "BESZEL_DB_PATH".to_string(),
        cfg.beszel_db_path.to_string_lossy().into_owned(),
    ));
    env.push(("PATH".to_string(), search_path.to_string()));

    let mut spec = LaunchdPlistSpec::daemon(
        LABEL_WEB,
        vec![
            get_runtime_mhm_bin(&cfg.data_dir)
                .to_string_lossy()
                .into_owned(),
            "serve".to_string(),
        ],
        log_path_str(paths, "web.log"),
    );
    spec.working_directory = Some(app_dir.to_string_lossy().into_owned());
    spec.environment_variables = env;
    spec
}

pub fn watchdog_plist(cfg: &AppConfig, paths: &DeployPaths) -> LaunchdPlistSpec {
    let mut spec = LaunchdPlistSpec::daemon(
        LABEL_WATCHDOG,
        vec![cfg
            .config_dir
            .join("watchdog-self.sh")
            .to_string_lossy()
            .into_owned()],
        log_path_str(paths, "watchdog.log"),
    );
    let mut env = monitor_env_vars(cfg, false);
    env.push(("MONITOR_WEB_URL".to_string(), cfg.local_web_base_url()));
    env.push(("LOCAL_HOST_NAME".to_string(), cfg.local_host_name()));
    spec.environment_variables = env;
    spec.start_interval = Some(120);
    spec.keep_alive = None;
    spec.throttle_interval = None;
    spec
}

pub fn cloudflared_plist(cfg: &AppConfig, paths: &DeployPaths) -> LaunchdPlistSpec {
    LaunchdPlistSpec::daemon(
        LABEL_CLOUDFLARED,
        vec![cfg
            .config_dir
            .join("run-cloudflared.sh")
            .to_string_lossy()
            .into_owned()],
        log_path_str(paths, "cloudflared.log"),
    )
}

/// Canonical sub-node LaunchAgent plist (matches the Rust `node_agent` definition).
pub fn node_plist(cfg: &AppConfig, paths: &DeployPaths, mhm_bin: &Path) -> LaunchdPlistSpec {
    let work_dir = mhm_bin
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| cfg.data_dir.clone());
    let mut env = monitor_env_vars(cfg, true);
    env.push(("PATH".to_string(), default_search_path()));

    let mut spec = LaunchdPlistSpec::daemon(
        LABEL_NODE,
        vec![
            mhm_bin.to_string_lossy().into_owned(),
            "node-agent".to_string(),
        ],
        log_path_str(paths, "node-agent.log"),
    );
    spec.working_directory = Some(work_dir.to_string_lossy().into_owned());
    spec.environment_variables = env;
    spec
}

pub fn updater_plist(
    cfg: &AppConfig,
    paths: &DeployPaths,
    exe_path: &Path,
    target_tag: &str,
    job_id: &str,
) -> LaunchdPlistSpec {
    let mut env = monitor_env_vars(cfg, false);
    env.push(("PATH".to_string(), UPDATER_PLIST_PATH.to_string()));

    let mut spec = LaunchdPlistSpec::daemon(
        LABEL_UPDATER,
        vec![
            exe_path.to_string_lossy().into_owned(),
            "update".to_string(),
            "--run-job".to_string(),
            "--version".to_string(),
            target_tag.to_string(),
            "--job-id".to_string(),
            job_id.to_string(),
        ],
        log_path_str(paths, "updater.log"),
    );
    spec.working_directory = Some(cfg.data_dir.to_string_lossy().into_owned());
    spec.environment_variables = env;
    spec.keep_alive = Some(false);
    spec.throttle_interval = None;
    spec
}

/// Writes all Hub LaunchAgent plists into `paths.launch_agents_dir`.
pub fn write_hub_plists(
    cfg: &AppConfig,
    paths: &DeployPaths,
    opts: &HubPlistOptions,
) -> Result<Vec<PathBuf>> {
    std::fs::create_dir_all(&paths.launch_agents_dir)?;
    std::fs::create_dir_all(&paths.log_dir)?;

    let mut specs = Vec::new();
    if let Some(beszel_bin) = &opts.beszel_bin {
        specs.push(beszel_hub_plist(cfg, paths, beszel_bin));
    }
    specs.push(victorialogs_plist(cfg, paths, &opts.victorialogs_bin));
    if opts.beszel_bin.is_some() {
        specs.push(beszel_agent_plist(cfg, paths));
    }
    specs.push(vector_plist(cfg, paths, &opts.vector_bin));
    specs.push(web_plist(cfg, paths, &opts.search_path));
    specs.push(watchdog_plist(cfg, paths));
    specs.push(cloudflared_plist(cfg, paths));

    let mut written = Vec::with_capacity(specs.len());
    for spec in specs {
        let dest = paths.plist_path(&spec.label);
        write_plist(&dest, &spec)?;
        written.push(dest);
    }
    Ok(written)
}

/// Writes the sub-node LaunchAgent plist into `paths.launch_agents_dir`.
pub fn write_node_plist(cfg: &AppConfig, paths: &DeployPaths, mhm_bin: &Path) -> Result<PathBuf> {
    std::fs::create_dir_all(&paths.launch_agents_dir)?;
    std::fs::create_dir_all(&paths.log_dir)?;
    let spec = node_plist(cfg, paths, mhm_bin);
    let dest = paths.plist_path(&spec.label);
    write_plist(&dest, &spec)?;
    Ok(dest)
}

/// Extracts a `<key>NAME</key><string>VALUE</string>` entry from a plist XML file
/// (used to migrate legacy `LOCAL_HOST_NAME` and port keys out of old `local.monitor.web.plist`).
pub fn read_plist_string_key(plist_path: &Path, key: &str) -> Option<String> {
    let raw = std::fs::read_to_string(plist_path).ok()?;
    for caps in KEY_STRING_RE.captures_iter(&raw) {
        if xml_unescape(&caps[1]) == key {
            let val = xml_unescape(&caps[2]);
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

/// Extracts a `<string>PREFIXvalue</string>` argument value from a plist XML file
/// (used to migrate legacy VictoriaLogs/Beszel CLI flags into `monitor.env`).
pub fn read_plist_arg_value(plist_path: &Path, prefix: &str) -> Option<String> {
    let raw = std::fs::read_to_string(plist_path).ok()?;
    for caps in STRING_TAG_RE.captures_iter(&raw) {
        let val = xml_unescape(&caps[1]);
        if let Some(rest) = val.strip_prefix(prefix) {
            let trimmed = rest.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

#[cfg(test)]
pub(crate) fn test_hub_plist_options() -> HubPlistOptions {
    HubPlistOptions {
        beszel_bin: None,
        victorialogs_bin: PathBuf::from("/opt/homebrew/bin/victoria-logs"),
        vector_bin: PathBuf::from("/opt/homebrew/bin/vector"),
        search_path: UPDATER_PLIST_PATH.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn plutil_to_json(plist_path: &Path) -> Value {
        let out = std::process::Command::new("/usr/bin/plutil")
            .args(["-convert", "json", "-o", "-"])
            .arg(plist_path)
            .output()
            .expect("plutil must run on macOS");
        assert!(
            out.status.success(),
            "plutil failed for {}: {}",
            plist_path.display(),
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).expect("valid plutil json")
    }

    #[test]
    fn all_nine_service_plists_match_legacy_reference_snapshots() {
        let dir = tempfile::tempdir().unwrap();
        let cfg_dir = dir.path().join("config");
        let data_dir = dir.path().join("data");
        let log_dir = dir.path().join("logs");
        let la_dir = dir.path().join("LaunchAgents");

        let mut cfg = AppConfig::with_dirs(cfg_dir.clone(), data_dir.clone());
        cfg.victoria_logs_retention = "30d".into();
        cfg.victoria_logs_max_disk = "2GB".into();
        let mut paths = DeployPaths::for_test(dir.path());
        paths.log_dir = log_dir.clone();
        paths.launch_agents_dir = la_dir.clone();

        let opts = HubPlistOptions {
            beszel_bin: Some(PathBuf::from("/opt/homebrew/bin/beszel")),
            ..test_hub_plist_options()
        };
        write_hub_plists(&cfg, &paths, &opts).unwrap();
        write_node_plist(&cfg, &paths, &data_dir.join("app/bin/mhm")).unwrap();
        let updater_path = dir.path().join("local.monitor.updater.plist");
        write_plist(
            &updater_path,
            &updater_plist(
                &cfg,
                &paths,
                &data_dir.join("app/bin/mhm"),
                "v2.1.0",
                "upd-123",
            ),
        )
        .unwrap();

        let c = cfg_dir.to_string_lossy().into_owned();
        let d = data_dir.to_string_lossy().into_owned();
        let l = log_dir.to_string_lossy().into_owned();

        // Reference snapshots captured from pre-refactor scripts/manage.sh (excluding LOCAL_HOST_NAME on web)
        let expected_hub: Vec<(&str, Value)> = vec![
            (
                LABEL_BESZEL_HUB,
                json!({
                    "KeepAlive": true,
                    "Label": "local.monitor.beszel-hub",
                    "ProgramArguments": [
                        "/opt/homebrew/bin/beszel",
                        "serve",
                        "--http=127.0.0.1:8090",
                        format!("--dir={d}/beszel"),
                    ],
                    "RunAtLoad": true,
                    "StandardErrorPath": format!("{l}/beszel-hub.log"),
                    "StandardOutPath": format!("{l}/beszel-hub.log"),
                    "ThrottleInterval": 5,
                }),
            ),
            (
                LABEL_BESZEL_AGENT,
                json!({
                    "KeepAlive": true,
                    "Label": "local.monitor.beszel-agent",
                    "ProgramArguments": [format!("{c}/run-beszel-agent.sh")],
                    "RunAtLoad": true,
                    "StandardErrorPath": format!("{l}/beszel-agent.log"),
                    "StandardOutPath": format!("{l}/beszel-agent.log"),
                    "ThrottleInterval": 5,
                }),
            ),
            (
                LABEL_VICTORIALOGS,
                json!({
                    "KeepAlive": true,
                    "Label": "local.monitor.victorialogs",
                    "ProgramArguments": [
                        "/opt/homebrew/bin/victoria-logs",
                        "-httpListenAddr=127.0.0.1:9428",
                        format!("-storageDataPath={d}/victorialogs"),
                        "-retentionPeriod=30d",
                        "-retention.maxDiskSpaceUsageBytes=2GB",
                    ],
                    "RunAtLoad": true,
                    "StandardErrorPath": format!("{l}/victorialogs.err.log"),
                    "StandardOutPath": format!("{l}/victorialogs.log"),
                    "ThrottleInterval": 5,
                }),
            ),
            (
                LABEL_VECTOR,
                json!({
                    "KeepAlive": true,
                    "Label": "local.monitor.vector",
                    "ProgramArguments": [
                        "/opt/homebrew/bin/vector",
                        "--config-yaml",
                        format!("{c}/vector.yaml"),
                        "--config-dir",
                        format!("{c}/vector.d"),
                        "--watch-config",
                    ],
                    "RunAtLoad": true,
                    "StandardErrorPath": format!("{l}/vector.err.log"),
                    "StandardOutPath": format!("{l}/vector.log"),
                    "ThrottleInterval": 5,
                }),
            ),
            (
                LABEL_WEB,
                json!({
                    "EnvironmentVariables": {
                        "BESZEL_DB_PATH": format!("{d}/beszel/data.db"),
                        "MONITOR_CONFIG_DIR": c,
                        "MONITOR_DATA_DIR": d,
                        "PATH": UPDATER_PLIST_PATH,
                        "SERVICES_CONFIG": format!("{c}/services.yaml"),
                        "WEB_DIR": format!("{d}/app/web"),
                    },
                    "KeepAlive": true,
                    "Label": "local.monitor.web",
                    "ProgramArguments": [format!("{d}/app/bin/mhm"), "serve"],
                    "RunAtLoad": true,
                    "StandardErrorPath": format!("{l}/web.log"),
                    "StandardOutPath": format!("{l}/web.log"),
                    "ThrottleInterval": 5,
                    "WorkingDirectory": format!("{d}/app"),
                }),
            ),
            (
                LABEL_WATCHDOG,
                json!({
                    "EnvironmentVariables": {
                        "LOCAL_HOST_NAME": cfg.local_host_name(),
                        "MONITOR_CONFIG_DIR": c,
                        "MONITOR_DATA_DIR": d,
                        "MONITOR_WEB_URL": "http://127.0.0.1:8095",
                    },
                    "Label": "local.monitor.watchdog",
                    "ProgramArguments": [format!("{c}/watchdog-self.sh")],
                    "RunAtLoad": true,
                    "StandardErrorPath": format!("{l}/watchdog.log"),
                    "StandardOutPath": format!("{l}/watchdog.log"),
                    "StartInterval": 120,
                }),
            ),
            (
                LABEL_CLOUDFLARED,
                json!({
                    "KeepAlive": true,
                    "Label": "local.monitor.cloudflared",
                    "ProgramArguments": [format!("{c}/run-cloudflared.sh")],
                    "RunAtLoad": true,
                    "StandardErrorPath": format!("{l}/cloudflared.log"),
                    "StandardOutPath": format!("{l}/cloudflared.log"),
                    "ThrottleInterval": 5,
                }),
            ),
        ];

        for (label, expected) in expected_hub {
            let actual = plutil_to_json(&paths.plist_path(label));
            assert_eq!(actual, expected, "mismatch for {label}");
        }

        // Web plist must never carry LOCAL_HOST_NAME or port/host env vars (monitor.env is single source of truth)
        let web_json = plutil_to_json(&paths.plist_path(LABEL_WEB));
        for forbidden in [
            "LOCAL_HOST_NAME",
            "HOST",
            "PORT",
            "NODE_GATEWAY_HOST",
            "NODE_GATEWAY_PORT",
            "NODE_GATEWAY_ENABLED",
        ] {
            assert!(
                web_json["EnvironmentVariables"].get(forbidden).is_none(),
                "web plist must not contain {forbidden}"
            );
        }

        // Node plist matches canonical Rust node_agent definition
        let node_actual = plutil_to_json(&paths.plist_path(LABEL_NODE));
        assert_eq!(
            node_actual,
            json!({
                "EnvironmentVariables": {
                    "MONITOR_CONFIG_DIR": c,
                    "MONITOR_DATA_DIR": d,
                    "PATH": default_search_path(),
                    "SERVICES_CONFIG": format!("{c}/services.yaml"),
                },
                "KeepAlive": true,
                "Label": "local.monitor.node",
                "ProgramArguments": [format!("{d}/app/bin/mhm"), "node-agent"],
                "RunAtLoad": true,
                "StandardErrorPath": format!("{l}/node-agent.log"),
                "StandardOutPath": format!("{l}/node-agent.log"),
                "ThrottleInterval": 5,
                "WorkingDirectory": format!("{d}/app/bin"),
            })
        );

        // Updater plist matches canonical Rust updater definition (no hardcoded PORT)
        let updater_actual = plutil_to_json(&updater_path);
        assert_eq!(
            updater_actual,
            json!({
                "EnvironmentVariables": {
                    "MONITOR_CONFIG_DIR": c,
                    "MONITOR_DATA_DIR": d,
                    "PATH": UPDATER_PLIST_PATH,
                },
                "KeepAlive": false,
                "Label": "local.monitor.updater",
                "ProgramArguments": [
                    format!("{d}/app/bin/mhm"),
                    "update",
                    "--run-job",
                    "--version",
                    "v2.1.0",
                    "--job-id",
                    "upd-123",
                ],
                "RunAtLoad": true,
                "StandardErrorPath": format!("{l}/updater.log"),
                "StandardOutPath": format!("{l}/updater.log"),
                "WorkingDirectory": d,
            })
        );
    }

    #[test]
    fn plist_escapes_special_xml_characters_and_spaces_validly() {
        let dir = tempfile::tempdir().unwrap();
        let weird_root = dir.path().join("R&D <Lab> 'One'");
        let cfg = AppConfig::with_dirs(weird_root.join("cfg dir"), weird_root.join("data & dir"));
        let mut paths = DeployPaths::for_test(&weird_root);
        paths.log_dir = weird_root.join("logs <1&2>");

        let spec = web_plist(&cfg, &paths, UPDATER_PLIST_PATH);
        let out_path = dir.path().join("weird.plist");
        write_plist(&out_path, &spec).unwrap();

        let lint = std::process::Command::new("/usr/bin/plutil")
            .args(["-lint"])
            .arg(&out_path)
            .output()
            .unwrap();
        assert!(
            lint.status.success(),
            "plutil -lint failed: {}",
            String::from_utf8_lossy(&lint.stderr)
        );

        let parsed = plutil_to_json(&out_path);
        assert_eq!(
            parsed["EnvironmentVariables"]["MONITOR_CONFIG_DIR"],
            cfg.config_dir.to_string_lossy().as_ref()
        );
        assert_eq!(
            parsed["EnvironmentVariables"]["MONITOR_DATA_DIR"],
            cfg.data_dir.to_string_lossy().as_ref()
        );
        assert_eq!(
            parsed["StandardOutPath"],
            paths.log_dir.join("web.log").to_string_lossy().as_ref()
        );
    }
}
