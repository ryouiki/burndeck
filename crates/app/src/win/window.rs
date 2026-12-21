//! Window classes, the message dispatcher, timers, mouse capture and popup
//! menus.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    GetLastError, BOOL, ERROR_CLASS_ALREADY_EXISTS, HWND, LPARAM, LRESULT, POINT, WPARAM,
};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_TRANSITIONS_FORCEDISABLED};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, ReleaseCapture, SetCapture, TrackMouseEvent, UnregisterHotKey, MOD_ALT,
    MOD_CONTROL, MOD_NOREPEAT, TME_LEAVE, TRACKMOUSEEVENT, VK_B,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, GetForegroundWindow, GetMessageW, GetWindowLongPtrW, KillTimer, LoadCursorW,
    PeekMessageW, PostMessageW, PostQuitMessage, RegisterClassExW, SendMessageW,
    SetForegroundWindow, SetTimer, SetWindowLongPtrW, TrackPopupMenu, TranslateMessage,
    GWLP_USERDATA, GWL_EXSTYLE, GWL_STYLE, HMENU, IDC_ARROW, MF_CHECKED, MF_SEPARATOR, MF_STRING,
    MSG, PM_REMOVE, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, WINDOW_EX_STYLE, WM_KEYFIRST,
    WM_KEYLAST, WM_MOUSEFIRST, WM_MOUSELAST, WM_NULL, WM_QUIT, WNDCLASSEXW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

use super::msg;

/// UTF-16 with a terminating zero.
pub(super) fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// One window message.
#[derive(Debug, Clone, Copy)]
pub struct Msg {
    pub hwnd: HWND,
    pub id: u32,
    pub wparam: usize,
    pub lparam: isize,
}

impl Msg {
    /// The client-area point of a mouse message.
    pub fn point(&self) -> (i32, i32) {
        lparam_point(self.lparam)
    }
}

/// Signed x / y packed into an `lParam` (mouse messages).
pub fn lparam_point(lparam: isize) -> (i32, i32) {
    let x = (lparam & 0xFFFF) as u16 as i16 as i32;
    let y = ((lparam >> 16) & 0xFFFF) as u16 as i16 as i32;
    (x, y)
}

/// One line of a popup menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuEntry {
    Item {
        id: u32,
        label: String,
        checked: bool,
    },
    Separator,
}

/// What a handler wants done with a message.
#[derive(Debug)]
pub enum Reply {
    /// Not handled: `DefWindowProc`.
    Default,
    /// Handled, with this result.
    Done(isize),
    /// Show a popup menu at this screen point. The menu runs after the
    /// handler has returned (it is modal, and timers and data updates must
    /// keep reaching the handler meanwhile); the choice comes back through
    /// [`Handler::menu_choice`].
    Menu {
        entries: Vec<MenuEntry>,
        x: i32,
        y: i32,
    },
}

/// The receiver of the messages of every window attached to a [`Host`].
pub trait Handler {
    fn message(&mut self, msg: &Msg) -> Reply;
    /// The item picked from a [`Reply::Menu`]; `None` when it was dismissed.
    fn menu_choice(&mut self, id: Option<u32>);
}

/// Messages that must not be lost when they arrive while the handler is
/// already running (a `SetWindowPos` or `SetForegroundWindow` made by the
/// handler sends them synchronously). They are answered by the system's
/// default and followed by a posted [`msg::SYNC`].
const RESYNC: [u32; 4] = [
    msg::DPICHANGED,
    msg::ACTIVATE,
    msg::DISPLAYCHANGE,
    msg::SETTINGCHANGE,
];

pub const GHOST_HOTKEY: usize = 1;
pub fn ghost_hotkey(hwnd: HWND, enable: bool) -> bool {
    // SAFETY: the registration is scoped to the rail's message queue and HWND.
    unsafe {
        if enable {
            RegisterHotKey(
                hwnd,
                GHOST_HOTKEY as i32,
                MOD_ALT | MOD_CONTROL | MOD_NOREPEAT,
                u32::from(VK_B.0),
            )
            .is_ok()
        } else {
            UnregisterHotKey(hwnd, GHOST_HOTKEY as i32).is_ok()
        }
    }
}

