//! Where everything goes: pure functions from a board and a scale factor to
//! rectangles, plus hit-testing.
//!
//! All results are in physical pixels of the surface they describe, shadow
//! margin included, so they can be used directly as window-client
//! coordinates. Every design constant below is in 96-dpi units (the numbers
//! of docs/design/spec-b-edge-rail.md) and is rounded to whole pixels after
//! scaling, so edges stay sharp at 125 % and 150 %.
//!
//! Three surfaces exist: the collapsed rail ([`rail`]), the hover card
//! ([`hover_card`], its own popup) and the expanded panel ([`panel`], the
//! rail as header plus the burn order and the per-account table).

use burndeck_core::{Board, Dock, MetricDisplay, Rail, RailCaption, RailDensity};

/// Effective display settings shared by screen layout and offscreen rendering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DisplayPrefs {
    pub density: RailDensity,
    pub caption: RailCaption,
    pub metric: MetricDisplay,
    pub idle_opacity: u8,
    pub show_capsule: bool,
    pub show_rank_badges: bool,
    /// The edge occupied by a vertical strip, otherwise None.
    pub side: Option<Dock>,
}

impl From<&Rail> for DisplayPrefs {
    fn from(rail: &Rail) -> Self {
        Self {
            density: rail.density,
            caption: rail.caption,
            metric: rail.metric,
            idle_opacity: rail.idle_opacity,
            show_capsule: rail.show_capsule,
            show_rank_badges: rail.show_rank_badges,
            side: (rail.vertical_on_side && matches!(rail.dock, Dock::Left | Dock::Right))
                .then_some(rail.dock),
        }
    }
}

impl Default for DisplayPrefs {
    fn default() -> Self {
        Self::from(&Rail::default())
    }
}

impl DisplayPrefs {
    pub fn shows_capsule(self, has_accounts: bool) -> bool {
        self.show_capsule || self.density == RailDensity::Capsule || !has_accounts
    }

    pub fn idle_alpha(self) -> f32 {
        self.idle_opacity as f32 / 100.0
    }
    pub fn captions(self) -> bool {
        self.density == RailDensity::Standard && self.caption != RailCaption::Hidden
    }
}

use crate::geom::{IRect, Rect, Size};

/// Fit small displays and bound the bitmap including both shadow margins.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub width: f32,
    pub height: f32,
}

impl Limits {
    pub const SURFACE: Self = Self {
        width: crate::gfx::MAX_SURFACE_EDGE as f32,
        height: crate::gfx::MAX_SURFACE_EDGE as f32,
    };
    pub fn work(area: IRect) -> Self {
        Self {
            width: area.width() as f32,
            height: area.height() as f32,
        }
    }
    fn fit(self, scale: f32) -> (Px, Self) {
        let px = Px(normalize_scale(scale)
            .min(self.width / PANEL_MIN_W)
            .min(self.height / 360.0)
            .max(0.1));
        let max = Self::SURFACE.width - 2.0 * px.r(SHADOW_MARGIN_X) - 2.0;
        (
            px,
            Self {
                width: self.width.min(max),
                height: self.height.min(max),
            },
        )
    }
}

/// Height of the rail.
pub const RAIL_H: f32 = 56.0;
/// Corner radius of the rail and the panel.
pub const RADIUS: f32 = 16.0;
/// Corner radius of the capsule and of cards.
pub const CARD_RADIUS: f32 = 12.0;
/// Padding between the rail's edge and its content.
pub const RAIL_PAD: f32 = 8.0;
pub const CAPSULE_W: f32 = 160.0;
pub const CAPSULE_H: f32 = 40.0;
/// Space between the capsule and the first ring cell.
pub const CAPSULE_GAP: f32 = 8.0;
/// One account on the rail.
pub const CELL_W: f32 = 52.0;
/// The square a ring is drawn in: the mockup's 40 x 40 viewBox (ring radius
/// 15, stroke 4, time tick from radius 11 to 19).
pub const RING_BOX: f32 = 40.0;
/// Extra space between two provider groups; the separator sits in its middle.
pub const GROUP_GAP: f32 = 12.0;
/// Diameter of a rank badge.
pub const BADGE: f32 = 13.0;

pub const HOVER_W: f32 = 362.0;
pub const HOVER_H: f32 = 172.0;
/// Gap between the rail and its hover card.
pub const HOVER_GAP: f32 = 6.0;

/// The panel is never narrower than this, however few accounts there are.
pub const PANEL_MIN_W: f32 = 608.0;
/// Room for three ranks, three exclusion lines, headings, one row and the footer.
pub const PANEL_MIN_EXTENSION: f32 = 296.0;
pub const PANEL_PAD: f32 = 16.0;
pub const QUEUE_ROW_H: f32 = 28.0;
pub const TABLE_ROW_H: f32 = 36.0;
pub const FOOTER_H: f32 = 42.0;

/// Transparent margin around every surface that holds the drop shadow
/// (`0 8px 24px`): left / right, top, bottom.
pub const SHADOW_MARGIN_X: f32 = 24.0;
pub const SHADOW_MARGIN_TOP: f32 = 16.0;
pub const SHADOW_MARGIN_BOTTOM: f32 = 32.0;
pub const SHADOW_OFFSET_Y: f32 = 8.0;
pub const SHADOW_BLUR: f32 = 24.0;

/// Scale factors outside this range are clamped.
pub const MIN_SCALE: f32 = 0.5;
pub const MAX_SCALE: f32 = 4.0;

/// The four icon buttons of the panel footer, left to right.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FooterButton {
    Refresh,
    Pin,
    Ghost,
    Settings,
}

impl FooterButton {
    pub const ALL: [FooterButton; 4] = [
        FooterButton::Refresh,
        FooterButton::Pin,
        FooterButton::Ghost,
        FooterButton::Settings,
    ];
}

/// What lies under a point of the rail or the panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Hit {
    /// The transparent shadow margin: the click belongs to what is behind.
    #[default]
    None,
    /// The surface, but nothing in particular (drag handle, expand on click).
    Body,
    /// The NEXT capsule.
    Capsule,
    /// The rail cell of account `i` (index into `Board::accounts`).
    Ring(usize),
    /// A row of the burn order; the index is the account's.
    QueueRow(usize),
    /// A row of the per-account table.
    PanelRow(usize),
    FooterButton(FooterButton),
}

/// What lies under a point of the hover card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum HoverHit {
    #[default]
    None,
    Body,
    /// Primary action (refresh or settings for a manual account).
    Refresh,
}

/// Rounds design units to whole pixels at one scale factor.
#[derive(Debug, Clone, Copy)]
struct Px(f32);

impl Px {
    /// `v` design units in whole pixels.
    fn r(self, v: f32) -> f32 {
        (v * self.0).round()
    }

    /// A hairline: one pixel up to 149 %, two from 150 %.
    fn line(self) -> f32 {
        self.0.round().max(1.0)
    }
}

/// The scale factor actually used: finite and inside the supported range.
pub fn normalize_scale(scale: f32) -> f32 {
    if scale.is_finite() {
        scale.clamp(MIN_SCALE, MAX_SCALE)
    } else {
        1.0
    }
}

fn surface_size(body: &Rect, px: Px) -> Size {
    Size {
        w: (body.w + 2.0 * px.r(SHADOW_MARGIN_X)) as u32,
        h: (body.h + px.r(SHADOW_MARGIN_TOP) + px.r(SHADOW_MARGIN_BOTTOM)) as u32,
    }
}

/// Inside the rectangle with its corners rounded off.
fn in_rounded(rect: &Rect, radius: f32, x: f32, y: f32) -> bool {
    if !rect.contains(x, y) {
        return false;
    }
    let r = radius.min(rect.w / 2.0).min(rect.h / 2.0);
    let dx = (rect.x + r - x).max(x - (rect.right() - r)).max(0.0);
    let dy = (rect.y + r - y).max(y - (rect.bottom() - r)).max(0.0);
    dx * dx + dy * dy <= r * r
}

/// One account on the rail.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CellLayout {
    /// Index into `Board::accounts`.
    pub index: usize,
    /// The whole cell, full rail height: the hover / click target.
    pub cell: Rect,
    /// The square the ring is drawn in ([`RING_BOX`] scaled).
    pub ring: Rect,
    /// The caption line under the ring.
    pub caption: Rect,
    /// Rank badge / sign-in dot / done check, at the ring's upper right.
    pub badge: Rect,
}

/// The collapsed rail.
#[derive(Debug, Clone, PartialEq)]
pub struct RailLayout {
    pub side: Option<Dock>,
    pub scale: f32,
    /// Size of the surface, shadow margin included.
    pub size: Size,
    /// The visible rounded rail.
    pub body: Rect,
    pub radius: f32,
    pub capsule: Rect,
    /// Where the "지금" legend interrupts the capsule's top border.
    pub capsule_legend: Rect,
    pub capsule_chip: Rect,
    pub capsule_title: Rect,
    pub capsule_sub: Rect,
    pub cells: Vec<CellLayout>,
    /// Additional cells reachable with the wheel on a very large rail.
    pub overflow: usize,
    /// Hairlines between provider groups.
    pub separators: Vec<Rect>,
}

