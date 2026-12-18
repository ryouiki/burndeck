//! Demo boards for offscreen renders and layout tests.
//!
//! Every board here is produced by the real core pipeline
//! (`Config` + `AccountState`s + `History` -> `build_board`), so what the
//! renders show is what the same readings would show in the running app.
//! "Now" is fixed at 목 14:20 KST (2026-12-17), the instant of the design
//! spec's worked example. All values are made up.

use burndeck_core::time::{HOUR, MINUTE};
use burndeck_core::{
    build_board, AccountConfig, AccountState, Board, Config, EpochSecs, FetchError, History,
    LocalClock, Provider, Reading, SourceKind, UsageWindow,
};

const WEEK_MIN: u32 = 10_080;
const MONTH_MIN: u32 = 43_200;
const FIVE_HOURS_MIN: u32 = 300;

/// Korea Standard Time; the demo's wall clock.
pub const CLOCK: LocalClock = LocalClock::from_hours(9);

/// 2026-12-17 14:20 KST (a Thursday), as UTC seconds.
pub const NOW: EpochSecs = 1_797_484_800;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Variant {
    /// The seven accounts of the approved mockup.
    Mockup,
    /// One account.
    Single,
    /// Ten accounts in every state the rail can show.
    Ten,
    /// First launch: nothing has been fetched yet.
    Unknown,
    /// The mockup with accounts at 100 % ("완소").
    Done,
    /// The mockup with accounts that need a sign-in.
    SignIn,
}

impl Variant {
    pub const ALL: [Variant; 6] = [
        Variant::Mockup,
        Variant::Single,
        Variant::Ten,
        Variant::Unknown,
        Variant::Done,
        Variant::SignIn,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Variant::Mockup => "mockup",
            Variant::Single => "single",
            Variant::Ten => "ten",
            Variant::Unknown => "unknown",
            Variant::Done => "done",
            Variant::SignIn => "signin",
        }
    }

    pub fn parse(text: &str) -> Option<Variant> {
        let text = text.to_ascii_lowercase();
        Variant::ALL.into_iter().find(|v| v.as_str() == text)
    }
}

/// A board with the clock and poll time the drawing layer needs next to it.
#[derive(Debug, Clone, PartialEq)]
pub struct Demo {
    pub board: Board,
    pub clock: LocalClock,
    /// When the next poll is due (the panel footer shows it).
    pub next_poll: Option<EpochSecs>,
}

/// Config and states before they become a board.
#[derive(Default)]
struct Seed {
    config: Config,
    states: Vec<AccountState>,
}

impl Seed {
    fn add(&mut self, account: AccountConfig, state: Option<AccountState>) {
        self.config.accounts.push(account);
        self.states.extend(state);
    }

    fn truncate(&mut self, n: usize) {
        self.config.accounts.truncate(n);
    }

    fn board(&self) -> Board {
        debug_assert!(self.config.validate().is_ok(), "demo config must be valid");
        build_board(&self.config, &self.states, &History::new(), NOW, &CLOCK)
    }
}

fn account(id: &str, provider: Provider, label: &str, initial: &str) -> AccountConfig {
    AccountConfig::new(id, provider, label, initial)
}

fn weekly(percent: f64, secs_left: i64) -> UsageWindow {
    UsageWindow::from_percent("주간", Some(WEEK_MIN), percent).with_resets_at(NOW + secs_left)
}

fn five_hour(percent: f64, secs_left: Option<i64>) -> UsageWindow {
    UsageWindow::from_percent("5시간", Some(FIVE_HOURS_MIN), percent)
        .with_resets_at_opt(secs_left.map(|s| NOW + s))
}

/// A state whose last successful fetch was `age_secs` ago.
fn fetched(
    id: &str,
    age_secs: i64,
    method: &str,
    plan: Option<&str>,
    windows: Vec<UsageWindow>,
) -> AccountState {
    let mut reading = Reading::new(SourceKind::Official, method, NOW - age_secs);
    reading.plan = plan.map(str::to_string);
    reading.windows = windows;
    let mut state = AccountState::new(id);
    state.apply(Ok(reading), NOW - age_secs);
    state
}

/// A state whose only fetch so far failed a minute ago.
fn failed(id: &str, error: FetchError) -> AccountState {
    let mut state = AccountState::new(id);
    state.apply(Err(error), NOW - MINUTE);
    state
}

