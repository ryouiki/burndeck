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
//! `BURNDECK_HOME` moves both roots under a single directory.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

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
const LOG_LIMIT: u64 = 256 * 1024;

/// Both threads log fixed events only. Never accept a formatted diagnostic,
/// path, account name or provider payload, even on the error path.
pub(crate) fn log(path: &Path, event: &'static str) {
    static WRITER: Mutex<()> = Mutex::new(());
    let _guard = WRITER.lock().unwrap_or_else(|p| p.into_inner());
    let line = format!(
        "{} {event}\n",
        burndeck_core::to_iso8601(burndeck_collect::util::now_epoch())
    );
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    if fs::metadata(path).is_ok_and(|m| m.len() + line.len() as u64 > LOG_LIMIT)
        && fs::rename(path, path.with_extension("log.1")).is_err()
    {
        return;
    }
    if let Ok(mut file) = OpenOptions::new().append(true).create(true).open(path) {
        let _ = file.write_all(line.as_bytes());
    }
}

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

    /// Preserve the split between editable config and generated data.
    pub fn in_folder(home: impl Into<PathBuf>) -> Paths {
        let home = home.into();
        Paths {
            config: home.join("config").join(CONFIG_FILE),
            data_dir: home.join("data"),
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

    /// Delete only burndeck-owned usage files. Leave CLI credentials,
    /// authentication backoff and the attempts directory untouched.
    pub fn remove_account_state(
        &self,
        id: &str,
        provider: burndeck_core::Provider,
    ) -> std::io::Result<()> {
        if burndeck_core::config::id_problem(id).is_some() {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        let mut files = vec![self.account_state_file(id)];
        if provider == burndeck_core::Provider::Claude {
            let snapshot = burndeck_collect::claude::snapshot_path(&self.data_dir, id);
            files.push(snapshot.with_extension("capture.json"));
            files.push(snapshot);
        }
        let mut result = Ok(());
        for path in files {
            if let Err(e) = fs::remove_file(path) {
                if e.kind() != std::io::ErrorKind::NotFound {
                    result = Err(e);
                }
            }
        }
        result
    }

    pub fn log_file(&self) -> PathBuf {
        self.data_dir.join(LOG_FILE)
    }

    pub(crate) fn log(&self, event: &'static str) {
        log(&self.log_file(), event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn cleanup_only_removes_the_named_snapshot() {
        let home = crate::test_dir("cleanup");
        let paths = Paths::in_folder(&home);
        fs::create_dir_all(paths.states_dir()).unwrap();
        fs::write(paths.account_state_file("one"), "").unwrap();
        fs::write(paths.state_file(false), "").unwrap();
        assert!(paths
            .remove_account_state("../ui", burndeck_core::Provider::Claude)
            .is_err());
        paths
            .remove_account_state("one", burndeck_core::Provider::Claude)
            .unwrap();
        paths
            .remove_account_state("one", burndeck_core::Provider::Claude)
            .unwrap();
        assert!(paths.state_file(false).exists());
        assert!(!paths.account_state_file("one").exists());
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn rotation_keeps_one_bounded_previous_log() {
        let home = crate::test_dir("rotation");
        let paths = Paths::in_folder(&home);
        fs::create_dir(&paths.data_dir).unwrap();
        let log = paths.log_file();
        for byte in *b"ab" {
            fs::write(&log, vec![byte; LOG_LIMIT as usize]).unwrap();
            paths.log("worker started");
            assert_eq!(
                fs::read(log.with_extension("log.1")).unwrap(),
                vec![byte; LOG_LIMIT as usize]
            );
            assert!(fs::read_to_string(&log)
                .unwrap()
                .ends_with(" worker started\n"));
        }
        fs::remove_dir_all(home).unwrap();
    }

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
        assert_eq!(paths.config, Path::new(r"X:\try\config\config.toml"));
        assert_eq!(paths.data_dir, Path::new(r"X:\try\data"));
        assert_eq!(
            paths.account_state_file("codex"),
            Path::new(r"X:\try\data\states\codex.json")
        );
        // Alone it is enough.
        let only = |name: &str| (name == "BURNDECK_HOME").then(|| PathBuf::from(r"X:\try"));
        assert_eq!(Paths::from_lookup(&only), Some(paths));
        // An account id cannot leave the folder.
        let paths = Paths::in_folder(r"X:\try");
        assert!(paths
            .account_state_file("..\\..\\evil")
            .starts_with(r"X:\try\data\states"));
    }
}
