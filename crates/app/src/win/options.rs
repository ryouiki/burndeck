//! Non-layered settings window. Parent destruction owns every EDIT child.
use super::{window, Msg};
use crate::{
    geom::{IRect, Rect},
    gfx::Surface,
    theme::{Color, Palette, ThemeKind},
};
use std::path::{Path, PathBuf};
use windows::{
    core::{w, Result, HSTRING},
    Win32::{
        Foundation::{GlobalFree, COLORREF, HANDLE, HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::{
            Dwm::{DwmSetWindowAttribute, DWMWINDOWATTRIBUTE},
            Gdi::*,
        },
        System::{Com::*, DataExchange::*, LibraryLoader::GetModuleHandleW, Memory::*},
        UI::{
            Controls::EM_SETCUEBANNER,
            HiDpi::AdjustWindowRectExForDpi,
            Input::KeyboardAndMouse::{GetFocus, GetKeyState, SetFocus, VK_SHIFT},
            Shell::{
                FileOpenDialog, IFileOpenDialog, IShellItem, SHCreateItemFromParsingName,
                FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
            },
            WindowsAndMessaging::*,
        },
    },
};

pub fn pick_folder(owner: HWND, title: &str, initial: Option<&Path>) -> Option<PathBuf> {
    struct Com;
    impl Drop for Com {
        fn drop(&mut self) {
            // SAFETY: constructed only after a successful CoInitializeEx.
            unsafe { CoUninitialize() }
        }
    }
    // SAFETY: all COM interfaces drop before the apartment, Shell allocates
    // the path with CoTaskMemAlloc and all input strings live through calls.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().ok()?;
        let _apartment = Com;
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        dialog
            .SetOptions(dialog.GetOptions().ok()? | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)
            .ok()?;
        dialog.SetTitle(&HSTRING::from(title)).ok()?;
        if let Some(dir) = initial {
            let item: Result<IShellItem> =
                SHCreateItemFromParsingName(&HSTRING::from(dir.as_os_str()), None);
            if let Ok(item) = item {
                let _ = dialog.SetFolder(&item);
            }
        }
        dialog.Show(owner).ok()?;
        let name = dialog
            .GetResult()
            .ok()?
            .GetDisplayName(SIGDN_FILESYSPATH)
            .ok()?;
        use std::os::windows::ffi::OsStringExt;
        let path = PathBuf::from(std::ffi::OsString::from_wide(name.as_wide()));
        CoTaskMemFree(Some(name.0.cast()));
        Some(path)
    }
}

pub fn copy_to_clipboard(owner: HWND, text: &str) -> bool {
    const CF_UNICODETEXT: u32 = 13;
    let wide = window::wide(text);
    // SAFETY: copy exactly the allocated size including NUL. Ownership
    // transfers only on successful SetClipboardData.
    unsafe {
        let Ok(mem) = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2) else {
            return false;
        };
        let dst = GlobalLock(mem).cast::<u16>();
        if !dst.is_null() {
            std::ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
            let _ = GlobalUnlock(mem);
            if OpenClipboard(owner).is_ok() {
                let ok = EmptyClipboard().is_ok()
                    && SetClipboardData(CF_UNICODETEXT, HANDLE(mem.0)).is_ok();
                let _ = CloseClipboard();
                if ok {
                    return true;
                }
            }
        }
        let _ = GlobalFree(mem);
        false
    }
}

pub fn confirm_box(owner: HWND, title: &str, text: &str) -> bool {
    // SAFETY: the temporary strings live for the entire synchronous call.
    unsafe {
        MessageBoxW(
            owner,
            &HSTRING::from(text),
            &HSTRING::from(title),
            MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
        ) == IDYES
    }
}

fn rgb(c: Color) -> COLORREF {
    let byte = |v: f32| (255.0 * v).round() as u32;
    COLORREF(byte(c.r) | (byte(c.g) << 8) | (byte(c.b) << 16))
}

