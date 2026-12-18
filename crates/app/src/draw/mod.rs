//! Painting a [`Board`] through `gfx`.
//!
//! Everything shown comes from the board: arcs, ticks, ranks and every
//! string are the core's. This module only decides where the ink goes.

pub mod glyph;
mod hover;
pub mod model;
mod panel;
mod parts;
mod rail;
mod ring;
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
    pub board: &'a Board,
    /// The clock the board was built with (reset stamps, footer times).
    pub clock: LocalClock,
    /// When the next poll is due; the scheduler's knowledge.
    pub next_poll: Option<EpochSecs>,
    pub palette: Palette,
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
    let l = layout::rail(scene.board, scale);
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
    let Some(account) = scene.board.accounts.get(index) else {
        return Ok(None);
    };
    let l = layout::hover_card(scale);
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
    let l = layout::panel(scene.board, scale);
    let mut surface = surface_for(gfx, l.size)?;
    surface.draw(gfx, |canvas| panel::paint(canvas, scene, &l, state))?;
    shadow(&mut surface, l.body, l.radius, l.scale, &scene.palette);
    Ok((surface, l))
}

/// Render the notification-area icon at `size` x `size` pixels (no shadow).
pub fn tray_surface(gfx: &Gfx, mark: &TrayMark, size: u32) -> Result<Surface> {
    let size = size.clamp(8, 256);
    let mut surface = Surface::new(gfx, size, size)?;
    surface.draw(gfx, |canvas| tray::paint(canvas, mark, size as f32))?;
    Ok(surface)
}