fn mockup_seed() -> Seed {
    let mut seed = Seed::default();
    // On pace: 84 % used, 75 % of the week gone.
    seed.add(
        account("claude-a", Provider::Claude, "Claude A", "A"),
        Some(fetched(
            "claude-a",
            3 * MINUTE,
            "statusline",
            Some("Max 20x"),
            vec![five_hour(62.0, Some(2 * HOUR)), weekly(84.0, 42 * HOUR)],
        )),
    );
    // Rank 1: 38 % used with 84 % of the week gone; resets 금 18:00.
    seed.add(
        account("claude-b", Provider::Claude, "Claude B", "B"),
        Some(fetched(
            "claude-b",
            6 * MINUTE,
            "statusline",
            Some("Max 5x"),
            vec![five_hour(0.0, None), weekly(38.0, 27 * HOUR + 40 * MINUTE)],
        )),
    );
    // Stale: last seen nine hours ago, nothing to burn.
    seed.add(
        account("claude-c", Provider::Claude, "Claude C", "C"),
        Some(fetched(
            "claude-c",
            9 * HOUR + 8 * MINUTE,
            "statusline",
            Some("Pro"),
            vec![
                five_hour(30.0, Some(-6 * HOUR)),
                weekly(48.0, 92 * HOUR + 24 * MINUTE),
            ],
        )),
    );
    // Locked for 45 minutes, and over pace.
    seed.add(
        account("codex", Provider::Codex, "Codex", "Cx"),
        Some(fetched(
            "codex",
            2 * MINUTE,
            "app-server",
            Some("Plus"),
            vec![
                five_hour(97.0, Some(45 * MINUTE)),
                weekly(57.0, 114 * HOUR + 15 * MINUTE),
            ],
        )),
    );
    // Rank 3: a small gap.
    let mut gemini = account("gemini", Provider::Gemini, "Gemini 개인", "개");
    gemini.poll_minutes = Some(30);
    seed.add(
        gemini,
        Some(fetched(
            "gemini",
            10 * MINUTE,
            "agy usage",
            None,
            vec![
                five_hour(18.0, Some(3 * HOUR)),
                weekly(47.0, 78 * HOUR + 53 * MINUTE),
            ],
        )),
    );
    // Manual: never fetched on this machine.
    let mut enterprise = account("gemini-ent", Provider::Gemini, "Gemini 엔터프라이즈", "엔");
    enterprise.manual = true;
    seed.add(enterprise, None);
    // Rank 2: almost untouched, but the reset is days away.
    seed.add(
        account("grok", Provider::Grok, "Grok", "Gk"),
        Some(fetched(
            "grok",
            5 * MINUTE,
            "agent stdio",
            Some("SuperGrok"),
            vec![weekly(9.0, 90 * HOUR + 40 * MINUTE)],
        )),
    );
    seed
}