#[derive(Default)]
struct Resources {
    brush: HBRUSH,
    font: HFONT,
}
impl Drop for Resources {
    fn drop(&mut self) {
        // SAFETY: controls are destroyed or have switched to a new font.
        unsafe {
            let _ = DeleteObject(self.font);
            let _ = DeleteObject(self.brush);
        }
    }
}

// IME notifications may be sent directly to the EDIT, bypassing GetMessage.
// Keep the previous procedure and composition flag on the owner thread.
// No pointers into Settings survive its destruction.
thread_local! {
    static EDITS: std::cell::RefCell<std::collections::BTreeMap<isize,(isize,bool)>> =
        const {std::cell::RefCell::new(std::collections::BTreeMap::new())};
}

unsafe extern "system" fn edit_ime(hwnd: HWND, id: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let previous = EDITS.with(|edits| {
        let mut edits = edits.borrow_mut();
        let key = hwnd.0 as isize;
        let (proc, composing) = edits.get_mut(&key)?;
        match id {
            WM_IME_STARTCOMPOSITION => *composing = true,
            WM_IME_ENDCOMPOSITION | WM_KILLFOCUS => *composing = false,
            _ => {}
        }
        let previous = *proc;
        if id == WM_NCDESTROY {
            edits.remove(&key);
        }
        Some(previous)
    });
    match previous {
        // SAFETY: GWLP_WNDPROC returned the EDIT procedure. Forward via
        // CallWindowProcW after releasing the borrow for nested messages.
        Some(proc) => CallWindowProcW(std::mem::transmute::<isize, WNDPROC>(proc), hwnd, id, w, l),
        None => DefWindowProcW(hwnd, id, w, l),
    }
}

pub(super) fn accepts_shortcuts(hwnd: HWND) -> bool {
    EDITS.with(|edits| {
        edits
            .borrow()
            .get(&(hwnd.0 as isize))
            .is_some_and(|(_, composing)| !composing)
    })
}

struct Edit {
    hwnd: HWND,
    rect: Option<IRect>,
    hint: String,
}
pub(crate) struct OptionsWindow {
    pub hwnd: HWND,
    pub scale: f32,
    size: (i32, i32),
    theme: Option<ThemeKind>,
    resources: Resources,
    edits: Vec<Edit>,
}
impl Drop for OptionsWindow {
    fn drop(&mut self) {
        if !self.hwnd.is_invalid() {
            window::destroy(self.hwnd);
        }
    }
}
fn style() -> WINDOW_STYLE {
    WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN
}
fn dimensions(work: IRect, size: (i32, i32), dpi: u32) -> Result<(i32, i32)> {
    let mut r = RECT::default();
    // SAFETY: r is a writable stack rectangle.
    unsafe {
        AdjustWindowRectExForDpi(&mut r, style(), false, WS_EX_APPWINDOW, dpi)?;
    }
    let (dx, dy) = (r.right - r.left, r.bottom - r.top);
    let scale = (dpi as f32 / 96.)
        .min((work.width() - dx) as f32 / size.0 as f32)
        .min((work.height() - dy) as f32 / size.1 as f32);
    Ok((
        (size.0 as f32 * scale).round() as i32 + dx,
        (size.1 as f32 * scale).round() as i32 + dy,
    ))
}

