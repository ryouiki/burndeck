//! Direct2D / DirectWrite / WIC behind a small safe drawing API.
//!
//! This is the only module of the app that contains `unsafe`. A [`Surface`]
//! is a 32-bit premultiplied-alpha DIB with an `ID2D1DCRenderTarget` bound to
//! it: exactly what `UpdateLayeredWindow` takes, without a swap chain or a
//! GPU device (the target is created as a software target). The same pixels
//! can be copied out as a [`Bitmap`] and saved as PNG.
//!
//! All coordinates are physical pixels (the target runs at 96 dpi); scaling
//! for the monitor is done by the layout.

mod bitmap;
mod icon;
mod png;
mod shadow;
mod text;

pub use bitmap::Bitmap;
pub use icon::Icon;
pub use shadow::{drop_shadow, Shadow};
pub use text::{Align, TextStyle};

use std::cell::Cell;
use std::ffi::c_void;
use std::fmt;

use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Foundation::{HANDLE, RECT};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_BEZIER_SEGMENT, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED,
    D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN,
    D2D1_FILL_MODE_ALTERNATE, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_F,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory, ID2D1PathGeometry, ID2D1SolidColorBrush,
    ID2D1StrokeStyle, D2D1_ANTIALIAS_MODE_ALIASED, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
    D2D1_ARC_SEGMENT, D2D1_ARC_SIZE_LARGE, D2D1_ARC_SIZE_SMALL, D2D1_CAP_STYLE,
    D2D1_CAP_STYLE_FLAT, D2D1_CAP_STYLE_ROUND, D2D1_DASH_STYLE_SOLID, D2D1_DRAW_TEXT_OPTIONS_NONE,
    D2D1_ELLIPSE, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT,
    D2D1_LINE_JOIN_ROUND, D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_SOFTWARE,
    D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT, D2D1_STROKE_STYLE_PROPERTIES,
    D2D1_SWEEP_DIRECTION_CLOCKWISE, D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush, SelectObject,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ,
};

use crate::geom::{Path, Point, Rect, Seg};
use crate::theme::Color;
use text::Fonts;

/// A failed graphics call, as text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GfxError(String);

impl GfxError {
    pub fn new(message: impl Into<String>) -> Self {
        GfxError(message.into())
    }
}

impl fmt::Display for GfxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for GfxError {}

impl From<windows::core::Error> for GfxError {
    fn from(e: windows::core::Error) -> Self {
        GfxError(format!("{} (0x{:08X})", e.message(), e.code().0))
    }
}

pub type Result<T> = std::result::Result<T, GfxError>;

/// Largest surface edge accepted, in pixels.
pub const MAX_SURFACE_EDGE: u32 = 8192;

/// How the ends of an open stroke look.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cap {
    Flat,
    Round,
}

/// Factories and shared device-independent resources. One per thread.
pub struct Gfx {
    d2d: ID2D1Factory,
    fonts: Fonts,
    flat: ID2D1StrokeStyle,
    round: ID2D1StrokeStyle,
}

impl Gfx {
    pub fn new() -> Result<Gfx> {
        // SAFETY: plain factory calls; the property structs are locals.
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let style = |cap: D2D1_CAP_STYLE| -> Result<ID2D1StrokeStyle> {
                let props = D2D1_STROKE_STYLE_PROPERTIES {
                    startCap: cap,
                    endCap: cap,
                    dashCap: cap,
                    lineJoin: D2D1_LINE_JOIN_ROUND,
                    miterLimit: 10.0,
                    dashStyle: D2D1_DASH_STYLE_SOLID,
                    dashOffset: 0.0,
                };
                Ok(d2d.CreateStrokeStyle(&props, None)?)
            };
            let flat = style(D2D1_CAP_STYLE_FLAT)?;
            let round = style(D2D1_CAP_STYLE_ROUND)?;
            Ok(Gfx {
                d2d,
                fonts: Fonts::new()?,
                flat,
                round,
            })
        }
    }

    /// The font family used for Latin text and digits.
    pub fn font_family(&self) -> &'static str {
        self.fonts.family_name()
    }

    /// Width of one line of text in pixels.
    pub fn measure(&self, text: &str, style: &TextStyle) -> f32 {
        self.fonts
            .line(text, style, None, Align::Left)
            .map_or(0.0, |line| line.width)
    }
}

/// A premultiplied BGRA DIB section with a Direct2D target bound to it.
pub struct Surface {
    width: u32,
    height: u32,
    dc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    bits: *mut u8,
    target: Option<ID2D1DCRenderTarget>,
}

