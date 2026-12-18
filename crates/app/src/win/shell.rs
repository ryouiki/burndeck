//! The shell: notification-area icon, appbar notifications, opening a file
//! with its default program, and the "start with Windows" registry value.

use std::path::Path;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, HWND};
use windows::Win32::System::Registry::{
    RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ,
};
use windows::Win32::UI::Shell::{
    SHAppBarMessage, ShellExecuteW, Shell_NotifyIconW, ABM_NEW, ABM_REMOVE, APPBARDATA, NIF_ICON,
    NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use super::window::wide;
use crate::gfx::Icon;

/// `wParam` of the appbar callback message when a full-screen application
/// opens (`lParam` non-zero) or closes (`lParam` zero).
pub const ABN_FULLSCREENAPP: usize = 2;

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

/// The app's icon in the notification area. Removed on drop.
pub struct Tray {
    hwnd: HWND,
    callback: u32,
    added: bool,
    /// The icon currently shown; the shell keeps using the handle.
    icon: Option<Icon>,
    tip: String,
}

impl Tray {
    /// Nothing is shown until [`Tray::set`]. Mouse events on the icon arrive
    /// at `hwnd` as message `callback` with the mouse message in `lParam`.
    pub fn new(hwnd: HWND, callback: u32) -> Tray {
        Tray {
            hwnd,
            callback,
            added: false,
            icon: None,
            tip: String::new(),
        }
    }

    fn data(&self) -> NOTIFYICONDATAW {
        let mut data = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP,
            uCallbackMessage: self.callback,
            ..Default::default()
        };
        if let Some(icon) = &self.icon {
            data.uFlags |= NIF_ICON;
            data.hIcon = icon.handle();
        }
        // The tip holds 127 UTF-16 units and a terminating zero.
        for (slot, unit) in data.szTip.iter_mut().zip(self.tip.encode_utf16().take(127)) {
            *slot = unit;
        }
        data
    }

    /// Show `icon` with the tooltip `tip`, adding the icon if it is not in
    /// the notification area yet. Returns false when the shell refused
    /// (no taskbar yet: [`Tray::restore`] is called when it appears).
    pub fn set(&mut self, icon: Icon, tip: &str) -> bool {
        self.icon = Some(icon);
        self.tip = tip.to_string();
        self.push()
    }

    /// Add the icon again after the taskbar was re-created.
    pub fn restore(&mut self) -> bool {
        self.added = false;
        self.push()
    }

    fn push(&mut self) -> bool {
        if self.icon.is_none() {
            return false;
        }
        let data = self.data();
        // SAFETY: the structure is a local; the icon handle it carries lives
        // in `self.icon` until it is replaced or the tray icon is removed.
        unsafe {
            if self.added && Shell_NotifyIconW(NIM_MODIFY, &data).as_bool() {
                return true;
            }
            self.added = Shell_NotifyIconW(NIM_ADD, &data).as_bool();
        }
        self.added
    }

    pub fn remove(&mut self) {
        if self.added {
            let data = self.data();
            // SAFETY: as in `push`.
            unsafe {
                let _ = Shell_NotifyIconW(NIM_DELETE, &data);
            }
            self.added = false;
        }
        self.icon = None;
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        self.remove();
    }
}

fn appbar_data(hwnd: HWND, callback: u32) -> APPBARDATA {
    APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        hWnd: hwnd,
        uCallbackMessage: callback,
        ..Default::default()
    }
}

/// Register `hwnd` as an appbar without reserving any screen space, only to
/// be told when a full-screen application opens or closes: the shell then
/// sends `callback` with [`ABN_FULLSCREENAPP`] in `wParam`.
pub fn appbar_register(hwnd: HWND, callback: u32) -> bool {
    let mut data = appbar_data(hwnd, callback);
    // SAFETY: the structure is a local.
    unsafe { SHAppBarMessage(ABM_NEW, &mut data) != 0 }
}

pub fn appbar_unregister(hwnd: HWND) {
    let mut data = appbar_data(hwnd, 0);
    // SAFETY: the structure is a local.
    unsafe {
        SHAppBarMessage(ABM_REMOVE, &mut data);
    }
}