/// Lay out the collapsed rail: capsule, then one cell per account in board
/// order, with a separator wherever the provider changes. The width follows
/// the number of accounts, wrapping before the right edge.
pub fn rail(board: &Board, scale: f32) -> RailLayout {
    rail_in(board, scale, Limits::SURFACE, 0)
}

pub fn rail_in(board: &Board, scale: f32, limits: Limits, first: usize) -> RailLayout {
    rail_with(board, scale, limits, first, DisplayPrefs::default())
}

pub fn rail_with(
    board: &Board,
    scale: f32,
    limits: Limits,
    first: usize,
    prefs: DisplayPrefs,
) -> RailLayout {
    let compact = prefs.density != RailDensity::Standard;
    let vertical = prefs.side.is_some();
    let (mut px, limits) = limits.fit(scale);
    // Leave room for the full table beside a side-docked strip.
    if vertical {
        px.0 =
            px.0.min((limits.width - 2.0) / (PANEL_MIN_W + CAPSULE_W + 2.0 * RAIL_PAD))
                .max(0.1);
    }
    let origin_x = px.r(SHADOW_MARGIN_X);
    let origin_y = px.r(SHADOW_MARGIN_TOP);
    let height = px.r(if compact { 40.0 } else { RAIL_H });
    let pad = px.r(RAIL_PAD);
    let row_w = px.r(if compact { 136.0 } else { CAPSULE_W });
    let show_capsule = prefs.shows_capsule(!board.accounts.is_empty());
    let (capsule, capsule_legend, capsule_chip, capsule_title, capsule_sub) = if show_capsule {
        let cap_h = px.r(if compact { 32.0 } else { CAPSULE_H });

        let capsule = Rect::new(
            origin_x + pad,
            origin_y
                + if compact {
                    px.r(6.)
                } else {
                    ((height - cap_h) / 2.0).round()
                },
            row_w,
            cap_h,
        );
        // Reserve a full line even when the legend expands over the title
        // during refresh or when the wheel exposes overflow accounts.
        let capsule_legend = Rect::new(
            capsule.x + px.r(11.0),
            capsule.y - px.r(6.0),
            capsule.w - 2.0 * px.r(11.0),
            px.r(if compact { 11.0 } else { 12.0 }),
        );
        let content_top = capsule_legend.bottom() + px.r(1.);
        let chip = px.r(if compact { 20. } else { 22. });
        let capsule_chip = Rect::new(
            capsule.x + px.r(9.0),
            (capsule.y + ((capsule.h - chip) / 2.0).round()).max(content_top),
            chip,
            chip,
        );
        let text_x = capsule_chip.right() + px.r(7.0);
        let text_w = capsule.right() - px.r(9.0) - text_x;
        let capsule_title = Rect::new(
            text_x,
            content_top,
            text_w,
            px.r(if compact { 13.0 } else { 17.0 }),
        );
        let capsule_sub = Rect::new(
            text_x,
            capsule_title.bottom(),
            text_w,
            px.r(if compact { 11.0 } else { 13.0 }),
        );
        (
            capsule,
            capsule_legend,
            capsule_chip,
            capsule_title,
            capsule_sub,
        )
    } else {
        Default::default()
    };
    let cell_w = px.r(if compact { 38.0 } else { CELL_W });
    let ring = px.r(if compact { 28.0 } else { RING_BOX });
    let unit = ring / RING_BOX;
    let badge = BADGE * unit;
    let mut x = if show_capsule {
        capsule.right() + px.r(CAPSULE_GAP)
    } else {
        origin_x + pad
    };
    let mut y = origin_y;
    let mut right = origin_x + pad + if vertical || show_capsule { row_w } else { 0.0 };
    // Reserve room for the queue, footer and at least one table row.
    let max_rows = ((limits.height - px.r(PANEL_MIN_EXTENSION)) / height)
        .floor()
        .max(1.0);
    let mut cells = Vec::new();
    let mut separators = Vec::new();
    let first = first.min(board.accounts.len().saturating_sub(1));
    let capsule_only = prefs.density == RailDensity::Capsule;
    for (index, account) in board.accounts.iter().enumerate().skip(first) {
        if capsule_only {
            break;
        }
        let gap = if index != first && board.accounts[index - 1].provider != account.provider {
            px.r(GROUP_GAP)
        } else {
            0.0
        };
        if vertical {
            let advance = if show_capsule || !cells.is_empty() {
                height
            } else {
                0.0
            };
            if y + advance + height + gap > origin_y + limits.height {
                break;
            }
            x = origin_x + pad;
            y += advance;
            if gap > 0.0 {
                separators.push(Rect::new(
                    x,
                    y + ((gap - px.line()) / 2.0).floor(),
                    row_w,
                    px.line(),
                ));
                y += gap;
            }
        } else if x + gap + cell_w + pad > origin_x + limits.width {
            if y + height >= origin_y + max_rows * height {
                break;
            }
            x = origin_x + pad;
            y += height;
        } else if gap > 0.0 {
            let inset = px.r(12.0);
            separators.push(Rect::new(
                x + ((gap - px.line()) / 2.0).floor(),
                y + inset,
                px.line(),
                height - 2.0 * inset,
            ));
            x += gap;
        }
        let ring_y = if prefs.captions() {
            px.r(2.0)
        } else {
            ((height - ring) / 2.0).round()
        };
        let ring_rect = Rect::new(x + px.r(2.0), y + ring_y, ring, ring);
        cells.push(CellLayout {
            index,
            cell: Rect::new(x, y, if vertical { row_w } else { cell_w }, height),
            ring: ring_rect,
            caption: if prefs.captions() {
                Rect::new(x, y + px.r(42.0), cell_w, px.r(13.0))
            } else {
                Rect::default()
            },
            // The entire halo clears the outer tip of the time tick.
            badge: Rect::new(
                x + cell_w - badge,
                y + unit + if compact { px.r(3.0) } else { 0.0 },
                badge,
                badge,
            ),
        });
        x += cell_w;
        right = right.max(x);
    }
    let body = Rect::new(
        origin_x,
        origin_y,
        right + pad - origin_x,
        y + height - origin_y,
    );
    RailLayout {
        side: prefs.side,
        scale: px.0,
        size: surface_size(&body, px),
        body,
        radius: px.r(RADIUS),
        capsule,
        capsule_legend,
        capsule_chip,
        capsule_title,
        capsule_sub,
        overflow: if capsule_only {
            0
        } else {
            board.accounts.len() - cells.len()
        },
        cells,
        separators,
    }
}

impl RailLayout {
    /// Move the entire interactive strip together when expanding left/up.
    fn translate(&mut self, dx: f32, dy: f32) {
        for r in [
            &mut self.body,
            &mut self.capsule,
            &mut self.capsule_legend,
            &mut self.capsule_chip,
            &mut self.capsule_title,
            &mut self.capsule_sub,
        ]
        .into_iter()
        .chain(&mut self.separators)
        {
            *r = r.offset(dx, dy);
        }
        for c in &mut self.cells {
            for r in [&mut c.cell, &mut c.ring, &mut c.caption, &mut c.badge] {
                *r = r.offset(dx, dy);
            }
        }
    }

    /// What is under the surface pixel (`x`, `y`).
    pub fn hit(&self, x: f32, y: f32) -> Hit {
        if !in_rounded(&self.body, self.radius, x, y) {
            return Hit::None;
        }
        if self.capsule.contains(x, y) {
            return Hit::Capsule;
        }
        self.cells
            .iter()
            .find(|c| c.cell.contains(x, y))
            .map_or(Hit::Body, |c| Hit::Ring(c.index))
    }

    /// The cell of account `index`.
    pub fn cell(&self, index: usize) -> Option<&CellLayout> {
        self.cells.iter().find(|c| c.index == index)
    }
}

/// The hover card: one account in detail.
#[derive(Debug, Clone, PartialEq)]
pub struct HoverLayout {
    pub scale: f32,
    pub size: Size,
    pub body: Rect,
    pub radius: f32,
    pub chip: Rect,
    pub details: Rect,
    pub pool: Rect,
    pub extras: Vec<(usize, Rect)>,
    pub max_scroll: usize,
    /// Account name (plan and provenance have a separate row).
    pub header: Rect,
    pub long_label: Rect,
    pub long_bar: Rect,
    pub long_value: Rect,
    /// "금 18:00 리셋 · 1일 3시간", under the long bar.
    pub reset_line: Rect,
    pub short_label: Rect,
    pub short_bar: Rect,
    pub short_value: Rect,
    pub short_reset: Rect,
    /// The forecast sentence (or the status when there is no forecast).
    pub message: Rect,
    pub refresh_button: Rect,
}

