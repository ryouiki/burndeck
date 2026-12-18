//! The data model shared by collectors, storage and the UI.
//!
//! Units used everywhere in this crate:
//! - instants are [`EpochSecs`] (UTC seconds);
//! - usage is a fraction `0.0..=1.0` of the window's limit (never percent);
//! - window lengths are whole minutes.

use serde::{Deserialize, Deserializer, Serialize};

use crate::normalize::{self, WindowSelection};
use crate::time::EpochSecs;

/// Deserialise a hand-written enum value (config file): case-insensitive,
/// and with a Korean message that lists the valid spellings when it is not
/// one of them.
pub(crate) fn de_choice<'de, D, T>(
    deserializer: D,
    key: &str,
    parse: impl Fn(&str) -> Option<T>,
    choices: &[&str],
) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
{
    let text = String::deserialize(deserializer)?;
    parse(&text).ok_or_else(|| {
        let list: Vec<String> = choices.iter().map(|c| format!("\"{c}\"")).collect();
        serde::de::Error::custom(format!(
            "{key} \"{}\"은(는) 쓸 수 없는 값입니다. {} 중 하나를 쓰세요",
            text.trim(),
            list.join(" | ")
        ))
    })
}

/// Which service an account belongs to. Serialised lowercase; read
/// case-insensitively.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Claude,
    Codex,
    Gemini,
    Grok,
}

impl Provider {
    pub const ALL: [Provider; 4] = [
        Provider::Claude,
        Provider::Codex,
        Provider::Gemini,
        Provider::Grok,
    ];

    /// The config / JSON spelling: `"claude"`, `"codex"`, `"gemini"`, `"grok"`.
    pub fn as_str(self) -> &'static str {
        match self {
            Provider::Claude => "claude",
            Provider::Codex => "codex",
            Provider::Gemini => "gemini",
            Provider::Grok => "grok",
        }
    }

    /// Inverse of [`Provider::as_str`], case-insensitive.
    pub fn parse(s: &str) -> Option<Provider> {
        Provider::ALL
            .into_iter()
            .find(|p| p.as_str().eq_ignore_ascii_case(s.trim()))
    }

    /// Name shown to the user: `"Claude"`, `"Codex"`, `"Gemini"`, `"Grok"`.
    pub fn display_name(self) -> &'static str {
        match self {
            Provider::Claude => "Claude",
            Provider::Codex => "Codex",
            Provider::Gemini => "Gemini",
            Provider::Grok => "Grok",
        }
    }

    /// The slowest polling this provider should get by default, in minutes.
    /// Gemini (Antigravity) is polled every 30 minutes unless the account
    /// sets its own `poll_minutes`; the others follow `general.poll_minutes`.
    pub fn poll_floor_minutes(self) -> u32 {
        match self {
            Provider::Gemini => 30,
            _ => 0,
        }
    }
}

impl<'de> Deserialize<'de> for Provider {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        de_choice(
            d,
            "provider",
            Provider::parse,
            &Provider::ALL.map(Provider::as_str),
        )
    }
}

/// Which collector produced a reading. Serialised lowercase.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SourceKind {
    /// The provider's documented path (CLI output, statusline payload).
    Official,
    /// A local session record or an explicitly enabled undocumented endpoint.
    Unofficial,
}

/// Which collector(s) an account may use. Config spelling: `"official"`
/// (default), `"unofficial"`, `"official-then-unofficial"`. Read
/// case-insensitively, with `_` accepted for `-`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SourcePref {
    #[default]
    Official,
    Unofficial,
    OfficialThenUnofficial,
}

impl<'de> Deserialize<'de> for SourcePref {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        de_choice(
            d,
            "source",
            SourcePref::parse,
            &SourcePref::ALL.map(SourcePref::as_str),
        )
    }
}

impl SourcePref {
    pub const ALL: [SourcePref; 3] = [
        SourcePref::Official,
        SourcePref::Unofficial,
        SourcePref::OfficialThenUnofficial,
    ];

    /// The config spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            SourcePref::Official => "official",
            SourcePref::Unofficial => "unofficial",
            SourcePref::OfficialThenUnofficial => "official-then-unofficial",
        }
    }

    /// Inverse of [`SourcePref::as_str`]: case-insensitive, `_` reads as `-`.
    pub fn parse(s: &str) -> Option<SourcePref> {
        let wanted = s.trim().replace('_', "-");
        SourcePref::ALL
            .into_iter()
            .find(|p| p.as_str().eq_ignore_ascii_case(&wanted))
    }

    /// The collectors to try, in order. A collector moves on to the next
    /// entry only when the previous one failed.
    pub fn order(self) -> &'static [SourceKind] {
        match self {
            SourcePref::Official => &[SourceKind::Official],
            SourcePref::Unofficial => &[SourceKind::Unofficial],
            SourcePref::OfficialThenUnofficial => &[SourceKind::Official, SourceKind::Unofficial],
        }
    }

    pub fn allows(self, kind: SourceKind) -> bool {
        self.order().contains(&kind)
    }
}

/// What a usage window is for, decided by its length alone
/// (see [`normalize::classify_window`]). Serialised lowercase. A spelling
/// this build does not know (a file from a newer build) reads as `Other`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WindowKind {
    /// The "5 hour" session window (240..=360 minutes).
    Short,
    /// The weekly (10080 minutes) or roughly monthly (40000..=46000) window.
    Long,
    /// Anything else (daily, unknown length, credits).
    #[serde(other)]
    Other,
}

/// Reject identity-like metadata before shortening it or using it in labels.
pub fn safe_metadata(value: &str) -> bool {
    if value.is_empty() || value.chars().count() > 48 {
        return false;
    }
    let (mut digits, mut hex) = (0, 0);
    for c in value.chars() {
        digits = if c.is_ascii_digit() { digits + 1 } else { 0 };
        hex = if c.is_ascii_hexdigit() { hex + 1 } else { 0 };
        if c == '@' || c.is_control() || digits >= 6 || hex >= 8 {
            return false;
        }
    }
    true
}