struct Dispatch {
    handler: Rc<RefCell<dyn Handler>>,
    attached: RefCell<Vec<HWND>>,
    deferred: RefCell<std::collections::VecDeque<Msg>>,
}

impl Dispatch {
    // Drain immediately after releasing the outer borrow. A posted message
    // cannot reach a window that was destroyed during the call.
    fn drain(&self) {
        while let Ok(mut handler) = self.handler.try_borrow_mut() {
            let Some(m) = self.deferred.borrow_mut().pop_front() else {
                break;
            };
            handler.message(&m);
        }
    }
}

/// Allows replacement windows to join this host without an ownership cycle.
#[derive(Default)]
pub(crate) struct Attachments(Weak<Dispatch>);
impl Attachments {
    pub fn attach(&self, hwnd: HWND) {
        let Some(dispatch) = self.0.upgrade() else {
            return;
        };
        // SAFETY: Host clears the pointer before releasing the dispatch.
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Rc::as_ptr(&dispatch) as isize);
        }
        dispatch.attached.borrow_mut().push(hwnd);
    }
}

/// Owns a handler and routes window messages to it.
///
/// The handler is borrowed for the length of one message. A message that
/// arrives inside that time (re-entrancy) goes to `DefWindowProc`; see
/// [`msg::SYNC`] for the ones that matter.
pub struct Host<H: Handler + 'static> {
    handler: Rc<RefCell<H>>,
    dispatch: Rc<Dispatch>,
}

