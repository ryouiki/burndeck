//! What a ring or bar shows, derived from an `AccountView` without touching
//! any graphics: which texture, where the arc ends, where amber and violet
//! go. The numbers themselves are the board's; nothing is recomputed here.

use crate::layout::DisplayPrefs;
use burndeck_core::board::{AccountView, CaptionKind, WindowView};
use burndeck_core::{fmt, Band, Board, MetricDisplay, NextCapsule, RailCaption, Trust};

/// Percentages are presentation only. Gauge arcs and forecasts always
/// describe consumption, independent of the text chosen by the user.
pub fn percent(used: Option<f64>, metric: MetricDisplay) -> String {
    fmt::percent_opt(used.map(|u| {
        if metric == MetricDisplay::Remaining {
            1.0 - u
        } else {
            u
        }
    }))
}

pub fn capsule_sub(a: &AccountView, capsule: &NextCapsule, prefs: DisplayPrefs) -> String {
    let used = a.long.as_ref().and_then(|w| w.used).unwrap_or_default();
    let mut text = if prefs.metric == MetricDisplay::Used {
        capsule
            .sub
            .replacen(&fmt::remaining(used), &fmt::used_line(used), 1)
    } else {
        capsule.sub.clone()
    };
    if prefs.density != burndeck_core::RailDensity::Standard {
        if let Some((amount, _)) = text.split_once(fmt::SEP) {
            text.truncate(amount.len());
        }
    }
    qualified(a, &text).into_owned()
}

pub fn caption(a: &AccountView, prefs: DisplayPrefs) -> Option<std::borrow::Cow<'_, str>> {
    if !prefs.captions() {
        return None;
    }
    if prefs.caption == RailCaption::Percent
        && a.trust == Trust::Live
        && !shows_lock(a)
        && !has_estimate(a)
    {
        if let Some(used) = a.long.as_ref().and_then(|w| w.used) {
            return Some(percent(Some(used), prefs.metric).into());
        }
    }
    Some(rail_caption(a).into())
}

pub fn ring_badge(a: &AccountView, prefs: DisplayPrefs) -> Badge {
    match badge(a) {
        Badge::Rank(_) if !prefs.show_rank_badges => Badge::None,
        other => other,
    }
}

pub fn empty_title(board: &Board) -> &'static str {
    if board.accounts.is_empty() {
        "연결된 계정 없음"
    } else if board
        .accounts
        .iter()
        .any(|a| a.trust == Trust::Unknown && a.last_attempt.is_none() && a.as_of.is_none())
    {
        "사용량 조회 중"
    } else {
        "지금 추천할 계정 없음"
    }
}

/// The most constrained extra is a warning only. The primary gauge, rank
/// and recommendation always use the board's selection.
pub fn satellite(a: &AccountView) -> Option<&WindowView> {
    let primary = a.long.as_ref()?.used?;
    a.extras
        .iter()
        .filter_map(|w| Some((w, w.used?)))
        .filter(|(_, u)| *u > primary)
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(w, _)| w)
}

pub fn estimated_long(a: &AccountView) -> bool {
    a.long.as_ref().is_some_and(|w| w.estimated)
}

pub fn has_estimate(a: &AccountView) -> bool {
    estimated_long(a) || a.short.as_ref().is_some_and(|w| w.estimated)
}

/// Preserve the board's wording while marking quantities based on a reset
/// that we have yet to observe.
pub fn qualified<'a>(a: &AccountView, text: &'a str) -> std::borrow::Cow<'a, str> {
    if !estimated_long(a) || text.contains(fmt::ESTIMATED) {
        text.into()
    } else if text.contains(fmt::NOT_STARTED) {
        text.replace(fmt::NOT_STARTED, fmt::ESTIMATED).into()
    } else {
        format!("{} {text}", fmt::ESTIMATED).into()
    }
}

pub fn rail_caption(a: &AccountView) -> &str {
    if has_estimate(a) && a.caption_kind != CaptionKind::Lock {
        fmt::ESTIMATED
    } else if a.caption_compact.is_empty() {
        &a.caption
    } else {
        &a.caption_compact
    }
}