pub fn safe_label(label: String) -> String {
    if safe_metadata(&label) {
        label
    } else {
        "한도".into()
    }
}

fn safe_scope(scope: String) -> String {
    if safe_metadata(&scope) {
        scope
    } else {
        "other".into()
    }
}

fn de_label<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    String::deserialize(d).map(safe_label)
}
fn de_scope<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(Option::<String>::deserialize(d)?.map(safe_scope))
}
pub fn de_plan<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(Option::<String>::deserialize(d)?.filter(|p| safe_metadata(p)))
}

/// One quota window as reported by a provider.
///
/// `used` is a fraction of the limit and is clamped to `0.0..=1.0` by every
/// constructor and on deserialisation; `NaN` and infinities become `None`.
/// Code that builds the struct literally must keep that invariant itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageWindow {
    pub kind: WindowKind,
    /// Provider wording for the window, e.g. `"5시간"`, `"주간"`, `"Fable 주간"`.
    #[serde(deserialize_with = "de_label")]
    pub label: String,
    /// Window length in minutes when the provider states it or it is known
    /// for that provider. `None` makes pace maths impossible for the window.
    #[serde(default)]
    pub window_minutes: Option<u32>,
    /// Fraction used, `0.0..=1.0`. `None` when the provider gave no number.
    #[serde(default, deserialize_with = "de_unit_opt")]
    pub used: Option<f64>,
    /// When the window resets. `None` when unknown or not started. A value
    /// outside [`normalize::MIN_SANE_EPOCH`]`..`[`normalize::MAX_SANE_EPOCH`]
    /// (a zero sentinel, milliseconds stored as seconds) is read as `None`
    /// on deserialisation and by [`AccountState::apply`].
    #[serde(default, deserialize_with = "de_epoch_opt")]
    pub resets_at: Option<EpochSecs>,
    /// Set for a pool that covers only part of the plan (a single model, a
    /// product such as Antigravity, credits). `None` means the overall pool.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(deserialize_with = "de_scope")]
    pub scope: Option<String>,
}

fn de_unit_opt<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
    Ok(Option::<f64>::deserialize(d)?.and_then(normalize::clamp_unit))
}

fn de_epoch_opt<'de, D: Deserializer<'de>>(d: D) -> Result<Option<EpochSecs>, D::Error> {
    Ok(Option::<EpochSecs>::deserialize(d)?.and_then(normalize::sane_epoch))
}

impl UsageWindow {
    /// See [`without_sliding_reset`](Self::without_sliding_reset).
    pub const SLIDING_RESET_TOLERANCE_SECS: u64 = 180;

    /// A window with no usage and no reset time yet. `kind` comes from
    /// `window_minutes` ([`WindowKind::Other`] when the length is unknown).
    pub fn new(label: impl Into<String>, window_minutes: Option<u32>) -> Self {
        UsageWindow {
            kind: window_minutes.map_or(WindowKind::Other, normalize::classify_window),
            label: safe_label(label.into()),
            window_minutes,
            used: None,
            resets_at: None,
            scope: None,
        }
    }

    /// Provider reported "fraction used" in `0.0..=1.0`.
    pub fn from_fraction(label: impl Into<String>, window_minutes: Option<u32>, used: f64) -> Self {
        Self::new(label, window_minutes).with_used_fraction(used)
    }

    /// Provider reported "percent used" in `0.0..=100.0`.
    pub fn from_percent(
        label: impl Into<String>,
        window_minutes: Option<u32>,
        percent: f64,
    ) -> Self {
        Self::new(label, window_minutes).with_used_percent(percent)
    }

    /// Provider reported "fraction remaining" in `0.0..=1.0`; `used = 1 - remaining`.
    pub fn from_remaining(
        label: impl Into<String>,
        window_minutes: Option<u32>,
        remaining: f64,
    ) -> Self {
        Self::new(label, window_minutes).with_remaining_fraction(remaining)
    }

    /// Provider reported "percent remaining" in `0.0..=100.0`.
    pub fn from_remaining_percent(
        label: impl Into<String>,
        window_minutes: Option<u32>,
        remaining_percent: f64,
    ) -> Self {
        Self::new(label, window_minutes).with_remaining_fraction(remaining_percent / 100.0)
    }

    /// Provider reported a count: `used = 1 - remaining / total`. A zero or
    /// negative `total` leaves `used` as `None`.
    pub fn from_counts(
        label: impl Into<String>,
        window_minutes: Option<u32>,
        remaining: f64,
        total: f64,
    ) -> Self {
        let mut w = Self::new(label, window_minutes);
        w.used = if total > 0.0 {
            normalize::clamp_unit(1.0 - remaining / total)
        } else {
            None
        };
        w
    }

    pub fn with_used_fraction(mut self, used: f64) -> Self {
        self.used = normalize::clamp_unit(used);
        self
    }

    pub fn with_used_percent(mut self, percent: f64) -> Self {
        self.used = normalize::clamp_unit(percent / 100.0);
        self
    }

    pub fn with_remaining_fraction(mut self, remaining: f64) -> Self {
        self.used = normalize::clamp_unit(1.0 - remaining);
        self
    }

    pub fn with_resets_at(mut self, resets_at: EpochSecs) -> Self {
        self.resets_at = Some(resets_at);
        self
    }

    /// Same as [`with_resets_at`](Self::with_resets_at) but keeps `None`.
    pub fn with_resets_at_opt(mut self, resets_at: Option<EpochSecs>) -> Self {
        self.resets_at = resets_at;
        self
    }

    /// Provider reported "resets in N seconds": `resets_at = now + wait_secs`
    /// (a negative wait counts as 0; the sum saturates).
    pub fn with_resets_in(mut self, now: EpochSecs, wait_secs: i64) -> Self {
        self.resets_at = Some(now.saturating_add(wait_secs.max(0)));
        self
    }

