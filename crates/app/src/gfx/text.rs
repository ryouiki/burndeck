//! DirectWrite: font selection, fallback, tabular figures, single-line
//! layouts with ellipsis.

use std::cell::RefCell;

use windows::core::{w, Interface, PCWSTR};
use windows::Win32::Foundation::BOOL;
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory2, IDWriteFontCollection, IDWriteFontFallback,
    IDWriteInlineObject, IDWriteRenderingParams, IDWriteTextFormat, IDWriteTextLayout,
    IDWriteTextLayout1, IDWriteTextLayout2, IDWriteTypography, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_FEATURE, DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES, DWRITE_FONT_STRETCH_NORMAL,
    DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT, DWRITE_GRID_FIT_MODE_DEFAULT,
    DWRITE_LINE_SPACING_METHOD_UNIFORM, DWRITE_PIXEL_GEOMETRY_FLAT,
    DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_METRICS,
    DWRITE_TEXT_RANGE, DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER,
    DWRITE_UNICODE_RANGE, DWRITE_WORD_WRAPPING_NO_WRAP,
};

use super::Result;
use crate::theme::Color;

/// Latin and digits come from the first of these that is installed.
const BASE_FAMILIES: [PCWSTR; 3] = [
    w!("Segoe UI Variable Text"),
    w!("Segoe UI"),
    w!("Malgun Gothic"),
];
/// Hangul always comes from here, whatever the system's own fallback says.
const HANGUL_FAMILY: PCWSTR = w!("Malgun Gothic");
const LOCALE: PCWSTR = w!("ko-kr");

/// Where the glyphs' visual middle sits above the baseline, in em. Capital
/// letters and lining figures of Segoe UI are 0.70 em tall and Malgun Gothic
/// Hangul spans about -0.10..0.80 em, so one figure centres both.
const VISUAL_CENTER_EM: f32 = 0.35;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

/// Size in pixels, weight 100..900, tracking in em.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextStyle {
    pub size: f32,
    pub weight: u16,
    pub color: Color,
    pub tracking: f32,
}

impl TextStyle {
    pub const fn new(size: f32, weight: u16, color: Color) -> Self {
        TextStyle {
            size,
            weight,
            color,
            tracking: 0.0,
        }
    }

    pub const fn tracking(mut self, em: f32) -> Self {
        self.tracking = em;
        self
    }

    pub const fn color(mut self, color: Color) -> Self {
        self.color = color;
        self
    }
}

struct CachedFormat {
    size_bits: u32,
    weight: u16,
    format: IDWriteTextFormat,
    ellipsis: Option<IDWriteInlineObject>,
}

/// A laid-out line and where to put it.
pub(super) struct Line {
    pub layout: IDWriteTextLayout,
    /// Distance from the layout's top to the baseline.
    pub baseline: f32,
    pub width: f32,
}

pub(super) struct Fonts {
    dwrite: IDWriteFactory2,
    family: PCWSTR,
    family_name: &'static str,
    fallback: Option<IDWriteFontFallback>,
    typography: Option<IDWriteTypography>,
    formats: RefCell<Vec<CachedFormat>>,
}

impl Fonts {
    pub fn new() -> Result<Fonts> {
        // SAFETY: plain COM factory calls; every out pointer is a local.
        unsafe {
            let dwrite: IDWriteFactory2 = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let mut collection: Option<IDWriteFontCollection> = None;
            dwrite.GetSystemFontCollection(&mut collection, false)?;
            let names = ["Segoe UI Variable Text", "Segoe UI", "Malgun Gothic"];
            let mut picked = BASE_FAMILIES.len() - 1;
            if let Some(collection) = &collection {
                for (i, family) in BASE_FAMILIES.iter().enumerate() {
                    let mut index = 0u32;
                    let mut exists = BOOL(0);
                    if collection
                        .FindFamilyName(*family, &mut index, &mut exists)
                        .is_ok()
                        && exists.as_bool()
                    {
                        picked = i;
                        break;
                    }
                }
            }
            let fallback = Self::build_fallback(&dwrite).ok();
            let typography = Self::build_typography(&dwrite).ok();
            Ok(Fonts {
                dwrite,
                family: BASE_FAMILIES[picked],
                family_name: names[picked],
                fallback,
                typography,
                formats: RefCell::new(Vec::new()),
            })
        }
    }

