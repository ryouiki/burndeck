//! System facts and small services: DPI, monitors, theme, time zone, the
//! single-instance mutex, the parent console.

use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, ERROR_SUCCESS, HANDLE, HWND, LPARAM, POINT,
    RECT, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MonitorFromRect, HMONITOR, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::System::Console::{
    AttachConsole, GetStdHandle, ATTACH_PARENT_PROCESS, STD_OUTPUT_HANDLE,
};
use windows::Win32::System::Diagnostics::Debug::OutputDebugStringW;
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};
use windows::Win32::UI::HiDpi::{
    GetDpiForMonitor, GetDpiForWindow, GetSystemMetricsForDpi, SetProcessDpiAwarenessContext,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, MDT_EFFECTIVE_DPI,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, GetCursorPos, GetForegroundWindow, GetSystemMetrics, MessageBoxW, PostMessageW,
    RegisterWindowMessageW, SetForegroundWindow, WindowFromPoint, MB_ICONERROR, MB_OK, SM_CXDRAG,
    SM_CXSMICON,
};

use super::window::wide;
use crate::geom::IRect;

const BASE_DPI: u32 = 96;
const TIME_ZONE_ID_STANDARD: u32 = 1;
const TIME_ZONE_ID_DAYLIGHT: u32 = 2;

/// Make the process per-monitor (v2) DPI aware. Must run before the first
/// window is created; failing (already set, or an old system) is harmless.
pub fn enable_per_monitor_dpi() {
    // SAFETY: plain call.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

fn irect(rect: RECT) -> IRect {
    IRect::new(rect.left, rect.top, rect.right, rect.bottom)
}

fn monitor_work_area(monitor: HMONITOR) -> Option<IRect> {
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: the structure is a local with its size set.
    let ok = unsafe { GetMonitorInfoW(monitor, &mut info).as_bool() };
    ok.then(|| irect(info.rcWork))
}

fn monitor_dpi(monitor: HMONITOR) -> u32 {
    let (mut x, mut y) = (BASE_DPI, BASE_DPI);
    // SAFETY: the out values are locals.
    let ok = unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y).is_ok() };
    if ok && x > 0 {
        x
    } else {
        BASE_DPI
    }
}

fn monitor_of(rect: IRect) -> HMONITOR {
    let rect = RECT {
        left: rect.left,
        top: rect.top,
        right: rect.right,
        bottom: rect.bottom,
    };
    // SAFETY: the rectangle is a local.
    unsafe { MonitorFromRect(&rect, MONITOR_DEFAULTTONEAREST) }
}

/// Work area (the monitor minus taskbars) of the monitor that holds most of
/// `rect`, or of the nearest one. `None` only if the system gives no answer.
pub fn work_area_of(rect: IRect) -> Option<IRect> {
    monitor_work_area(monitor_of(rect))
}

/// Work area of the primary monitor.
pub fn primary_work_area() -> Option<IRect> {
    // SAFETY: plain call.
    let monitor = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
    monitor_work_area(monitor)
}

/// DPI of the monitor that holds most of `rect` (96 = 100 %).
pub fn dpi_at(rect: IRect) -> u32 {
    monitor_dpi(monitor_of(rect))
}

/// DPI the system currently applies to `hwnd`.
pub fn dpi_of(hwnd: HWND) -> u32 {
    // SAFETY: plain query.
    match unsafe { GetDpiForWindow(hwnd) } {
        0 => BASE_DPI,
        dpi => dpi,
    }
}

/// Side of a notification-area icon in pixels on the primary monitor.
pub fn small_icon_size() -> u32 {
    let dpi = primary_work_area().map_or(BASE_DPI, dpi_at);
    // SAFETY: plain queries.
    let size = unsafe {
        match GetSystemMetricsForDpi(SM_CXSMICON, dpi) {
            0 => GetSystemMetrics(SM_CXSMICON),
            size => size,
        }
    };
    size.clamp(16, 64) as u32
}

/// How far the mouse must move with the button down before it is a drag.
pub fn drag_threshold() -> i32 {
    // SAFETY: plain query.
    unsafe { GetSystemMetrics(SM_CXDRAG) }.max(2)
}

pub fn cursor_pos() -> Option<(i32, i32)> {
    let mut point = POINT::default();
    // SAFETY: the point is a local.
    unsafe { GetCursorPos(&mut point).ok()? };
    Some((point.x, point.y))
}

/// The window that would receive a click at this screen point.
pub fn window_at(x: i32, y: i32) -> HWND {
    // SAFETY: plain query.
    unsafe { WindowFromPoint(POINT { x, y }) }
}