    /// Drop a reset time that is not a real one.
    ///
    /// Some providers (Antigravity) report, for a pool that has not been
    /// touched, "the time of this request + the window length": the value
    /// slides forward with every call and never counts down. When the window
    /// holds no usage and its reset time lies within
    /// [`SLIDING_RESET_TOLERANCE_SECS`](Self::SLIDING_RESET_TOLERANCE_SECS)
    /// of `now + length`, the reset time is cleared, which makes the window
    /// "not started" ([`normalize::effective`]). `now` is the time of the
    /// request. Call it last in the builder chain.
    pub fn without_sliding_reset(mut self, now: EpochSecs) -> Self {
        if let (Some(used), Some(reset), Some(minutes)) =
            (self.used, self.resets_at, self.window_minutes)
        {
            let full = now.saturating_add(i64::from(minutes) * crate::time::MINUTE);
            if used <= 0.0 && reset.abs_diff(full) <= Self::SLIDING_RESET_TOLERANCE_SECS {
                self.resets_at = None;
            }
        }
        self
    }

    /// Mark the window as a partial pool (per-model, per-product).
    pub fn with_scope(mut self, scope: impl Into<String>) -> Self {
        self.scope = Some(safe_scope(scope.into()));
        self
    }

    /// Override the kind chosen from the length. Only for a window whose
    /// length the provider does not state but whose role is documented.
    pub fn with_kind(mut self, kind: WindowKind) -> Self {
        self.kind = kind;
        self
    }

    /// `1 - used`, when known.
    pub fn remaining(&self) -> Option<f64> {
        self.used.map(|u| 1.0 - u)
    }
}

/// The result of one successful fetch for one account.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reading {
    pub source: SourceKind,
    /// Short machine name of the collector path, e.g. `"statusline"`,
    /// `"app-server"`, `"oauth-usage"`. Shown in the expanded panel.
    pub method: String,
    /// Plan name as the provider words it (`"Max 5x"`, `"Plus"`), if known.
    #[serde(default)]
    #[serde(deserialize_with = "de_plan")]
    pub plan: Option<String>,
    /// Every window the provider returned, in provider order.
    pub windows: Vec<UsageWindow>,
    /// When the numbers were true. For a snapshot file this is the capture
    /// time, not the time the file was read.
    pub as_of: EpochSecs,
}

impl Reading {
    pub fn new(source: SourceKind, method: impl Into<String>, as_of: EpochSecs) -> Self {
        Reading {
            source,
            method: method.into(),
            plan: None,
            windows: Vec::new(),
            as_of,
        }
    }

    pub fn with_plan(mut self, plan: impl Into<String>) -> Self {
        self.plan = Some(plan.into()).filter(|p| safe_metadata(p));
        self
    }

    pub fn with_window(mut self, window: UsageWindow) -> Self {
        self.windows.push(window);
        self
    }

    /// Which window is the primary long one, which the primary short one and
    /// which are extras, going by the numbers as the provider reported them.
    /// `primary_scope` is the account's `primary_scope` setting
    /// ([`crate::config::AccountConfig::primary_scope`]); pass `None` for
    /// the default rule. See [`normalize::select_windows`].
    pub fn selection(&self, primary_scope: Option<&str>) -> WindowSelection {
        normalize::select_windows(&self.windows, primary_scope)
    }

    /// As [`selection`](Self::selection), but going by what each window
    /// holds at `now` (a window whose reset has passed since the reading
    /// counts as empty). This is the selection the board draws.
    pub fn selection_at(&self, primary_scope: Option<&str>, now: EpochSecs) -> WindowSelection {
        normalize::select_windows_at(&self.windows, primary_scope, self.as_of, now)
    }

    /// The primary long (weekly / monthly) window.
    pub fn long(&self, primary_scope: Option<&str>) -> Option<&UsageWindow> {
        self.selection(primary_scope).long.map(|i| &self.windows[i])
    }

    /// The primary short (5 hour) window.
    pub fn short(&self, primary_scope: Option<&str>) -> Option<&UsageWindow> {
        self.selection(primary_scope)
            .short
            .map(|i| &self.windows[i])
    }

    /// Every window that is neither the primary long nor the primary short.
    pub fn extras(&self, primary_scope: Option<&str>) -> Vec<&UsageWindow> {
        self.selection(primary_scope)
            .extras
            .iter()
            .map(|&i| &self.windows[i])
            .collect()
    }

    /// True when at least one window carries a usage number. A reading that
    /// is not usable is treated like "no reading" when deriving trust.
    pub fn is_usable(&self) -> bool {
        self.windows.iter().any(|w| w.used.is_some())
    }
}

/// Why a fetch failed. Serialised lowercase without separators
/// (`"signin"`, `"ratelimited"`). A spelling this build does not know (a
/// state file from a newer build) reads as `Unknown`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FetchErrorClass {
    /// No credentials on this machine, or the provider rejected them.
    SignIn,
    /// The stored token is past its expiry. Collectors return this without
    /// touching the network; the CLI refreshes the token when it is next used.
    Expired,
    /// HTTP 429 or the CLI's equivalent. The next poll should be skipped.
    RateLimited,
    /// This machine / plan / CLI version cannot provide the data.
    Unsupported,
    /// Timeout, DNS, TLS, process did not start, process timed out.
    Network,
    /// The response arrived but did not have the expected shape.
    Parse,
    #[serde(other)]
    Unknown,
}

impl FetchErrorClass {
    /// The JSON spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            FetchErrorClass::SignIn => "signin",
            FetchErrorClass::Expired => "expired",
            FetchErrorClass::RateLimited => "ratelimited",
            FetchErrorClass::Unsupported => "unsupported",
            FetchErrorClass::Network => "network",
            FetchErrorClass::Parse => "parse",
            FetchErrorClass::Unknown => "unknown",
        }
    }
}

