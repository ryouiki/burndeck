//! Painting a [`Board`] through `gfx`.
//!
//! Everything shown comes from the board: arcs, ticks, ranks and every
//! string are the core's. This module only decides where the ink goes.

pub mod glyph;
mod hover;
pub mod logo;
pub mod model;
mod panel;
pub(crate) mod parts;
pub(crate) mod rail;
pub(crate) mod ring;
mod tray;

pub use tray::TrayMark;

use burndeck_core::{Board, EpochSecs, LocalClock};

use crate::geom::{Rect, Size};
use crate::gfx::{drop_shadow, Gfx, Result, Shadow, Surface};
use crate::layout::{
    self, Hit, HoverHit, HoverLayout, PanelLayout, RailLayout, SHADOW_BLUR, SHADOW_OFFSET_Y,
};
use crate::theme::Palette;

/// What to draw: the board and the little the board does not know.
#[derive(Debug, Clone, Copy)]
pub struct Scene<'a> {
    pub display: layout::DisplayPrefs,
    pub board: &'a Board,
    /// The clock the board was built with (reset stamps, footer times).
    pub clock: LocalClock,
    /// When the next poll is due; the scheduler's knowledge.
    pub next_poll: Option<EpochSecs>,
    pub palette: Palette,
    pub refreshing: bool,
    pub retry_minutes: Option<i64>,
}

impl Scene<'_> {
    /// Count the full board, including accounts outside the visible page.
    fn multi_provider(&self, provider: burndeck_core::Provider) -> bool {
        self.board
            .accounts
            .iter()
            .filter(|a| a.provider == provider)
            .nth(1)
            .is_some()
    }
}

/// Transient interaction state of the rail or the panel.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ViewState {
    /// What the mouse is over.
    pub hover: Hit,
    /// Hovered or expanded: the surface is drawn at 97 % instead of 88 %.
    pub active: bool,
    /// The pin toggle is on.
    pub pinned: bool,
    /// Ghost (click-through) mode is on.
    pub ghost: bool,
}

fn surface_for(gfx: &Gfx, size: Size) -> Result<Surface> {
    Surface::new(gfx, size.w, size.h)
}

fn shadow(surface: &mut Surface, body: Rect, radius: f32, scale: f32, palette: &Palette) {
    let (width, height) = (surface.width(), surface.height());
    drop_shadow(
        surface.pixels_mut(),
        width,
        height,
        body,
        radius,
        Shadow {
            offset_y: SHADOW_OFFSET_Y * scale,
            blur: SHADOW_BLUR * scale,
            alpha: palette.shadow_alpha,
        },
    );
}

/// Render the collapsed rail.
pub fn rail_surface(
    gfx: &Gfx,
    scene: &Scene<'_>,
    scale: f32,
    state: &ViewState,
) -> Result<(Surface, RailLayout)> {
    let l = layout::rail_with(
        scene.board,
        scale,
        layout::Limits::SURFACE,
        0,
        scene.display,
    );
    paint_rail(gfx, scene, l, state)
}

pub(crate) fn paint_rail(
    gfx: &Gfx,
    scene: &Scene<'_>,
    l: RailLayout,
    state: &ViewState,
) -> Result<(Surface, RailLayout)> {
    let mut surface = surface_for(gfx, l.size)?;
    surface.draw(gfx, |canvas| rail::paint(canvas, scene, &l, state, true))?;
    shadow(&mut surface, l.body, l.radius, l.scale, &scene.palette);
    Ok((surface, l))
}

/// Render the hover card of account `index`. `None` when the board has no
/// such account.
pub fn hover_surface(
    gfx: &Gfx,
    scene: &Scene<'_>,
    index: usize,
    scale: f32,
    hover: HoverHit,
) -> Result<Option<(Surface, HoverLayout)>> {
    hover_in(gfx, scene, index, scale, hover, layout::Limits::SURFACE, 0)
}

pub(crate) fn hover_in(
    gfx: &Gfx,
    scene: &Scene<'_>,
    index: usize,
    scale: f32,
    hover: HoverHit,
    limits: layout::Limits,
    scroll: usize,
) -> Result<Option<(Surface, HoverLayout)>> {
    let Some(account) = scene.board.accounts.get(index) else {
        return Ok(None);
    };
    let mut l = layout::hover_in(scale, account.extras.len(), limits, scroll);
    if account.short.is_none() {
        l.omit_short();
    }
    let mut surface = surface_for(gfx, l.size)?;
    surface.draw(gfx, |canvas| {
        hover::paint(canvas, scene, account, &l, hover)
    })?;
    shadow(&mut surface, l.body, l.radius, l.scale, &scene.palette);
    Ok(Some((surface, l)))
}