pub fn extra_gauge(a: &AccountView, w: &WindowView) -> Gauge {
    let texture = texture_for(a.trust, Some(w));
    if texture == Texture::Dotted {
        return Gauge::NO_VALUE;
    }
    Gauge {
        texture,
        used: unit(w.used),
        elapsed: tick(w),
        counts: matches!(a.trust, Trust::Live | Trust::Stale),
        ..Gauge::NO_VALUE
    }
}

/// Usage below this fraction draws no arc at all (a real 0 % is an empty
/// solid track).
pub const MIN_VISIBLE: f32 = 0.004;

/// How far the numbers can be trusted, as a stroke texture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Texture {
    /// Live data.
    Solid,
    /// Last known value (stale, or signed out since): dashed arc.
    Dashed,
    /// No value to draw: dotted track.
    Dotted,
}

/// The mark at a ring's upper right.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Badge {
    None,
    /// Burn order, 1 to 3.
    Rank(u8),
    /// Red dot: sign-in needed.
    SignIn,
    /// Green check: the quota is used up.
    Done,
}

/// The small glyph in front of a rail caption.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptionGlyph {
    None,
    Clock,
    Lock,
    Question,
}

/// One window as a gauge: fractions of the ring's turn or the bar's width.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Gauge {
    pub texture: Texture,
    /// Where the usage arc ends.
    pub used: Option<f32>,
    /// Where the time tick sits.
    pub elapsed: Option<f32>,
    /// Surplus: from the end of the usage arc to the tick, segmented amber.
    pub amber: Option<(f32, f32)>,
    /// The part of the usage drawn violet: beyond the tick when over pace,
    /// all of it when the window is the locked one.
    pub violet: Option<(f32, f32)>,
    /// True for live and stale data: the tick is drawn in the foreground
    /// colour, not muted.
    pub counts: bool,
}

impl Gauge {
    const NO_VALUE: Gauge = Gauge {
        texture: Texture::Dotted,
        used: None,
        elapsed: None,
        amber: None,
        violet: None,
        counts: false,
    };

    /// True when there is an arc worth drawing.
    pub fn has_arc(&self) -> bool {
        self.used.is_some_and(|u| u >= MIN_VISIBLE)
    }
}

fn unit(value: Option<f64>) -> Option<f32> {
    value
        .filter(|v| v.is_finite())
        .map(|v| v.clamp(0.0, 1.0) as f32)
}

/// Where the "now" tick goes. A window that has not started has no running
/// clock, so it gets no tick.
fn tick(window: &WindowView) -> Option<f32> {
    if window.not_started {
        None
    } else {
        unit(window.elapsed)
    }
}

fn texture_for(trust: Trust, window: Option<&WindowView>) -> Texture {
    let has_number = window.is_some_and(|w| w.used.is_some());
    match trust {
        Trust::Live if has_number || window.is_none() => Texture::Solid,
        Trust::Stale | Trust::SignIn if has_number => Texture::Dashed,
        Trust::Stale if window.is_none() => Texture::Dashed,
        _ => Texture::Dotted,
    }
}

/// The long (weekly / monthly) window: the outer ring and the wide bars.
pub fn long_gauge(account: &AccountView) -> Gauge {
    let window = account.long.as_ref();
    let texture = window.map_or(Texture::Dotted, |w| texture_for(account.trust, Some(w)));
    let Some(window) = window.filter(|_| texture != Texture::Dotted) else {
        return Gauge {
            texture,
            ..Gauge::NO_VALUE
        };
    };
    let used = unit(window.used);
    let elapsed = tick(window);
    let (mut amber, mut violet) = (None, None);
    if let (Some(u), Some(e)) = (used, elapsed) {
        match account.band {
            Some(Band::Surplus) if e > u => amber = Some((u, e)),
            Some(Band::Over) if u > e => violet = Some((e, u)),
            _ => {}
        }
    }
    Gauge {
        texture,
        used,
        elapsed,
        amber,
        violet,
        counts: matches!(account.trust, Trust::Live | Trust::Stale),
    }
}

/// Sub-pixel stops keep the rail stable between minute ticks. Use the
/// same tick position for painting, segment endpoints and invalidation.
pub fn ring_gauge(a: &AccountView, scale: f32) -> Gauge {
    let mut gauge = long_gauge(a);
    if let Some(t) = gauge.elapsed {
        let steps = (std::f32::consts::TAU * 15.0 * scale * 8.0)
            .round()
            .max(1.0);
        let tick = (t * steps).round() / steps;
        gauge.elapsed = Some(tick);
        if let Some(span) = &mut gauge.amber {
            span.1 = tick;
        }
        if let Some(span) = &mut gauge.violet {
            span.0 = tick;
        }
    }
    gauge
}