/// A failed fetch.
///
/// # Secrets
///
/// `detail` is written to the snapshot file and may be shown on screen, so it
/// must never contain a token, cookie, API key, e-mail address, account id or
/// a raw response body. Put in an HTTP status, an exit code or a short fixed
/// phrase.
///
/// As a second line of defence [`FetchError::scrub_detail`] runs on every
/// path into the stored state: [`FetchError::new`], deserialisation and
/// [`AccountState::apply`] (which also covers a literally built value). It
/// cannot recognise every secret, so the rule above still stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FetchError {
    pub class: FetchErrorClass,
    #[serde(default, deserialize_with = "de_detail")]
    pub detail: String,
}

fn de_detail<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(FetchError::scrub_detail(&String::deserialize(d)?))
}

impl FetchError {
    /// Stable marker for agy's explicit no-summary response. Never infer this
    /// from a generic exit code, a missing CLI or an empty set of buckets.
    pub const AGY_NO_QUOTA_SUMMARY: &'static str = "agy account has no personal quota summary";
    pub const CODEX_RENEWAL_REQUIRED: &'static str = "Codex login renewal needed";
    pub const CODEX_EXPIRY_UNKNOWN: &'static str = "Codex login expiry unknown";

    /// Neither case establishes an expired or revoked login.
    pub fn codex_renewal_pending(&self, provider: Provider) -> bool {
        provider == Provider::Codex
            && self.class == FetchErrorClass::SignIn
            && matches!(
                self.detail.as_str(),
                Self::CODEX_RENEWAL_REQUIRED | Self::CODEX_EXPIRY_UNKNOWN
            )
    }

    pub fn is_shared_quota(&self, provider: Provider) -> bool {
        provider == Provider::Gemini
            && self.class == FetchErrorClass::Unsupported
            && self.detail == Self::AGY_NO_QUOTA_SUMMARY
    }

    pub const MAX_DETAIL_CHARS: usize = 160;
    /// A run of this many characters from `[A-Za-z0-9_.-]` looks like a
    /// token, key or id and is replaced by [`FetchError::REDACTED`].
    pub const SECRET_RUN_CHARS: usize = 20;
    /// What a scrubbed word is replaced with.
    pub const REDACTED: &'static str = "***";

    pub fn new(class: FetchErrorClass, detail: impl AsRef<str>) -> Self {
        FetchError {
            class,
            detail: Self::scrub_detail(detail.as_ref()),
        }
    }

    /// Make a detail text safe to store and show:
    /// - whitespace and control characters become single spaces;
    /// - a word containing `@` (an e-mail address) becomes `***`;
    /// - a run of [`SECRET_RUN_CHARS`](Self::SECRET_RUN_CHARS) or more
    ///   characters from `[A-Za-z0-9_.-]` (a token, key, long id or hash)
    ///   becomes `***`;
    /// - the result is cut to [`MAX_DETAIL_CHARS`](Self::MAX_DETAIL_CHARS).
    ///
    /// Scrubbing an already scrubbed text changes nothing.
    pub fn scrub_detail(detail: &str) -> String {
        let is_secret_char = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.');
        let mut out = String::new();
        for word in detail.split(|c: char| c.is_control() || c.is_whitespace()) {
            if word.is_empty() {
                continue;
            }
            if !out.is_empty() {
                out.push(' ');
            }
            if word.contains('@') {
                out.push_str(Self::REDACTED);
                continue;
            }
            let mut run = String::new();
            for ch in word.chars().chain(std::iter::once(' ')) {
                if is_secret_char(ch) {
                    run.push(ch);
                    continue;
                }
                if run.chars().count() >= Self::SECRET_RUN_CHARS {
                    out.push_str(Self::REDACTED);
                } else {
                    out.push_str(&run);
                }
                run.clear();
                if ch != ' ' {
                    out.push(ch);
                }
            }
        }
        match out.char_indices().nth(Self::MAX_DETAIL_CHARS) {
            Some((cut, _)) => out[..cut].trim_end().to_string(),
            None => out,
        }
    }

    pub fn sign_in(detail: impl AsRef<str>) -> Self {
        Self::new(FetchErrorClass::SignIn, detail)
    }
    pub fn expired(detail: impl AsRef<str>) -> Self {
        Self::new(FetchErrorClass::Expired, detail)
    }
    pub fn rate_limited(detail: impl AsRef<str>) -> Self {
        Self::new(FetchErrorClass::RateLimited, detail)
    }
    pub fn unsupported(detail: impl AsRef<str>) -> Self {
        Self::new(FetchErrorClass::Unsupported, detail)
    }
    pub fn network(detail: impl AsRef<str>) -> Self {
        Self::new(FetchErrorClass::Network, detail)
    }
    pub fn parse(detail: impl AsRef<str>) -> Self {
        Self::new(FetchErrorClass::Parse, detail)
    }
    pub fn unknown(detail: impl AsRef<str>) -> Self {
        Self::new(FetchErrorClass::Unknown, detail)
    }
}

impl core::fmt::Display for FetchError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let class = self.class.as_str();
        if self.detail.is_empty() {
            f.write_str(class)
        } else {
            write!(f, "{class}: {}", self.detail)
        }
    }
}

impl std::error::Error for FetchError {}

/// How far the numbers of an account can be trusted. Derived by
/// [`crate::board::derive_trust`]; serialised lowercase without separators.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Trust {
    /// The reading is recent. Solid ring.
    Live,
    /// There is a reading but it is old. Dashed ring with a clock badge.
    Stale,
    /// The provider is throttling the usage query and there is no value to
    /// show. (With a value the account is `Live` or `Stale` and the
    /// throttling shows in `AccountView::error_note`.)
    RateLimited,
    /// The account needs a login on this machine. Red dot.
    SignIn,
    /// Nothing is known. Dotted ring with "?".
    Unknown,
    /// The account is configured as manual and is never fetched.
    Manual,
}

impl Trust {
    /// `conf` in the score formula: 1.0 live, 0.6 stale, 0 for everything else.
    pub fn confidence(self) -> f64 {
        match self {
            Trust::Live => 1.0,
            Trust::Stale => 0.6,
            _ => 0.0,
        }
    }
}

