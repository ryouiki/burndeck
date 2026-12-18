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

use burndeck_core::Board;

use crate::geom::{Rect, Size};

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
pub const CELL_W: f32 = 44.0;
/// The square a ring is drawn in: the mockup's 40 x 40 viewBox (ring radius
/// 15, stroke 4, time tick from radius 11 to 19).
pub const RING_BOX: f32 = 40.0;
/// Extra space between two provider groups; the separator sits in its middle.
pub const GROUP_GAP: f32 = 12.0;
/// Diameter of a rank badge.
pub const BADGE: f32 = 13.0;

pub const HOVER_W: f32 = 300.0;
pub const HOVER_H: f32 = 172.0;
/// Gap between the rail and its hover card.
pub const HOVER_GAP: f32 = 6.0;

/// The panel is never narrower than this, however few accounts there are.
pub const PANEL_MIN_W: f32 = 528.0;
pub const PANEL_PAD: f32 = 16.0;
pub const QUEUE_ROW_H: f32 = 28.0;
pub const TABLE_ROW_H: f32 = 32.0;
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
    /// "<account> 열기".
    Open,
    /// "새로고침".
    Refresh,
}

/// Rounds design units to whole pixels at one scale factor.
#[derive(Debug, Clone, Copy)]
struct Px(f32);

impl Px {
    fn new(scale: f32) -> Px {
        Px(normalize_scale(scale))
    }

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
    /// Hairlines between provider groups.
    pub separators: Vec<Rect>,
}

/// Lay out the collapsed rail: capsule, then one cell per account in board
/// order, with a separator wherever the provider changes. The width follows
/// the number of accounts (528 px for the reference seven in four groups).
pub fn rail(board: &Board, scale: f32) -> RailLayout {
    let px = Px::new(scale);
    let origin_x = px.r(SHADOW_MARGIN_X);
    let origin_y = px.r(SHADOW_MARGIN_TOP);
    let height = px.r(RAIL_H);

    let capsule = Rect::new(
        origin_x + px.r(RAIL_PAD),
        origin_y + ((height - px.r(CAPSULE_H)) / 2.0).round(),
        px.r(CAPSULE_W),
        px.r(CAPSULE_H),
    );
    let chip = px.r(22.0);
    let capsule_chip = Rect::new(
        capsule.x + px.r(9.0),
        capsule.y + ((capsule.h - chip) / 2.0).round(),
        chip,
        chip,
    );
    let text_x = capsule_chip.right() + px.r(7.0);
    let text_w = capsule.right() - px.r(9.0) - text_x;
    let capsule_title = Rect::new(text_x, capsule.y + px.r(5.0), text_w, px.r(17.0));
    let capsule_sub = Rect::new(text_x, capsule_title.bottom(), text_w, px.r(13.0));
    let capsule_legend = Rect::new(
        capsule.x + px.r(11.0),
        capsule.y - px.r(6.0),
        px.r(27.0),
        px.r(12.0),
    );

    let cell_w = px.r(CELL_W);
    let ring = px.r(RING_BOX);
    let unit = ring / RING_BOX;
    let badge = BADGE * unit;
    let mut x = capsule.right();
    let mut cells = Vec::with_capacity(board.accounts.len());
    let mut separators = Vec::new();
    for (index, account) in board.accounts.iter().enumerate() {
        if index == 0 {
            x += px.r(CAPSULE_GAP);
        } else if board.accounts[index - 1].provider != account.provider {
            let gap = px.r(GROUP_GAP);
            let inset = px.r(12.0);
            separators.push(Rect::new(
                x + ((gap - px.line()) / 2.0).floor(),
                origin_y + inset,
                px.line(),
                height - 2.0 * inset,
            ));
            x += gap;
        }
        let ring_rect = Rect::new(x + (cell_w - ring) / 2.0, origin_y + px.r(2.0), ring, ring);
        cells.push(CellLayout {
            index,
            cell: Rect::new(x, origin_y, cell_w, height),
            ring: ring_rect,
            caption: Rect::new(x, origin_y + px.r(42.0), cell_w, px.r(13.0)),
            // Centre 13 right of and 12.5 above the ring's centre.
            badge: Rect::new(
                ring_rect.cx() + 13.0 * unit - badge / 2.0,
                ring_rect.cy() - 12.5 * unit - badge / 2.0,
                badge,
                badge,
            ),
        });
        x += cell_w;
    }
    let body = Rect::new(origin_x, origin_y, x + px.r(RAIL_PAD) - origin_x, height);
    RailLayout {
        scale: px.0,
        size: surface_size(&body, px),
        body,
        radius: px.r(RADIUS),
        capsule,
        capsule_legend,
        capsule_chip,
        capsule_title,
        capsule_sub,
        cells,
        separators,
    }
}