    /// The family used for Latin text and digits.
    pub fn family_name(&self) -> &'static str {
        self.family_name
    }

    unsafe fn build_fallback(dwrite: &IDWriteFactory2) -> Result<IDWriteFontFallback> {
        let builder = dwrite.CreateFontFallbackBuilder()?;
        let ranges = [
            DWRITE_UNICODE_RANGE {
                first: 0x1100,
                last: 0x11FF,
            },
            DWRITE_UNICODE_RANGE {
                first: 0x3000,
                last: 0x303F,
            },
            DWRITE_UNICODE_RANGE {
                first: 0x3130,
                last: 0x318F,
            },
            DWRITE_UNICODE_RANGE {
                first: 0xA960,
                last: 0xA97F,
            },
            DWRITE_UNICODE_RANGE {
                first: 0xAC00,
                last: 0xD7FF,
            },
            DWRITE_UNICODE_RANGE {
                first: 0xFF00,
                last: 0xFFEF,
            },
        ];
        let targets = [HANGUL_FAMILY.as_ptr()];
        builder.AddMapping(&ranges, &targets, None, PCWSTR::null(), PCWSTR::null(), 1.0)?;
        if let Ok(system) = dwrite.GetSystemFontFallback() {
            builder.AddMappings(&system)?;
        }
        Ok(builder.CreateFontFallback()?)
    }

    unsafe fn build_typography(dwrite: &IDWriteFactory2) -> Result<IDWriteTypography> {
        let typography = dwrite.CreateTypography()?;
        typography.AddFontFeature(DWRITE_FONT_FEATURE {
            nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
            parameter: 1,
        })?;
        Ok(typography)
    }

    /// Grayscale rendering with vertical antialiasing: ClearType cannot be
    /// used on a per-pixel-alpha surface.
    pub fn rendering_params(&self) -> Result<IDWriteRenderingParams> {
        // SAFETY: plain COM call.
        unsafe {
            Ok(self
                .dwrite
                .CreateCustomRenderingParams(
                    1.8,
                    0.5,
                    0.5,
                    0.0,
                    DWRITE_PIXEL_GEOMETRY_FLAT,
                    DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC,
                    DWRITE_GRID_FIT_MODE_DEFAULT,
                )?
                .into())
        }
    }

    fn format(
        &self,
        size: f32,
        weight: u16,
    ) -> Result<(IDWriteTextFormat, Option<IDWriteInlineObject>)> {
        let size_bits = size.to_bits();
        let mut formats = self.formats.borrow_mut();
        if let Some(hit) = formats
            .iter()
            .find(|f| f.size_bits == size_bits && f.weight == weight)
        {
            return Ok((hit.format.clone(), hit.ellipsis.clone()));
        }
        // SAFETY: plain COM calls; `family` and `LOCALE` are static strings.
        let (format, ellipsis) = unsafe {
            let format = self.dwrite.CreateTextFormat(
                self.family,
                None,
                DWRITE_FONT_WEIGHT(i32::from(weight)),
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                LOCALE,
            )?;
            format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            let ellipsis = self.dwrite.CreateEllipsisTrimmingSign(&format).ok();
            (format, ellipsis)
        };
        // The cache stays tiny: a handful of sizes per scale factor.
        if formats.len() >= 64 {
            formats.clear();
        }
        formats.push(CachedFormat {
            size_bits,
            weight,
            format: format.clone(),
            ellipsis: ellipsis.clone(),
        });
        Ok((format, ellipsis))
    }

    /// One line of `text`. With `max_width`, the line is aligned inside that
    /// width and cut with an ellipsis when it does not fit.
    pub fn line(
        &self,
        text: &str,
        style: &TextStyle,
        max_width: Option<f32>,
        align: Align,
    ) -> Result<Line> {
        let size = style.size.max(1.0);
        let (format, ellipsis) = self.format(size, style.weight)?;
        let utf16: Vec<u16> = text.encode_utf16().collect();
        let line_height = (size * 1.6).ceil();
        let baseline = (size * 1.25).round();
        let range = DWRITE_TEXT_RANGE {
            startPosition: 0,
            length: utf16.len() as u32,
        };
        // SAFETY: plain COM calls on objects owned by this function; the
        // metrics struct is a local the callee fills in.
        unsafe {
            let layout = self.dwrite.CreateTextLayout(
                &utf16,
                &format,
                max_width.map_or(100_000.0, |w| w.max(0.0)),
                line_height,
            )?;
            layout.SetLineSpacing(DWRITE_LINE_SPACING_METHOD_UNIFORM, line_height, baseline)?;
            if let Some(typography) = &self.typography {
                layout.SetTypography(typography, range)?;
            }
            if let Some(fallback) = &self.fallback {
                if let Ok(layout2) = layout.cast::<IDWriteTextLayout2>() {
                    layout2.SetFontFallback(fallback)?;
                }
            }
            if style.tracking != 0.0 {
                if let Ok(layout1) = layout.cast::<IDWriteTextLayout1>() {
                    layout1.SetCharacterSpacing(0.0, style.tracking * size, 0.0, range)?;
                }
            }
            if max_width.is_some() {
                layout.SetTextAlignment(match align {
                    Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
                    Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                    Align::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
                })?;
                if let Some(sign) = &ellipsis {
                    let trimming = DWRITE_TRIMMING {
                        granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                        delimiter: 0,
                        delimiterCount: 0,
                    };
                    layout.SetTrimming(&trimming, sign)?;
                }
            }
            let mut metrics = DWRITE_TEXT_METRICS::default();
            layout.GetMetrics(&mut metrics)?;
            Ok(Line {
                layout,
                baseline,
                width: metrics.widthIncludingTrailingWhitespace,
            })
        }
    }

    /// The baseline for text of `size` centred on `center_y`, on a whole pixel.
    pub fn baseline_for(center_y: f32, size: f32) -> f32 {
        (center_y + size * VISUAL_CENTER_EM).round()
    }
}