/// Everything remembered about one account between polls. This is the struct
/// that [`crate::store`] persists, one file per account.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AccountState {
    /// The account id from the config.
    pub id: String,
    /// Provider and resolved local paths only. Missing on legacy files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<u64>,
    /// The newest reading by `as_of`.
    #[serde(default)]
    pub last_reading: Option<Reading>,
    /// The error of the most recent attempt, cleared by a success.
    #[serde(default)]
    pub last_error: Option<FetchError>,
    /// When `last_error` happened.
    #[serde(default)]
    pub last_error_at: Option<EpochSecs>,
    /// When a fetch was last tried (success or failure).
    #[serde(default)]
    pub last_attempt: Option<EpochSecs>,
    /// When a fetch last succeeded.
    #[serde(default)]
    pub last_success: Option<EpochSecs>,
}

impl AccountState {
    pub fn new(id: impl Into<String>) -> Self {
        AccountState {
            id: id.into(),
            ..AccountState::default()
        }
    }

    /// Fold the outcome of one fetch into the state.
    ///
    /// On success: `last_success` and `last_attempt` become `now`, the error
    /// is cleared, and the reading replaces `last_reading` unless
    /// - the stored one has a later `as_of` (an old snapshot file must not
    ///   overwrite a newer value from another path), or
    /// - the new one carries no usage number at all while the stored one
    ///   does (a provider that answers without numbers must not erase the
    ///   last good values; they simply age).
    ///
    /// The reading is cleaned on the way in: `as_of` in the future is pulled
    /// back to `now`, usage is clamped, and a reset time outside the sane
    /// range ([`normalize::sane_epoch`]) becomes `None`. A stored reading
    /// dated after `now` (the system clock was wrong earlier) is always
    /// replaced.
    ///
    /// On failure: `last_error`, `last_error_at` and `last_attempt` are set
    /// and the previous reading is kept. The error detail is passed through
    /// [`FetchError::scrub_detail`].
    ///
    /// Returns `true` when `last_reading` changed, which is the cue to append
    /// a history sample.
    pub fn apply(&mut self, result: Result<Reading, FetchError>, now: EpochSecs) -> bool {
        self.last_attempt = Some(now);
        match result {
            Ok(mut reading) => {
                reading.as_of = reading.as_of.min(now);
                reading.plan = reading.plan.filter(|p| safe_metadata(p));
                for w in &mut reading.windows {
                    if !safe_metadata(&w.label) {
                        w.label = "한도".into();
                    }
                    w.scope = w.scope.take().map(safe_scope);
                    w.used = w.used.and_then(normalize::clamp_unit);
                    w.resets_at = w.resets_at.and_then(normalize::sane_epoch);
                }
                self.last_success = Some(now);
                self.last_error = None;
                self.last_error_at = None;
                let replace = match &self.last_reading {
                    None => true,
                    Some(old) if old.as_of > now => true,
                    Some(old) if *old == reading => false,
                    Some(old) if old.is_usable() && !reading.is_usable() => false,
                    Some(old) => reading.as_of >= old.as_of,
                };
                if replace {
                    self.last_reading = Some(reading);
                }
                replace
            }
            Err(error) => {
                self.last_error = Some(FetchError::new(error.class, &error.detail));
                self.last_error_at = Some(now);
                false
            }
        }
    }