/// The app theme chosen in Windows settings: `Some(true)` light,
/// `Some(false)` dark, `None` when the value does not exist.
pub fn apps_use_light_theme() -> Option<bool> {
    let key = wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    let value = wide("AppsUseLightTheme");
    let mut data = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    // SAFETY: the strings and out values outlive the call; the size is the
    // size of `data`.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            PCWSTR(value.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut data as *mut u32).cast()),
            Some(&mut size),
        )
    };
    (status == ERROR_SUCCESS).then_some(data != 0)
}

/// Seconds to add to UTC for local time, daylight saving included.
pub fn local_clock() -> i32 {
    let mut zone = TIME_ZONE_INFORMATION::default();
    // SAFETY: the structure is a local.
    let kind = unsafe { GetTimeZoneInformation(&mut zone) };
    let bias_minutes = zone.Bias
        + match kind {
            TIME_ZONE_ID_STANDARD => zone.StandardBias,
            TIME_ZONE_ID_DAYLIGHT => zone.DaylightBias,
            _ => 0,
        };
    bias_minutes.saturating_mul(-60)
}

/// The id of a message name shared between processes (0 on failure).
pub fn register_message(name: &str) -> u32 {
    let name = wide(name);
    // SAFETY: the string outlives the call.
    unsafe { RegisterWindowMessageW(PCWSTR(name.as_ptr())) }
}

/// The first top-level window of class `class`.
pub fn find_window(class: &str) -> Option<HWND> {
    let class = wide(class);
    // SAFETY: the string outlives the call.
    unsafe { FindWindowW(PCWSTR(class.as_ptr()), PCWSTR::null()).ok() }
}

/// Queue a message for a window, from any thread or process. `hwnd` is the
/// handle as an integer so that the caller can be `Send`.
pub fn post(hwnd: isize, id: u32, wparam: usize, lparam: isize) -> bool {
    // SAFETY: PostMessage is safe to call with any handle value; a stale
    // handle makes it fail.
    unsafe { PostMessageW(HWND(hwnd as *mut _), id, WPARAM(wparam), LPARAM(lparam)).is_ok() }
}

pub fn foreground_window() -> Option<HWND> {
    // SAFETY: plain query.
    let hwnd = unsafe { GetForegroundWindow() };
    (!hwnd.is_invalid()).then_some(hwnd)
}

/// Ask for `hwnd` to become the foreground window. The system may refuse.
pub fn set_foreground(hwnd: HWND) -> bool {
    // SAFETY: plain call.
    unsafe { SetForegroundWindow(hwnd).as_bool() }
}

/// A modal error box, for failures that leave nothing on screen to say so.
pub fn message_box(title: &str, text: &str) {
    let title = wide(title);
    let text = wide(text);
    // SAFETY: the strings outlive the call.
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(text.as_ptr()),
            PCWSTR(title.as_ptr()),
            MB_OK | MB_ICONERROR,
        );
    }
}

/// A line for a debugger (DebugView); the rail has no console.
pub fn debug_log(text: &str) {
    let line = wide(&format!("burndeck: {text}\n"));
    // SAFETY: the string outlives the call.
    unsafe { OutputDebugStringW(PCWSTR(line.as_ptr())) }
}

/// The binary is a GUI program, so started from a terminal it has no
/// console of its own: borrow the parent's for the output of the command
/// line tools. Does nothing when the output is redirected already.
pub fn attach_parent_console() {
    // SAFETY: plain calls.
    unsafe {
        let redirected = GetStdHandle(STD_OUTPUT_HANDLE).is_ok_and(|handle| !handle.is_invalid());
        if !redirected {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

/// The named mutex that makes a second launch notice the first. Held until
/// dropped.
pub struct SingleInstance(HANDLE);

impl SingleInstance {
    /// `Some` for the first process to ask for `name` in this session;
    /// `None` when another process holds it (or the mutex cannot be made).
    pub fn acquire(name: &str) -> Option<SingleInstance> {
        let name = wide(name);
        // SAFETY: the string outlives the call; the handle is closed on the
        // "already exists" path and otherwise owned by the returned value.
        unsafe {
            let handle = CreateMutexW(None, false, PCWSTR(name.as_ptr())).ok()?;
            if GetLastError() == ERROR_ALREADY_EXISTS {
                let _ = CloseHandle(handle);
                return None;
            }
            Some(SingleInstance(handle))
        }
    }
}

impl Drop for SingleInstance {
    fn drop(&mut self) {
        // SAFETY: the handle is owned by this value and closed once.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}