/// Render the expanded panel.
pub fn panel_surface(
    gfx: &Gfx,
    scene: &Scene<'_>,
    scale: f32,
    state: &ViewState,
) -> Result<(Surface, PanelLayout)> {
    let limits = layout::Limits::SURFACE;
    let rail = layout::rail_with(scene.board, scale, limits, 0, scene.display);
    paint_panel(
        gfx,
        scene,
        layout::panel_in(scene.board, rail, limits, 0),
        state,
    )
}

pub(crate) fn paint_panel(
    gfx: &Gfx,
    scene: &Scene<'_>,
    l: PanelLayout,
    state: &ViewState,
) -> Result<(Surface, PanelLayout)> {
    let mut surface = surface_for(gfx, l.size)?;
    surface.draw(gfx, |canvas| panel::paint(canvas, scene, &l, state))?;
    shadow(&mut surface, l.body, l.radius, l.scale, &scene.palette);
    Ok((surface, l))
}

/// A small, independently allocated fallback. No stale account hit targets.
pub(crate) fn error_rail(
    gfx: &Gfx,
    scene: &Scene<'_>,
    scale: f32,
) -> Result<(Surface, RailLayout)> {
    let empty = Board {
        accounts: Vec::new(),
        capsule: None,
        next: None,
        last_updated: None,
        generated_at: scene.board.generated_at,
    };
    let l = layout::rail(&empty, scale.min(1.0));
    let mut surface = surface_for(gfx, l.size)?;
    surface.draw(gfx, |canvas| {
        let ink = parts::Ink {
            p: &scene.palette,
            s: l.scale,
        };
        parts::body(canvas, &ink, l.body, l.radius, 1.0);
        canvas.text(
            "표시 오류 · 다시 시도",
            l.capsule,
            crate::gfx::Align::Center,
            &ink.body(ink.p.fg),
        );
    })?;
    Ok((surface, l))
}

/// Render the notification-area icon at `size` x `size` pixels (no shadow).
pub fn tray_surface(gfx: &Gfx, mark: &TrayMark, size: u32) -> Result<Surface> {
    let size = size.clamp(8, 256);
    let mut surface = Surface::new(gfx, size, size)?;
    // Keep the provider logo and pace indicator whenever there is live data.
    // Hosts without the executable resource still get the idle dash.
    if mark.next.is_none() && !mark.behind && surface.draw_app_icon().is_ok() {
        return Ok(surface);
    }
    surface.draw(gfx, |canvas| tray::paint(canvas, mark, size as f32))?;
    Ok(surface)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::{self, Variant};

    #[test]
    fn only_shared_providers_show_initials_in_rings_and_chips() {
        let gfx = Gfx::new().unwrap();
        let board = demo::board(Variant::Mockup);
        let render = |board: &Board, index| {
            let scene = Scene {
                display: Default::default(),
                board,
                clock: demo::CLOCK,
                next_poll: None,
                palette: Palette::dark(),
                refreshing: false,
                retry_minutes: None,
            };
            let rail = rail_surface(&gfx, &scene, 1.0, &ViewState::default())
                .unwrap()
                .0;
            let card = hover_surface(&gfx, &scene, index, 1.0, HoverHit::None)
                .unwrap()
                .unwrap()
                .0;
            (rail, card)
        };
        for (index, account) in board.accounts.iter().enumerate() {
            let mut changed = board.clone();
            changed.accounts[index].initial = "Z".into();
            let (rail, card) = render(&board, index);
            let (other_rail, other_card) = render(&changed, index);
            let shared = matches!(
                account.provider,
                burndeck_core::Provider::Claude | burndeck_core::Provider::Gemini
            );
            assert_eq!(
                rail.pixels() != other_rail.pixels(),
                shared,
                "{}",
                account.id
            );
            assert_eq!(
                card.pixels() != other_card.pixels(),
                shared,
                "{}",
                account.id
            );
        }
    }
}
