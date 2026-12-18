//! A [`Surface`] as an icon (the notification-area icon is drawn at run
//! time).

use windows::Win32::Graphics::Gdi::{CreateBitmap, DeleteObject, SelectObject};
use windows::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, DestroyIcon, HICON, ICONINFO};

use super::{GfxError, Result, Surface};

/// An icon handle that is destroyed when dropped.
#[derive(Debug)]
pub struct Icon(HICON);

impl Icon {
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