fn ten_seed() -> Seed {
    let mut seed = Seed::default();
    // 1. Live, behind the clock: the one to burn.
    seed.add(
        account("claude-a", Provider::Claude, "Claude A", "A"),
        Some(fetched(
            "claude-a",
            4 * MINUTE,
            "statusline",
            Some("Max 20x"),
            vec![
                five_hour(12.0, Some(4 * HOUR)),
                weekly(31.0, 30 * HOUR),
                UsageWindow::from_percent("Fable 주간", Some(WEEK_MIN), 69.0)
                    .with_resets_at(NOW + 30 * HOUR)
                    .with_scope("fable"),
            ],
        )),
    );
    // 2. Live, on pace, with a label that must be cut.
    seed.add(
        account(
            "claude-b",
            Provider::Claude,
            "Claude B 업무용 공용 계정",
            "B",
        ),
        Some(fetched(
            "claude-b",
            7 * MINUTE,
            "statusline",
            Some("Max 5x"),
            vec![five_hour(40.0, Some(HOUR)), weekly(66.0, 60 * HOUR)],
        )),
    );
    // 3. Stale and behind the clock: dashed arc, amber gap.
    seed.add(
        account("claude-c", Provider::Claude, "Claude C", "C"),
        Some(fetched(
            "claude-c",
            45 * MINUTE,
            "statusline",
            Some("Pro"),
            vec![weekly(20.0, 100 * HOUR)],
        )),
    );
    // 4. Locked for almost the whole five hours, and over pace.
    seed.add(
        account("codex", Provider::Codex, "Codex", "Cx"),
        Some(fetched(
            "codex",
            2 * MINUTE,
            "app-server",
            Some("Plus"),
            vec![
                five_hour(100.0, Some(4 * HOUR + 59 * MINUTE)),
                weekly(71.0, 96 * HOUR),
            ],
        )),
    );
    // 5. Used up: the goal state.
    seed.add(
        account("codex-team", Provider::Codex, "Codex 팀 워크스페이스", "팀"),
        Some(fetched(
            "codex-team",
            8 * MINUTE,
            "app-server",
            Some("Team"),
            vec![weekly(100.0, 20 * HOUR)],
        )),
    );
    // 6. Untouched primary and two more constrained secondary buckets.
    let mut gemini = account("gemini", Provider::Gemini, "Gemini 개인", "개");
    gemini.poll_minutes = Some(30);
    gemini.primary_scope = Some("gemini".into());
    seed.add(
        gemini,
        Some(fetched(
            "gemini",
            12 * MINUTE,
            "agy usage",
            None,
            vec![
                UsageWindow::from_percent("Gemini 5시간", Some(FIVE_HOURS_MIN), 0.0)
                    .with_scope("gemini"),
                UsageWindow::from_percent("Gemini 주간", Some(WEEK_MIN), 0.0).with_scope("gemini"),
                UsageWindow::from_percent("Claude and GPT 주간", Some(WEEK_MIN), 36.0)
                    .with_resets_at(NOW + 88 * HOUR)
                    .with_scope("3p"),
                UsageWindow::from_percent("Claude and GPT 5시간", Some(FIVE_HOURS_MIN), 21.0)
                    .with_resets_at(NOW + HOUR)
                    .with_scope("3p"),
            ],
        )),
    );
    // 7. Manual.
    let mut enterprise = account("gemini-ent", Provider::Gemini, "Gemini 엔터프라이즈", "엔");
    enterprise.manual = true;
    seed.add(enterprise, None);
    // 8. The usage query itself is throttled and there is no value yet.
    seed.add(
        account("gemini-lab", Provider::Gemini, "Gemini Lab", "L"),
        Some(failed("gemini-lab", FetchError::rate_limited("429"))),
    );
    // 9. Signed out after a value had been read: dashed ring, red dot.
    let mut grok = fetched(
        "grok",
        3 * HOUR,
        "agent stdio",
        Some("SuperGrok"),
        vec![weekly(52.0, 70 * HOUR)],
    );
    grok.apply(Err(FetchError::sign_in("401")), NOW - MINUTE);
    seed.add(account("grok", Provider::Grok, "Grok", "Gk"), Some(grok));
    // 10. A monthly window with a long countdown.
    seed.add(
        account("grok-b", Provider::Grok, "Grok B", "G2"),
        Some(fetched(
            "grok-b",
            9 * MINUTE,
            "agent stdio",
            Some("SuperGrok Heavy"),
            vec![UsageWindow::from_percent("월간", Some(MONTH_MIN), 48.0)
                .with_resets_at(NOW + 12 * 24 * HOUR + 21 * HOUR)],
        )),
    );
    seed
}

fn single_seed() -> Seed {
    let mut seed = Seed::default();
    seed.add(
        account("claude", Provider::Claude, "Claude", "C"),
        Some(fetched(
            "claude",
            2 * MINUTE,
            "statusline",
            Some("Max 5x"),
            vec![
                five_hour(24.0, Some(3 * HOUR + 20 * MINUTE)),
                weekly(41.0, 50 * HOUR),
            ],
        )),
    );
    seed
}

fn unknown_seed() -> Seed {
    let mut seed = mockup_seed();
    seed.states.clear();
    for account in &mut seed.config.accounts {
        account.manual = false;
    }
    seed
}

fn done_seed() -> Seed {
    let mut seed = mockup_seed();
    seed.states.retain(|s| s.id != "claude-a" && s.id != "grok");
    seed.states.push(fetched(
        "claude-a",
        3 * MINUTE,
        "statusline",
        Some("Max 20x"),
        vec![five_hour(100.0, Some(2 * HOUR)), weekly(100.0, 42 * HOUR)],
    ));
    seed.states.push(fetched(
        "grok",
        5 * MINUTE,
        "agent stdio",
        Some("SuperGrok"),
        vec![weekly(100.0, 90 * HOUR + 40 * MINUTE)],
    ));
    seed
}

fn sign_in_seed() -> Seed {
    let mut seed = mockup_seed();
    // Claude C: an old value, then the login was revoked.
    if let Some(state) = seed.states.iter_mut().find(|s| s.id == "claude-c") {
        state.apply(Err(FetchError::sign_in("401")), NOW - MINUTE);
    }
    // Codex: never read, no credentials. Grok: the token has expired.
    seed.states.retain(|s| s.id != "codex" && s.id != "grok");
    seed.states
        .push(failed("codex", FetchError::sign_in("no credentials")));
    seed.states
        .push(failed("grok", FetchError::expired("token expired")));
    // Signed in, but agy explicitly reports no personal quota summary.
    if let Some(ent) = seed
        .config
        .accounts
        .iter_mut()
        .find(|a| a.id == "gemini-ent")
    {
        ent.manual = false;
        seed.states.push(failed(
            &ent.id,
            FetchError::unsupported(burndeck_collect::antigravity::NO_QUOTA_SUMMARY_DETAIL),
        ));
    }
    seed
}

