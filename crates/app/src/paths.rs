//! Where the app's files are on this machine.
//!
//! ```text
//! %APPDATA%\burndeck\config.toml          the file the user edits
//! %LOCALAPPDATA%\burndeck\
//!     states\<id>.json                    last result per account
//!     history.jsonl                       usage samples (8 days)
//!     claude\<id>.json                    statusline snapshots (burndeck-collect)
//!     ui.json                             window position, pin, ghost
//!     burndeck.log, burndeck.log.1        what the worker did
//! ```
//!
//! `BURNDECK_HOME` replaces both folders with one (tests, trying things out
//! without touching the real files).

use std::path::PathBuf;

use burndeck_core::store;

/// Environment variable that moves the config and the data into one folder.
pub const HOME_VAR: &str = "BURNDECK_HOME";

const APP_DIR: &str = "burndeck";
const CONFIG_FILE: &str = "config.toml";
const HISTORY_FILE: &str = "history.jsonl";
const STATES_DIR: &str = "states";
const LOG_FILE: &str = "burndeck.log";
const UI_FILE: &str = "ui.json";
const UI_DEMO_FILE: &str = "ui-demo.json";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    /// `%APPDATA%\burndeck\config.toml`: the file the user edits.
    pub config: PathBuf,
    /// `%LOCALAPPDATA%\burndeck`: snapshots, history, window state, log.
    pub data_dir: PathBuf,
}

impl Paths {
    /// From the environment; `None` when it names no folder at all.
    pub fn from_env() -> Option<Paths> {
        Paths::from_lookup(&|name| std::env::var_os(name).map(PathBuf::from))
    }

    pub fn from_lookup(env: &dyn Fn(&str) -> Option<PathBuf>) -> Option<Paths> {
        let folder = |name: &str| env(name).filter(|path| !path.as_os_str().is_empty());
        if let Some(home) = folder(HOME_VAR) {
            return Some(Paths::in_folder(home));
        }
        let roaming = folder("APPDATA")?;
        let local = folder("LOCALAPPDATA").unwrap_or_else(|| roaming.clone());
        Some(Paths {
            config: roaming.join(APP_DIR).join(CONFIG_FILE),
            data_dir: local.join(APP_DIR),
        })
    }

    /// Config and data together in one folder (what `BURNDECK_HOME` does).
    pub fn in_folder(home: impl Into<PathBuf>) -> Paths {
        let home = home.into();
        Paths {
            config: home.join(CONFIG_FILE),
            data_dir: home,
        }
    }

    /// The window-state file; demo runs keep their own.
    pub fn state_file(&self, demo: bool) -> PathBuf {
        self.data_dir
            .join(if demo { UI_DEMO_FILE } else { UI_FILE })
    }

    pub fn history_file(&self) -> PathBuf {
        self.data_dir.join(HISTORY_FILE)
    }

    pub fn states_dir(&self) -> PathBuf {
        self.data_dir.join(STATES_DIR)
    }

    /// `states\<id>.json`: the last result of account `id`.
    pub fn account_state_file(&self, id: &str) -> PathBuf {
        self.states_dir().join(store::state_file_name(id))
    }

    pub fn log_file(&self) -> PathBuf {
        self.data_dir.join(LOG_FILE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn paths_come_from_the_environment() {
        let env = |name: &str| match name {
            "APPDATA" => Some(PathBuf::from(r"X:\Roaming")),
            "LOCALAPPDATA" => Some(PathBuf::from(r"X:\Local")),
            _ => None,
        };
        let paths = Paths::from_lookup(&env).expect("paths");
        assert_eq!(paths.config, Path::new(r"X:\Roaming\burndeck\config.toml"));
        assert_eq!(paths.data_dir, Path::new(r"X:\Local\burndeck"));
        assert_eq!(
            paths.state_file(false),
            Path::new(r"X:\Local\burndeck\ui.json")
        );
        assert_eq!(
            paths.state_file(true),
            Path::new(r"X:\Local\burndeck\ui-demo.json")
        );
        assert_eq!(
            paths.history_file(),
            Path::new(r"X:\Local\burndeck\history.jsonl")
        );
        assert_eq!(
            paths.account_state_file("claude-b"),
            Path::new(r"X:\Local\burndeck\states\claude-b.json")
        );
        assert_eq!(
            paths.log_file(),
            Path::new(r"X:\Local\burndeck\burndeck.log")
        );
        assert_eq!(Paths::from_lookup(&|_| None), None);
        assert_eq!(Paths::from_lookup(&|_| Some(PathBuf::new())), None);
    }

    #[test]
    fn burndeck_home_replaces_both_folders() {
        let env = |name: &str| match name {
            "BURNDECK_HOME" => Some(PathBuf::from(r"X:\try")),
            "APPDATA" => Some(PathBuf::from(r"X:\Roaming")),
            "LOCALAPPDATA" => Some(PathBuf::from(r"X:\Local")),
            _ => None,
        };
        let paths = Paths::from_lookup(&env).expect("paths");
        assert_eq!(paths.config, Path::new(r"X:\try\config.toml"));
        assert_eq!(paths.data_dir, Path::new(r"X:\try"));
        assert_eq!(
            paths.account_state_file("codex"),
            Path::new(r"X:\try\states\codex.json")
        );
        // Alone it is enough.
        let only = |name: &str| (name == "BURNDECK_HOME").then(|| PathBuf::from(r"X:\try"));
        assert_eq!(Paths::from_lookup(&only), Some(paths));
        // An account id cannot leave the folder.
        let paths = Paths::in_folder(r"X:\try");
        assert!(paths
            .account_state_file("..\\..\\evil")
            .starts_with(r"X:\try\states"));
    }
}