    /// The stored reading if it carries at least one usage number.
    pub fn usable_reading(&self) -> Option<&Reading> {
        self.last_reading.as_ref().filter(|r| r.is_usable())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serde_spellings() {
        assert_eq!(
            serde_json::to_string(&Provider::Claude).unwrap(),
            "\"claude\""
        );
        assert_eq!(
            serde_json::to_string(&SourcePref::OfficialThenUnofficial).unwrap(),
            "\"official-then-unofficial\""
        );
        assert_eq!(
            serde_json::to_string(&SourceKind::Unofficial).unwrap(),
            "\"unofficial\""
        );
        assert_eq!(
            serde_json::to_string(&WindowKind::Short).unwrap(),
            "\"short\""
        );
        assert_eq!(
            serde_json::to_string(&FetchErrorClass::SignIn).unwrap(),
            "\"signin\""
        );
        assert_eq!(
            serde_json::to_string(&FetchErrorClass::RateLimited).unwrap(),
            "\"ratelimited\""
        );
        assert_eq!(
            serde_json::to_string(&Trust::RateLimited).unwrap(),
            "\"ratelimited\""
        );
        assert_eq!(serde_json::to_string(&Trust::SignIn).unwrap(), "\"signin\"");
        assert_eq!(
            serde_json::from_str::<SourcePref>("\"official\"").unwrap(),
            SourcePref::Official
        );
        assert_eq!(SourcePref::default(), SourcePref::Official);
        for p in SourcePref::ALL {
            let text = serde_json::to_string(&p).unwrap();
            assert_eq!(text, format!("\"{}\"", p.as_str()));
            assert_eq!(serde_json::from_str::<SourcePref>(&text).unwrap(), p);
        }
        for c in [
            FetchErrorClass::SignIn,
            FetchErrorClass::Expired,
            FetchErrorClass::RateLimited,
            FetchErrorClass::Unsupported,
            FetchErrorClass::Network,
            FetchErrorClass::Parse,
            FetchErrorClass::Unknown,
        ] {
            assert_eq!(
                serde_json::to_string(&c).unwrap(),
                format!("\"{}\"", c.as_str())
            );
        }
    }

    #[test]
    fn hand_written_enums_read_case_insensitively() {
        assert_eq!(
            serde_json::from_str::<Provider>("\" Claude \"").unwrap(),
            Provider::Claude
        );
        assert_eq!(
            serde_json::from_str::<SourcePref>("\"Official_Then_Unofficial\"").unwrap(),
            SourcePref::OfficialThenUnofficial
        );
        assert_eq!(SourcePref::parse("both"), None);
        let err = serde_json::from_str::<Provider>("\"copilot\"")
            .unwrap_err()
            .to_string();
        assert!(err.contains("provider \"copilot\""), "{err}");
        assert!(
            err.contains("\"claude\" | \"codex\" | \"gemini\" | \"grok\""),
            "{err}"
        );
        let err = serde_json::from_str::<SourcePref>("\"auto\"")
            .unwrap_err()
            .to_string();
        assert!(err.contains("\"official-then-unofficial\""), "{err}");
        assert!(serde_json::from_str::<Provider>("7").is_err());
    }

    #[test]
    fn values_from_a_newer_build_degrade_instead_of_failing() {
        assert_eq!(
            serde_json::from_str::<WindowKind>("\"daily\"").unwrap(),
            WindowKind::Other
        );
        assert_eq!(
            serde_json::from_str::<FetchErrorClass>("\"quota\"").unwrap(),
            FetchErrorClass::Unknown
        );
        // The source of a reading has no safe fallback and stays strict.
        assert!(serde_json::from_str::<SourceKind>("\"statusline\"").is_err());
    }

    #[test]
    fn provider_names() {
        for p in Provider::ALL {
            assert_eq!(Provider::parse(p.as_str()), Some(p));
            assert_eq!(Provider::parse(&p.display_name().to_uppercase()), Some(p));
        }
        assert_eq!(Provider::parse("copilot"), None);
        assert_eq!(Provider::Gemini.poll_floor_minutes(), 30);
        assert_eq!(Provider::Claude.poll_floor_minutes(), 0);
    }

    #[test]
    fn source_pref_order() {
        assert_eq!(SourcePref::Official.order(), &[SourceKind::Official]);
        assert_eq!(SourcePref::Unofficial.order(), &[SourceKind::Unofficial]);
        assert_eq!(
            SourcePref::OfficialThenUnofficial.order(),
            &[SourceKind::Official, SourceKind::Unofficial]
        );
        assert!(!SourcePref::Official.allows(SourceKind::Unofficial));
        assert!(SourcePref::OfficialThenUnofficial.allows(SourceKind::Unofficial));
    }

    #[test]
    fn window_constructors_agree_and_clamp() {
        let a = UsageWindow::from_fraction("주간", Some(10_080), 0.38);
        let b = UsageWindow::from_percent("주간", Some(10_080), 38.0);
        let c = UsageWindow::from_remaining("주간", Some(10_080), 0.62);
        let d = UsageWindow::from_remaining_percent("주간", Some(10_080), 62.0);
        let e = UsageWindow::from_counts("주간", Some(10_080), 62.0, 100.0);
        for w in [&a, &b, &c, &d, &e] {
            assert_eq!(w.kind, WindowKind::Long);
            assert!((w.used.unwrap() - 0.38).abs() < 1e-12);
            assert!((w.remaining().unwrap() - 0.62).abs() < 1e-12);
        }

        assert_eq!(UsageWindow::from_fraction("x", None, 1.7).used, Some(1.0));
        assert_eq!(UsageWindow::from_fraction("x", None, -0.2).used, Some(0.0));
        assert_eq!(UsageWindow::from_percent("x", None, 250.0).used, Some(1.0));
        assert_eq!(UsageWindow::from_remaining("x", None, 1.5).used, Some(0.0));
        assert_eq!(UsageWindow::from_fraction("x", None, f64::NAN).used, None);
        assert_eq!(
            UsageWindow::from_fraction("x", None, f64::INFINITY).used,
            None
        );
        assert_eq!(UsageWindow::from_counts("x", None, 5.0, 0.0).used, None);
        assert_eq!(
            UsageWindow::from_counts("x", None, 0.0, 40.0).used,
            Some(1.0)
        );
    }

    #[test]
    fn window_kind_follows_length_not_label() {
        assert_eq!(
            UsageWindow::new("weekly", Some(300)).kind,
            WindowKind::Short
        );
        assert_eq!(UsageWindow::new("5h", Some(10_080)).kind, WindowKind::Long);
        assert_eq!(UsageWindow::new("weekly", None).kind, WindowKind::Other);
        assert_eq!(
            UsageWindow::new("weekly", None)
                .with_kind(WindowKind::Long)
                .kind,
            WindowKind::Long
        );
    }

    #[test]
    fn window_builders() {
        let w = UsageWindow::from_percent("Fable 주간", Some(10_080), 44.0)
            .with_scope("fable")
            .with_resets_in(1_000, 500);
        assert_eq!(w.scope.as_deref(), Some("fable"));
        assert_eq!(w.resets_at, Some(1_500));
        assert_eq!(
            UsageWindow::new("x", None)
                .with_resets_in(1_000, -30)
                .resets_at,
            Some(1_000)
        );
        assert_eq!(
            UsageWindow::new("x", None).with_resets_at(7).resets_at,
            Some(7)
        );
        assert_eq!(
            UsageWindow::new("x", None)
                .with_resets_at_opt(None)
                .resets_at,
            None
        );
    }

    #[test]
    fn sliding_reset_of_an_untouched_window_is_dropped() {
        let now = 1_797_484_800;
        let week = 10_080 * 60;
        let untouched = |offset: i64| {
            UsageWindow::from_remaining("주간", Some(10_080), 1.0)
                .with_resets_at(now + week + offset)
                .without_sliding_reset(now)
                .resets_at
        };
        assert_eq!(untouched(0), None);
        assert_eq!(
            untouched(-5),
            None,
            "the provider stamped it a little earlier"
        );
        assert_eq!(untouched(180), None);
        assert_eq!(untouched(181), Some(now + week + 181));
        assert_eq!(untouched(-3_600), Some(now + week - 3_600), "a real reset");
        // A window with usage keeps its reset time, whatever it is.
        let used = UsageWindow::from_remaining("주간", Some(10_080), 0.99)
            .with_resets_at(now + week)
            .without_sliding_reset(now);
        assert_eq!(used.resets_at, Some(now + week));
        // Nothing to compare with: unchanged.
        let no_len = UsageWindow::from_remaining("주간", None, 1.0)
            .with_resets_at(now + week)
            .without_sliding_reset(now);
        assert_eq!(no_len.resets_at, Some(now + week));
        let _ = UsageWindow::from_remaining("x", Some(u32::MAX), 1.0)
            .with_resets_at(i64::MIN)
            .without_sliding_reset(i64::MAX);
    }

    #[test]
    fn window_deserialise_clamps_and_tolerates_missing_fields() {
        let w: UsageWindow =
            serde_json::from_str(r#"{"kind":"long","label":"주간","used":1.4}"#).unwrap();
        assert_eq!(w.used, Some(1.0));
        assert_eq!(w.window_minutes, None);
        assert_eq!(w.resets_at, None);
        assert_eq!(w.scope, None);
        let w: UsageWindow =
            serde_json::from_str(r#"{"kind":"short","label":"5시간","used":null,"extra":1}"#)
                .unwrap();
        assert_eq!(w.used, None);
    }

    fn reading(as_of: EpochSecs, used: f64) -> Reading {
        Reading::new(SourceKind::Official, "test", as_of)
            .with_plan("Max 5x")
            .with_window(
                UsageWindow::from_fraction("주간", Some(10_080), used)
                    .with_resets_at(1_797_585_600),
            )
    }

    #[test]
    fn unsafe_reading_metadata_is_scrubbed_on_load_and_apply() {
        let mut r = reading(1_797_484_800, 0.38);
        r.plan = Some("profile@example.invalid".into());
        r.windows[0].label = "user-1234567".into();
        r.windows[0].scope = Some("deadbeef".into());
        let clean: Reading = serde_json::from_str(&serde_json::to_string(&r).unwrap()).unwrap();
        assert_eq!(clean.plan, None);
        assert_eq!(clean.windows[0].label, "한도");
        assert_eq!(clean.windows[0].scope.as_deref(), Some("other"));
        let mut state = AccountState::new("a");
        let now = r.as_of;
        state.apply(Ok(r), now);
        assert_eq!(state.last_reading, Some(clean));
    }

    #[test]
    fn reading_round_trips_through_json() {
        let r = reading(1_000, 0.38)
            .with_window(UsageWindow::from_percent("5시간", Some(300), 12.0))
            .with_window(
                UsageWindow::from_percent("Fable 주간", Some(10_080), 44.0).with_scope("fable"),
            );
        let text = serde_json::to_string(&r).unwrap();
        let back: Reading = serde_json::from_str(&text).unwrap();
        assert_eq!(back, r);
        assert_eq!(back.long(None).unwrap().label, "주간");
        assert_eq!(back.short(None).unwrap().label, "5시간");
        assert_eq!(back.extras(None).len(), 1);
        assert_eq!(back.extras(None)[0].label, "Fable 주간");
        assert_eq!(back.long(Some("fable")).unwrap().label, "Fable 주간");
        assert_eq!(back.extras(Some("FABLE"))[0].label, "주간");
        assert!(back.is_usable());
        assert!(!Reading::new(SourceKind::Official, "x", 0).is_usable());
        assert!(!Reading::new(SourceKind::Official, "x", 0)
            .with_window(UsageWindow::new("주간", Some(10_080)))
            .is_usable());
    }

    #[test]
    fn fetch_error_detail_is_flattened_and_cut() {
        let e = FetchError::new(
            FetchErrorClass::Network,
            "  timeout\r\n\tafter   20s \u{7} ",
        );
        assert_eq!(e.detail, "timeout after 20s");
        assert_eq!(e.to_string(), "network: timeout after 20s");
        let long = "가".repeat(500);
        let e = FetchError::parse(&long);
        assert_eq!(e.detail.chars().count(), FetchError::MAX_DETAIL_CHARS);
        assert_eq!(FetchError::sign_in("").to_string(), "signin");
        assert_eq!(FetchError::expired("x").class, FetchErrorClass::Expired);
        assert_eq!(
            FetchError::rate_limited("x").class,
            FetchErrorClass::RateLimited
        );
        assert_eq!(
            FetchError::unsupported("x").class,
            FetchErrorClass::Unsupported
        );
        assert_eq!(FetchError::unknown("x").class, FetchErrorClass::Unknown);
    }

    #[test]
    fn fetch_error_detail_is_scrubbed() {
        let scrub = FetchError::scrub_detail;
        // 19 characters pass, 20 do not.
        assert_eq!(scrub("id abcdefghij123456789"), "id abcdefghij123456789");
        assert_eq!(scrub("id abcdefghij1234567890"), "id ***");
        // Only the long run is replaced; the punctuation around it stays.
        assert_eq!(
            scrub("header=\"Bearer:sk-ant-oat01-AAAABBBBCCCCDDDD\" (401)"),
            "header=\"Bearer:***\" (401)"
        );
        assert_eq!(scrub("user me@example.com rejected"), "user *** rejected");
        assert_eq!(scrub("mailto:<a@b>"), "***");
        // A JWT is three long runs joined by dots, which are in the set.
        assert_eq!(
            scrub("jwt eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0In0.c2lnbmF0dXJl"),
            "jwt ***"
        );
        assert_eq!(
            scrub("경로를 찾을 수 없습니다 (exit 1)"),
            "경로를 찾을 수 없습니다 (exit 1)"
        );
        assert_eq!(scrub(""), "");
        // Idempotent, and the cut comes after the scrub.
        let once = scrub(&format!("{} tail", "a1".repeat(200)));
        assert_eq!(once, "*** tail");
        assert_eq!(scrub(&once), once);
        let long = scrub(&"word ".repeat(100));
        assert_eq!(long.chars().count(), FetchError::MAX_DETAIL_CHARS - 1);
        assert!(long.ends_with("word"));

        let e: FetchError = serde_json::from_str(
            r#"{"class":"network","detail":"  token\nAAAAAAAAAABBBBBBBBBBCCCCCCCCCC  "}"#,
        )
        .unwrap();
        assert_eq!(e.detail, "token ***");
        let e: FetchError = serde_json::from_str(r#"{"class":"parse"}"#).unwrap();
        assert_eq!(e.detail, "");
    }

    #[test]
    fn trust_confidence() {
        assert_eq!(Trust::Live.confidence(), 1.0);
        assert_eq!(Trust::Stale.confidence(), 0.6);
        for t in [
            Trust::RateLimited,
            Trust::SignIn,
            Trust::Unknown,
            Trust::Manual,
        ] {
            assert_eq!(t.confidence(), 0.0);
        }
    }

    #[test]
    fn apply_success_then_failure_then_success() {
        let mut s = AccountState::new("claude-b");
        assert!(s.apply(Ok(reading(100, 0.30)), 110));
        assert_eq!(s.last_attempt, Some(110));
        assert_eq!(s.last_success, Some(110));
        assert_eq!(s.last_reading.as_ref().unwrap().as_of, 100);
        assert!(s.last_error.is_none());

        assert!(!s.apply(Err(FetchError::network("timeout")), 700));
        assert_eq!(s.last_attempt, Some(700));
        assert_eq!(s.last_success, Some(110));
        assert_eq!(s.last_error_at, Some(700));
        assert_eq!(
            s.last_error.as_ref().unwrap().class,
            FetchErrorClass::Network
        );
        assert_eq!(
            s.last_reading.as_ref().unwrap().as_of,
            100,
            "reading survives an error"
        );

        assert!(s.apply(Ok(reading(1_300, 0.31)), 1_300));
        assert!(s.last_error.is_none());
        assert!(s.last_error_at.is_none());
        assert_eq!(s.last_success, Some(1_300));
    }

    #[test]
    fn apply_keeps_the_newest_reading() {
        let mut s = AccountState::new("a");
        assert!(s.apply(Ok(reading(1_000, 0.40)), 1_000));
        // An older snapshot arrives later: success, but the value is kept.
        assert!(!s.apply(Ok(reading(400, 0.20)), 1_600));
        assert_eq!(s.last_reading.as_ref().unwrap().as_of, 1_000);
        assert_eq!(s.last_success, Some(1_600));
        // The very same reading again is not a change.
        assert!(!s.apply(Ok(reading(1_000, 0.40)), 2_200));
        // Same as_of, different value: replaced.
        assert!(s.apply(Ok(reading(1_000, 0.41)), 2_800));
    }

    #[test]
    fn apply_guards_against_clock_skew() {
        let mut s = AccountState::new("a");
        // Reading dated in the future is pulled back to now.
        assert!(s.apply(Ok(reading(5_000, 0.40)), 1_000));
        assert_eq!(s.last_reading.as_ref().unwrap().as_of, 1_000);
        // A stored reading from "the future" (clock was wrong) is replaced by
        // anything, even an older as_of.
        s.last_reading.as_mut().unwrap().as_of = 9_999_999;
        assert!(s.apply(Ok(reading(1_500, 0.42)), 2_000));
        assert_eq!(s.last_reading.as_ref().unwrap().as_of, 1_500);
    }

    #[test]
    fn apply_reclamps_hand_built_windows() {
        let mut s = AccountState::new("a");
        let mut r = reading(10, 0.5);
        r.windows[0].used = Some(3.0);
        s.apply(Ok(r), 10);
        let w = &s.last_reading.as_ref().unwrap().windows[0];
        assert_eq!(w.used, Some(1.0));
        assert_eq!(
            w.resets_at,
            Some(1_797_585_600),
            "a sane reset time is kept"
        );

        for junk in [0, -5, 900_000, 1_797_585_600_000, i64::MAX, i64::MIN] {
            let mut r = reading(20, 0.5);
            r.windows[0].resets_at = Some(junk);
            s.apply(Ok(r), 20);
            assert_eq!(
                s.last_reading.as_ref().unwrap().windows[0].resets_at,
                None,
                "{junk}"
            );
        }
    }

    #[test]
    fn apply_keeps_a_usable_reading_over_one_without_numbers() {
        let mut s = AccountState::new("a");
        assert!(s.apply(Ok(reading(100, 0.38)), 100));
        s.apply(Err(FetchError::network("x")), 400);
        let blank = Reading::new(SourceKind::Official, "x", 700)
            .with_window(UsageWindow::new("주간", Some(10_080)));
        assert!(!s.apply(Ok(blank.clone()), 700));
        assert_eq!(s.last_reading.as_ref().unwrap().as_of, 100);
        assert_eq!(s.last_success, Some(700));
        assert_eq!(s.last_attempt, Some(700));
        assert!(s.last_error.is_none() && s.last_error_at.is_none());
        assert!(!s.apply(Ok(Reading::new(SourceKind::Official, "x", 800)), 800));
        assert!(s.usable_reading().is_some());

        // Nothing usable stored: the blank reading is taken, and a later
        // blank one replaces it like any other.
        let mut empty = AccountState::new("b");
        assert!(empty.apply(Ok(blank), 700));
        assert!(empty.usable_reading().is_none());
        assert!(empty.apply(Ok(Reading::new(SourceKind::Official, "x", 800)), 800));
    }

    #[test]
    fn apply_scrubs_a_literally_built_error() {
        let mut s = AccountState::new("a");
        let raw = FetchError {
            class: FetchErrorClass::Network,
            detail: "401\nBearer AAAAAAAAAABBBBBBBBBBCCCCCCCCCC".to_string(),
        };
        s.apply(Err(raw), 10);
        assert_eq!(s.last_error.unwrap().detail, "401 Bearer ***");
    }

    #[test]
    fn state_round_trips_and_tolerates_old_files() {
        let mut s = AccountState::new("codex");
        s.apply(Ok(reading(100, 0.64)), 100);
        s.apply(Err(FetchError::rate_limited("429")), 700);
        let text = serde_json::to_string_pretty(&s).unwrap();
        assert_eq!(serde_json::from_str::<AccountState>(&text).unwrap(), s);

        let minimal: AccountState =
            serde_json::from_str(r#"{"id":"x","future_field":true}"#).unwrap();
        assert_eq!(minimal, AccountState::new("x"));
        assert!(minimal.usable_reading().is_none());
        assert!(s.usable_reading().is_some());
    }
}