fn seed(variant: Variant) -> Seed {
    match variant {
        Variant::Mockup => mockup_seed(),
        Variant::Single => single_seed(),
        Variant::Ten => ten_seed(),
        Variant::Unknown => unknown_seed(),
        Variant::Done => done_seed(),
        Variant::SignIn => sign_in_seed(),
    }
}

/// The board of a variant.
pub fn board(variant: Variant) -> Board {
    seed(variant).board()
}

/// The board of a variant with its clock and next poll time.
pub fn demo(variant: Variant) -> Demo {
    Demo {
        board: board(variant),
        clock: CLOCK,
        next_poll: Some(NOW + 6 * MINUTE),
    }
}

/// The config and account states a variant's board is built from: what a
/// collector would have produced. Lets the live window run on demo data
/// through the same path as real data.
pub fn inputs(variant: Variant) -> (Config, Vec<AccountState>) {
    let seed = seed(variant);
    (seed.config, seed.states)
}

/// The first `n` (at most ten) accounts of [`Variant::Ten`].
pub fn board_with_accounts(n: usize) -> Board {
    let mut seed = ten_seed();
    seed.truncate(n);
    seed.board()
}

#[cfg(test)]
mod tests {
    use super::*;
    use burndeck_core::board::CaptionKind;
    use burndeck_core::{fmt, parse_iso8601, Band, Trust};

    #[test]
    fn now_is_thursday_afternoon_in_seoul() {
        assert_eq!(parse_iso8601("2026-12-17T14:20:00+09:00"), Some(NOW));
        assert_eq!(fmt::weekday_time(NOW, &CLOCK), "목 14:20");
    }

    #[test]
    fn mockup_reproduces_the_approved_states() {
        let d = demo(Variant::Mockup);
        let b = &d.board;
        let labels: Vec<&str> = b.accounts.iter().map(|a| a.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "Claude A",
                "Claude B",
                "Claude C",
                "Codex",
                "Gemini 개인",
                "Gemini 엔터프라이즈",
                "Grok"
            ]
        );
        let ranks: Vec<Option<u8>> = b.accounts.iter().map(|a| a.rank).collect();
        assert_eq!(ranks, [None, Some(1), None, None, Some(3), None, Some(2)]);

        let a = b.account("claude-a").unwrap();
        assert_eq!((a.trust, a.band), (Trust::Live, Some(Band::OnPace)));
        assert_eq!(a.caption, "1일 18시간");
        assert_eq!(a.caption_compact, "1일18h");
        assert_eq!(a.excluded_reason.as_deref(), Some("순항"));

        let cb = b.account("claude-b").unwrap();
        assert_eq!(cb.band, Some(Band::Surplus));
        assert_eq!(cb.caption, "1일 3시간");
        assert_eq!(cb.queue_note.as_deref(), Some("55% 버려질 예정"));
        assert_eq!(
            cb.forecast.as_deref(),
            Some("이 속도면 리셋 때 55%가 버려져요")
        );
        let long = cb.long.as_ref().unwrap();
        assert_eq!(
            fmt::reset_line(long.resets_at.unwrap(), NOW, &CLOCK),
            "금 18:00 리셋"
        );
        assert!(cb.short.as_ref().unwrap().not_started);
        let capsule = b.capsule.as_ref().unwrap();
        assert_eq!(capsule.title, "Claude B");
        assert_eq!(capsule.sub, "62% 남음 · 1일 3시간");

        let c = b.account("claude-c").unwrap();
        assert_eq!(c.trust, Trust::Stale);
        assert_eq!(
            (c.caption_kind, c.caption_compact.as_str()),
            (CaptionKind::Age, "9h전")
        );
        assert_eq!(c.excluded_reason.as_deref(), Some("9시간 전 값"));

        let cx = b.account("codex").unwrap();
        assert!(cx.locked);
        assert_eq!(cx.band, Some(Band::Over));
        assert_eq!(
            (cx.caption_kind, cx.caption.as_str()),
            (CaptionKind::Lock, "45분")
        );

