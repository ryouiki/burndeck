//! Offscreen rendering of a view into a bitmap: what `--render-png` saves
//! and what the render tests look at.

use burndeck_core::{Board, EpochSecs, LocalClock};

use crate::draw::{self, Scene, ViewState};
use crate::gfx::{Bitmap, Gfx, GfxError, Result};
use crate::layout::{self, Hit, HoverHit};
use crate::theme::{Color, Palette, ThemeKind};

/// Which surface to render.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    /// The collapsed rail.
    Rail,
    /// The rail with one ring hovered and its card underneath.
    Hover,
    /// The expanded panel.
    Panel,
    Settings,
    SettingsDisplay,
    RailSlim,
}

impl View {
    pub const ALL: [View; 6] = [
        View::Rail,
        View::Hover,
        View::Panel,
        View::Settings,
        View::SettingsDisplay,
        View::RailSlim,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            View::Rail => "rail",
            View::Hover => "hover",
            View::Panel => "panel",
            View::Settings => "settings",
            View::SettingsDisplay => "settings-display",
            View::RailSlim => "rail-slim",
        }
    }

    pub fn parse(text: &str) -> Option<View> {
        let text = text.to_ascii_lowercase();
        View::ALL.into_iter().find(|v| v.as_str() == text)
    }
}

/// What the translucent result is flattened onto.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Backdrop {
    /// Keep the alpha channel.
    None,
    Solid(Color),
    /// A busy synthetic wallpaper, for judging translucency and halos.
    Wallpaper,
}

impl Backdrop {
    /// `none`, `grey`, `light`, `dark`, `wallpaper` or `#RRGGBB`.
    pub fn parse(text: &str) -> Option<Backdrop> {
        match text.to_ascii_lowercase().as_str() {
            "none" => Some(Backdrop::None),
            "grey" | "gray" => Some(Backdrop::Solid(Color::hex(0x808080))),
            "light" => Some(Backdrop::Solid(Color::hex(0xE8E9EE))),
            "dark" => Some(Backdrop::Solid(Color::hex(0x0E0F12))),
            "wallpaper" => Some(Backdrop::Wallpaper),
            _ => Color::parse_hex(text).map(Backdrop::Solid),
        }
    }
}

/// Everything one offscreen render needs.
#[derive(Debug, Clone, Copy)]
pub struct Request<'a> {
    pub board: &'a Board,
    pub clock: LocalClock,
    pub next_poll: Option<EpochSecs>,
    pub view: View,
    pub theme: ThemeKind,
    pub scale: f32,
    /// The hovered account: the card's subject in [`View::Hover`], a
    /// highlighted ring in the other views.
    pub hover: Option<usize>,
    /// Draw the rail in its hovered / expanded opacity.
    pub active: bool,
    pub pinned: bool,
    pub ghost: bool,
    pub backdrop: Backdrop,
}

/// A deterministic "busy desktop": a diagonal colour sweep with a bright
/// window edge, dark text-like stripes and a checker, so thin tracks and
/// dotted textures are tested against light, dark and high-contrast areas.
pub fn wallpaper(x: u32, y: u32) -> Color {
    let (fx, fy) = (x as f32, y as f32);
    let t = ((fx * 0.0016 + fy * 0.0011) % 1.0).abs();
    let mut r = 0.16 + 0.62 * t;
    let mut g = 0.34 + 0.30 * (1.0 - (2.0 * t - 1.0).abs());
    let mut b = 0.78 - 0.50 * t;
    // A white "window" across the middle band with dark lines of text.
    let band = (y / 46) % 3;
    if band == 1 {
        let line = y % 46;
        let text_row = line % 9 < 3 && !(x / 7).is_multiple_of(5);
        let v = if text_row { 0.18 } else { 0.96 };
        (r, g, b) = (v, v, v);
    } else if ((x / 24) + (y / 24)).is_multiple_of(2) {
        r *= 0.86;
        g *= 0.86;
        b *= 0.86;
    }
    Color { r, g, b, a: 1.0 }
}

/// Render `request` into a bitmap.
pub fn render(gfx: &Gfx, request: &Request<'_>) -> Result<Bitmap> {
    render_with_display(gfx, request, Default::default())
}