impl RailLayout {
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
    /// Label, plan pill and (right-aligned) age share this line.
    pub header: Rect,
    pub long_label: Rect,
    pub long_bar: Rect,
    pub long_value: Rect,
    /// "금 18:00 리셋 · 1일 3시간", under the long bar.
    pub reset_line: Rect,
    pub short_label: Rect,
    pub short_bar: Rect,
    pub short_value: Rect,
    /// The forecast sentence (or the status when there is no forecast).
    pub message: Rect,
    pub open_button: Rect,
    pub refresh_button: Rect,
}

/// Lay out the 300 x 172 hover card.
pub fn hover_card(scale: f32) -> HoverLayout {
    let px = Px::new(scale);
    let body = Rect::new(
        px.r(SHADOW_MARGIN_X),
        px.r(SHADOW_MARGIN_TOP),
        px.r(HOVER_W),
        px.r(HOVER_H),
    );
    let at = |x: f32, y: f32, w: f32, h: f32| {
        Rect::new(body.x + px.r(x), body.y + px.r(y), px.r(w), px.r(h))
    };
    HoverLayout {
        scale: px.0,
        size: surface_size(&body, px),
        body,
        radius: px.r(CARD_RADIUS),
        chip: at(12.0, 12.0, 22.0, 22.0),
        header: at(41.0, 12.0, 247.0, 22.0),
        long_label: at(12.0, 44.0, 38.0, 16.0),
        long_bar: at(54.0, 48.0, 178.0, 8.0),
        long_value: at(236.0, 44.0, 52.0, 16.0),
        reset_line: at(54.0, 61.0, 234.0, 15.0),
        short_label: at(12.0, 83.0, 38.0, 16.0),
        short_bar: at(54.0, 87.0, 178.0, 8.0),
        short_value: at(236.0, 83.0, 52.0, 16.0),
        message: at(12.0, 105.0, 276.0, 18.0),
        open_button: at(12.0, 132.0, 166.0, 28.0),
        refresh_button: at(186.0, 132.0, 102.0, 28.0),
    }
}