        let gm = b.account("gemini").unwrap();
        assert_eq!(gm.band, Some(Band::Surplus));
        assert_eq!(gm.caption, "3일 6시간");
        assert_eq!(
            gm.queue_note.as_deref(),
            Some("11% 버려질 예정 · 급하진 않음")
        );

        let ent = b.account("gemini-ent").unwrap();
        assert_eq!(ent.trust, Trust::Manual);

        let gk = b.account("grok").unwrap();
        assert_eq!(gk.caption, "3일 18시간");
        assert_eq!(
            gk.queue_note.as_deref(),
            Some("80% 버려질 예정 · 급하진 않음")
        );

        assert_eq!(
            fmt::updated_line(b.last_updated, d.next_poll, &d.clock).as_deref(),
            Some("마지막 갱신 14:18 · 다음 14:26")
        );
        assert_eq!(
            b.excluded_line().as_deref(),
            Some(format!("제외: Claude A 순항 · Claude C 9시간 전 값 · Codex 45분 뒤 풀림 · Gemini 엔터프라이즈 {}",ent.caption).as_str())
        );
    }

    #[test]
    fn variants_show_what_they_are_named_for() {
        let single = board(Variant::Single);
        assert_eq!(single.accounts.len(), 1);
        assert_eq!(single.next, Some(0));

        let ten = board(Variant::Ten);
        assert_eq!(ten.accounts.len(), 10);
        let trusts: Vec<Trust> = ten.accounts.iter().map(|a| a.trust).collect();
        for wanted in [
            Trust::Live,
            Trust::Stale,
            Trust::Manual,
            Trust::RateLimited,
            Trust::SignIn,
        ] {
            assert!(trusts.contains(&wanted), "{wanted:?} missing from the ten");
        }
        let by_id = |id: &str| ten.account(id).unwrap();
        assert_eq!(by_id("claude-a").rank, Some(1));
        assert_eq!(
            by_id("claude-c").band,
            Some(Band::Surplus),
            "stale with an amber gap"
        );
        assert!(by_id("codex").locked);
        assert_eq!(by_id("codex").caption_compact, "4h59분");
        assert_eq!(by_id("codex-team").band, Some(Band::Done));
        assert_eq!(by_id("gemini").caption_kind, CaptionKind::NotStarted);
        assert_eq!(by_id("gemini-lab").caption_compact, "제한");
        assert!(by_id("grok").long.is_some(), "the last ring stays, dashed");
        assert_eq!(by_id("grok").band, None);
        assert_eq!(by_id("grok-b").caption_compact, "12일21h");
        // Four provider groups.
        let changes = ten
            .accounts
            .windows(2)
            .filter(|w| w[0].provider != w[1].provider)
            .count();
        assert_eq!(changes, 3);

        let unknown = board(Variant::Unknown);
        assert_eq!(unknown.accounts.len(), 7);
        assert!(unknown.accounts.iter().all(|a| a.trust == Trust::Unknown));
        assert_eq!((unknown.next, unknown.capsule.as_ref()), (None, None));
        assert_eq!(unknown.last_updated, None);

        let done = board(Variant::Done);
        assert_eq!(done.account("claude-a").unwrap().band, Some(Band::Done));
        assert_eq!(done.account("claude-a").unwrap().status, "완소");
        assert_eq!(done.account("grok").unwrap().band, Some(Band::Done));

        let sign_in = board(Variant::SignIn);
        let c = sign_in.account("claude-c").unwrap();
        assert_eq!(
            (c.trust, c.caption_compact.as_str()),
            (Trust::SignIn, "로그인")
        );
        assert!(c.long.is_some());
        let cx = sign_in.account("codex").unwrap();
        assert_eq!(cx.trust, Trust::SignIn);
        assert!(cx.long.is_none());
        assert_eq!(sign_in.account("grok").unwrap().caption_compact, "만료");
        let ent = sign_in.account("gemini-ent").unwrap();
        assert!(ent.has_shared_quota());
        assert_eq!(ent.caption_compact, "공유");
        assert_eq!(
            ent.status,
            "Enterprise 공유 한도 · 개인 사용량을 조회할 수 없습니다."
        );
    }

    #[test]
    fn account_counts_from_zero_to_ten() {
        for n in 0..=10 {
            assert_eq!(board_with_accounts(n).accounts.len(), n);
        }
        assert_eq!(board_with_accounts(25).accounts.len(), 10);
        for v in Variant::ALL {
            assert_eq!(Variant::parse(v.as_str()), Some(v));
        }
        assert_eq!(Variant::parse("MOCKUP"), Some(Variant::Mockup));
        assert_eq!(Variant::parse("nope"), None);
    }
}
