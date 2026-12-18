//! Win32 windows, input, the shell and the registry behind small safe
//! functions.
//!
//! Together with `gfx` this is where the app's `unsafe` lives. Nothing here
//! knows about boards or layouts: the `ui` module decides, this module
//! talks to the system.
//!
//! - [`window`]: window classes, the message dispatcher ([`Host`] /
//!   [`Handler`]), timers, mouse capture, popup menus.
//! - [`layer`]: a layered popup presented with `UpdateLayeredWindow`.
//! - [`shell`]: notification-area icon, appbar notifications, opening files,
//!   the "start with Windows" value.
//! - [`sys`]: DPI, monitors, theme, time zone, single instance, console.

mod layer;
mod options;
pub(crate) use options::{confirm_box, copy_to_clipboard, pick_folder, OptionsWindow};
mod shell;
mod sys;
mod window;

pub use layer::Layer;
pub use shell::{
    appbar_register, appbar_unregister, autostart_command, autostart_enabled, open_file,
    open_folder, set_autostart, Tray, ABN_FULLSCREENAPP,
};
pub use sys::{
    apps_use_light_theme, attach_parent_console, cursor_pos, debug_log, dpi_at, dpi_of,
    drag_threshold, enable_per_monitor_dpi, find_window, foreground_window,
    has_fullscreen_foreground, local_clock, message_box, post, primary_work_area, register_message,
    set_foreground, small_icon_size, window_at, work_area_of, SingleInstance,
};
pub use window::{
    client_to_screen, kill_timer, lparam_point, post_quit, release_capture, set_capture, set_timer,
    track_leave, window_styles, Handler, Host, MenuEntry, Msg, Reply,
};
pub(crate) use window::{ghost_hotkey, Attachments, GHOST_HOTKEY};

pub use windows::Win32::Foundation::HWND;

/// Message numbers the `ui` module handles. Values are the documented
/// constants; they are listed here so `ui` needs no `windows` import.
pub mod msg {
    pub const DESTROY: u32 = 0x0002;
    pub const ACTIVATE: u32 = 0x0006;
    pub const CLOSE: u32 = 0x0010;
    pub const QUERYENDSESSION: u32 = 0x0011;
    pub const ENDSESSION: u32 = 0x0016;
    pub const SETTINGCHANGE: u32 = 0x001A;
    pub const TIMECHANGE: u32 = 0x001E;
    pub const MOUSEACTIVATE: u32 = 0x0021;
    pub const CONTEXTMENU: u32 = 0x007B;
    pub const DISPLAYCHANGE: u32 = 0x007E;
    pub const KEYDOWN: u32 = 0x0100;
    pub const TIMER: u32 = 0x0113;
    pub const MOUSEWHEEL: u32 = 0x020A;
    pub const HOTKEY: u32 = 0x0312;
    pub const MOUSEMOVE: u32 = 0x0200;
    pub const LBUTTONDOWN: u32 = 0x0201;
    pub const LBUTTONUP: u32 = 0x0202;
    pub const RBUTTONUP: u32 = 0x0205;
    pub const CAPTURECHANGED: u32 = 0x0215;
    pub const MOUSELEAVE: u32 = 0x02A3;
    pub const DPICHANGED: u32 = 0x02E0;
    /// Posted by the dispatcher when a message arrived while the handler was
    /// already running (see [`super::Host`]): re-check DPI and activation.
    pub const SYNC: u32 = 0x8000;
    /// First message number free for the handler's own use.
    pub const USER: u32 = 0x8001;

    pub const VK_TAB: usize = 9;
    pub const VK_RETURN: usize = 13;
    pub const VK_ESCAPE: usize = 0x1B;
    /// `WM_MOUSEACTIVATE` answer: do not activate the window.
    pub const MA_NOACTIVATE: isize = 3;
}