impl HoverLayout {
    pub fn hit(&self, x: f32, y: f32) -> HoverHit {
        if !in_rounded(&self.body, self.radius, x, y) {
            HoverHit::None
        } else if self.open_button.contains(x, y) {
            HoverHit::Open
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
    /// The "태울 계정 없음" line when nothing is ranked.
    pub queue_empty: Option<Rect>,
    /// The "제외: ..." line.
    pub excluded: Option<Rect>,
    pub table_head: TableHeadLayout,
    pub table_rows: Vec<TableRowLayout>,
    /// "마지막 갱신 14:18 · 다음 14:26".
    pub footer_text: Rect,
    /// In the order of [`FooterButton::ALL`].
    pub footer_buttons: [Rect; 4],
}

/// Lay out the expanded panel (528 x 488 for the reference seven accounts
/// with three ranked). Width follows the rail but is at least
/// [`PANEL_MIN_W`]; height follows the number of rows.
pub fn panel(board: &Board, scale: f32) -> PanelLayout {
    let px = Px::new(scale);
    let rail = rail(board, scale);
    let width = rail.body.w.max(px.r(PANEL_MIN_W));
    let left = rail.body.x + px.r(PANEL_PAD);
    let right = rail.body.x + width - px.r(PANEL_PAD);
    let content_w = right - left;
    let mut dividers = Vec::new();

    let mut y = rail.body.bottom();
    dividers.push(Rect::new(rail.body.x, y, width, px.line()));

    let queue_heading = Rect::new(left, y + px.r(8.0), content_w, px.r(18.0));
    y += px.r(26.0);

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
    let excluded = if board.excluded().next().is_some() {
        let rect = Rect::new(left, y, content_w, px.r(20.0));
        y += px.r(20.0);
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
    let (short_bar_w, short_value_w) = (px.r(40.0), px.r(36.0));
    let (long_value_w, reset_w, status_w) = (px.r(34.0), px.r(64.0), px.r(66.0));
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
    let table_rows = (0..board.accounts.len())
        .map(|index| {
            let bar_y = y + ((table_row_h - bar_h) / 2.0).round();
            let row = TableRowLayout {
                index,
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
    let buttons_w = 4.0 * button + 3.0 * button_gap;
    // The icons sit optically flush with the content's right edge.
    let buttons_x = right + px.r(6.0) - buttons_w;
    let footer_buttons = std::array::from_fn(|k| {
        Rect::new(
            buttons_x + k as f32 * (button + button_gap),
            button_y,
            button,
            button,
        )
    });
    let footer_text = Rect::new(left, y, buttons_x - px.r(8.0) - left, footer_h);
    y += footer_h;

    let body = Rect::new(rail.body.x, rail.body.y, width, y - rail.body.y);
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
        table_head,
        table_rows,
        footer_text,
        footer_buttons,
    }
}

impl PanelLayout {
    /// What is under the surface pixel (`x`, `y`).
    pub fn hit(&self, x: f32, y: f32) -> Hit {
        if !in_rounded(&self.body, self.radius, x, y) {
            return Hit::None;
        }
        if y < self.rail.body.bottom() {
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
    fn reference_rail_is_528_by_56() {
        let board = demo::board(Variant::Mockup);
        let l = rail(&board, 1.0);
        assert_eq!((l.body.w, l.body.h), (528.0, 56.0));
        assert_eq!((l.body.x, l.body.y), (24.0, 16.0));
        assert_eq!(l.size, Size { w: 576, h: 104 });
        assert_eq!(l.radius, 16.0);
        assert_eq!(l.cells.len(), 7);
        // Claude | Codex | Gemini | Grok.
        assert_eq!(l.separators.len(), 3);
        assert!(l.cells.iter().all(|c| c.cell.w == 44.0 && c.ring.w == 40.0));
        assert_eq!((l.capsule.w, l.capsule.h), (160.0, 40.0));
        // The mockup's 40 px ring box sits 2 px below the rail's top, the
        // caption line directly under it.
        assert_eq!(l.cells[0].ring.cy() - l.body.y, 22.0);
        assert_eq!(l.cells[0].caption.y, l.cells[0].ring.bottom());

        let l2 = rail(&board, 2.0);
        assert_eq!((l2.body.w, l2.body.h), (1056.0, 112.0));
        assert_eq!(l2.size, Size { w: 1152, h: 208 });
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
            8.0 + 160.0 + 8.0 + 440.0 + 12.0 * (groups as f32 - 1.0) + 8.0
        );
        assert_eq!(rail(&demo::board_with_accounts(1), 1.0).body.w, 228.0);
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
    fn hover_card_is_300_by_172_and_nothing_overlaps() {
        let l = hover_card(1.0);
        assert_eq!((l.body.w, l.body.h), (300.0, 172.0));
        assert_eq!(l.size, Size { w: 348, h: 220 });
        assert_eq!(l.radius, 12.0);
        for scale in SCALES {
            let l = hover_card(scale);
            let context = format!("hover at {scale}");
            let rects = [
                ("chip", l.chip),
                ("header", l.header),
                ("long label", l.long_label),
                ("long bar", l.long_bar),
                ("long value", l.long_value),
                ("reset line", l.reset_line),
                ("short label", l.short_label),
                ("short bar", l.short_bar),
                ("short value", l.short_value),
                ("message", l.message),
                ("open", l.open_button),
                ("refresh", l.refresh_button),
            ];
            assert_disjoint(&rects, &context);
            assert_whole_pixels(&rects, &context);
            // Everything keeps the card's padding.
            let pad = (10.0 * l.scale).floor();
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
                l.hit(l.open_button.cx(), l.open_button.cy()),
                HoverHit::Open
            );
            assert_eq!(
                l.hit(l.refresh_button.cx(), l.refresh_button.cy()),
                HoverHit::Refresh
            );
            let between = (l.open_button.right() + l.refresh_button.x) / 2.0;
            assert_eq!(l.hit(between, l.open_button.cy()), HoverHit::Body);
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
    fn reference_panel_is_528_by_488() {
        let board = demo::board(Variant::Mockup);
        let l = panel(&board, 1.0);
        assert_eq!((l.body.w, l.body.h), (528.0, 488.0));
        assert_eq!(l.size, Size { w: 576, h: 536 });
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
        assert_eq!(panel(&board, 2.0).body.h, 976.0);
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
                assert_eq!(l.table_rows.len(), n, "{context}");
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
        assert_eq!(one.body.w, 528.0);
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