impl<H: Handler + 'static> Host<H> {
    pub fn new(handler: H) -> Host<H> {
        let handler = Rc::new(RefCell::new(handler));
        let dispatch = Rc::new(Dispatch {
            handler: handler.clone(),
            attached: RefCell::default(),
            deferred: RefCell::default(),
        });
        Host { handler, dispatch }
    }

    /// Route the messages of `hwnd` (a window of [`create_popup`]) here.
    pub fn attach(&self, hwnd: HWND) {
        self.attachments().attach(hwnd);
    }

    pub(crate) fn attachments(&self) -> Attachments {
        Attachments(Rc::downgrade(&self.dispatch))
    }

    /// Run `f` on the handler. `None` when called from inside a message.
    pub fn with<R>(&self, f: impl FnOnce(&mut H) -> R) -> Option<R> {
        let value = self.handler.try_borrow_mut().ok().map(|mut h| f(&mut h));
        self.dispatch.drain();
        value
    }

    /// Deliver a message through the window procedure, as input would be.
    pub fn send(&self, hwnd: HWND, id: u32, wparam: usize, lparam: isize) -> isize {
        // SAFETY: plain call; the window belongs to this thread.
        unsafe { SendMessageW(hwnd, id, WPARAM(wparam), LPARAM(lparam)).0 }
    }

    /// Process what is queued and return. With `input` false, mouse and
    /// keyboard messages are taken off the queue without being delivered
    /// (a scripted run must not be steered by the real mouse).
    pub fn pump(&self, input: bool) {
        // SAFETY: the standard message pump with a local MSG.
        unsafe {
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                if message.message == WM_QUIT {
                    break;
                }
                let id = message.message;
                let is_input = (WM_MOUSEFIRST..=WM_MOUSELAST).contains(&id)
                    || (WM_KEYFIRST..=WM_KEYLAST).contains(&id)
                    || id == msg::MOUSELEAVE;
                if is_input && !input {
                    continue;
                }
                if self.edit_shortcut(&message) {
                    continue;
                }
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }

    fn edit_shortcut(&self, message: &MSG) -> bool {
        if message.message != msg::KEYDOWN
            || !matches!(
                message.wParam.0,
                msg::VK_ESCAPE | msg::VK_TAB | msg::VK_RETURN
            )
            || !super::options::accepts_shortcuts(message.hwnd)
        {
            return false;
        }
        // SAFETY: send only key values from our own EDIT to its attached
        // parent, before TranslateMessage can generate an unwanted WM_CHAR.
        unsafe {
            let Ok(parent) = windows::Win32::UI::WindowsAndMessaging::GetParent(message.hwnd)
            else {
                return false;
            };
            if !self.dispatch.attached.borrow().contains(&parent) {
                return false;
            }
            SendMessageW(parent, msg::KEYDOWN, message.wParam, message.lParam);
        }
        true
    }

    /// Process messages until `post_quit`.
    pub fn run(&self) {
        // SAFETY: the standard message loop with a local MSG. GetMessage
        // returns 0 on WM_QUIT and -1 on failure; both end the loop.
        unsafe {
            let mut message = MSG::default();
            while GetMessageW(&mut message, None, 0, 0).0 > 0 {
                if self.edit_shortcut(&message) {
                    continue;
                }
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }
}

impl<H: Handler + 'static> Drop for Host<H> {
    fn drop(&mut self) {
        for hwnd in self.dispatch.attached.borrow().iter() {
            // SAFETY: clearing the pointer before `dispatch` is freed; a
            // window that is gone already makes the call fail harmlessly.
            unsafe {
                SetWindowLongPtrW(*hwnd, GWLP_USERDATA, 0);
            }
        }
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    id: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let pointer = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Dispatch;
    if pointer.is_null() {
        return DefWindowProcW(hwnd, id, wparam, lparam);
    }
    // SAFETY: Host or another in-flight dispatch keeps this Rc alive.
    Rc::increment_strong_count(pointer);
    let dispatch = Rc::from_raw(pointer);
    if id == windows::Win32::UI::WindowsAndMessaging::WM_NCDESTROY {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        dispatch.attached.borrow_mut().retain(|h| *h != hwnd);
        return DefWindowProcW(hwnd, id, wparam, lparam);
    }
    let handler = &dispatch.handler;
    let message = Msg {
        hwnd,
        id,
        wparam: wparam.0,
        lparam: lparam.0,
    };
    let reply = match handler.try_borrow_mut() {
        Ok(mut h) => h.message(&message),
        Err(_)
            if matches!(
                id,
                msg::CLOSE | msg::DESTROY | msg::ENDSESSION | msg::HOTKEY
            ) =>
        {
            dispatch.deferred.borrow_mut().push_back(message);
            return LRESULT(0);
        }
        Err(_) => {
            // Native folder/confirmation dialogs may run a nested pump
            // while App is borrowed. Preserve private wake-ups (including
            // login completion) without retaining pointers from OS messages.
            if (msg::USER..=msg::USER + 3).contains(&id) {
                dispatch.deferred.borrow_mut().push_back(message);
                return LRESULT(0);
            }
            if RESYNC.contains(&id) {
                let _ = PostMessageW(hwnd, msg::SYNC, WPARAM(0), LPARAM(0));
            }
            Reply::Default
        }
    };
    dispatch.drain();
    match reply {
        Reply::Default => DefWindowProcW(hwnd, id, wparam, lparam),
        Reply::Done(result) => LRESULT(result),
        Reply::Menu { entries, x, y } => {
            let choice = popup_menu(hwnd, &entries, x, y);
            if let Ok(mut h) = handler.try_borrow_mut() {
                h.menu_choice(choice);
            }
            dispatch.drain();
            LRESULT(0)
        }
    }
}

/// Show a popup menu and wait for the choice.
fn popup_menu(owner: HWND, entries: &[MenuEntry], x: i32, y: i32) -> Option<u32> {
    // SAFETY: the menu handle is local and destroyed on every path; label
    // buffers outlive the AppendMenuW calls that copy them.
    unsafe {
        let menu: HMENU = CreatePopupMenu().ok()?;
        for entry in entries {
            let _ = match entry {
                MenuEntry::Separator => AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null()),
                MenuEntry::Item { id, label, checked } => {
                    let text = wide(label);
                    let flags = if *checked {
                        MF_STRING | MF_CHECKED
                    } else {
                        MF_STRING
                    };
                    AppendMenuW(menu, flags, *id as usize, PCWSTR(text.as_ptr()))
                }
            };
        }
        // A popup menu only closes on an outside click when its owner is the
        // foreground window; give the focus back afterwards.
        let before = GetForegroundWindow();
        let _ = SetForegroundWindow(owner);
        let picked = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
            x,
            y,
            0,
            owner,
            None,
        );
        let _ = PostMessageW(owner, WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
        if !before.is_invalid() && before != owner && GetForegroundWindow() == owner {
            let _ = SetForegroundWindow(before);
        }
        u32::try_from(picked.0).ok().filter(|id| *id != 0)
    }
}

/// Register the window class `name` (once per process; repeating is fine).
pub(super) fn register_class(name: &str) -> windows::core::Result<()> {
    let class_name = wide(name);
    // SAFETY: the class structure and its strings are locals that outlive
    // the call; the window procedure is a static function.
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(window_proc),
            hInstance: instance.into(),
            hIcon: crate::gfx::Icon::application().unwrap_or_default(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        if RegisterClassExW(&class) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
            return Err(windows::core::Error::from_win32());
        }
    }
    Ok(())
}