impl Surface {
    pub fn new(gfx: &Gfx, width: u32, height: u32) -> Result<Surface> {
        if width == 0 || height == 0 || width > MAX_SURFACE_EDGE || height > MAX_SURFACE_EDGE {
            return Err(GfxError::new(format!("bad surface size {width}x{height}")));
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                // Negative: rows run top-down.
                biHeight: -(height as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        // SAFETY: GDI object creation with locals; each failure path below
        // releases what was created before it. `bits` is set by
        // CreateDIBSection to `width * height * 4` bytes that live as long
        // as `bitmap`.
        unsafe {
            let dc = CreateCompatibleDC(HDC::default());
            if dc.is_invalid() {
                return Err(GfxError::new("CreateCompatibleDC failed"));
            }
            let mut bits: *mut c_void = std::ptr::null_mut();
            let bitmap = match CreateDIBSection(
                dc,
                &info,
                DIB_RGB_COLORS,
                &mut bits,
                HANDLE::default(),
                0,
            ) {
                Ok(bitmap) if !bits.is_null() => bitmap,
                Ok(bitmap) => {
                    let _ = DeleteObject(bitmap);
                    let _ = DeleteDC(dc);
                    return Err(GfxError::new("CreateDIBSection returned no pixels"));
                }
                Err(e) => {
                    let _ = DeleteDC(dc);
                    return Err(e.into());
                }
            };
            let previous = SelectObject(dc, bitmap);
            let mut surface = Surface {
                width,
                height,
                dc,
                bitmap,
                previous,
                bits: bits.cast(),
                target: None,
            };
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
            };
            let target = gfx.d2d.CreateDCRenderTarget(&props)?;
            let bounds = RECT {
                left: 0,
                top: 0,
                right: width as i32,
                bottom: height as i32,
            };
            target.BindDC(dc, &bounds)?;
            target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            if let Ok(params) = gfx.fonts.rendering_params() {
                target.SetTextRenderingParams(&params);
            }
            surface.target = Some(target);
            Ok(surface)
        }
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    /// The memory DC holding the pixels, for `UpdateLayeredWindow`.
    pub fn hdc(&self) -> HDC {
        self.dc
    }

    /// Clear to transparent and run `paint`.
    pub fn draw<F: FnOnce(&Canvas<'_>)>(&mut self, gfx: &Gfx, paint: F) -> Result<()> {
        let Some(target) = self.target.as_ref() else {
            return Err(GfxError::new("surface has no render target"));
        };
        // SAFETY: the target is bound to this surface's DC; BeginDraw and
        // EndDraw are paired on every path once BeginDraw has run.
        unsafe {
            let brush = target.CreateSolidColorBrush(&d2d_color(Color::TRANSPARENT), None)?;
            target.BeginDraw();
            target.SetTransform(&Matrix3x2::identity());
            target.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            target.Clear(Some(&d2d_color(Color::TRANSPARENT)));
            let canvas = Canvas {
                gfx,
                target,
                brush,
                failed: Cell::new(false),
            };
            paint(&canvas);
            let failed = canvas.failed.get();
            target.EndDraw(None, None)?;
            let _ = GdiFlush();
            if failed {
                return Err(GfxError::new("a drawing call failed"));
            }
        }
        Ok(())
    }

    /// Premultiplied BGRA, top-down, `width * 4` bytes per row.
    pub fn pixels(&self) -> &[u8] {
        // SAFETY: `bits` points at the DIB section's `width * height * 4`
        // bytes, valid until `bitmap` is deleted in `drop`.
        unsafe { std::slice::from_raw_parts(self.bits, self.byte_len()) }
    }

    /// Mutable access for post-processing (the drop shadow).
    pub fn pixels_mut(&mut self) -> &mut [u8] {
        // SAFETY: as in `pixels`; `&mut self` guarantees exclusive access
        // and no draw is in progress outside `draw`.
        unsafe { std::slice::from_raw_parts_mut(self.bits, self.byte_len()) }
    }

    /// A copy of the pixels.
    pub fn to_bitmap(&self) -> Bitmap {
        Bitmap::from_premultiplied(self.width, self.height, self.pixels().to_vec())
    }

    fn byte_len(&self) -> usize {
        self.width as usize * self.height as usize * 4
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        // Release the target before the DC it is bound to.
        self.target = None;
        // SAFETY: the handles were created in `new` and are deleted once.
        unsafe {
            SelectObject(self.dc, self.previous);
            let _ = DeleteObject(self.bitmap);
            let _ = DeleteDC(self.dc);
        }
    }
}

/// Drawing calls, valid inside [`Surface::draw`].
pub struct Canvas<'a> {
    gfx: &'a Gfx,
    target: &'a ID2D1DCRenderTarget,
    brush: ID2D1SolidColorBrush,
    failed: Cell<bool>,
}

impl Canvas<'_> {
    /// Logical coordinates for the settings window and its nested rail preview.
    pub(crate) fn transform(&self, scale: f32, x: f32, y: f32) {
        // SAFETY: the target is valid throughout this painting pass.
        unsafe {
            self.target.SetTransform(&Matrix3x2 {
                M11: scale,
                M22: scale,
                M31: x,
                M32: y,
                ..Matrix3x2::identity()
            });
        }
    }

