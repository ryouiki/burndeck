//! One translucent popup on screen, presented with `UpdateLayeredWindow`.
//!
//! A surface is a rounded body inside a transparent margin that holds its
//! drop shadow. A layered window takes the mouse wherever its alpha is not
//! zero, so a single window would swallow clicks meant for whatever lies
//! under the shadow. A [`Layer`] therefore is two windows that split one
//! bitmap between them: the *body* window shows exactly the body rectangle
//! and takes input; the *shadow* window shows the rest (the same bitmap
//! with the body rectangle cleared) and is click-through
//! (`WS_EX_TRANSPARENT`).

use windows::Win32::Foundation::{COLORREF, HWND, POINT, RECT, SIZE};
use windows::Win32::Graphics::Gdi::{AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowRect, IsWindowVisible, SetWindowPos, ShowWindow, UpdateLayeredWindow, HWND_TOP,
    HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE, SW_SHOWNOACTIVATE,
    ULW_ALPHA,
};

use super::window::{create_popup, destroy, set_click_through};
use crate::geom::IRect;
use crate::gfx::{GfxError, Result, Surface};

/// A body window and its shadow window. Both are destroyed on drop.
pub struct Layer {
    body: HWND,
    shadow: HWND,
    /// The body rectangle inside the surface that was presented last.
    shape: Option<IRect>,
    visible: bool,
}

fn update(hwnd: HWND, surface: &Surface, source: IRect, x: i32, y: i32) -> Result<()> {
    let destination = POINT { x, y };
    let size = SIZE {
        cx: source.width(),
        cy: source.height(),
    };
    let origin = POINT {
        x: source.left,
        y: source.top,
    };
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    // SAFETY: every pointer is to a local; the source DC belongs to the
    // surface, which outlives the call (the system copies the pixels).
    unsafe {
        UpdateLayeredWindow(
            hwnd,
            None,
            Some(&destination),
            Some(&size),
            surface.hdc(),
            Some(&origin),
            COLORREF(0),
            Some(&blend),
            ULW_ALPHA,
        )
        .map_err(GfxError::from)
    }
}

impl Layer {
    /// Create the two hidden windows. The body window is of class `class`
    /// with the title `title` (how another process finds it); the shadow is
    /// of class `<class>.shadow`.
    pub fn create(class: &str, title: &str) -> Result<Layer> {
        let shadow = create_popup(&format!("{class}.shadow"), "", true)?;
        let body = match create_popup(class, title, false) {
            Ok(body) => body,
            Err(e) => {
                destroy(shadow);
                return Err(e.into());
            }
        };
        Ok(Layer {
            body,
            shadow,
            shape: None,
            visible: false,
        })
    }

    /// WM_DESTROY already owns the old body. Forget it before the handle
    /// can be recycled, and immediately retire the orphaned shadow.
    pub(crate) fn body_destroyed(&mut self) {
        self.body = HWND::default();
        self.visible = false;
        self.shape = None;
        destroy(std::mem::take(&mut self.shadow));
    }

    /// The window that receives input.
    pub fn body(&self) -> HWND {
        self.body
    }

    pub fn shadow(&self) -> HWND {
        self.shadow
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    /// Put `surface` on screen with its top-left corner at (`x`, `y`);
    /// `body` is the body rectangle inside the surface. Size, position and
    /// pixels of each window change together.
    ///
    /// The surface is used up: after the body window has taken its part,
    /// the body rectangle is cleared so that the shadow window shows only
    /// what surrounds it (the system copies the pixels at each call).
    pub fn present(&mut self, surface: &mut Surface, body: IRect, x: i32, y: i32) -> Result<()> {
        let (width, height) = (surface.width() as i32, surface.height() as i32);
        let whole = IRect::from_size(0, 0, width, height);
        let body = IRect::new(
            body.left.clamp(0, width),
            body.top.clamp(0, height),
            body.right.clamp(0, width),
            body.bottom.clamp(0, height),
        );
        if body.width() <= 0 || body.height() <= 0 {
            return Err(GfxError::new("the surface has no body"));
        }
        update(self.body, surface, body, x + body.left, y + body.top)?;
        let stride = width as usize * 4;
        let pixels = surface.pixels_mut();
        for row in body.top as usize..body.bottom as usize {
            let start = row * stride + body.left as usize * 4;
            pixels[start..start + body.width() as usize * 4].fill(0);
        }
        update(self.shadow, surface, whole, x, y)?;
        self.shape = Some(body);
        Ok(())
    }

    /// Move without redrawing: (`x`, `y`) is the surface's top-left corner.
    pub fn move_to(&self, x: i32, y: i32) {
        let Some(body) = self.shape else {
            return;
        };
        let flags = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
        // SAFETY: plain calls on windows of this thread.
        unsafe {
            let _ = SetWindowPos(self.shadow, None, x, y, 0, 0, flags);
            let _ = SetWindowPos(self.body, None, x + body.left, y + body.top, 0, 0, flags);
        }
    }

    /// Show without activating, or hide.
    pub fn show(&mut self, visible: bool) {
        self.visible = visible;
        // SAFETY: plain calls on windows of this thread.
        unsafe {
            let command = if visible { SW_SHOWNOACTIVATE } else { SW_HIDE };
            let _ = ShowWindow(self.shadow, command);
            let _ = ShowWindow(self.body, command);
        }
        if visible {
            self.stack(false);
        }
    }

    /// Bring both windows to the front of the topmost band (`topmost` also
    /// re-asserts the band itself, which a restarted shell can take away),
    /// the shadow directly under the body.
    pub fn stack(&self, topmost: bool) {
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
        let above = if topmost { HWND_TOPMOST } else { HWND_TOP };
        // SAFETY: plain calls on windows of this thread.
        unsafe {
            let _ = SetWindowPos(self.body, above, 0, 0, 0, 0, flags);
            let _ = SetWindowPos(self.shadow, self.body, 0, 0, 0, 0, flags);
        }
    }

    /// Ghost mode: the body ignores the mouse as well.
    pub fn set_click_through(&self, on: bool) {
        set_click_through(self.body, on);
    }

    /// Screen rectangles of the body window and of the shadow window, and
    /// whether the system reports the body as visible.
    pub fn placement(&self) -> (IRect, IRect, bool) {
        let read = |hwnd: HWND| {
            let mut rect = RECT::default();
            // SAFETY: the rectangle is a local.
            unsafe {
                let _ = GetWindowRect(hwnd, &mut rect);
            }
            IRect::new(rect.left, rect.top, rect.right, rect.bottom)
        };
        // SAFETY: plain query.
        let visible = unsafe { IsWindowVisible(self.body).as_bool() };
        (read(self.body), read(self.shadow), visible)
    }
}

impl Drop for Layer {
    fn drop(&mut self) {
        if !self.body.is_invalid() {
            destroy(self.body);
        }
        if !self.shadow.is_invalid() {
            destroy(self.shadow);
        }
    }
}