pub fn hover_card(scale: f32) -> HoverLayout {
    hover_in(scale, 0, Limits::SURFACE, 0)
}

/// Keep the action and the primary windows fixed. Long lists of additional
/// pools scroll in the space between them.
pub fn hover_in(scale: f32, extras: usize, limits: Limits, scroll: usize) -> HoverLayout {
    let px = Px(normalize_scale(scale)
        .min(limits.width / HOVER_W)
        .min((limits.height - 1.0) / (HOVER_H + if extras > 0 { 34.0 } else { 0.0 }))
        .max(0.1));
    let row_h = px.r(34.0);
    let height = limits.height.min(Limits::SURFACE.height - px.r(50.0));
    let visible = extras.min(((height - px.r(HOVER_H)) / row_h).floor() as usize);
    let max_scroll = extras - visible;
    let first = scroll.min(max_scroll);
    let body = Rect::new(
        px.r(SHADOW_MARGIN_X),
        px.r(SHADOW_MARGIN_TOP),
        px.r(HOVER_W),
        px.r(HOVER_H) + row_h * visible as f32,
    );
    let at = |x: f32, y: f32, w: f32, h: f32| {
        Rect::new(body.x + px.r(x), body.y + px.r(y), px.r(w), px.r(h))
    };
    let extra_height = row_h * visible as f32;
    HoverLayout {
        scale: px.0,
        size: surface_size(&body, px),
        body,
        radius: px.r(CARD_RADIUS),
        chip: at(12.0, 10.0, 22.0, 22.0),
        header: at(41.0, 10.0, 277.0, 22.0),
        details: at(12.0, 33.0, 338.0, 17.0),
        pool: at(12.0, 51.0, 338.0, 16.0),
        long_label: at(12.0, 69.0, 116.0, 16.0),
        long_bar: at(133.0, 73.0, 144.0, 8.0),
        long_value: at(282.0, 69.0, 68.0, 16.0),
        reset_line: at(133.0, 86.0, 217.0, 15.0),
        short_label: at(12.0, 105.0, 116.0, 16.0),
        short_bar: at(133.0, 109.0, 144.0, 8.0),
        short_value: at(282.0, 105.0, 68.0, 16.0),
        short_reset: at(133.0, 122.0, 217.0, 15.0),
        extras: (0..visible)
            .map(|i| {
                (
                    first + i,
                    at(12.0, 139.0, 338.0, 34.0).offset(0.0, row_h * i as f32),
                )
            })
            .collect(),
        max_scroll,
        message: at(12.0, 143.0, 338.0, 18.0).offset(0.0, extra_height),
        refresh_button: at(HOVER_W - 36.0, 9.0, 24.0, 24.0),
    }
}

impl HoverLayout {
    pub(crate) fn omit_short(&mut self) {
        let h = self.short_label.y - self.long_label.y;
        self.body.h -= h;
        self.size.h -= h as u32;
        self.message.y -= h;
        for (_, r) in &mut self.extras {
            r.y -= h;
        }
    }

    pub fn hit(&self, x: f32, y: f32) -> HoverHit {
        if !in_rounded(&self.body, self.radius, x, y) {
            HoverHit::None
        } else if self.refresh_button.contains(x, y) {
            HoverHit::Refresh
        } else {
            HoverHit::Body
        }
    }
}

/// Where the hover card's surface goes relative to the rail's surface
/// (top-left to top-left, pixels): its body centred under the ring of account
/// `index`, [`HOVER_GAP`] below the rail (above it when `above`, for a rail
/// docked at the bottom), and kept inside the rail's width when the rail is
/// wider than the card. `None` when the rail has no such cell.
pub fn hover_offset(
    rail: &RailLayout,
    card: &HoverLayout,
    index: usize,
    above: bool,
) -> Option<(i32, i32)> {
    let cell = rail.cell(index)?;
    let gap = (HOVER_GAP * rail.scale).round();
    if let Some(side) = rail.side {
        let x = if side == Dock::Left {
            rail.body.right() + gap
        } else {
            rail.body.x - gap - card.body.w
        };
        let y = cell.ring.cy() - card.body.h / 2.0;
        return Some((
            (x - card.body.x).round() as i32,
            (y - card.body.y).round() as i32,
        ));
    }
    let mut body_x = (cell.ring.cx() - card.body.w / 2.0).round();
    if rail.body.w >= card.body.w {
        body_x = body_x.clamp(rail.body.x, rail.body.right() - card.body.w);
    }
    let body_y = if above {
        rail.body.y - gap - card.body.h
    } else {
        rail.body.bottom() + gap
    };
    Some(((body_x - card.body.x) as i32, (body_y - card.body.y) as i32))
}

/// One row of the burn order.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct QueueRowLayout {
    /// Index into `Board::accounts`.
    pub index: usize,
    pub row: Rect,
    pub badge: Rect,
    pub chip: Rect,
    pub name: Rect,
    /// Right-aligned queue note.
    pub note: Rect,
}

/// Column positions of the per-account table, shared by header and rows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TableRowLayout {
    pub index: usize,
    pub row: Rect,
    pub extra: Option<usize>,
    pub chip: Rect,
    pub name: Rect,
    pub short_bar: Rect,
    pub short_value: Rect,
    pub long_bar: Rect,
    pub long_value: Rect,
    pub reset: Rect,
    pub status: Rect,
}

/// Header cells of the table.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TableHeadLayout {
    pub name: Rect,
    pub short: Rect,
    pub long: Rect,
    pub reset: Rect,
    pub status: Rect,
}

/// The expanded panel: the rail as header, the burn order, the table, the
/// footer.
#[derive(Debug, Clone, PartialEq)]
pub struct PanelLayout {
    pub scale: f32,
    pub size: Size,
    pub body: Rect,
    pub radius: f32,
    /// The header. Its rectangles are valid on the panel's surface.
    pub rail: RailLayout,
    /// Hairlines: under the header, between the sections, above the footer.
    pub dividers: Vec<Rect>,
    pub queue_heading: Rect,
    pub queue_rows: Vec<QueueRowLayout>,
    /// Guidance when nothing is ranked.
    pub queue_empty: Option<Rect>,
    /// The "제외: ..." line.
    pub excluded: Option<Rect>,
    pub exclusion_lines: Vec<String>,
    pub scroll: usize,
    pub max_scroll: usize,
    pub table_head: TableHeadLayout,
    pub table_rows: Vec<TableRowLayout>,
    /// "마지막 갱신 14:18 · 다음 14:26".
    pub footer_text: Rect,
    /// In the order of [`FooterButton::ALL`].
    pub footer_buttons: [Rect; 4],
}