    fn brush(&self, color: Color) -> &ID2D1SolidColorBrush {
        // SAFETY: the brush belongs to this canvas's target.
        unsafe { self.brush.SetColor(&d2d_color(color)) };
        &self.brush
    }

    fn stroke_style(&self, cap: Cap) -> &ID2D1StrokeStyle {
        match cap {
            Cap::Flat => &self.gfx.flat,
            Cap::Round => &self.gfx.round,
        }
    }

    /// Fill a rectangle. Edges on whole pixels stay sharp.
    pub fn fill_rect(&self, rect: Rect, color: Color) {
        if rect.is_empty() {
            return;
        }
        // SAFETY: drawing between BeginDraw and EndDraw with live objects.
        unsafe {
            self.target
                .FillRectangle(&d2d_rect(rect), self.brush(color))
        };
    }

    /// Fill a rectangle without antialiasing (hairlines, bar segments).
    pub fn fill_rect_crisp(&self, rect: Rect, color: Color) {
        if rect.is_empty() {
            return;
        }
        // SAFETY: as in `fill_rect`; the antialias mode is restored.
        unsafe {
            self.target.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
            self.target
                .FillRectangle(&d2d_rect(rect), self.brush(color));
            self.target
                .SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        }
    }

    pub fn fill_round_rect(&self, rect: Rect, radius: f32, color: Color) {
        if rect.is_empty() {
            return;
        }
        let rounded = D2D1_ROUNDED_RECT {
            rect: d2d_rect(rect),
            radiusX: radius,
            radiusY: radius,
        };
        // SAFETY: as in `fill_rect`.
        unsafe {
            self.target
                .FillRoundedRectangle(&rounded, self.brush(color))
        };
    }

    /// Outline a rounded rectangle; the stroke lies entirely inside `rect`.
    pub fn stroke_round_rect(&self, rect: Rect, radius: f32, width: f32, color: Color) {
        if rect.is_empty() || width <= 0.0 {
            return;
        }
        let inner = rect.inset(width / 2.0);
        let r = (radius - width / 2.0).max(0.0);
        let rounded = D2D1_ROUNDED_RECT {
            rect: d2d_rect(inner),
            radiusX: r,
            radiusY: r,
        };
        // SAFETY: as in `fill_rect`.
        unsafe {
            self.target
                .DrawRoundedRectangle(&rounded, self.brush(color), width, &self.gfx.flat)
        };
    }

    pub fn fill_circle(&self, center: Point, radius: f32, color: Color) {
        let ellipse = D2D1_ELLIPSE {
            point: d2d_point(center),
            radiusX: radius,
            radiusY: radius,
        };
        // SAFETY: as in `fill_rect`.
        unsafe { self.target.FillEllipse(&ellipse, self.brush(color)) };
    }

    /// Outline a circle; `radius` is the middle of the stroke.
    pub fn stroke_circle(&self, center: Point, radius: f32, width: f32, color: Color) {
        let ellipse = D2D1_ELLIPSE {
            point: d2d_point(center),
            radiusX: radius,
            radiusY: radius,
        };
        // SAFETY: as in `fill_rect`.
        unsafe {
            self.target
                .DrawEllipse(&ellipse, self.brush(color), width, &self.gfx.flat)
        };
    }

    pub fn line(&self, from: Point, to: Point, width: f32, color: Color, cap: Cap) {
        // SAFETY: as in `fill_rect`.
        unsafe {
            self.target.DrawLine(
                d2d_point(from),
                d2d_point(to),
                self.brush(color),
                width,
                self.stroke_style(cap),
            )
        };
    }

    pub fn stroke_path(&self, path: &Path, width: f32, color: Color, cap: Cap) {
        match self.geometry(path, false) {
            // SAFETY: as in `fill_rect`.
            Ok(Some(geometry)) => unsafe {
                self.target.DrawGeometry(
                    &geometry,
                    self.brush(color),
                    width,
                    self.stroke_style(cap),
                )
            },
            Ok(None) => {}
            Err(_) => self.failed.set(true),
        }
    }

    pub fn fill_path(&self, path: &Path, color: Color) {
        match self.geometry(path, true) {
            // SAFETY: as in `fill_rect`.
            Ok(Some(geometry)) => unsafe {
                self.target.FillGeometry(&geometry, self.brush(color), None)
            },
            Ok(None) => {}
            Err(_) => self.failed.set(true),
        }
    }

