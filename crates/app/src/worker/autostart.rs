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
        change(enabled, || Ok(())).is_ok()
    });
}

type Outcome = Result<(), &'static str>;

pub(crate) fn change(enabled: bool, save: impl FnOnce() -> Outcome) -> Outcome {
    let exe = std::env::current_exe().map_err(|_| "실행 파일 경로를 확인할 수 없습니다")?;
    let command = format!("\"{}\"", exe.display());
    transaction(
        &command,
        enabled,
        || win::autostart_command(AUTOSTART_NAME),
        |value| win::set_autostart(AUTOSTART_NAME, value),
        save,
    )
}

fn transaction(
    command: &str,
    enabled: bool,
    read: impl Fn() -> Result<Option<String>, &'static str>,
    write: impl Fn(Option<&str>) -> bool,
    save: impl FnOnce() -> Outcome,
) -> Outcome {
    let previous = read()?;
    if previous.as_deref().is_some_and(|value| value != command) {
        return Err("다른 설치의 Windows 시작 설정은 변경할 수 없습니다");
    }
    let desired = enabled.then_some(command);
    if previous.as_deref() == desired {
        return save();
    }
    if !write(desired) {
        return Err("Windows 시작 설정을 변경할 수 없습니다");
    }
    if let Err(error) = save() {
        // A concurrent installer may have replaced our value since the write.
        if read()?.as_deref() != desired || !write(previous.as_deref()) {
            return Err("설정 저장 및 Windows 시작 설정 복원에 실패했습니다");
        }
        return Err(error);
    }
    Ok(())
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

#[cfg(test)]
#[test]
fn registry_changes_reject_foreign_values_and_rollback_exactly() {
    use std::cell::RefCell;
    let ours = r#""C:\프로그램 파일\burndeck.exe""#;
    for original in [Some(ours), None, Some(r#""D:\other\burndeck.exe" --flag"#)] {
        let registry = RefCell::new(original.map(str::to_owned));
        let writes = RefCell::new(Vec::new());
        let result = transaction(
            ours,
            original.is_none(),
            || Ok(registry.borrow().clone()),
            |value| {
                writes.borrow_mut().push(value.map(str::to_owned));
                *registry.borrow_mut() = value.map(str::to_owned);
                true
            },
            || Err("conflict"),
        );
        assert!(result.is_err());
        assert_eq!(registry.borrow().as_deref(), original);
        if original.is_some_and(|v| v != ours) {
            assert!(writes.borrow().is_empty());
        } else {
            assert_eq!(result, Err("conflict"));
            assert_eq!(writes.borrow().len(), 2);
        }
    }
}
