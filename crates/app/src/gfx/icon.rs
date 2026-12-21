//! The embedded app icon and the live notification-area icon.

use windows::core::PCWSTR;
use windows::Win32::Graphics::Gdi::{CreateBitmap, DeleteObject, GdiFlush, SelectObject};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, DestroyIcon, DrawIconEx, LoadIconW, DI_NORMAL, HICON, ICONINFO,
};

use super::{GfxError, Result, Surface};

/// An icon handle that is destroyed when dropped.
#[derive(Debug)]
pub struct Icon(HICON);

impl Icon {
    /// Shared for the lifetime of the module. Do not call DestroyIcon on it.
    pub(crate) fn application() -> windows::core::Result<HICON> {
        // SAFETY: MAKEINTRESOURCEW(1) is the icon group linked by build.rs.
        unsafe { LoadIconW(GetModuleHandleW(None)?, PCWSTR(1 as *const u16)) }
    }

    /// The handle, valid while this value lives.
    pub fn handle(&self) -> HICON {
        self.0
    }
}

impl Drop for Icon {
    fn drop(&mut self) {
        // SAFETY: the handle came from CreateIconIndirect and is destroyed once.
        unsafe {
            let _ = DestroyIcon(self.0);
        }
    }
}

impl Surface {
    /// Draw the app icon when no account has a recommendation yet.
    pub(crate) fn draw_app_icon(&mut self) -> Result<()> {
        let icon = Icon::application()?;
        self.pixels_mut().fill(0);
        // SAFETY: the surface owns the selected bitmap and the shared icon
        // stays valid until the module is unloaded.
        unsafe {
            DrawIconEx(
                self.dc,
                0,
                0,
                icon,
                self.width as i32,
                self.height as i32,
                0,
                None,
                DI_NORMAL,
            )?;
            let _ = GdiFlush();
        }
        Ok(())
    }

    /// An icon with this surface's pixels (32-bit colour with alpha). The
    /// icon holds its own copy, so the surface can be dropped afterwards.
    pub fn to_icon(&self) -> Result<Icon> {
        // SAFETY: the mask is a local bitmap deleted on every path; the
        // colour bitmap is taken out of its DC for the call (a bitmap that is
        // selected into a DC cannot be read by other GDI calls) and put back
        // before returning.
        unsafe {
            let mask = CreateBitmap(self.width as i32, self.height as i32, 1, 1, None);
            if mask.is_invalid() {
                return Err(GfxError::new("CreateBitmap failed"));
            }
            SelectObject(self.dc, self.previous);
            let info = ICONINFO {
                fIcon: true.into(),
                xHotspot: 0,
                yHotspot: 0,
                hbmMask: mask,
                hbmColor: self.bitmap,
            };
            let icon = CreateIconIndirect(&info);
            SelectObject(self.dc, self.bitmap);
            let _ = DeleteObject(mask);
            Ok(Icon(icon?))
        }
    }
}
