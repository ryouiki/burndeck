//! Apply a change in the config once. A subsequent menu toggle takes
//! precedence until the next config change, including across restarts.
use crate::{paths::Paths, ui::AUTOSTART_NAME, win};
use burndeck_core::store;

fn reconcile(paths: &Paths, requested: bool, change: impl FnOnce(bool) -> bool) {
    let marker = paths.data_dir.join("autostart.json");
    let previous = store::read_json::<bool>(&marker).ok().flatten();
    if previous == Some(requested) {
        return;
    }
    // On migration the default false must not remove an existing menu choice.
    if (requested || previous.is_some()) && !change(requested) {
        paths.log("autostart change failed");
        return;
    }
    if store::write_json_atomic(&marker, &requested).is_err() {
        paths.log("autostart marker failed");
    }
}

pub(super) fn apply(paths: &Paths, requested: bool) {
    reconcile(paths, requested, |enabled| {
        let Ok(exe) = std::env::current_exe() else {
            return false;
        };
        let command = format!("\"{}\"", exe.display());
        if win::autostart_enabled(AUTOSTART_NAME) {
            // Only this installation may remove its registration.
            if !registered_here(&command) {
                return false;
            }
            enabled || win::set_autostart(AUTOSTART_NAME, None)
        } else {
            !enabled || win::set_autostart(AUTOSTART_NAME, Some(&command))
        }
    });
}

fn registered_here(command: &str) -> bool {
    use windows::{
        core::HSTRING,
        Win32::{
            Foundation::ERROR_SUCCESS,
            System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ},
        },
    };
    let mut expected = command.encode_utf16().collect::<Vec<_>>();
    expected.push(0);
    let mut actual = vec![0u16; expected.len()];
    let mut size = (actual.len() * 2) as u32;
    // SAFETY: the writable buffer is exactly size bytes and lives through the call.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(r"Software\Microsoft\Windows\CurrentVersion\Run"),
            &HSTRING::from(AUTOSTART_NAME),
            RRF_RT_REG_SZ,
            None,
            Some(actual.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    status == ERROR_SUCCESS && actual == expected
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn config_changes_apply_once_and_preserve_intervening_menu_choices() {
        let dir = crate::test_dir("autostart");
        let paths = Paths::in_folder(&dir);
        let mut writes = vec![];
        for setting in [false, true, true, false, false] {
            reconcile(&paths, setting, |v| {
                writes.push(v);
                true
            });
        }
        assert_eq!(writes, [true, false]);
        reconcile(&paths, true, |_| false);
        reconcile(&paths, true, |v| {
            writes.push(v);
            true
        });
        assert_eq!(writes, [true, false, true]);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
