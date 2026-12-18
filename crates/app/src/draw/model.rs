//! What a ring or bar shows, derived from an `AccountView` without touching
//! any graphics: which texture, where the arc ends, where amber and violet
//! go. The numbers themselves are the board's; nothing is recomputed here.

use burndeck_core::board::{AccountView, CaptionKind, WindowView};
use burndeck_core::{Band, Trust};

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
    let texture = texture_for(account.trust, window);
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
