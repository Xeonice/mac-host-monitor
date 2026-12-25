#[cfg(test)]
use std::path::Path;
use std::path::PathBuf;

/// Filesystem locations outside `config_dir` / `data_dir` that deployment
/// operations read or write (LaunchAgents, log directory, CLI wrapper paths,
/// and installed skill directories).
///
/// Production code constructs this via `DeployPaths::from_home()`; tests pass
/// `DeployPaths::for_test(temp_dir)` so nothing ever touches real user paths.
#[derive(Debug, Clone)]
pub struct DeployPaths {
    pub home_dir: PathBuf,
    pub launch_agents_dir: PathBuf,
    pub log_dir: PathBuf,
    pub wrapper_candidates: Vec<PathBuf>,
    pub preferred_bin_dir: Option<PathBuf>,
    pub fallback_bin_dir: PathBuf,
    pub skill_target_dirs: Vec<PathBuf>,
}

impl DeployPaths {
    pub fn from_home() -> Self {
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
        Self::from_home_dir(home)
    }

    fn from_home_dir(home: PathBuf) -> Self {
        let launch_agents_dir = home.join("Library/LaunchAgents");
        let log_dir = home.join("Library/Logs/macmini-monitor");
        let fallback_bin_dir = home.join(".local/bin");
        let wrapper_candidates = vec![
            PathBuf::from("/opt/homebrew/bin/mhm"),
            PathBuf::from("/usr/local/bin/mhm"),
            fallback_bin_dir.join("mhm"),
        ];
        let skill_target_dirs = vec![
            home.join(".hermes/skills/devops/mac-host-monitor"),
            home.join(".agents/skills/mac-host-monitor"),
            home.join(".claude/skills/mac-host-monitor"),
        ];
        Self {
            home_dir: home,
            launch_agents_dir,
            log_dir,
            wrapper_candidates,
            preferred_bin_dir: Some(PathBuf::from("/opt/homebrew/bin")),
            fallback_bin_dir,
            skill_target_dirs,
        }
    }

    pub fn with_preferred_bin_dir(mut self, bin_dir: Option<PathBuf>) -> Self {
        if let Some(dir) = bin_dir.filter(|p| !p.as_os_str().is_empty()) {
            let candidate = dir.join("mhm");
            if !self.wrapper_candidates.contains(&candidate) {
                self.wrapper_candidates.insert(0, candidate);
            }
            self.preferred_bin_dir = Some(dir);
        }
        self
    }

    pub fn plist_path(&self, label: &str) -> PathBuf {
        self.launch_agents_dir.join(format!("{label}.plist"))
    }

    #[cfg(test)]
    pub fn for_test(root: &Path) -> Self {
        let mut paths = Self::from_home_dir(root.join("home"));
        let preferred_bin = root.join("bin");
        paths.launch_agents_dir = root.join("LaunchAgents");
        paths.log_dir = root.join("logs");
        paths.wrapper_candidates = vec![
            preferred_bin.join("mhm"),
            paths.fallback_bin_dir.join("mhm"),
        ];
        paths.preferred_bin_dir = Some(preferred_bin);
        paths
    }
}