    fn geometry(&self, path: &Path, filled: bool) -> Result<Option<ID2D1PathGeometry>> {
        if !path.segs.iter().any(|s| !matches!(s, Seg::Move(_))) {
            return Ok(None);
        }
        let begin = if filled {
            D2D1_FIGURE_BEGIN_FILLED
        } else {
            D2D1_FIGURE_BEGIN_HOLLOW
        };
        // SAFETY: the sink is used between Open and Close only, and every
        // BeginFigure is matched by one EndFigure.
        unsafe {
            let geometry = self.gfx.d2d.CreatePathGeometry()?;
            let sink = geometry.Open()?;
            // SVG even-odd fill, including the holes in the OpenAI mark.
            sink.SetFillMode(D2D1_FILL_MODE_ALTERNATE);
            let mut open = false;
            for seg in &path.segs {
                match *seg {
                    Seg::Move(p) => {
                        if open {
                            sink.EndFigure(D2D1_FIGURE_END_OPEN);
                        }
                        sink.BeginFigure(d2d_point(p), begin);
                        open = true;
                    }
                    // A segment before the first `Move` has no start point.
                    _ if !open => {}
                    Seg::Line(p) => sink.AddLine(d2d_point(p)),
                    Seg::Arc {
                        to,
                        r,
                        large,
                        clockwise,
                    } => sink.AddArc(&D2D1_ARC_SEGMENT {
                        point: d2d_point(to),
                        size: D2D_SIZE_F {
                            width: r,
                            height: r,
                        },
                        rotationAngle: 0.0,
                        sweepDirection: if clockwise {
                            D2D1_SWEEP_DIRECTION_CLOCKWISE
                        } else {
                            D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE
                        },
                        arcSize: if large {
                            D2D1_ARC_SIZE_LARGE
                        } else {
                            D2D1_ARC_SIZE_SMALL
                        },
                    }),
                    Seg::Cubic(c1, c2, to) => sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: d2d_point(c1),
                        point2: d2d_point(c2),
                        point3: d2d_point(to),
                    }),
                    Seg::Close => {
                        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                        open = false;
                    }
                }
            }
            if open {
                sink.EndFigure(D2D1_FIGURE_END_OPEN);
            }
            sink.Close()?;
            Ok(Some(geometry))
        }
    }

    /// Width of one line of text in pixels.
    pub fn measure(&self, text: &str, style: &TextStyle) -> f32 {
        self.gfx.measure(text, style)
    }

    /// Draw one line inside `rect`: vertically centred on the glyphs (not on
    /// the line box, so mixed Latin / Hangul lines share a baseline),
    /// aligned horizontally, cut with an ellipsis when too wide. Returns the
    /// width of the full, uncut text.
    pub fn text(&self, text: &str, rect: Rect, align: Align, style: &TextStyle) -> f32 {
        if text.is_empty() || rect.w <= 0.0 {
            return 0.0;
        }
        let baseline = Fonts::baseline_for(rect.cy(), style.size);
        self.text_on_baseline(text, rect.x, rect.w, baseline, align, style)
    }

    /// Like [`Canvas::text`] with an explicit baseline.
    pub fn text_on_baseline(
        &self,
        text: &str,
        x: f32,
        width: f32,
        baseline: f32,
        align: Align,
        style: &TextStyle,
    ) -> f32 {
        let full = self.measure(text, style);
        match self.gfx.fonts.line(text, style, Some(width), align) {
            Ok(line) => {
                let origin = D2D_POINT_2F {
                    x,
                    y: baseline - line.baseline,
                };
                // SAFETY: as in `fill_rect`.
                unsafe {
                    self.target.DrawTextLayout(
                        origin,
                        &line.layout,
                        self.brush(style.color),
                        D2D1_DRAW_TEXT_OPTIONS_NONE,
                    )
                };
            }
            Err(_) => self.failed.set(true),
        }
        full
    }

    /// Restrict drawing to `rect` until [`Canvas::pop_clip`].
    pub fn push_clip(&self, rect: Rect) {
        // SAFETY: as in `fill_rect`; callers pair this with `pop_clip`.
        unsafe {
            self.target
                .PushAxisAlignedClip(&d2d_rect(rect), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE)
        };
    }

    pub fn pop_clip(&self) {
        // SAFETY: pairs with `push_clip`.
        unsafe { self.target.PopAxisAlignedClip() };
    }
}

fn d2d_color(c: Color) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: c.r,
        g: c.g,
        b: c.b,
        a: c.a,
    }
}

fn d2d_point(p: Point) -> D2D_POINT_2F {
    D2D_POINT_2F { x: p.x, y: p.y }
}

fn d2d_rect(r: Rect) -> D2D_RECT_F {
    D2D_RECT_F {
        left: r.x,
        top: r.y,
        right: r.right(),
        bottom: r.bottom(),
    }
}
