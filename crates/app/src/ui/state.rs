//! What the app remembers between runs that is not user configuration:
//! placement, density and the pin and ghost toggles.
//!
//! It lives in a small JSON file next to the snapshots
//! (`%LOCALAPPDATA%\burndeck\ui.json`). Menu actions leave user edits
//! intact. The file is a superset of the
//! core's [`UiState`], so `UiState::load` reads it as well.

use std::path::Path;

use burndeck_core::store::{self, StoreError};
use burndeck_core::UiState;
use serde::{Deserialize, Deserializer, Serialize};

/// File name of the state file inside the data folder.
pub const FILE_NAME: &str = "ui.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AppState {
    /// Dock, position (the collapsed rail body's top-left corner in
    /// virtual-screen pixels), density, ghost mode, autostart.
    #[serde(flatten)]
    pub ui: UiState,
    /// The panel stays expanded when the user clicks elsewhere.
    #[serde(
        default,
        deserialize_with = "lenient_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub pinned: Option<bool>,
}

/// A value of the wrong type reads as "not set" instead of failing the file.
fn lenient_bool<'de, D: Deserializer<'de>>(d: D) -> Result<Option<bool>, D::Error> {
    Ok(serde_json::Value::deserialize(d)?.as_bool())
}

impl AppState {
    /// A config edit supersedes the corresponding override. Changing a
    /// different key (e.g. autostart) leaves the user's placement alone.
    pub fn reconcile(&mut self, old: &burndeck_core::Rail, new: &burndeck_core::Rail) {
        if old.density != new.density {
            self.ui.density = None;
        }
        if old.ghost != new.ghost {
            self.ui.ghost = None;
        }
        if old.position != new.position || old.dock != new.dock {
            self.ui.dock = None;
            self.ui.position = None;
        }
        self.ui.autostart = None;
    }

    /// Remember the configuration separately from the sparse overrides.
    /// This catches edits made while the app was closed, without storing
    /// account information or copying config defaults into ui.json.
    pub fn restore(path: &Path, config: &burndeck_core::Rail) -> Self {
        let mut state = Self::load(path);
        if let Ok(Some(previous)) = store::read_json(&path.with_extension("base.json")) {
            state.reconcile(&previous, config);
        }
        state.ui.autostart = None;
        state
    }

    pub fn persist(&self, path: &Path, config: &burndeck_core::Rail) -> Result<(), StoreError> {
        self.save(path)?;
        store::write_json_atomic(&path.with_extension("base.json"), config)
    }

    /// Read the file. Never fails: a missing or damaged file is the empty
    /// state.
    pub fn load(path: &Path) -> AppState {
        store::read_json(path).ok().flatten().unwrap_or_default()
    }

    /// Write the file atomically.
    pub fn save(&self, path: &Path) -> Result<(), StoreError> {
        store::write_json_atomic(path, self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use burndeck_core::{Dock, Position};

    fn temp_file(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("burndeck-ui-state-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir.join(name)
    }

    #[test]
    fn round_trip_and_core_compatibility() {
        let path = temp_file("round-trip.json");
        let state = AppState {
            ui: UiState {
                density: Some(burndeck_core::RailDensity::Slim),
                dock: Some(Dock::Bottom),
                position: Some(Position { x: -1272, y: 920 }),
                ghost: Some(true),
                autostart: None,
            },
            pinned: Some(true),
        };
        state.save(&path).expect("save");
        assert_eq!(AppState::load(&path), state);
        // The core reads the same file and ignores what it does not know.
        assert_eq!(UiState::load(&path), state.ui);
        let text = std::fs::read_to_string(&path).expect("read");
        assert!(text.contains("\"pinned\": true") && text.contains("\"dock\": \"bottom\""));
        assert!(!text.contains("autostart"), "unset values are left out");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn moving_without_toggling_does_not_override_config() {
        let path = temp_file("moving.json");
        let mut config = burndeck_core::Rail::default();
        let mut state = AppState::default();
        state.ui.position = Some(Position { x: 12, y: 110 });
        state.ui.dock = Some(Dock::Free);
        state.persist(&path, &config).unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&std::fs::read(&path).unwrap()).unwrap(),
            serde_json::json!({"position":{"x":12,"y":110},"dock":"free"})
        );
        state.ui.ghost = Some(false);
        state.pinned = Some(true);
        state.persist(&path, &config).unwrap();
        config.ghost = true;
        let restored = AppState::restore(&path, &config);
        assert!(config.overlaid(&restored.ui).ghost);
        assert_eq!(restored.ui.position, state.ui.position);
        assert_eq!(restored.pinned, Some(true));
        config.dock = Dock::Bottom;
        assert_eq!(AppState::restore(&path, &config).ui, UiState::default());
        std::fs::remove_file(path.with_extension("base.json")).unwrap();
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn missing_or_damaged_files_are_the_empty_state() {
        assert_eq!(
            AppState::load(Path::new("no-such-dir/ui.json")),
            AppState::default()
        );
        let path = temp_file("damaged.json");
        std::fs::write(&path, "{ not json").expect("write");
        assert_eq!(AppState::load(&path), AppState::default());
        // One bad field does not cost the others.
        std::fs::write(
            &path,
            r#"{ "pinned": "yes", "ghost": true, "position": "left", "dock": "top", "later": 1 }"#,
        )
        .expect("write");
        let state = AppState::load(&path);
        assert_eq!(state.pinned, None);
        assert_eq!(state.ui.ghost, Some(true));
        assert_eq!(state.ui.position, None);
        assert_eq!(state.ui.dock, Some(Dock::Top));
        let _ = std::fs::remove_file(&path);
    }
}