/// Only fields painted by rail.rs and ring.rs participate. Footer times,
/// score changes, history, provenance and card text do not affect the strip.
pub fn same_rail(old: &Board, new: &Board, scale: f32) -> bool {
    same_strip(old, new, scale, DisplayPrefs::default())
}

pub fn same_strip(old: &Board, new: &Board, scale: f32, prefs: DisplayPrefs) -> bool {
    old.accounts.len() == new.accounts.len()
        && (!prefs.shows_capsule(!new.accounts.is_empty())
            || (old.capsule == new.capsule
                && (old.capsule.is_some() || empty_title(old) == empty_title(new))))
        && old.accounts.iter().zip(&new.accounts).all(|(a, b)| {
            a.initial == b.initial
                && (prefs.side.is_none() || a.label == b.label)
                && a.provider == b.provider
                && ring_badge(a, prefs) == ring_badge(b, prefs)
                && shows_lock(a) == shows_lock(b)
                && (a.trust == Trust::Stale && shows_lock(a))
                    == (b.trust == Trust::Stale && shows_lock(b))
                && satellite(a).is_some() == satellite(b).is_some()
                && has_estimate(a) == has_estimate(b)
                && estimated_long(a) == estimated_long(b)
                && caption(a, prefs) == caption(b, prefs)
                && caption_glyph(a.caption_kind) == caption_glyph(b.caption_kind)
                && ring_gauge(a, scale) == ring_gauge(b, scale)
        })
}

/// The short (5 hour) window: the narrow bars. All of it is violet while it
/// locks the account.
pub fn short_gauge(account: &AccountView) -> Gauge {
    let window = account.short.as_ref();
    let texture = texture_for(account.trust, window);
    let Some(window) = window.filter(|_| texture != Texture::Dotted) else {
        return Gauge {
            texture,
            ..Gauge::NO_VALUE
        };
    };
    let counts = matches!(account.trust, Trust::Live | Trust::Stale);
    let used = unit(window.used);
    Gauge {
        texture,
        used,
        elapsed: tick(window),
        amber: None,
        violet: used.filter(|_| counts && account.locked).map(|u| (0.0, u)),
        counts,
    }
}

/// True when the account's lock should be shown (only for data that counts).
pub fn shows_lock(account: &AccountView) -> bool {
    account.locked && matches!(account.trust, Trust::Live | Trust::Stale)
}

pub fn badge(account: &AccountView) -> Badge {
    if let Some(rank) = account.rank {
        Badge::Rank(rank)
    } else if account.trust == Trust::SignIn {
        Badge::SignIn
    } else if account.band == Some(Band::Done) {
        Badge::Done
    } else {
        Badge::None
    }
}

pub fn caption_glyph(kind: CaptionKind) -> CaptionGlyph {
    match kind {
        CaptionKind::Age => CaptionGlyph::Clock,
        CaptionKind::Lock => CaptionGlyph::Lock,
        CaptionKind::Manual | CaptionKind::Unknown | CaptionKind::RateLimited => {
            CaptionGlyph::Question
        }
        CaptionKind::Reset | CaptionKind::SignIn | CaptionKind::NotStarted | CaptionKind::Blank => {
            CaptionGlyph::None
        }
    }
}

/// Cut `[from, to]` into equal segments separated by `gap`, each about
/// `segment` long, so that the first starts at `from` and the last ends at
/// `to`. Units are the caller's (turns, pixels). Empty when the span is not
/// positive.
pub fn segments(from: f32, to: f32, segment: f32, gap: f32) -> Vec<(f32, f32)> {
    let span = to - from;
    if span.is_nan() || span <= 0.0 || segment <= 0.0 || gap < 0.0 {
        return Vec::new();
    }
    let n = ((span + gap) / (segment + gap)).round().max(1.0);
    let len = (span - (n - 1.0) * gap) / n;
    if len <= 0.0 {
        return vec![(from, to)];
    }
    (0..n as usize)
        .map(|i| {
            let start = from + i as f32 * (len + gap);
            (start, (start + len).min(to))
        })
        .collect()
}