pub fn open_folder(path: &Path) -> bool {
    if !path.is_dir() {
        return false;
    }
    let folder = wide(&path.to_string_lossy());
    // SAFETY: ShellExecute copies the NUL-terminated path during this call.
    unsafe {
        ShellExecuteW(
            None,
            windows::core::w!("open"),
            PCWSTR(folder.as_ptr()),
            None,
            None,
            SW_SHOWNORMAL,
        )
        .0 as usize
            > 32
    }
}

/// Open `path` with its default program; a file type nobody is registered
/// for opens in Notepad. Returns false when neither worked.
pub fn open_file(path: &Path) -> bool {
    let file = wide(&path.to_string_lossy());
    let open = wide("open");
    // SAFETY: the strings outlive the calls. ShellExecute returns a value
    // above 32 on success.
    unsafe {
        let result = ShellExecuteW(
            None,
            PCWSTR(open.as_ptr()),
            PCWSTR(file.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
        if result.0 as usize > 32 {
            return true;
        }
        let notepad = wide("notepad.exe");
        let quoted = wide(&format!("\"{}\"", path.to_string_lossy()));
        let result = ShellExecuteW(
            None,
            PCWSTR(open.as_ptr()),
            PCWSTR(notepad.as_ptr()),
            PCWSTR(quoted.as_ptr()),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
        result.0 as usize > 32
    }
}

/// Distinguish absence from access errors and unsupported value types.
/// Never replace a registration we could not read in full.
pub fn autostart_command(name: &str) -> Result<Option<String>, &'static str> {
    const ERROR: &str = "Windows 시작 설정을 읽을 수 없습니다";
    let key = wide(RUN_KEY);
    let value = wide(name);
    let mut size = 0;
    // SAFETY: the buffers outlive both calls. The second call receives the
    // byte size reported by the first and fails if the value grew.
    unsafe {
        let read = |data, size: &mut u32| {
            RegGetValueW(
                HKEY_CURRENT_USER,
                PCWSTR(key.as_ptr()),
                PCWSTR(value.as_ptr()),
                RRF_RT_REG_SZ,
                None,
                data,
                Some(size),
            )
        };
        let status = read(None, &mut size);
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if status != ERROR_SUCCESS || size == 0 || size > 65536 || size % 2 != 0 {
            return Err(ERROR);
        }
        let mut actual = vec![0u16; size as usize / 2];
        if read(Some(actual.as_mut_ptr().cast()), &mut size) != ERROR_SUCCESS || size % 2 != 0 {
            return Err(ERROR);
        }
        actual.truncate(size as usize / 2);
        if actual.pop() != Some(0) || actual.contains(&0) {
            return Err(ERROR);
        }
        String::from_utf16(&actual).map(Some).map_err(|_| ERROR)
    }
}

pub fn autostart_enabled(name: &str) -> bool {
    matches!(autostart_command(name), Ok(Some(_)))
}

/// Write (`Some(command line)`) or remove (`None`) the per-user "run at
/// sign-in" value `name`.
pub fn set_autostart(name: &str, command: Option<&str>) -> bool {
    let key = wide(RUN_KEY);
    let value = wide(name);
    // SAFETY: the strings and the data buffer outlive the calls; the size
    // is the buffer's byte length including the terminating zero.
    unsafe {
        match command {
            Some(command) => {
                let data = wide(command);
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    PCWSTR(key.as_ptr()),
                    PCWSTR(value.as_ptr()),
                    REG_SZ.0,
                    Some(data.as_ptr().cast()),
                    (data.len() * 2) as u32,
                ) == ERROR_SUCCESS
            }
            None => {
                let result = RegDeleteKeyValueW(
                    HKEY_CURRENT_USER,
                    PCWSTR(key.as_ptr()),
                    PCWSTR(value.as_ptr()),
                );
                result == ERROR_SUCCESS || result == ERROR_FILE_NOT_FOUND
            }
        }
    }
}
