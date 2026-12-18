//! PNG output through WIC.

use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows::core::PCWSTR;
use windows::Win32::Foundation::GENERIC_WRITE;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatPng, GUID_WICPixelFormat32bppBGRA,
    IWICBitmapFrameEncode, IWICImagingFactory, WICBitmapEncoderNoCache,
};
use windows::Win32::System::Com::StructuredStorage::IPropertyBag2;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};

use super::{GfxError, Result};

/// Balances a successful `CoInitializeEx`.
struct ComGuard(bool);

impl ComGuard {
    fn new() -> ComGuard {
        // SAFETY: initialising COM on the calling thread; a thread that is
        // already initialised in another mode reports an error and is left
        // as it is.
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        ComGuard(hr.is_ok())
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: pairs with the successful CoInitializeEx above.
            unsafe { CoUninitialize() };
        }
    }
}

/// Write straight-alpha BGRA pixels (top-down, `width * 4` bytes per row).
pub fn write_png(path: &Path, width: u32, height: u32, bgra: &[u8]) -> Result<()> {
    let stride = width as usize * 4;
    if width == 0 || height == 0 || bgra.len() != stride * height as usize {
        return Err(GfxError::new("PNG: pixel buffer does not match the size"));
    }
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let _com = ComGuard::new();
    // SAFETY: COM calls on objects created here; `wide` is NUL-terminated and
    // outlives the calls; `bgra` holds exactly `height` rows of `stride` bytes.
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let stream = factory.CreateStream()?;
        stream.InitializeFromFilename(PCWSTR(wide.as_ptr()), GENERIC_WRITE.0)?;
        let encoder = factory.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
        encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;
        let mut frame: Option<IWICBitmapFrameEncode> = None;
        let mut options: Option<IPropertyBag2> = None;
        encoder.CreateNewFrame(&mut frame, &mut options)?;
        let frame = frame.ok_or_else(|| GfxError::new("PNG: no frame encoder"))?;
        frame.Initialize(options.as_ref())?;
        frame.SetSize(width, height)?;
        let mut format = GUID_WICPixelFormat32bppBGRA;
        frame.SetPixelFormat(&mut format)?;
        if format != GUID_WICPixelFormat32bppBGRA {
            return Err(GfxError::new("PNG: encoder refused 32-bit BGRA"));
        }
        frame.WritePixels(height, stride as u32, bgra)?;
        frame.Commit()?;
        encoder.Commit()?;
    }
    Ok(())
}