/// `count` evenly spaced marks around a closed turn, each `duty` of its slot
/// wide and centred in it, as (from, to) turn fractions.
pub fn dots(count: usize, duty: f32) -> Vec<(f32, f32)> {
    let slot = 1.0 / count.max(1) as f32;
    let len = slot * duty.clamp(0.05, 1.0);
    (0..count.max(1))
        .map(|i| {
            let mid = (i as f32 + 0.5) * slot;
            (mid - len / 2.0, mid + len / 2.0)
        })
        .collect()
}

/// A stretch of a gauge: start and end as fractions of the whole.
pub type Span = (f32, f32);

/// Split `[from, to]` at `at`: the part before and the part after.
pub fn split(from: f32, to: f32, at: f32) -> (Option<Span>, Option<Span>) {
    if at <= from {
        (None, Some((from, to)))
    } else if at >= to {
        (Some((from, to)), None)
    } else {
        (Some((from, at)), Some((at, to)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::{self, Variant};

    #[test]
    fn hidden_capsule_changes_do_not_invalidate_rings() {
        let old = demo::board(Variant::Mockup);
        let mut new = old.clone();
        new.capsule = None;
        let mut prefs = DisplayPrefs {
            show_capsule: false,
            ..Default::default()
        };
        assert!(same_strip(&old, &new, 1., prefs));
        assert!(!same_rail(&old, &new, 1.));
        prefs.density = burndeck_core::RailDensity::Capsule;
        assert!(!same_strip(&old, &new, 1., prefs));
    }

    #[test]
    fn displayed_metrics_captions_and_badges_preserve_status() {
        let b = demo::board(Variant::Mockup);
        let a = b.account("claude-b").unwrap();
        let capsule = b.capsule.as_ref().unwrap();
        let mut prefs = DisplayPrefs::default();
        assert_eq!(capsule_sub(a, capsule, prefs), capsule.sub);
        assert_eq!(percent(Some(0.38), prefs.metric), "38%");
        assert_eq!(ring_badge(a, prefs), Badge::Rank(1));
        prefs.caption = RailCaption::Percent;
        prefs.metric = MetricDisplay::Remaining;
        assert_eq!(caption(a, prefs).as_deref(), Some("62%"));
        assert!(capsule_sub(a, capsule, prefs).starts_with("62% 남음"));
        prefs.metric = MetricDisplay::Used;
        assert_eq!(caption(a, prefs).as_deref(), Some("38%"));
        assert!(capsule_sub(a, capsule, prefs).starts_with("38% 사용"));
        for id in ["claude-c", "codex", "gemini-ent"] {
            let other = b.account(id).unwrap();
            assert_eq!(caption(other, prefs).as_deref(), Some(rail_caption(other)));
        }
        prefs.caption = RailCaption::Hidden;
        assert_eq!(caption(a, prefs), None);
        prefs.show_rank_badges = false;
        assert_eq!(ring_badge(a, prefs), Badge::None);
        assert_eq!(
            ring_badge(
                demo::board(Variant::SignIn).account("codex").unwrap(),
                prefs
            ),
            Badge::SignIn
        );
        assert_eq!(
            ring_badge(
                demo::board(Variant::Done).account("claude-a").unwrap(),
                prefs
            ),
            Badge::Done
        );
    }

    #[test]
    fn mockup_gauges() {
        let b = demo::board(Variant::Mockup);
        let gauge = |id: &str| long_gauge(b.account(id).unwrap());

        let a = gauge("claude-a");
        assert_eq!((a.texture, a.amber, a.violet), (Texture::Solid, None, None));
        assert!((a.used.unwrap() - 0.84).abs() < 1e-6);
        assert!((a.elapsed.unwrap() - 0.75).abs() < 1e-6);
        assert!(a.counts && a.has_arc());

        // Rank 1: amber from 38 % to the tick at about 84 %.
        let cb = gauge("claude-b");
        let (from, to) = cb.amber.unwrap();
        assert!((from - 0.38).abs() < 1e-6 && (to - 0.835).abs() < 0.002);
        assert_eq!(cb.violet, None);

        // Stale: dashed, the tick still counts.
        let c = gauge("claude-c");
        assert_eq!((c.texture, c.amber), (Texture::Dashed, None));
        assert!(c.counts && c.elapsed.is_some());

        // Over pace: violet from the tick to the end of the arc.
        let cx = gauge("codex");
        let (from, to) = cx.violet.unwrap();
        assert!((from - 0.32).abs() < 0.002 && (to - 0.57).abs() < 1e-6);
        assert!(shows_lock(b.account("codex").unwrap()));
        let short = short_gauge(b.account("codex").unwrap());
        assert_eq!(short.violet, Some((0.0, 0.97)));

        // Manual: nothing to draw.
        let ent = gauge("gemini-ent");
        assert_eq!(ent, Gauge::NO_VALUE);
        assert!(!ent.has_arc());
        assert_eq!(
            short_gauge(b.account("gemini-ent").unwrap()).texture,
            Texture::Dotted
        );

        // Not started: a real zero on a solid track, no arc.
        let short = short_gauge(b.account("claude-b").unwrap());
        assert_eq!((short.texture, short.used), (Texture::Solid, Some(0.0)));
        assert!(!short.has_arc());
        assert_eq!(short.elapsed, None, "no tick before the window starts");
        // No short window at all (Grok): solid, empty.
        let short = short_gauge(b.account("grok").unwrap());
        assert_eq!((short.texture, short.used), (Texture::Solid, None));

        let badges: Vec<Badge> = b.accounts.iter().map(badge).collect();
        assert_eq!(
            badges,
            [
                Badge::None,
                Badge::Rank(1),
                Badge::None,
                Badge::None,
                Badge::Rank(3),
                Badge::None,
                Badge::Rank(2)
            ]
        );
        let glyphs: Vec<CaptionGlyph> = b
            .accounts
            .iter()
            .map(|a| caption_glyph(a.caption_kind))
            .collect();
        assert_eq!(
            glyphs,
            [
                CaptionGlyph::None,
                CaptionGlyph::None,
                CaptionGlyph::Clock,
                CaptionGlyph::Lock,
                CaptionGlyph::None,
                CaptionGlyph::Question,
                CaptionGlyph::None
            ]
        );
    }

    #[test]
    fn numbers_that_do_not_count_get_no_colour() {
        let b = demo::board(Variant::SignIn);
        // Signed out with an old value: dashed ring, muted tick, no colour.
        let c = b.account("claude-c").unwrap();
        let g = long_gauge(c);
        assert_eq!(
            (g.texture, g.amber, g.violet, g.counts),
            (Texture::Dashed, None, None, false)
        );
        assert!(g.has_arc());
        assert_eq!(badge(c), Badge::SignIn);
        assert!(!shows_lock(c));
        // Signed out without any value: dotted.
        let cx = b.account("codex").unwrap();
        assert_eq!(long_gauge(cx), Gauge::NO_VALUE);
        assert_eq!(badge(cx), Badge::SignIn);
        assert_eq!(caption_glyph(cx.caption_kind), CaptionGlyph::None);

        let done = demo::board(Variant::Done);
        let a = done.account("claude-a").unwrap();
        assert_eq!(badge(a), Badge::Done);
        assert_eq!(long_gauge(a).used, Some(1.0));
        assert_eq!(long_gauge(a).violet, None);

        let ten = demo::board(Variant::Ten);
        // Stale and behind the clock: dashed arc and amber together.
        let stale = long_gauge(ten.account("claude-c").unwrap());
        assert_eq!(stale.texture, Texture::Dashed);
        assert!(stale.amber.is_some());
        // Rate limited without a value: dotted, question mark.
        let lab = ten.account("gemini-lab").unwrap();
        assert_eq!(long_gauge(lab).texture, Texture::Dotted);
        assert_eq!(caption_glyph(lab.caption_kind), CaptionGlyph::Question);
        // Untouched pool: an empty solid track; its clock is not running, so
        // there is no tick and no amber.
        let fresh = long_gauge(ten.account("gemini").unwrap());
        assert_eq!((fresh.texture, fresh.used), (Texture::Solid, Some(0.0)));
        assert_eq!((fresh.elapsed, fresh.amber), (None, None));
    }

    #[test]
    fn visible_inputs_ignore_poll_bookkeeping_and_subpixel_clock_noise() {
        let b = demo::board(Variant::Mockup);
        let mut newer = b.clone();
        newer.generated_at += 1;
        newer.last_updated = None;
        newer.accounts[0].plan = None;
        newer.accounts[0].score += 1.0;
        newer.accounts[0].long.as_mut().unwrap().elapsed = Some(0.750001);
        assert!(same_rail(&b, &newer, 1.0));
        newer.accounts[0].long.as_mut().unwrap().elapsed = Some(0.8);
        assert!(!same_rail(&b, &newer, 1.0));
    }

    #[test]
    fn missing_live_zero_and_stale_zero_use_different_tracks() {
        let mut a = demo::board(Variant::Mockup)
            .account("codex")
            .unwrap()
            .clone();
        let long = a.long.as_mut().unwrap();
        long.used = Some(0.0);
        long.not_started = true;
        assert_eq!(long_gauge(&a).texture, Texture::Solid);
        a.trust = Trust::Stale;
        assert_eq!(long_gauge(&a).texture, Texture::Dashed);
        a.long = None;
        assert_eq!(long_gauge(&a).texture, Texture::Dotted);
        a.trust = Trust::Live;
        assert_eq!(long_gauge(&a).texture, Texture::Dotted);
    }

    #[test]
    fn markers_are_independent_of_ranking() {
        let board = demo::board(Variant::Ten);
        let a = board.account("gemini").unwrap();
        assert_eq!(a.long.as_ref().unwrap().scope.as_deref(), Some("gemini"));
        assert_eq!(satellite(a).unwrap().scope.as_deref(), Some("3p"));
        assert_eq!(satellite(&board.accounts[0]).unwrap().label, "Fable 주간");
        let mut estimated = a.clone();
        estimated.long.as_mut().unwrap().estimated = true;
        assert_eq!(rail_caption(&estimated), fmt::ESTIMATED);
        for text in [fmt::NOT_STARTED, "100% 남음 · 미시작", "100% 버려질 예정"] {
            let label = qualified(&estimated, text);
            assert!(label.contains(fmt::ESTIMATED) && !label.contains(fmt::NOT_STARTED));
        }
        assert_eq!(
            empty_title(&demo::board_with_accounts(0)),
            "연결된 계정 없음"
        );
        assert_eq!(
            empty_title(&demo::board(Variant::Unknown)),
            "사용량 조회 중"
        );
        assert_eq!(
            empty_title(&demo::board(Variant::Done)),
            "지금 추천할 계정 없음"
        );
    }

    #[test]
    fn segments_fill_the_span_exactly() {
        let s = segments(0.38, 0.84, 0.034, 0.018);
        assert!(s.len() >= 8);
        assert!((s[0].0 - 0.38).abs() < 1e-6);
        assert!((s.last().unwrap().1 - 0.84).abs() < 1e-5);
        let len = s[0].1 - s[0].0;
        for pair in s.windows(2) {
            assert!((pair[1].0 - pair[0].1 - 0.018).abs() < 1e-5, "even gaps");
            assert!((pair[1].1 - pair[1].0 - len).abs() < 1e-5, "even segments");
        }
        // Close to the wanted segment length.
        assert!((len - 0.034).abs() < 0.008);
        // A span shorter than one segment is one short segment.
        assert_eq!(segments(0.5, 0.51, 0.034, 0.018), vec![(0.5, 0.51)]);
        assert!(segments(0.5, 0.5, 0.034, 0.018).is_empty());
        assert!(segments(0.6, 0.5, 0.034, 0.018).is_empty());
        assert!(segments(0.0, f32::NAN, 0.034, 0.018).is_empty());
        assert!(segments(0.0, 1.0, 0.0, 0.018).is_empty());
    }

    #[test]
    fn dots_and_splits() {
        let d = dots(16, 1.0 / 3.0);
        assert_eq!(d.len(), 16);
        assert!(d[0].0 > 0.0 && d[15].1 < 1.0);
        assert!((d[1].0 - d[0].0 - 1.0 / 16.0).abs() < 1e-6);
        assert_eq!(dots(0, 0.5).len(), 1);

        assert_eq!(split(0.0, 0.5, 0.3), (Some((0.0, 0.3)), Some((0.3, 0.5))));
        assert_eq!(split(0.0, 0.5, 0.7), (Some((0.0, 0.5)), None));
        assert_eq!(split(0.2, 0.5, 0.1), (None, Some((0.2, 0.5))));
    }
}
