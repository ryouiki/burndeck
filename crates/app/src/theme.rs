//! Colours of the rail (docs/design/spec-b-edge-rail.md, "STYLE").
//!
//! The rings are monochrome by default and colour means action: amber is
//! "burn this now", violet is "locked / over pace", green marks a finished
//! quota and red only ever marks a missing sign-in.

use burndeck_core::Provider;

/// Surface opacity while the rail is idle.
pub const SURFACE_ALPHA_IDLE: f32 = 0.88;
/// Surface opacity while hovered or expanded.
pub const SURFACE_ALPHA_ACTIVE: f32 = 0.97;
/// Alpha of a provider chip's background (initials have separate ink).
pub const CHIP_ALPHA: f32 = 0.22;

/// Straight (non-premultiplied) sRGB colour, components `0.0..=1.0`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    pub const TRANSPARENT: Color = Color::rgba(0, 0, 0, 0.0);

    /// `0xRRGGBB`, opaque.
    pub const fn hex(rgb: u32) -> Color {
        Color::rgba((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8, 1.0)
    }

    pub const fn rgba(r: u8, g: u8, b: u8, a: f32) -> Color {
        Color {
            r: r as f32 / 255.0,
            g: g as f32 / 255.0,
            b: b as f32 / 255.0,
            a,
        }
    }

    /// The same colour with another alpha.
    pub const fn with_alpha(self, a: f32) -> Color {
        Color { a, ..self }
    }

    /// The same colour with its alpha multiplied by `k`.
    pub fn faded(self, k: f32) -> Color {
        Color {
            a: self.a * k,
            ..self
        }
    }

    /// `#RRGGBB` or `RRGGBB`.
    pub fn parse_hex(text: &str) -> Option<Color> {
        let digits = text.strip_prefix('#').unwrap_or(text);
        if digits.len() != 6 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        u32::from_str_radix(digits, 16).ok().map(Color::hex)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeKind {
    #[default]
    Dark,
    Light,
}

impl ThemeKind {
    pub fn parse(text: &str) -> Option<ThemeKind> {
        match text.to_ascii_lowercase().as_str() {
            "dark" => Some(ThemeKind::Dark),
            "light" => Some(ThemeKind::Light),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            ThemeKind::Dark => "dark",
            ThemeKind::Light => "light",
        }
    }
}

/// One theme's colours.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    pub kind: ThemeKind,
    /// Surface colour without alpha; see [`Palette::surface`].
    pub surface_rgb: Color,
    /// 1 px outline of the rail, cards and the panel.
    pub border: Color,
    /// Capsule outline, separators, button outlines.
    pub border_strong: Color,
    /// Fill behind a hovered ring or button.
    pub hover: Color,
    pub fg: Color,
    pub muted: Color,
    /// Empty part of a ring or bar.
    pub track: Color,
    /// Surplus ("burn now"). Always drawn segmented.
    pub amber: Color,
    /// Text on an amber badge.
    pub on_amber: Color,
    /// Locked / over pace. Always drawn solid.
    pub violet: Color,
    /// Quota used up: the goal state.
    pub green: Color,
    /// Glyph on a green badge.
    pub on_green: Color,
    /// Sign-in needed. Never used for high usage.
    pub red: Color,
    /// Opacity of the drop shadow at its darkest.
    pub shadow_alpha: f32,
    claude: Color,
    codex: Color,
    gemini: Color,
    grok: Color,
}

impl Palette {
    pub const fn dark() -> Palette {
        Palette {
            kind: ThemeKind::Dark,
            surface_rgb: Color::hex(0x1C1C1E),
            border: Color::rgba(255, 255, 255, 0.08),
            border_strong: Color::rgba(255, 255, 255, 0.16),
            hover: Color::rgba(255, 255, 255, 0.07),
            fg: Color::hex(0xF2F2F3),
            muted: Color::hex(0xBCBCC5),
            track: Color::rgba(255, 255, 255, 0.14),
            amber: Color::hex(0xFFB224),
            on_amber: Color::hex(0x3A2400),
            violet: Color::hex(0xC7B6FF),
            green: Color::hex(0x46D39A),
            on_green: Color::hex(0x06301F),
            red: Color::hex(0xFF5D5D),
            shadow_alpha: 0.35,
            claude: Color::hex(0xD98B66),
            codex: Color::hex(0x4DB6AC),
            gemini: Color::hex(0x5AA9FF),
            grok: Color::hex(0xC4C7CE),
        }
    }

    pub const fn light() -> Palette {
        Palette {
            kind: ThemeKind::Light,
            surface_rgb: Color::hex(0xFAFAFB),
            border: Color::rgba(0, 0, 0, 0.08),
            border_strong: Color::rgba(0, 0, 0, 0.16),
            hover: Color::rgba(0, 0, 0, 0.05),
            fg: Color::hex(0x1B1B1F),
            muted: Color::hex(0x50505A),
            track: Color::rgba(0, 0, 0, 0.12),
            amber: Color::hex(0x874A00),
            on_amber: Color::hex(0xFFFFFF),
            violet: Color::hex(0x5935C0),
            green: Color::hex(0x006647),
            on_green: Color::hex(0xFFFFFF),
            red: Color::hex(0xD92D20),
            shadow_alpha: 0.12,
            claude: Color::hex(0xB5623A),
            codex: Color::hex(0x0F8F78),
            gemini: Color::hex(0x2F6FE4),
            grok: Color::hex(0x4A4D55),
        }
    }

    pub const fn get(kind: ThemeKind) -> Palette {
        match kind {
            ThemeKind::Dark => Palette::dark(),
            ThemeKind::Light => Palette::light(),
        }
    }

    /// The translucent surface at `alpha` ([`SURFACE_ALPHA_IDLE`] or
    /// [`SURFACE_ALPHA_ACTIVE`]).
    pub fn surface(&self, alpha: f32) -> Color {
        self.surface_rgb.with_alpha(alpha.clamp(0.0, 1.0))
    }

    /// The opaque surface colour: halos around ticks and badges.
    pub fn halo(&self) -> Color {
        self.surface_rgb
    }

    /// Hue used to tint a provider chip.
    pub fn provider(&self, provider: Provider) -> Color {
        match provider {
            Provider::Claude => self.claude,
            Provider::Codex => self.codex,
            Provider::Gemini => self.gemini,
            Provider::Grok => self.grok,
        }
    }

    /// Small initials need more contrast than the chip's tint provides.
    pub fn initial(&self, provider: Provider) -> Color {
        match (self.kind, provider) {
            (ThemeKind::Dark, Provider::Claude) => Color::hex(0xFFE0CB),
            (ThemeKind::Dark, Provider::Codex) => Color::hex(0xBBFFF1),
            (ThemeKind::Dark, Provider::Gemini) => Color::hex(0xD8EFFF),
            (ThemeKind::Light, Provider::Claude) => Color::hex(0x602000),
            (ThemeKind::Light, Provider::Codex) => Color::hex(0x00382D),
            (ThemeKind::Light, Provider::Gemini) => Color::hex(0x092F68),
            (_, Provider::Grok) => self.fg,
        }
    }

    /// Chip background of a provider.
    pub fn chip(&self, provider: Provider) -> Color {
        self.provider(provider).with_alpha(CHIP_ALPHA)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_colours() {
        let c = Color::hex(0xFFB224);
        assert_eq!((c.r, c.a), (1.0, 1.0));
        assert!((c.g - 178.0 / 255.0).abs() < 1e-6);
        assert!((c.b - 36.0 / 255.0).abs() < 1e-6);
        assert_eq!(Color::parse_hex("#FFB224"), Some(c));
        assert_eq!(Color::parse_hex("ffb224"), Some(c));
        assert_eq!(Color::parse_hex("#FFB22"), None);
        assert_eq!(Color::parse_hex("#GGGGGG"), None);
        assert_eq!(c.with_alpha(0.5).faded(0.5).a, 0.25);
    }

    #[test]
    fn small_text_contrasts_on_both_wallpapers() {
        fn blend(f: Color, b: Color) -> Color {
            let mix = |x: f32, y: f32| f.a * x + (1.0 - f.a) * y;
            Color {
                r: mix(f.r, b.r),
                g: mix(f.g, b.g),
                b: mix(f.b, b.b),
                a: 1.0,
            }
        }
        fn luminance(c: Color) -> f32 {
            let linear = |x: f32| {
                if x <= 0.04045 {
                    x / 12.92
                } else {
                    ((x + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * linear(c.r) + 0.7152 * linear(c.g) + 0.0722 * linear(c.b)
        }
        let check = |ink, bg| {
            let (a, b) = (luminance(ink), luminance(bg));
            let ratio = (a.max(b) + 0.05) / (a.min(b) + 0.05);
            assert!(ratio >= 4.5, "{ink:?} on {bg:?}: {ratio}");
        };
        for p in [Palette::dark(), Palette::light()] {
            for back in [Color::hex(0), Color::hex(0xffffff)] {
                for alpha in [SURFACE_ALPHA_IDLE, SURFACE_ALPHA_ACTIVE] {
                    let bg = blend(p.surface(alpha), back);
                    for color in [p.fg, p.muted, p.amber, p.violet, p.green] {
                        check(color, bg);
                    }
                    for provider in [
                        Provider::Claude,
                        Provider::Codex,
                        Provider::Grok,
                        Provider::Gemini,
                    ] {
                        check(p.initial(provider), blend(p.chip(provider), bg));
                    }
                }
            }
            check(p.on_amber, p.amber);
        }
    }

    #[test]
    fn palettes_follow_the_spec() {
        let d = Palette::dark();
        let l = Palette::light();
        assert_eq!(d.fg, Color::hex(0xF2F2F3));
        assert_eq!(l.fg, Color::hex(0x1B1B1F));
        assert_eq!(d.amber, Color::hex(0xFFB224));
        assert_eq!(l.amber, Color::hex(0x874A00));
        assert_eq!(d.violet, Color::hex(0xC7B6FF));
        assert_eq!(l.violet, Color::hex(0x5935C0));
        assert_eq!(d.provider(Provider::Claude), Color::hex(0xD98B66));
        assert_eq!(l.provider(Provider::Grok), Color::hex(0x4A4D55));
        assert_eq!(d.chip(Provider::Gemini).a, CHIP_ALPHA);
        assert_eq!(d.surface(SURFACE_ALPHA_IDLE).a, 0.88);
        assert_eq!(l.surface(SURFACE_ALPHA_ACTIVE).a, 0.97);
        assert_eq!(d.surface(2.0).a, 1.0);
        assert_eq!(Palette::get(ThemeKind::Light), l);
        assert_eq!(ThemeKind::parse("Light"), Some(ThemeKind::Light));
        assert_eq!(ThemeKind::parse("sepia"), None);
    }
}