impl OptionsWindow {
    pub fn new(work: IRect, size: (i32, i32), fields: usize) -> Result<Self> {
        window::register_class("burndeck.settings")?;
        let (width, height) = dimensions(work, size, super::dpi_at(work))?;
        // SAFETY: controls belong to this UI thread. On partial failure
        // the parent is already guarded and releases all created children.
        unsafe {
            let instance = GetModuleHandleW(None)?;
            let hwnd = CreateWindowExW(
                WS_EX_APPWINDOW,
                w!("burndeck.settings"),
                w!("burndeck 설정"),
                style(),
                work.left + (work.width() - width) / 2,
                work.top + (work.height() - height) / 2,
                width,
                height,
                None,
                None,
                instance,
                None,
            )?;
            let mut window = Self {
                hwnd,
                scale: 0.,
                size,
                theme: None,
                resources: Resources::default(),
                edits: Vec::new(),
            };
            for _ in 0..fields {
                let child = CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    w!("EDIT"),
                    None,
                    WS_CHILD | WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
                    0,
                    0,
                    0,
                    0,
                    hwnd,
                    None,
                    instance,
                    None,
                )?;
                let previous =
                    SetWindowLongPtrW(child, GWLP_WNDPROC, edit_ime as *const () as isize);
                if previous == 0 {
                    return Err(windows::core::Error::from_win32());
                }
                EDITS.with(|edits| {
                    edits
                        .borrow_mut()
                        .insert(child.0 as isize, (previous, false))
                });
                window.edits.push(Edit {
                    hwnd: child,
                    rect: None,
                    hint: String::new(),
                });
            }
            Ok(window)
        }
    }

    pub fn show(&self) {
        // SAFETY: restore a previously minimized window before activation.
        unsafe {
            let _ = ShowWindow(
                self.hwnd,
                if IsIconic(self.hwnd).as_bool() {
                    SW_RESTORE
                } else {
                    SW_SHOW
                },
            );
        }
        super::set_foreground(self.hwnd);
        self.invalidate();
    }

    pub fn dpi_changed(&self, dpi: u32) {
        // SAFETY: re-query the monitor rather than keeping a message pointer.
        unsafe {
            let mut r = RECT::default();
            if GetWindowRect(self.hwnd, &mut r).is_err() {
                return;
            }
            let Some(work) = super::work_area_of(IRect::new(r.left, r.top, r.right, r.bottom))
            else {
                return;
            };
            if let Ok((w, h)) = dimensions(work, self.size, dpi) {
                let x = r.left.min(work.right - w).max(work.left);
                let y = r.top.min(work.bottom - h).max(work.top);
                let _ = SetWindowPos(self.hwnd, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
            }
        }
    }
    pub fn client(&self) -> (u32, u32) {
        let mut r = RECT::default();
        // SAFETY: r is writable for the duration of the call.
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut r);
        }
        (r.right.max(0) as u32, r.bottom.max(0) as u32)
    }
    pub fn configure(&mut self, p: &Palette) {
        let (w, h) = self.client();
        let scale = (w as f32 / self.size.0 as f32).min(h as f32 / self.size.1 as f32);
        if scale == 0. || (self.theme == Some(p.kind) && self.scale == scale) {
            return;
        }
        self.theme = Some(p.kind);
        self.scale = scale;
        let dark = i32::from(p.kind == ThemeKind::Dark);
        // SAFETY: DWM copies a BOOL. The old GDI objects are dropped after
        // all children have adopted their replacements.
        unsafe {
            for attr in [20, 19] {
                if DwmSetWindowAttribute(
                    self.hwnd,
                    DWMWINDOWATTRIBUTE(attr),
                    std::ptr::addr_of!(dark).cast(),
                    4,
                )
                .is_ok()
                {
                    break;
                }
            }
            let resources = Resources {
                brush: CreateSolidBrush(rgb(p.surface_rgb)),
                font: CreateFontW(
                    -(13. * scale).round() as i32,
                    0,
                    0,
                    0,
                    400,
                    0,
                    0,
                    0,
                    1,
                    0,
                    0,
                    5,
                    0,
                    w!("Segoe UI"),
                ),
            };
            for e in &self.edits {
                SendMessageW(
                    e.hwnd,
                    WM_SETFONT,
                    WPARAM(resources.font.0 as usize),
                    LPARAM(0),
                );
                let _ = InvalidateRect(e.hwnd, None, false);
            }
            self.resources = resources;
        }
    }
    pub fn edit_color(&self, m: &Msg, p: &Palette) -> isize {
        let dc = HDC(m.wparam as *mut _);
        // SAFETY: WM_CTLCOLOREDIT supplies a DC for this synchronous call.
        unsafe {
            SetTextColor(dc, rgb(p.fg));
            SetBkColor(dc, rgb(p.surface_rgb));
        }
        self.resources.brush.0 as isize
    }
    #[cfg(test)]
    pub(crate) fn child(&self, index: usize) -> HWND {
        self.edits[index].hwnd
    }
    pub fn focused(&self) -> Option<usize> {
        // SAFETY: querying the current UI thread's keyboard focus.
        let hwnd = unsafe { GetFocus() };
        self.edits.iter().position(|e| e.hwnd == hwnd)
    }
    pub fn focus_next(&self) {
        let current = self.focused();
        // SAFETY: these controls belong to our thread and the parent owns them.
        unsafe {
            let reverse = GetKeyState(VK_SHIFT.0 as i32) < 0;
            let n = self.edits.len();
            for step in 1..=n {
                let i = if reverse {
                    (current.unwrap_or(0) + n - step) % n
                } else {
                    (current.unwrap_or(n - 1) + step) % n
                };
                if self.edits[i].rect.is_some() {
                    let _ = SetFocus(self.edits[i].hwnd);
                    break;
                }
            }
        }
    }
    pub fn focus_parent(&self) {
        // SAFETY: parent is a window on this thread.
        unsafe {
            let _ = SetFocus(self.hwnd);
        }
    }
    pub fn changed(&self, m: &Msg) -> Option<(usize, String)> {
        let index = self
            .edits
            .iter()
            .position(|e| e.rect.is_some() && e.hwnd.0 as isize == m.lparam)?;
        Some((index, edit_text(self.edits[index].hwnd)))
    }
    pub fn edit(&mut self, index: usize, field: Option<(Rect, &str, &str)>) {
        let e = &mut self.edits[index];
        let hwnd = e.hwnd;
        let s = self.scale;
        // SAFETY: this child lives as long as the parent. Text and cue
        // buffers are copied synchronously. Never replace identical text
        // (it would reset the IME, selection and undo history).
        unsafe {
            let Some((r, value, hint)) = field else {
                if e.rect.take().is_some() {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                    let _ = SetWindowTextW(hwnd, w!(""));
                }
                return;
            };
            let px = |v: f32| (s * v).round() as i32;
            let rect = IRect::new(
                px(r.x + 7.),
                px(r.cy() - 9.),
                px(r.right() - 7.),
                px(r.cy() + 9.),
            );
            if e.hint != hint {
                let cue = window::wide(hint);
                SendMessageW(
                    hwnd,
                    EM_SETCUEBANNER,
                    WPARAM(0),
                    LPARAM(cue.as_ptr() as isize),
                );
                e.hint = hint.to_owned();
            }
            if edit_text(hwnd) != value {
                let _ = SetWindowTextW(hwnd, &HSTRING::from(value));
                let _ = InvalidateRect(hwnd, None, false);
            }
            if e.rect != Some(rect) {
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    rect.left,
                    rect.top,
                    rect.width(),
                    rect.height(),
                    SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW | SWP_NOREDRAW,
                );
                e.rect = Some(rect);
                let _ = InvalidateRect(hwnd, None, false);
            }
        }
    }
    pub fn invalidate(&self) {
        // SAFETY: a null rectangle marks the entire client area.
        unsafe {
            let _ = InvalidateRect(self.hwnd, None, false);
        }
    }
    pub fn blit(&self, surface: Option<&Surface>) {
        // SAFETY: DC is valid between the matched paint calls. The source
        // bitmap remains selected and alive until BitBlt has returned.
        unsafe {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(self.hwnd, &mut ps);
            if let Some(s) = surface {
                let _ = BitBlt(
                    dc,
                    0,
                    0,
                    s.width() as i32,
                    s.height() as i32,
                    s.hdc(),
                    0,
                    0,
                    SRCCOPY,
                );
            }
            let _ = EndPaint(self.hwnd, &ps);
        }
    }
}
fn edit_text(hwnd: HWND) -> String {
    // SAFETY: buffer includes the terminator and is bounded by the slice.
    unsafe {
        let mut buf = vec![0u16; GetWindowTextLengthW(hwnd) as usize + 1];
        let n = GetWindowTextW(hwnd, &mut buf);
        String::from_utf16_lossy(&buf[..n as usize])
    }
}