/// Wrap complete label/reason pairs. Use a conservative em budget so layout
/// stays independent of the Windows font collection.
fn exclusions(board: &Board, width: f32) -> Vec<String> {
    use burndeck_core::{fmt, Trust};
    let mut items: Vec<_> = board.excluded().collect();
    items.sort_by_key(|a| !matches!(a.trust, Trust::SignIn | Trust::RateLimited));
    let cost = |s: &str| {
        s.chars()
            .map(|c| match c {
                ' ' => 0.35,
                'a'..='z' | '0'..='9' if !matches!(c, 'm' | 'w') => 0.65,
                _ => 1.05,
            })
            .sum::<f32>()
    };
    let mut lines = Vec::new();
    let mut line = String::new();
    for (i, a) in items.iter().enumerate() {
        let reason = a.excluded_reason.as_deref().unwrap_or_default();
        let mut name: String = a.label.chars().take(24).collect();
        if name.len() < a.label.len() {
            name.push('…');
        }
        let item = format!("{name} {reason}");
        let prefix = if i == 0 {
            fmt::EXCLUDED_PREFIX
        } else {
            fmt::SEP
        };
        let candidate = format!("{line}{prefix}{item}");
        let more = items.len() - i;
        let suffix = format!("  외 {more}개");
        let reserve = if lines.len() == 2 && more > 1 {
            cost(&suffix)
        } else {
            0.0
        };
        if !line.is_empty() && cost(&candidate) + reserve > width {
            if lines.len() == 2 {
                line.push_str(&suffix);
                break;
            }
            lines.push(line);
            line = item;
        } else {
            line = candidate;
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

pub fn panel(board: &Board, scale: f32) -> PanelLayout {
    panel_in(board, rail(board, scale), Limits::SURFACE, 0)
}

pub fn panel_in(board: &Board, mut rail: RailLayout, limits: Limits, scroll: usize) -> PanelLayout {
    let px = Px(rail.scale);
    let (_, limits) = limits.fit(rail.scale);
    let side_width = if rail.side.is_some() {
        rail.body.w
    } else {
        0.0
    };
    let width = rail.body.w.max(px.r(PANEL_MIN_W));
    let content_x = rail.body.x
        + if rail.side == Some(Dock::Left) {
            side_width
        } else {
            0.0
        };
    let left = content_x + px.r(PANEL_PAD);
    let right = content_x + width - px.r(PANEL_PAD);
    let content_w = right - left;
    let mut dividers = Vec::new();

    let mut y = if rail.side.is_some() {
        rail.body.y
    } else {
        rail.body.bottom()
    };
    if rail.side.is_none() {
        dividers.push(Rect::new(rail.body.x, y, width, px.line()));
    }

    let queue_heading = Rect::new(left, y + px.r(8.0), content_w, px.r(18.0));
    y = queue_heading.bottom();

    let row_h = px.r(QUEUE_ROW_H);
    let badge = px.r(16.0);
    let chip = px.r(22.0);
    let mut ranked: Vec<(u8, usize)> = board
        .accounts
        .iter()
        .enumerate()
        .filter_map(|(i, a)| a.rank.map(|rank| (rank, i)))
        .collect();
    ranked.sort();
    let mut queue_rows = Vec::with_capacity(ranked.len());
    for &(_, index) in &ranked {
        let chip_x = left + badge + px.r(8.0);
        let name_x = chip_x + chip + px.r(8.0);
        let name_w = ((right - name_x) * 0.42).round();
        let note_x = name_x + name_w + px.r(8.0);
        queue_rows.push(QueueRowLayout {
            index,
            row: Rect::new(left - px.r(8.0), y, content_w + 2.0 * px.r(8.0), row_h),
            badge: Rect::new(left, y + ((row_h - badge) / 2.0).round(), badge, badge),
            chip: Rect::new(chip_x, y + ((row_h - chip) / 2.0).round(), chip, chip),
            name: Rect::new(name_x, y, name_w, row_h),
            note: Rect::new(note_x, y, right - note_x, row_h),
        });
        y += row_h;
    }
    let queue_empty = if ranked.is_empty() {
        let rect = Rect::new(left, y, content_w, row_h);
        y += row_h;
        Some(rect)
    } else {
        None
    };
    let exclusion_lines = exclusions(board, content_w / (11.0 * px.0));
    let excluded = if !exclusion_lines.is_empty() {
        let rect = Rect::new(
            left,
            y,
            content_w,
            px.r(18.0) * exclusion_lines.len() as f32,
        );
        y += rect.h;
        Some(rect)
    } else {
        None
    };

    y += px.r(6.0);
    dividers.push(Rect::new(left, y, content_w, px.line()));
    y += px.r(7.0);

    // Columns. Everything but the name and the weekly bar has a fixed width;
    // those two share what a panel wider than the minimum adds.
    let gap = px.r(8.0);
    let (short_bar_w, short_value_w) = (px.r(40.0), px.r(50.0));
    let (long_value_w, reset_w, status_w) = (px.r(50.0), px.r(74.0), px.r(83.0));
    let bar_gap = px.r(4.0);
    let name_x = left + chip + gap;
    let fixed = (name_x - left)
        + gap
        + short_bar_w
        + bar_gap
        + short_value_w
        + gap
        + bar_gap
        + long_value_w
        + gap
        + reset_w
        + gap
        + status_w;
    let flexible = (content_w - fixed).max(0.0);
    let extra = (content_w - (px.r(PANEL_MIN_W) - 2.0 * px.r(PANEL_PAD))).max(0.0);
    let base_long = (flexible - extra).max(0.0);
    let long_bar_w = (base_long * 0.44 + extra * 0.6).round();
    let name_w = flexible - long_bar_w;
    let short_bar_x = name_x + name_w + gap;
    let short_value_x = short_bar_x + short_bar_w + bar_gap;
    let long_bar_x = short_value_x + short_value_w + gap;
    let long_value_x = long_bar_x + long_bar_w + bar_gap;
    let reset_x = long_value_x + long_value_w + gap;
    let status_x = reset_x + reset_w + gap;

    let head_h = px.r(18.0);
    let table_head = TableHeadLayout {
        name: Rect::new(name_x, y, name_w, head_h),
        short: Rect::new(
            short_bar_x,
            y,
            short_bar_w + bar_gap + short_value_w,
            head_h,
        ),
        long: Rect::new(long_bar_x, y, long_bar_w + bar_gap + long_value_w, head_h),
        reset: Rect::new(reset_x, y, reset_w, head_h),
        status: Rect::new(status_x, y, right - status_x, head_h),
    };
    y += head_h;

    let table_row_h = px.r(TABLE_ROW_H);
    let bar_h = px.r(8.0);
    // Flatten the primary and extra rows before slicing the viewport.
    // A single account can have more pools than fit on one screen.
    let height_left = limits.height - (y - rail.body.y) - px.r(4.0) - px.r(1.0) - px.r(FOOTER_H);
    let capacity = (height_left / table_row_h).floor() as usize;
    let total = board
        .accounts
        .iter()
        .map(|a| 1 + a.extras.len())
        .sum::<usize>();
    let max_scroll = total.saturating_sub(capacity);
    let scroll = scroll.min(max_scroll);
    let table_rows = board
        .accounts
        .iter()
        .enumerate()
        .flat_map(|(index, a)| (0..=a.extras.len()).map(move |n| (index, n.checked_sub(1))))
        .skip(scroll)
        .take(capacity)
        .map(|(index, extra)| {
            let bar_y = y + ((table_row_h - bar_h) / 2.0).round();
            let row = TableRowLayout {
                index,
                extra,
                row: Rect::new(
                    left - px.r(8.0),
                    y,
                    content_w + 2.0 * px.r(8.0),
                    table_row_h,
                ),
                chip: Rect::new(left, y + ((table_row_h - chip) / 2.0).round(), chip, chip),
                name: Rect::new(name_x, y, name_w, table_row_h),
                short_bar: Rect::new(short_bar_x, bar_y, short_bar_w, bar_h),
                short_value: Rect::new(short_value_x, y, short_value_w, table_row_h),
                long_bar: Rect::new(long_bar_x, bar_y, long_bar_w, bar_h),
                long_value: Rect::new(long_value_x, y, long_value_w, table_row_h),
                reset: Rect::new(reset_x, y, reset_w, table_row_h),
                status: Rect::new(status_x, y, right - status_x, table_row_h),
            };
            y += table_row_h;
            row
        })
        .collect();

    y += px.r(4.0);
    dividers.push(Rect::new(left, y, content_w, px.line()));
    y += px.r(1.0);

    let footer_h = px.r(FOOTER_H);
    let button = px.r(28.0);
    let button_gap = px.r(4.0);
    let button_y = y + ((footer_h - button) / 2.0).round();
    let widths = [px.r(109.0), button, button, px.r(114.0)];
    let buttons_w = widths.iter().sum::<f32>() + 3.0 * button_gap;
    // The icons sit optically flush with the content's right edge.
    let buttons_x = right + px.r(6.0) - buttons_w;
    let footer_buttons = std::array::from_fn(|k| {
        Rect::new(
            buttons_x + widths[..k].iter().sum::<f32>() + k as f32 * button_gap,
            button_y,
            widths[k],
            button,
        )
    });
    let footer_text = Rect::new(left, y, buttons_x - px.r(8.0) - left, footer_h);
    y += footer_h;

    let body = Rect::new(
        rail.body.x,
        rail.body.y,
        width + side_width,
        (y - rail.body.y).max(rail.body.h),
    );
    if let Some(side) = rail.side {
        if side == Dock::Right {
            rail.translate(width, 0.0);
        }
        let x = if side == Dock::Right {
            rail.body.x
        } else {
            rail.body.right()
        };
        dividers.push(Rect::new(
            x,
            body.y + px.r(12.0),
            px.line(),
            body.h - 2.0 * px.r(12.0),
        ));
    }
    rail.size = surface_size(&rail.body, px);
    PanelLayout {
        scale: px.0,
        size: surface_size(&body, px),
        body,
        radius: px.r(RADIUS),
        rail,
        dividers,
        queue_heading,
        queue_rows,
        queue_empty,
        excluded,
        exclusion_lines,
        scroll,
        max_scroll,
        table_head,
        table_rows,
        footer_text,
        footer_buttons,
    }
}

impl PanelLayout {
    /// Called once before drawing and hit testing. The strip keeps the
    /// collapsed anchor even when the wider panel extends to the left.
    pub fn position_header(&mut self, dx: f32, above: bool) {
        if self.rail.side.is_some() {
            return;
        }
        if !above {
            self.rail.translate(dx, 0.0);
            return;
        }
        let h = self.rail.body.h;
        self.rail.translate(dx, self.body.h - h);
        let up = |r: &mut Rect| r.y -= h;
        for r in &mut self.dividers {
            up(r);
        }
        self.dividers[0].y = self.rail.body.y - self.dividers[0].h;
        up(&mut self.queue_heading);
        for q in &mut self.queue_rows {
            for r in [
                &mut q.row,
                &mut q.badge,
                &mut q.chip,
                &mut q.name,
                &mut q.note,
            ] {
                up(r);
            }
        }
        if let Some(r) = &mut self.queue_empty {
            up(r);
        }
        if let Some(r) = &mut self.excluded {
            up(r);
        }
        let head = &mut self.table_head;
        for r in [
            &mut head.name,
            &mut head.short,
            &mut head.long,
            &mut head.reset,
            &mut head.status,
        ] {
            up(r);
        }
        for t in &mut self.table_rows {
            for r in [
                &mut t.row,
                &mut t.chip,
                &mut t.name,
                &mut t.short_bar,
                &mut t.short_value,
                &mut t.long_bar,
                &mut t.long_value,
                &mut t.reset,
                &mut t.status,
            ] {
                up(r);
            }
        }
        up(&mut self.footer_text);
        for r in &mut self.footer_buttons {
            up(r);
        }
    }

    pub fn on_strip(&self, x: f32, y: f32) -> bool {
        if self.rail.side.is_some() {
            self.rail.body.contains(x, y)
        } else {
            y >= self.rail.body.y && y < self.rail.body.bottom()
        }
    }

    pub fn hit(&self, x: f32, y: f32) -> Hit {
        if !in_rounded(&self.body, self.radius, x, y) {
            return Hit::None;
        }
        if self.on_strip(x, y) {
            return match self.rail.hit(x, y) {
                // The header's own rounded corners do not apply here.
                Hit::None => Hit::Body,
                hit => hit,
            };
        }
        for (k, rect) in self.footer_buttons.iter().enumerate() {
            if rect.contains(x, y) {
                return Hit::FooterButton(FooterButton::ALL[k]);
            }
        }
        if let Some(row) = self.queue_rows.iter().find(|r| r.row.contains(x, y)) {
            return Hit::QueueRow(row.index);
        }
        if let Some(row) = self.table_rows.iter().find(|r| r.row.contains(x, y)) {
            return Hit::PanelRow(row.index);
        }
        Hit::Body
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::{self, Variant};

    const SCALES: [f32; 6] = [1.0, 1.25, 1.5, 1.75, 2.0, 3.0];

    fn assert_disjoint(rects: &[(&str, Rect)], context: &str) {
        for (i, (name_a, a)) in rects.iter().enumerate() {
            assert!(!a.is_empty(), "{context}: {name_a} is empty: {a:?}");
            for (name_b, b) in &rects[i + 1..] {
                assert!(
                    !a.intersects(b),
                    "{context}: {name_a} {a:?} overlaps {name_b} {b:?}"
                );
            }
        }
    }

    fn assert_inside(outer: &Rect, rects: &[(&str, Rect)], context: &str) {
        for (name, r) in rects {
            assert!(
                outer.contains_rect(r),
                "{context}: {name} {r:?} leaves {outer:?}"
            );
        }
    }

    fn assert_whole_pixels(rects: &[(&str, Rect)], context: &str) {
        for (name, r) in rects {
            for v in [r.x, r.y, r.w, r.h] {
                assert_eq!(
                    v,
                    v.round(),
                    "{context}: {name} {r:?} is not on whole pixels"
                );
            }
        }
    }

    fn rail_rects(l: &RailLayout) -> Vec<(&'static str, Rect)> {
        let mut rects = vec![("capsule", l.capsule)];
        rects.extend(l.cells.iter().map(|c| ("cell", c.cell)));
        rects.extend(l.separators.iter().map(|s| ("separator", *s)));
        rects
    }

    #[test]
    fn slim_full_width_legend_clears_both_content_rows() {
        let board = demo::board(Variant::Ten);
        for density in [RailDensity::Slim, RailDensity::Capsule] {
            for scale in SCALES {
                let l = rail_with(
                    &board,
                    scale,
                    Limits::SURFACE,
                    0,
                    DisplayPrefs {
                        density,
                        ..Default::default()
                    },
                );
                assert!(l.body.contains_rect(&l.capsule_legend));
                for rect in [l.capsule_chip, l.capsule_title, l.capsule_sub] {
                    assert!(l.capsule_legend.bottom() < rect.y);
                    assert!(l.capsule.contains_rect(&rect));
                }
            }
        }
    }

    #[test]
    fn compact_modes_hide_captions_and_capsule_still_opens_full_table() {
        let b = demo::board(Variant::Mockup);
        let prefs = DisplayPrefs {
            density: RailDensity::Slim,
            ..Default::default()
        };
        let slim = rail_with(&b, 1.0, Limits::SURFACE, 0, prefs);
        assert_eq!(slim.body.h, 40.0);
        assert!(slim
            .cells
            .iter()
            .all(|c| c.ring.w == 28.0 && c.caption.is_empty()));
        assert_eq!(slim.cells.len(), b.accounts.len());
        let capsule = rail_with(
            &b,
            1.0,
            Limits::SURFACE,
            0,
            DisplayPrefs {
                density: RailDensity::Capsule,
                ..prefs
            },
        );
        assert!(capsule.cells.is_empty() && capsule.separators.is_empty());
        assert_eq!(capsule.overflow, 0);
        assert_eq!(
            capsule.hit(capsule.capsule.cx(), capsule.capsule.cy()),
            Hit::Capsule
        );
        let panel = panel_in(&b, capsule, Limits::SURFACE, 0);
        assert!(panel.table_rows.len() >= b.accounts.len());
        assert!(panel.body.w >= PANEL_MIN_W);
    }

    #[test]
    fn rings_only_strip_keeps_padding_hits_and_panel_anchors() {
        for density in [RailDensity::Standard, RailDensity::Slim] {
            for side in [None, Some(Dock::Left), Some(Dock::Right)] {
                let prefs = DisplayPrefs {
                    density,
                    side,
                    show_capsule: false,
                    ..Default::default()
                };
                for n in [1, 20] {
                    let mut board = demo::board(Variant::Ten);
                    board.accounts.resize(n, board.accounts[0].clone());
                    let limits = Limits {
                        width: 900.,
                        height: 740.,
                    };
                    let strip = rail_with(&board, 1., limits, 0, prefs);
                    for rect in [
                        strip.capsule,
                        strip.capsule_legend,
                        strip.capsule_chip,
                        strip.capsule_title,
                        strip.capsule_sub,
                    ] {
                        assert_eq!(rect, Rect::default());
                    }
                    let first = strip.cells[0].cell;
                    assert_eq!(first.x, strip.body.x + RAIL_PAD);
                    assert_eq!(first.y, strip.body.y);
                    let last = strip.cells.last().unwrap().cell;
                    assert_eq!(last.bottom(), strip.body.bottom());
                    assert_eq!(
                        strip
                            .cells
                            .iter()
                            .map(|c| c.cell.right())
                            .fold(0., f32::max)
                            + RAIL_PAD,
                        strip.body.right()
                    );
                    assert_eq!(strip.hit(first.x - 2., first.cy()), Hit::Body);
                    if side.is_some() {
                        assert_eq!(
                            first.w,
                            if density == RailDensity::Slim {
                                136.
                            } else {
                                CAPSULE_W
                            }
                        );
                    }
                    if n > 1 {
                        assert!(!strip.separators.is_empty());
                        assert!(strip
                            .separators
                            .iter()
                            .all(|r| (r.w > r.h) == side.is_some()));
                    }
                    let card = hover_card(strip.scale);
                    for above in [false, true] {
                        let mut panel = panel_in(&board, strip.clone(), limits, 0);
                        panel.position_header(panel.body.w - strip.body.w, above);
                        assert!(panel.body.contains_rect(&panel.rail.body));
                        assert!(panel.rail.capsule.is_empty());
                        let row = panel.table_rows[0].row;
                        assert!(!panel.on_strip(row.cx(), row.cy()));
                        assert_eq!(panel.hit(row.cx(), row.cy()), Hit::PanelRow(0));
                        for cell in &strip.cells {
                            let i = cell.index;
                            assert_eq!(strip.hit(cell.ring.cx(), cell.ring.cy()), Hit::Ring(i));
                            let ring = panel.rail.cell(i).unwrap().ring;
                            assert!(panel.on_strip(ring.cx(), ring.cy()));
                            assert_eq!(panel.hit(ring.cx(), ring.cy()), Hit::Ring(i));
                            let (dx, dy) = hover_offset(&strip, &card, i, above).unwrap();
                            let hover = card.body.offset(dx as f32, dy as f32);
                            match side {
                                Some(Dock::Left) => assert!(hover.x > strip.body.right()),
                                Some(Dock::Right) => assert!(hover.right() < strip.body.x),
                                _ if above => assert!(hover.bottom() < strip.body.y),
                                _ => assert!(hover.y > strip.body.bottom()),
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn rings_only_wraps_and_fits_exact_vertical_limits() {
        let mut board = demo::board(Variant::Single);
        board.accounts.resize(24, board.accounts[0].clone());
        let limits = Limits {
            width: 800.,
            height: 448.,
        };
        for density in [RailDensity::Standard, RailDensity::Slim] {
            let mut prefs = DisplayPrefs {
                density,
                show_capsule: false,
                ..Default::default()
            };
            let strip = rail_with(&board, 1., limits, 0, prefs);
            let columns = ((limits.width - 2. * RAIL_PAD) / strip.cells[0].cell.w) as usize;
            assert_eq!(strip.cells[columns].cell.x, strip.body.x + RAIL_PAD);
            assert_eq!(strip.cells[columns].cell.y, strip.cells[0].cell.bottom());
            assert!(strip.body.w <= limits.width);
            prefs.side = Some(Dock::Right);
            let height = 10. * strip.cells[0].cell.h;
            for (h, count) in [(height, 10), (height - 1., 9)] {
                let strip = rail_with(
                    &board,
                    1.,
                    Limits {
                        height: h,
                        ..limits
                    },
                    2,
                    prefs,
                );
                assert_eq!(strip.cells.len(), count);
                assert_eq!(strip.cells[0].index, 2);
                assert_eq!(strip.body.h, count as f32 * strip.cells[0].cell.h);
            }
        }
    }

    #[test]
    fn capsule_only_and_empty_boards_keep_a_clickable_capsule() {
        assert!(DisplayPrefs::default().show_capsule);
        let mut board = demo::board(Variant::Single);
        for density in [
            RailDensity::Capsule,
            RailDensity::Standard,
            RailDensity::Slim,
        ] {
            if density != RailDensity::Capsule {
                board.accounts.clear();
                board.capsule = None;
                board.next = None;
                assert_eq!(crate::draw::model::empty_title(&board), "연결된 계정 없음");
            }
            let prefs = DisplayPrefs {
                density,
                show_capsule: false,
                ..Default::default()
            };
            let strip = rail_with(&board, 1., Limits::SURFACE, 0, prefs);
            assert!(strip.cells.is_empty());
            assert_eq!(
                strip.hit(strip.capsule.cx(), strip.capsule.cy()),
                Hit::Capsule
            );
        }
    }

    #[test]
    fn side_docks_place_cards_and_panel_inward_at_every_scale() {
        let board = demo::board(Variant::Ten);
        for dock in [Dock::Left, Dock::Right] {
            let mut rail = Rail {
                dock,
                ..Default::default()
            };
            for density in RailDensity::ALL {
                rail.density = density;
                for scale in SCALES {
                    let limits = Limits {
                        width: 880.0,
                        height: 700.0,
                    };
                    let l = rail_with(&board, scale, limits, 0, DisplayPrefs::from(&rail));
                    assert_eq!(l.side, Some(dock));
                    assert!(l
                        .cells
                        .windows(2)
                        .all(|pair| pair[0].cell.bottom() <= pair[1].cell.y));
                    if density != RailDensity::Capsule {
                        assert!(!l.separators.is_empty());
                        assert!(l.separators.iter().all(|r| r.w > r.h));
                        let card = hover_card(l.scale);
                        let (dx, _) = hover_offset(&l, &card, 0, false).unwrap();
                        if dock == Dock::Left {
                            assert!(dx as f32 + card.body.x > l.body.right());
                        } else {
                            assert!(dx as f32 + card.body.right() < l.body.x);
                        }
                    }
                    let panel = panel_in(&board, l, limits, 0);
                    assert!(panel.body.w <= limits.width && panel.body.h <= limits.height);
                    assert!(panel.body.contains_rect(&panel.rail.body));
                    let r = panel.table_rows[0].row;
                    assert!(!r.intersects(&panel.rail.body));
                    assert_eq!(panel.hit(r.cx(), r.cy()), Hit::PanelRow(0));
                    assert_eq!(panel.rail.body.x < r.x, dock == Dock::Left);
                    let button = panel.footer_buttons[3];
                    assert_eq!(
                        panel.hit(button.cx(), button.cy()),
                        Hit::FooterButton(FooterButton::Settings)
                    );
                }
            }
            rail.vertical_on_side = false;
            assert_eq!(DisplayPrefs::from(&rail).side, None);
        }
    }

    #[test]
    fn reference_rail_keeps_room_for_badges() {
        let board = demo::board(Variant::Mockup);
        let l = rail(&board, 1.0);
        assert_eq!((l.body.w, l.body.h), (584.0, 56.0));
        assert_eq!((l.body.x, l.body.y), (24.0, 16.0));
        assert_eq!(l.size, Size { w: 632, h: 104 });
        assert_eq!(l.radius, 16.0);
        assert_eq!(l.cells.len(), 7);
        // Claude | Codex | Gemini | Grok.
        assert_eq!(l.separators.len(), 3);
        assert!(l
            .cells
            .iter()
            .all(|c| c.cell.w == CELL_W && c.ring.w == 40.0));
        assert_eq!((l.capsule.w, l.capsule.h), (160.0, 40.0));
        // The mockup's 40 px ring box sits 2 px below the rail's top, the
        // caption line directly under it.
        assert_eq!(l.cells[0].ring.cy() - l.body.y, 22.0);
        assert_eq!(l.cells[0].caption.y, l.cells[0].ring.bottom());

        let l2 = rail(&board, 2.0);
        assert_eq!((l2.body.w, l2.body.h), (1168.0, 112.0));
        assert_eq!(l2.size, Size { w: 1264, h: 208 });
    }

    #[test]
    fn rail_adapts_to_the_number_of_accounts() {
        let mut last_width = 0.0;
        for n in 0..=10 {
            let board = demo::board_with_accounts(n);
            assert_eq!(board.accounts.len(), n);
            for scale in SCALES {
                let l = rail(&board, scale);
                let context = format!("{n} accounts at {scale}");
                assert_eq!(l.cells.len(), n, "{context}");
                let rects = rail_rects(&l);
                assert_disjoint(&rects, &context);
                assert_inside(&l.body, &rects, &context);
                assert_whole_pixels(&rects, &context);
                assert_whole_pixels(&[("body", l.body)], &context);
                // The body, with its shadow margin, fits the surface.
                let surface = Rect::new(0.0, 0.0, l.size.w as f32, l.size.h as f32);
                assert!(surface.contains_rect(&l.body), "{context}");
                assert!(l.body.x >= (SHADOW_BLUR * l.scale).floor(), "{context}");
                for c in &l.cells {
                    let parts = [("ring", c.ring), ("caption", c.caption), ("badge", c.badge)];
                    assert_inside(&c.cell, &parts, &context);
                    assert!(
                        !c.ring.intersects(&c.caption),
                        "{context}: caption under the ring"
                    );
                    assert_eq!(c.cell.h, l.body.h, "{context}");
                }
                // Cells run left to right in board order, equally wide.
                for pair in l.cells.windows(2) {
                    assert!(pair[0].cell.right() <= pair[1].cell.x, "{context}");
                    assert_eq!(pair[0].cell.w, pair[1].cell.w, "{context}");
                    assert_eq!(pair[0].index + 1, pair[1].index, "{context}");
                }
                // One separator per provider change, each between two cells.
                let changes = board
                    .accounts
                    .windows(2)
                    .filter(|w| w[0].provider != w[1].provider)
                    .count();
                assert_eq!(l.separators.len(), changes, "{context}");
                // Capsule contents stay inside the capsule.
                let inner = [
                    ("chip", l.capsule_chip),
                    ("title", l.capsule_title),
                    ("sub", l.capsule_sub),
                ];
                assert_inside(&l.capsule, &inner, &context);
                assert_disjoint(&inner, &context);
                assert!(l.body.contains_rect(&l.capsule_legend), "{context}");
                assert!(
                    l.capsule_legend.x > l.capsule.x
                        && l.capsule_legend.right() < l.capsule.right()
                );
            }
            let width = rail(&board, 1.0).body.w;
            assert!(
                width > last_width,
                "{n} accounts must be wider than {}",
                n.max(1) - 1
            );
            last_width = width;
        }
        // Width formula at 100 %: pad + capsule + gap + cells + group gaps + pad.
        let ten = demo::board_with_accounts(10);
        let groups = 1 + ten
            .accounts
            .windows(2)
            .filter(|w| w[0].provider != w[1].provider)
            .count();
        assert_eq!(
            rail(&ten, 1.0).body.w,
            8.0 + 160.0 + 8.0 + 520.0 + 12.0 * (groups as f32 - 1.0) + 8.0
        );
        assert_eq!(rail(&demo::board_with_accounts(1), 1.0).body.w, 236.0);
        assert_eq!(rail(&demo::board_with_accounts(0), 1.0).body.w, 176.0);
    }

    #[test]
    fn rail_hit_testing() {
        let board = demo::board(Variant::Mockup);
        for scale in SCALES {
            let l = rail(&board, scale);
            assert_eq!(l.hit(0.0, 0.0), Hit::None, "shadow margin");
            assert_eq!(l.hit(l.body.x - 1.0, l.body.cy()), Hit::None);
            assert_eq!(l.hit(l.body.right(), l.body.cy()), Hit::None);
            // The rounded corner is cut off; just inside the curve is body.
            assert_eq!(l.hit(l.body.x + 1.0, l.body.y + 1.0), Hit::None);
            assert_eq!(l.hit(l.body.x + 1.0, l.body.cy()), Hit::Body);
            assert_eq!(l.hit(l.capsule.cx(), l.capsule.cy()), Hit::Capsule);
            assert_eq!(l.hit(l.capsule.x, l.capsule.y), Hit::Capsule);
            for c in &l.cells {
                assert_eq!(l.hit(c.ring.cx(), c.ring.cy()), Hit::Ring(c.index));
                assert_eq!(l.hit(c.caption.cx(), c.caption.cy()), Hit::Ring(c.index));
                assert_eq!(l.hit(c.cell.x, c.cell.y + 1.0), Hit::Ring(c.index));
                assert_eq!(l.hit(c.cell.right() - 0.5, c.cell.cy()), Hit::Ring(c.index));
                assert_eq!(l.cell(c.index), Some(c));
            }
            for s in &l.separators {
                assert_eq!(l.hit(s.cx(), s.cy()), Hit::Body, "separator at {scale}");
            }
            assert_eq!(l.cell(99), None);
        }
    }

    #[test]
    fn hover_card_fits_labeled_bars_and_plan() {
        let l = hover_card(1.0);
        assert_eq!((l.body.w, l.body.h), (362.0, 172.0));
        assert_eq!(l.size, Size { w: 410, h: 220 });
        assert_eq!(l.radius, 12.0);
        for scale in SCALES {
            let l = hover_card(scale);
            let mut shortless = l.clone();
            shortless.omit_short();
            assert_eq!(shortless.refresh_button, l.refresh_button);
            assert_eq!(
                shortless.body.bottom() - shortless.message.bottom(),
                l.body.bottom() - l.message.bottom()
            );
            let context = format!("hover at {scale}");
            let rects = [
                ("chip", l.chip),
                ("header", l.header),
                ("details", l.details),
                ("pool", l.pool),
                ("short reset", l.short_reset),
                ("long label", l.long_label),
                ("long bar", l.long_bar),
                ("long value", l.long_value),
                ("reset line", l.reset_line),
                ("short label", l.short_label),
                ("short bar", l.short_bar),
                ("short value", l.short_value),
                ("message", l.message),
                ("refresh", l.refresh_button),
            ];
            assert_disjoint(&rects, &context);
            assert_whole_pixels(&rects, &context);
            // Everything keeps the card's padding.
            let pad = (9.0 * l.scale).floor();
            assert_inside(&l.body.inset(pad), &rects, &context);
            // Bars are centred on their rows.
            assert!(
                (l.long_bar.cy() - l.long_label.cy()).abs() <= 0.5,
                "{context}"
            );
            assert!(
                (l.short_bar.cy() - l.short_value.cy()).abs() <= 0.5,
                "{context}"
            );
            assert_eq!(l.long_bar.x, l.short_bar.x);
            assert_eq!(l.long_bar.w, l.short_bar.w);

            assert_eq!(l.hit(0.0, 0.0), HoverHit::None);
            assert_eq!(
                l.hit(l.body.x + 0.5, l.body.y + 0.5),
                HoverHit::None,
                "corner"
            );
            assert_eq!(l.hit(l.header.cx(), l.header.cy()), HoverHit::Body);
            assert_eq!(
                l.hit(l.refresh_button.cx(), l.refresh_button.cy()),
                HoverHit::Refresh
            );
            assert_eq!(
                l.hit(l.refresh_button.x + 1.0, l.refresh_button.cy()),
                HoverHit::Refresh
            );
        }
    }

    #[test]
    fn hover_card_hangs_under_its_ring() {
        let board = demo::board(Variant::Mockup);
        for scale in SCALES {
            let r = rail(&board, scale);
            let card = hover_card(scale);
            let gap = (HOVER_GAP * scale).round();
            for c in &r.cells {
                let (dx, dy) = hover_offset(&r, &card, c.index, false).unwrap();
                let body = card.body.offset(dx as f32, dy as f32);
                assert_eq!(body.y, r.body.bottom() + gap, "below at {scale}");
                assert!(body.x >= r.body.x && body.right() <= r.body.right());
                // Centred under the ring unless the rail's edge is in the way.
                let centred = (body.cx() - c.ring.cx()).abs() <= 1.0;
                let pinned = body.x == r.body.x || body.right() == r.body.right();
                assert!(centred || pinned, "ring {} at {scale}", c.index);

                let (_, up) = hover_offset(&r, &card, c.index, true).unwrap();
                let above = card.body.offset(0.0, up as f32);
                assert_eq!(above.bottom(), r.body.y - gap, "above at {scale}");
            }
            assert_eq!(hover_offset(&r, &card, 99, false), None);
        }
        // A rail narrower than the card: the card is simply centred.
        let single = demo::board_with_accounts(1);
        let r = rail(&single, 1.0);
        let card = hover_card(1.0);
        let (dx, _) = hover_offset(&r, &card, 0, false).unwrap();
        let body = card.body.offset(dx as f32, 0.0);
        assert!((body.cx() - r.cells[0].ring.cx()).abs() <= 1.0);
    }

    fn panel_rects(l: &PanelLayout) -> Vec<(&'static str, Rect)> {
        let mut rects = vec![("header", l.rail.body), ("queue heading", l.queue_heading)];
        rects.extend(l.queue_rows.iter().map(|r| ("queue row", r.row)));
        rects.extend(l.queue_empty.map(|r| ("queue empty", r)));
        rects.extend(l.excluded.map(|r| ("excluded", r)));
        rects.push(("table head", l.table_head.name));
        rects.extend(l.table_rows.iter().map(|r| ("table row", r.row)));
        rects.push(("footer text", l.footer_text));
        rects.extend(l.footer_buttons.iter().map(|r| ("footer button", *r)));
        rects
    }

    #[test]
    fn reference_panel_has_room_for_wrapped_exclusions() {
        let board = demo::board(Variant::Mockup);
        let l = panel(&board, 1.0);
        assert_eq!(l.body.w, PANEL_MIN_W);
        assert!(l.body.h > 488.0);
        assert_eq!(l.queue_rows.len(), 3);
        assert_eq!(l.table_rows.len(), 7);
        assert!(l.excluded.is_some() && l.queue_empty.is_none());
        assert_eq!(l.dividers.len(), 3);
        // The burn order is listed rank 1 first.
        let ranks: Vec<Option<u8>> = l
            .queue_rows
            .iter()
            .map(|r| board.accounts[r.index].rank)
            .collect();
        assert_eq!(ranks, [Some(1), Some(2), Some(3)]);
        assert_eq!(l.rail, rail(&board, 1.0));
        assert_eq!(panel(&board, 2.0).body.h, 2.0 * l.body.h);
    }

    #[test]
    fn panel_fits_one_to_ten_accounts_at_every_scale() {
        for n in 0..=10 {
            let board = demo::board_with_accounts(n);
            for scale in SCALES {
                let l = panel(&board, scale);
                let context = format!("panel, {n} accounts at {scale}");
                let rects = panel_rects(&l);
                assert_disjoint(&rects, &context);
                assert_inside(&l.body, &rects, &context);
                assert_whole_pixels(&rects, &context);
                assert_whole_pixels(&[("body", l.body)], &context);
                assert!(l.body.w >= (PANEL_MIN_W * scale).round(), "{context}");
                assert!(l.body.w >= l.rail.body.w, "{context}");
                assert_eq!(
                    l.table_rows.len(),
                    n + board.accounts.iter().map(|a| a.extras.len()).sum::<usize>(),
                    "{context}"
                );
                assert_eq!(l.queue_rows.len(), board.ranked().len(), "{context}");
                assert_eq!(
                    l.queue_empty.is_some(),
                    board.ranked().is_empty(),
                    "{context}"
                );
                assert_eq!(
                    l.excluded.is_some(),
                    board.excluded_line().is_some(),
                    "{context}"
                );
                for d in &l.dividers {
                    assert!(l.body.contains_rect(d), "{context}: divider {d:?}");
                    assert!(
                        rects.iter().skip(1).all(|(_, r)| !r.intersects(d)),
                        "{context}: divider {d:?}"
                    );
                }
                for row in &l.queue_rows {
                    let cells = [
                        ("badge", row.badge),
                        ("chip", row.chip),
                        ("name", row.name),
                        ("note", row.note),
                    ];
                    assert_disjoint(&cells, &context);
                    assert_inside(&row.row, &cells, &context);
                }
                for row in &l.table_rows {
                    let cells = [
                        ("chip", row.chip),
                        ("name", row.name),
                        ("short bar", row.short_bar),
                        ("short value", row.short_value),
                        ("long bar", row.long_bar),
                        ("long value", row.long_value),
                        ("reset", row.reset),
                        ("status", row.status),
                    ];
                    assert_disjoint(&cells, &context);
                    assert_inside(&row.row, &cells, &context);
                    // Room for "Gemini 개인" / a weekly bar worth reading.
                    assert!(
                        row.name.w >= 60.0 * l.scale,
                        "{context}: name {:?}",
                        row.name
                    );
                    assert!(
                        row.long_bar.w >= 60.0 * l.scale,
                        "{context}: bar {:?}",
                        row.long_bar
                    );
                    // Header cells sit over their columns.
                    assert_eq!(l.table_head.name.x, row.name.x, "{context}");
                    assert_eq!(l.table_head.short.x, row.short_bar.x, "{context}");
                    assert_eq!(l.table_head.long.x, row.long_bar.x, "{context}");
                    assert_eq!(l.table_head.reset.x, row.reset.x, "{context}");
                    assert_eq!(l.table_head.status.right(), row.status.right(), "{context}");
                }
                let surface = Rect::new(0.0, 0.0, l.size.w as f32, l.size.h as f32);
                assert!(surface.contains_rect(&l.body), "{context}");
            }
        }
        // Ten accounts make the panel as wide as their rail, and the extra
        // width goes to the name and the weekly bar.
        let ten = panel(&demo::board_with_accounts(10), 1.0);
        let seven = panel(&demo::board(Variant::Mockup), 1.0);
        assert_eq!(ten.body.w, ten.rail.body.w);
        assert!(ten.body.w > 528.0);
        assert!(ten.table_rows[0].name.w > seven.table_rows[0].name.w);
        assert!(ten.table_rows[0].long_bar.w > seven.table_rows[0].long_bar.w);
        assert!(ten.body.h > seven.body.h);
        // One account: the panel keeps its minimum width.
        let one = panel(&demo::board_with_accounts(1), 1.0);
        assert_eq!(one.body.w, PANEL_MIN_W);
        assert!(one.rail.body.w < one.body.w);
    }

    #[test]
    fn panel_hit_testing() {
        for variant in [
            Variant::Mockup,
            Variant::Ten,
            Variant::Unknown,
            Variant::Single,
        ] {
            let board = demo::board(variant);
            for scale in SCALES {
                let l = panel(&board, scale);
                let context = format!("{variant:?} at {scale}");
                assert_eq!(l.hit(1.0, 1.0), Hit::None, "{context}");
                assert_eq!(
                    l.hit(l.body.x + 0.5, l.body.bottom() - 0.5),
                    Hit::None,
                    "{context}: corner"
                );
                assert_eq!(
                    l.hit(l.rail.capsule.cx(), l.rail.capsule.cy()),
                    Hit::Capsule,
                    "{context}"
                );
                for c in &l.rail.cells {
                    assert_eq!(
                        l.hit(c.ring.cx(), c.ring.cy()),
                        Hit::Ring(c.index),
                        "{context}"
                    );
                }
                // Right of a short rail the header is plain body.
                if l.rail.body.right() < l.body.right() {
                    assert_eq!(
                        l.hit(l.body.right() - 20.0, l.rail.body.cy()),
                        Hit::Body,
                        "{context}"
                    );
                }
                for row in &l.queue_rows {
                    assert_eq!(
                        l.hit(row.name.cx(), row.row.cy()),
                        Hit::QueueRow(row.index),
                        "{context}"
                    );
                    assert_eq!(
                        l.hit(row.badge.cx(), row.badge.cy()),
                        Hit::QueueRow(row.index),
                        "{context}"
                    );
                }
                for row in &l.table_rows {
                    assert_eq!(
                        l.hit(row.name.cx(), row.row.cy()),
                        Hit::PanelRow(row.index),
                        "{context}"
                    );
                    assert_eq!(
                        l.hit(row.status.cx(), row.row.y),
                        Hit::PanelRow(row.index),
                        "{context}"
                    );
                    assert_eq!(
                        l.hit(row.long_bar.cx(), row.long_bar.cy()),
                        Hit::PanelRow(row.index),
                        "{context}"
                    );
                }
                for (k, rect) in l.footer_buttons.iter().enumerate() {
                    assert_eq!(
                        l.hit(rect.cx(), rect.cy()),
                        Hit::FooterButton(FooterButton::ALL[k]),
                        "{context}"
                    );
                }
                assert_eq!(
                    l.hit(l.footer_text.cx(), l.footer_text.cy()),
                    Hit::Body,
                    "{context}"
                );
                assert_eq!(
                    l.hit(l.queue_heading.cx(), l.queue_heading.cy()),
                    Hit::Body,
                    "{context}"
                );
                if let Some(e) = l.excluded {
                    assert_eq!(l.hit(e.cx(), e.cy()), Hit::Body, "{context}");
                }
            }
        }
    }

    #[test]
    fn panel_scrolls_whole_rows_inside_the_work_area() {
        for n in [10, 32, 182, 1000] {
            let mut board = demo::board(Variant::Ten);
            board.accounts.resize(n, board.accounts[6].clone());
            for (w, h, scale) in [
                (1920, 1000, 2.0),
                (1366, 768, 1.5),
                (1280, 680, 3.0),
                (1920, 1200, 1.0),
                (800, 540, 2.0),
            ] {
                let limits = Limits::work(IRect::new(-w, -50, 0, h - 50));
                let strip = rail_in(&board, scale, limits, 0);
                assert!(strip.body.w <= limits.width && strip.body.h <= limits.height);
                assert_eq!(strip.cells.len() + strip.overflow, n);
                let mut panel = panel_in(&board, strip.clone(), limits, usize::MAX);
                assert!(panel.body.h <= limits.height && panel.body.w <= limits.width);
                assert!(panel.size.w <= 8192 && panel.size.h <= 8192);
                assert_eq!(panel.table_rows.last().unwrap().index, n - 1);
                assert_eq!(panel.scroll, panel.max_scroll);
                panel.position_header(0.0, true);
                assert_eq!(panel.rail.body.bottom(), panel.body.bottom());
                for c in &strip.cells {
                    let y = c.ring.cy() + panel.body.h - strip.body.h;
                    assert_eq!(panel.hit(c.ring.cx(), y), Hit::Ring(c.index));
                }
                for (i, r) in panel.footer_buttons.iter().enumerate() {
                    assert!(panel.body.contains_rect(r) && r.bottom() < panel.rail.body.y);
                    assert_eq!(
                        panel.hit(r.cx(), r.cy()),
                        Hit::FooterButton(FooterButton::ALL[i])
                    );
                }
                let rects = panel_rects(&panel);
                assert_inside(&panel.body, &rects, "up");
                assert_disjoint(&rects, "up");
            }
        }
    }

    #[test]
    fn pool_rows_and_exclusions_survive_overflow() {
        let mut board = demo::board(Variant::Ten);
        let p = panel(&board, 1.0);
        let extras: Vec<_> = p
            .table_rows
            .iter()
            .filter_map(|r| Some((r.index, r.extra?)))
            .collect();
        assert_eq!(extras, [(0, 0), (5, 0), (5, 1)]);
        board.accounts.resize(80, board.accounts[6].clone());
        let p = panel(&board, 1.0);
        let lines = exclusions(&board, 50.0);
        assert!(lines[0].contains("Grok") && lines[0].contains("Gemini Lab"));
        assert_eq!(lines.len(), 3);
        assert!(lines[2].contains("외 "));
        assert_eq!(p.table_rows.len(), 83);
        let card = hover_in(
            2.0,
            80,
            Limits {
                width: 900.0,
                height: 600.0,
            },
            usize::MAX,
        );
        assert!(card.body.h <= 600.0 && card.body.contains_rect(&card.refresh_button));
        assert_eq!(card.extras.last().unwrap().0, 79);
        assert!(card
            .extras
            .iter()
            .all(|(_, r)| r.bottom() <= card.message.y));
    }

    #[test]
    fn odd_scale_factors_are_clamped() {
        let board = demo::board(Variant::Mockup);
        assert_eq!(rail(&board, f32::NAN).scale, 1.0);
        assert_eq!(rail(&board, 0.0).scale, MIN_SCALE);
        assert_eq!(rail(&board, 99.0).scale, MAX_SCALE);
        assert_eq!(hover_card(-1.0).scale, MIN_SCALE);
        assert_eq!(panel(&board, f32::INFINITY).scale, 1.0);
        assert_eq!(normalize_scale(1.5), 1.5);
    }
}