/// A hidden, zero-sized layered popup of class `class`: no taskbar button,
/// always on top, never activated by a click. `click_through` adds
/// `WS_EX_TRANSPARENT` (the mouse goes to whatever is behind).
pub(super) fn create_popup(
    class: &str,
    title: &str,
    click_through: bool,
) -> windows::core::Result<HWND> {
    register_class(class)?;
    let class_name = wide(class);
    let title = wide(title);
    let mut ex_style = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
    if click_through {
        ex_style |= WS_EX_TRANSPARENT;
    }
    // SAFETY: the strings outlive window creation and DWM copies the local BOOL.
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let hwnd = CreateWindowExW(
            ex_style,
            PCWSTR(class_name.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            instance,
            None,
        )?;
        let disabled = BOOL(1);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_TRANSITIONS_FORCEDISABLED,
            std::ptr::addr_of!(disabled).cast(),
            std::mem::size_of::<BOOL>() as u32,
        );
        Ok(hwnd)
    }
}

pub(super) fn destroy(hwnd: HWND) {
    // SAFETY: destroying a window of this thread; failure means it is gone.
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

/// Add or remove `WS_EX_TRANSPARENT`.
pub(super) fn set_click_through(hwnd: HWND, on: bool) {
    // SAFETY: plain style change on a window of this thread.
    unsafe {
        let style = WINDOW_EX_STYLE(GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32);
        let wanted = if on {
            style | WS_EX_TRANSPARENT
        } else {
            style & !WS_EX_TRANSPARENT
        };
        if wanted != style {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, wanted.0 as isize);
        }
    }
}

/// `(style, extended style)` of a window.
pub fn window_styles(hwnd: HWND) -> (u32, u32) {
    // SAFETY: plain queries.
    unsafe {
        (
            GetWindowLongPtrW(hwnd, GWL_STYLE) as u32,
            GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32,
        )
    }
}

/// End the message loop of this thread.
pub fn post_quit() {
    // SAFETY: plain call.
    unsafe { PostQuitMessage(0) }
}

/// Start (or restart) the one-shot or repeating timer `id` of `hwnd`.
pub fn set_timer(hwnd: HWND, id: usize, millis: u32) {
    // SAFETY: plain call; the timer posts WM_TIMER to the window.
    unsafe {
        SetTimer(hwnd, id, millis, None);
    }
}

pub fn kill_timer(hwnd: HWND, id: usize) {
    // SAFETY: plain call; failing means the timer was not set.
    unsafe {
        let _ = KillTimer(hwnd, id);
    }
}

/// Ask for one `WM_MOUSELEAVE` when the mouse leaves `hwnd`.
pub fn track_leave(hwnd: HWND) {
    let mut event = TRACKMOUSEEVENT {
        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
        dwFlags: TME_LEAVE,
        hwndTrack: hwnd,
        dwHoverTime: 0,
    };
    // SAFETY: the structure is a local.
    unsafe {
        let _ = TrackMouseEvent(&mut event);
    }
}

pub fn set_capture(hwnd: HWND) {
    // SAFETY: plain call.
    unsafe {
        SetCapture(hwnd);
    }
}

pub fn release_capture() {
    // SAFETY: plain call.
    unsafe {
        let _ = ReleaseCapture();
    }
}

/// A client-area point of `hwnd` in screen coordinates.
pub fn client_to_screen(hwnd: HWND, x: i32, y: i32) -> (i32, i32) {
    let mut point = POINT { x, y };
    // SAFETY: the point is a local.
    unsafe {
        let _ = ClientToScreen(hwnd, &mut point);
    }
    (point.x, point.y)
}