/// Render a settings preview using the same display preferences as the rail.
pub fn render_with_display(
    gfx: &Gfx,
    request: &Request<'_>,
    display: layout::DisplayPrefs,
) -> Result<Bitmap> {
    let mut display = display;
    if request.view == View::RailSlim {
        display.density = burndeck_core::RailDensity::Slim;
    }
    let scene = Scene {
        display,
        board: request.board,
        clock: request.clock,
        next_poll: request.next_poll,
        refreshing: false,
        retry_minutes: None,
        palette: Palette::get(request.theme),
    };
    let hover = request.hover.filter(|&i| i < request.board.accounts.len());
    let state = ViewState {
        hover: hover.map_or(Hit::None, Hit::Ring),
        active: request.active,
        pinned: request.pinned,
        ghost: request.ghost,
    };
    let bitmap = match request.view {
        View::Settings | View::SettingsDisplay => crate::ui::settings::render(
            gfx,
            &scene,
            request.scale,
            request.view == View::SettingsDisplay,
            hover,
        )?,
        View::Rail | View::RailSlim => draw::rail_surface(gfx, &scene, request.scale, &state)?
            .0
            .to_bitmap(),
        View::Panel => draw::panel_surface(gfx, &scene, request.scale, &state)?
            .0
            .to_bitmap(),
        View::Hover => {
            let index = hover
                .or(request.board.next)
                .or(if request.board.accounts.is_empty() {
                    None
                } else {
                    Some(0)
                })
                .ok_or_else(|| GfxError::new("the board has no account to hover"))?;
            let state = ViewState {
                hover: Hit::Ring(index),
                active: true,
                ..state
            };
            let (rail, rail_layout) = draw::rail_surface(gfx, &scene, request.scale, &state)?;
            let (card, card_layout) =
                draw::hover_surface(gfx, &scene, index, request.scale, HoverHit::None)?
                    .ok_or_else(|| GfxError::new("the board has no such account"))?;
            let (dx, dy) = layout::hover_offset(&rail_layout, &card_layout, index, false)
                .ok_or_else(|| GfxError::new("the rail has no such ring"))?;
            // Both surfaces on one sheet, the way the two windows sit on screen.
            let left = dx.min(0);
            let right = (dx + card.width() as i32).max(rail.width() as i32);
            let bottom = (dy + card.height() as i32).max(rail.height() as i32);
            let top = dy.min(0);
            let mut sheet = Bitmap::new((right - left) as u32, (bottom - top) as u32);
            sheet.blit_over(&card.to_bitmap(), dx - left, dy - top);
            sheet.blit_over(&rail.to_bitmap(), -left, -top);
            sheet
        }
    };
    Ok(match request.backdrop {
        Backdrop::None => bitmap,
        Backdrop::Solid(color) => bitmap.flattened(|_, _| color),
        Backdrop::Wallpaper => bitmap.flattened(wallpaper),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_parse() {
        for view in View::ALL {
            assert_eq!(View::parse(view.as_str()), Some(view));
        }
        assert_eq!(View::parse("PANEL"), Some(View::Panel));
        assert_eq!(View::parse("slim"), None);
        assert_eq!(Backdrop::parse("none"), Some(Backdrop::None));
        assert_eq!(Backdrop::parse("gray"), Backdrop::parse("grey"));
        assert_eq!(
            Backdrop::parse("#102030"),
            Some(Backdrop::Solid(Color::hex(0x102030)))
        );
        assert_eq!(Backdrop::parse("wallpaper"), Some(Backdrop::Wallpaper));
        assert_eq!(Backdrop::parse("plaid"), None);
    }

    fn request(board: &Board, view: View, theme: ThemeKind, scale: f32) -> Request<'_> {
        Request {
            board,
            clock: crate::demo::CLOCK,
            next_poll: None,
            view,
            theme,
            scale,
            hover: None,
            active: false,
            pinned: false,
            ghost: false,
            backdrop: Backdrop::None,
        }
    }

    fn alpha(bitmap: &Bitmap, x: f32, y: f32) -> u8 {
        bitmap.pixel(x as u32, y as u32)[3]
    }

    #[test]
    fn every_view_renders_for_every_demo_theme_and_scale() {
        use crate::demo::{self, Variant};

        let gfx = Gfx::new().expect("Direct2D and DirectWrite are available");
        for variant in Variant::ALL {
            let board = demo::board(variant);
            for theme in [ThemeKind::Dark, ThemeKind::Light] {
                for scale in [1.0, 1.25, 1.5, 2.0] {
                    let what = format!("{variant:?} {theme:?} {scale}");
                    let rail_layout = layout::rail(&board, scale);
                    let rail =
                        render(&gfx, &request(&board, View::Rail, theme, scale)).expect(&what);
                    assert_eq!(
                        (rail.width(), rail.height()),
                        (rail_layout.size.w, rail_layout.size.h)
                    );
                    let panel_layout = layout::panel(&board, scale);
                    let panel =
                        render(&gfx, &request(&board, View::Panel, theme, scale)).expect(&what);
                    assert_eq!(
                        (panel.width(), panel.height()),
                        (panel_layout.size.w, panel_layout.size.h)
                    );
                    let hover =
                        render(&gfx, &request(&board, View::Hover, theme, scale)).expect(&what);
                    assert!(
                        hover.height() > rail.height() && hover.width() >= rail.width(),
                        "{what}"
                    );

                    // The margin is transparent at the corners, the body has
                    // the idle surface alpha where nothing is drawn on it.
                    let body = rail_layout.body;
                    assert_eq!(rail.pixel(0, 0)[3], 0, "{what}");
                    assert_eq!(rail.pixel(rail.width() - 1, 0)[3], 0, "{what}");
                    let plain = alpha(&rail, body.x + 4.0 * scale, body.cy());
                    let idle = (crate::theme::SURFACE_ALPHA_IDLE * 255.0).round() as i32;
                    assert!(
                        (i32::from(plain) - idle).abs() <= 1,
                        "{what}: surface alpha {plain}"
                    );
                    // The rounded corner is cut away, the shadow falls below.
                    assert!(alpha(&rail, body.x + 1.0, body.y + 1.0) < 40, "{what}");
                    let below = alpha(&rail, body.cx(), body.bottom() + 6.0 * scale);
                    assert!(below > 0 && below < 128, "{what}: shadow alpha {below}");
                }
            }
        }
    }

    #[test]
    fn idle_opacity_and_display_modes_reach_the_rendered_surfaces() {
        use burndeck_core::{Dock, MetricDisplay, RailCaption, RailDensity};
        let gfx = Gfx::new().unwrap();
        let board = crate::demo::board(crate::demo::Variant::Mockup);
        let mut scene = Scene {
            display: Default::default(),
            board: &board,
            clock: crate::demo::CLOCK,
            next_poll: None,
            refreshing: false,
            retry_minutes: None,
            palette: Palette::get(ThemeKind::Dark),
        };
        let state = ViewState::default();
        for (density, side, opacity) in [
            (RailDensity::Standard, Some(Dock::Right), 60),
            (RailDensity::Slim, None, 73),
            (RailDensity::Capsule, Some(Dock::Left), 100),
        ] {
            scene.display.density = density;
            scene.display.side = side;
            scene.display.idle_opacity = opacity;
            scene.display.metric = MetricDisplay::Remaining;
            scene.display.caption = RailCaption::Percent;
            scene.display.show_rank_badges = false;
            let (surface, l) = draw::rail_surface(&gfx, &scene, 1.0, &state).unwrap();
            let plain = alpha(&surface.to_bitmap(), l.body.x + 4.0, l.body.cy());
            assert!((plain as f32 - opacity as f32 * 2.55).abs() < 1.1);
            draw::panel_surface(&gfx, &scene, 1.0, &state).unwrap();
            draw::hover_surface(&gfx, &scene, 1, 1.0, HoverHit::None)
                .unwrap()
                .unwrap();
        }
    }

    #[test]
    fn active_rail_is_more_opaque_and_backdrops_flatten() {
        let gfx = Gfx::new().expect("Direct2D and DirectWrite are available");
        let board = crate::demo::board(crate::demo::Variant::Mockup);
        let l = layout::rail(&board, 1.0);
        let mut req = request(&board, View::Rail, ThemeKind::Dark, 1.0);
        req.active = true;
        let active = render(&gfx, &req).unwrap();
        let expected = (crate::theme::SURFACE_ALPHA_ACTIVE * 255.0).round() as i32;
        let got = i32::from(alpha(&active, l.body.x + 4.0, l.body.cy()));
        assert!((got - expected).abs() <= 1, "{got}");

        req.backdrop = Backdrop::Solid(Color::hex(0x808080));
        let flat = render(&gfx, &req).unwrap();
        assert_eq!(flat.pixel(0, 0), [0x80, 0x80, 0x80, 255]);
        assert!(flat.pixels().as_chunks::<4>().0.iter().all(|p| p[3] == 255));

        // A hover index past the end falls back to the board's NEXT account.
        req.view = View::Hover;
        req.hover = Some(99);
        assert!(render(&gfx, &req).is_ok());
        // No account at all: nothing to hover.
        let empty = crate::demo::board_with_accounts(0);
        assert!(render(&gfx, &request(&empty, View::Hover, ThemeKind::Dark, 1.0)).is_err());
        assert!(render(&gfx, &request(&empty, View::Rail, ThemeKind::Dark, 1.0)).is_ok());
        assert!(render(&gfx, &request(&empty, View::Panel, ThemeKind::Light, 1.5)).is_ok());
    }

    #[test]
    fn rendering_is_deterministic_and_saves_as_png() {
        let gfx = Gfx::new().expect("Direct2D and DirectWrite are available");
        let board = crate::demo::board(crate::demo::Variant::Mockup);
        let req = request(&board, View::Panel, ThemeKind::Light, 1.25);
        let first = render(&gfx, &req).unwrap();
        let second = render(&gfx, &req).unwrap();
        assert_eq!(first, second);

        let path =
            std::env::temp_dir().join(format!("burndeck-render-test-{}.png", std::process::id()));
        first.save_png(&path).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
        // IHDR: width and height, big endian, at bytes 16..24.
        assert_eq!(
            u32::from_be_bytes(bytes[16..20].try_into().unwrap()),
            first.width()
        );
        assert_eq!(
            u32::from_be_bytes(bytes[20..24].try_into().unwrap()),
            first.height()
        );
    }

    #[test]
    fn small_surplus_survives_tick_halos_and_badges() {
        use crate::demo::{self, Variant};
        let gfx = Gfx::new().unwrap();
        for theme in [ThemeKind::Dark, ThemeKind::Light] {
            let amber = Palette::get(theme).amber;
            let pixel = [amber.b, amber.g, amber.r, 1.0].map(|c| (c * 255.0).round() as u8);
            let mut board = demo::board(Variant::Mockup);
            let panel = layout::panel(&board, 1.0);
            let bitmap = render(&gfx, &request(&board, View::Panel, theme, 1.0)).unwrap();
            let row = &panel.table_rows[4];
            let count = (row.long_bar.x as u32..row.long_bar.right() as u32)
                .filter(|&x| bitmap.pixel(x, row.long_bar.cy() as u32 - 7) == pixel)
                .count();
            assert!(count >= 2, "Gemini's bar needs amber ink at 100% ({count})");

            let l = layout::rail(&board, 2.0);
            let cell = &l.cells[1];
            let c = cell.ring.center();
            let b = cell.badge.center();
            assert!((b.x - c.x).hypot(b.y - c.y) > cell.badge.w / 2.0 + (19.0 + 1.25) * 2.0);
            let mut previous = None;
            for left in [145.0, 146.0, 147.0] {
                let w = board.accounts[1].long.as_mut().unwrap();
                w.used = Some(0.05);
                w.elapsed = Some(1.0 - left / 168.0);
                let rail = render(&gfx, &request(&board, View::Rail, theme, 2.0)).unwrap();
                let mut ring = Vec::new();
                for y in cell.ring.y as u32..cell.ring.bottom() as u32 {
                    for x in cell.ring.x as u32..cell.ring.right() as u32 {
                        if (x as f32 - c.x).hypot(y as f32 - c.y) <= 38.0 {
                            ring.push(rail.pixel(x, y));
                        }
                    }
                }
                assert!(ring.contains(&pixel));
                assert_ne!(previous.as_ref(), Some(&ring));
                previous = Some(ring);
            }
        }
    }

    #[test]
    fn passive_rows_and_the_error_rail_have_no_account_actions() {
        let gfx = Gfx::new().unwrap();
        let board = crate::demo::board(crate::demo::Variant::Mockup);
        let scene = Scene {
            display: Default::default(),
            board: &board,
            clock: crate::demo::CLOCK,
            next_poll: None,
            palette: Palette::dark(),
            refreshing: false,
            retry_minutes: None,
        };
        let paint = |hover| {
            draw::panel_surface(
                &gfx,
                &scene,
                1.0,
                &ViewState {
                    hover,
                    ..Default::default()
                },
            )
            .unwrap()
            .0
            .to_bitmap()
        };
        let idle = paint(Hit::None);
        assert!(idle == paint(Hit::QueueRow(1)));
        assert!(idle == paint(Hit::PanelRow(0)));
        let (s, l) = draw::error_rail(&gfx, &scene, 2.0).unwrap();
        assert!(s.width() < 300 && l.cells.is_empty());
    }

    // Private commit belongs to the whole process. Run just this test with
    // --release --ignored --nocapture, separately from other graphics tests.
    #[test]
    #[ignore = "requires an isolated process for private-byte measurements"]
    fn private_bytes_after_ten_cycles() {
        use crate::demo::{self, Variant};
        use crate::geom::IRect;
        use crate::win::Layer;

        fn private_bytes() -> u64 {
            let output = std::process::Command::new("powershell.exe")
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    &format!(
                        "(Get-Process -Id {}).PrivateMemorySize64",
                        std::process::id()
                    ),
                ])
                .output()
                .unwrap();
            assert!(output.status.success());
            String::from_utf8(output.stdout)
                .unwrap()
                .trim()
                .parse()
                .unwrap()
        }

        let gfx = Gfx::new().unwrap();
        let mut rail = Layer::create("burndeck.measure", "").unwrap();
        let mut card = Layer::create("burndeck.measure.card", "").unwrap();
        let (mut config, states) = demo::inputs(Variant::Ten);
        if std::env::var_os("BURNDECK_TEST_MANUAL").is_some() {
            for a in &mut config.accounts {
                a.manual = true;
            }
        }
        let board = burndeck_core::build_board(
            &config,
            &states,
            &Default::default(),
            demo::NOW,
            &demo::CLOCK,
        );
        let scene = Scene {
            display: Default::default(),
            board: &board,
            clock: demo::CLOCK,
            next_poll: Some(demo::NOW + 60),
            palette: Palette::dark(),
            refreshing: false,
            retry_minutes: None,
        };
        let collapsed = |layer: &mut Layer, state: &ViewState| {
            let (mut s, l) = draw::rail_surface(&gfx, &scene, 1.0, state).unwrap();
            layer
                .present(&mut s, IRect::from_rect(&l.body), 0, 0)
                .unwrap();
        };
        // Exercise both real layered-window uploads without showing a popup
        // or retaining a single capture in the test process.
        collapsed(&mut rail, &ViewState::default());
        let start = private_bytes();
        for i in 0..10 {
            collapsed(
                &mut rail,
                &ViewState {
                    hover: Hit::Ring(i),
                    active: true,
                    ..Default::default()
                },
            );
            {
                let (mut s, l) = draw::hover_surface(&gfx, &scene, i, 1.0, HoverHit::None)
                    .unwrap()
                    .unwrap();
                card.present(&mut s, IRect::from_rect(&l.body), 0, 0)
                    .unwrap();
            }
            {
                let (mut s, l) =
                    draw::panel_surface(&gfx, &scene, 1.0, &ViewState::default()).unwrap();
                rail.present(&mut s, IRect::from_rect(&l.body), 0, 0)
                    .unwrap();
            }
            collapsed(&mut rail, &ViewState::default());
        }
        let end = private_bytes();
        println!("96 DPI, ten accounts, private bytes: {start} -> {end}");
        assert!(end < 20_000_000, "{end} private bytes");
    }

    #[test]
    fn wallpaper_is_opaque_and_varied() {
        let samples: Vec<Color> = (0..40).map(|i| wallpaper(i * 37, i * 13)).collect();
        assert!(samples.iter().all(|c| c.a == 1.0));
        assert!(samples
            .iter()
            .all(|c| (0.0..=1.0).contains(&c.r) && (0.0..=1.0).contains(&c.g)));
        let brightest = samples.iter().map(|c| c.r + c.g + c.b).fold(0.0, f32::max);
        let darkest = samples.iter().map(|c| c.r + c.g + c.b).fold(9.0, f32::min);
        assert!(brightest - darkest > 1.0, "needs light and dark areas");
    }
}
