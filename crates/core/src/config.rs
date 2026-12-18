//! The per-machine configuration file (TOML).
//!
//! The caller supplies the path (normally `%APPDATA%\burndeck\config.toml`).
//! Unknown keys are ignored so that an older build can read a newer file.
//! Validation messages are in Korean because they are shown to the user.

mod preserving;

use std::path::Path;

use serde::{Deserialize, Deserializer, Serialize};

use crate::model::{de_choice, Provider, SourcePref};
use crate::store;
use crate::time;

/// Default for `general.poll_minutes`.
pub const DEFAULT_POLL_MINUTES: u32 = 10;
/// Upper bound for any `poll_minutes` (one day).
pub const MAX_POLL_MINUTES: u32 = 1_440;
/// Polling jitter: each interval is the nominal one times `1 ± POLL_JITTER`.
pub const POLL_JITTER: f64 = 0.20;
/// Longest account id.
pub const MAX_ID_LEN: usize = 32;

/// A commented example configuration. Tests parse and validate it, so it
/// always matches the schema. The app can write it out as a starting point.
pub const EXAMPLE_CONFIG: &str = r#"# burndeck 설정 (이 PC 전용). 저장하면 다음 갱신 때 반영됩니다.
# 설정 창에서 저장하면 계정 목록을 다시 씁니다. 원본은 처음 한 번 config.toml.bak에 보관합니다.
# 모르는 키는 무시됩니다.

[general]
# 계정당 조회 간격(분). 실제 간격은 ±20% 흔들립니다.
poll_minutes = 10

[rail]
# 붙일 가장자리: "top" | "bottom" | "left" | "right" | "free"
dock = "top"
# 유령 모드(마우스 통과)로 시작
ghost = false
# Windows 시작 시 실행
autostart = false
density = "standard" # standard | slim | capsule · 레일 크기와 표시 형태
caption = "reset" # reset | percent | hidden · 링 아래 리셋 시간, 비율 또는 숨김
metric = "auto" # auto | remaining | used · 자동은 추천에 잔여량, 상세에 사용량 표시
theme = "system" # system | dark | light · 화면 테마
idle_opacity = 88 # 대기 중 불투명도(60~100)
show_capsule = true # 지금 추천 캡슐 표시
show_rank_badges = true # 링에 순위 표시
hide_in_fullscreen = true # 전체 화면 앱 사용 중 숨김
vertical_on_side = true # 좌우에 붙이면 세로 배치
# 처음 놓일 위치. 드래그해서 옮긴 위치와 메뉴에서 바꾼 값은 이 파일이 아니라
# 별도 상태 파일에 기억되고, 그쪽이 우선합니다.
# position = { x = 696, y = 8 }

# 계정은 여기 적은 순서대로 레일에 놓입니다. 순위가 바뀌어도 자리는 그대로입니다.
#
#   id          영문 소문자, 숫자, '-', '_' (파일 이름으로 쓰입니다)
#   provider    "claude" | "codex" | "gemini" | "grok"
#   label       화면에 보이는 이름
#   initial     링 가운데 글자 (1~2자)
#   source      "official"(기본) | "unofficial" | "official-then-unofficial"
#   enabled     false면 레일에서 빼고 조회하지 않음 (기본 true)
#   manual      true면 자동 조회 꺼짐 (기본 false)
#   config_dir  Claude, Codex, Grok 계정의 설정 폴더 (Gemini는 미지원)
#   poll_minutes 이 계정만 다른 간격으로 조회
#   exe         CLI 실행 파일 경로를 직접 지정
#   primary_scope  한도가 여러 묶음으로 나올 때 링에 보일 묶음 이름
#               (예: Antigravity의 "gemini" | "3p"). 수치가 있는 묶음 중 지정한 묶음, 전체 묶음, 사용률이 높은 묶음 순으로 선택
#   active_refresh  true면 공식 CLI에 최신 값을 직접 물어본다 (Claude: claude -p "/usage").
#               이때 CLI가 자기 로그인을 스스로 갱신할 수 있다.
#               기본: Claude는 true(쉬는 계정도 최신 값), 나머지는 false
#   local_fallback Codex 공식 조회 실패 시 이 프로필의 로컬 세션 기록 사용 (기본 true)

[[accounts]]
id = "claude-a"
provider = "claude"
label = "Claude A"
initial = "A"
config_dir = "~/.claude-a"

[[accounts]]
id = "claude-b"
provider = "claude"
label = "Claude B"
initial = "B"
config_dir = "~/.claude-b"

[[accounts]]
id = "claude-c"
provider = "claude"
label = "Claude C"
initial = "C"
config_dir = "~/.claude-c"
# 공식 경로가 실패하면 비공식 경로로 한 번 더 시도
source = "official-then-unofficial"

[[accounts]]
id = "codex"
provider = "codex"
label = "Codex"
initial = "Cx"

[[accounts]]
id = "gemini"
provider = "gemini"
label = "Gemini 개인"
initial = "개"
# Antigravity 한도. 따로 적지 않으면 30분 간격입니다.
poll_minutes = 30
# Antigravity는 Gemini 모델 묶음과 Claude·GPT 묶음을 따로 셉니다.
# 링에 고정할 묶음을 정하려면:
# primary_scope = "gemini"

[[accounts]]
id = "gemini-ent"
provider = "gemini"
label = "Gemini 엔터"
initial = "엔"
# 이 기기에서 로그인할 수 없는 계정은 수동 표시로 둡니다.
manual = true

[[accounts]]
id = "grok"
provider = "grok"
label = "Grok"
initial = "Gk"
# exe = "%LOCALAPPDATA%/Programs/grok/grok.exe"
"#;

/// The schema help as a block of TOML comments. [`Config::to_toml_with_help`]
/// puts it at the top of a generated first-run file.
pub const CONFIG_HELP: &str = r#"# burndeck 설정 (이 PC 전용). 저장하면 다음 갱신 때 반영됩니다.
# 설정 창에서 저장하면 계정 목록을 다시 씁니다. 원본은 처음 한 번 config.toml.bak에 보관합니다.
# 모르는 키는 무시됩니다.
#
# [general]
#   poll_minutes   계정당 조회 간격(분, 기본 10). 실제 간격은 ±20% 흔들립니다.
#
# [rail]
#   dock           "top"(기본) | "bottom" | "left" | "right" | "free"
#   ghost          true면 유령 모드(마우스 통과)로 시작
#   autostart      값을 바꾸면 Windows 시작 시 실행 설정에 반영 (true로 켜기)
#   density              standard | slim | capsule · 레일 크기와 표시 형태 (기본 "standard")
#   caption              reset | percent | hidden · 링 아래 리셋 시간, 비율 또는 숨김 (기본 "reset")
#   metric               auto | remaining | used · 자동은 추천에 잔여량, 상세에 사용량 표시 (기본 "auto")
#   theme                system | dark | light · 화면 테마 (기본 "system")
#   idle_opacity         대기 중 불투명도(60~100) (기본 88)
#   show_capsule         지금 추천 캡슐 표시 (기본 true, 캡슐만 모드 또는 계정이 없으면 항상 표시)
#   show_rank_badges     링에 순위 표시 (기본 true)
#   hide_in_fullscreen   전체 화면 앱 사용 중 숨김 (기본 true)
#   vertical_on_side     좌우에 붙이면 세로 배치 (기본 true)
#   position       처음 놓일 위치, 예: { x = 696, y = 8 }
#   드래그해서 옮긴 위치와 메뉴에서 바꾼 값은 별도 상태 파일에 기억되고 우선합니다.
#
# [[accounts]]  적은 순서대로 레일에 놓입니다. 순위가 바뀌어도 자리는 그대로입니다.
#   id             영문 소문자, 숫자, '-', '_' (파일 이름으로 쓰입니다)
#   provider       "claude" | "codex" | "gemini" | "grok"
#   label          화면에 보이는 이름
#   initial        링 가운데 글자 (1~2자)
#   source         "official"(기본) | "unofficial" | "official-then-unofficial"
#   enabled        false면 레일에서 빼고 조회하지 않음 (기본 true)
#   manual         true면 자동 조회 꺼짐 (기본 false)
#   config_dir     Claude, Codex, Grok 계정의 설정 폴더 (Gemini는 미지원)
#   poll_minutes   이 계정만 다른 간격으로 조회
#   exe            CLI 실행 파일 경로를 직접 지정
#   primary_scope  한도가 여러 묶음으로 나올 때 링에 보일 묶음 이름
#                  (예: Antigravity의 "gemini" | "3p"). 수치가 있는 묶음 중 지정한 묶음, 전체 묶음, 사용률이 높은 묶음 순으로 선택
#   active_refresh true면 공식 CLI에 최신 값을 직접 물어본다 (Claude: claude -p "/usage").
#                  이때 CLI가 자기 로그인을 스스로 갱신할 수 있다.
#                  기본: Claude는 true(쉬는 계정도 최신 값), 나머지는 false
#   local_fallback Codex 공식 조회 실패 시 이 프로필의 로컬 세션 기록 사용 (기본 true)

"#;

/// Provider default for [`AccountConfig::active_refresh`]: the owner chose
/// fresh numbers for idle Claude accounts (2026-12-18); other providers keep
/// the passive behaviour unless an account opts in.
pub fn active_refresh_default(provider: Provider) -> bool {
    matches!(provider, Provider::Claude)
}

/// Why a config could not be loaded or saved.
#[derive(Debug)]
pub enum ConfigError {
    /// The file does not exist. The app usually answers with
    /// [`Config::default_for_detected`].
    NotFound,
    /// An external edit invalidated the settings window’s copy.
    Conflict,
    Io(std::io::Error),
    /// TOML syntax or type error; the message carries line and column.
    Parse(String),
    /// The file parsed but breaks one or more rules. One message per problem.
    Invalid(Vec<String>),
}

impl core::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            ConfigError::Conflict => f.write_str("외부에서 config.toml이 수정되었습니다"),
            ConfigError::NotFound => f.write_str("설정 파일이 없습니다"),
            ConfigError::Io(e) => write!(f, "설정 파일을 읽거나 쓸 수 없습니다: {e}"),
            ConfigError::Parse(m) => write!(f, "설정 파일 형식 오류: {m}"),
            ConfigError::Invalid(problems) => {
                f.write_str("설정 파일에 문제가 있습니다:")?;
                for p in problems {
                    write!(f, "\n- {p}")?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for ConfigError {}

/// The whole config file.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub general: General,
    #[serde(default)]
    pub rail: Rail,
    /// Accounts in rail order. The order here is the order on screen.
    #[serde(default)]
    pub accounts: Vec<AccountConfig>,
}

/// `[general]`
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct General {
    /// Minutes between fetches of one account (default 10).
    #[serde(default = "default_poll_minutes")]
    pub poll_minutes: u32,
}

impl Default for General {
    fn default() -> Self {
        General {
            poll_minutes: DEFAULT_POLL_MINUTES,
        }
    }
}

fn default_poll_minutes() -> u32 {
    DEFAULT_POLL_MINUTES
}

fn default_true() -> bool {
    true
}

// Defaults are left out when saving so the written file stays short.
fn is_true(v: &bool) -> bool {
    *v
}

fn is_false(v: &bool) -> bool {
    !*v
}

fn is_default_source(v: &SourcePref) -> bool {
    *v == SourcePref::Official
}

/// Which screen edge the rail sticks to. Serialised lowercase; read
/// case-insensitively.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Dock {
    #[default]
    Top,
    Bottom,
    Left,
    Right,
    /// Not snapped to an edge; `position` is the top-left corner.
    Free,
}

impl Dock {
    pub const ALL: [Dock; 5] = [Dock::Top, Dock::Bottom, Dock::Left, Dock::Right, Dock::Free];

    /// The config spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Dock::Top => "top",
            Dock::Bottom => "bottom",
            Dock::Left => "left",
            Dock::Right => "right",
            Dock::Free => "free",
        }
    }

    /// Inverse of [`Dock::as_str`], case-insensitive.
    pub fn parse(s: &str) -> Option<Dock> {
        Dock::ALL
            .into_iter()
            .find(|d| d.as_str().eq_ignore_ascii_case(s.trim()))
    }
}

impl<'de> Deserialize<'de> for Dock {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        de_choice(d, "dock", Dock::parse, &Dock::ALL.map(Dock::as_str))
    }
}

/// A point in virtual-screen pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Position {
    pub x: i32,
    pub y: i32,
}

macro_rules! rail_choice {
    ($name:ident, $key:literal, $first:ident => $default:literal, $($variant:ident => $value:literal),+) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize)]
        #[serde(rename_all = "lowercase")]
        pub enum $name {
            #[default]
            $first, $($variant),+
        }
        impl $name {
            pub const ALL: [Self; 3] = [Self::$first, $(Self::$variant),+];
            pub fn as_str(self) -> &'static str {
                match self { Self::$first => $default, $(Self::$variant => $value),+ }
            }
            pub fn parse(s: &str) -> Option<Self> {
                Self::ALL.into_iter().find(|v| v.as_str().eq_ignore_ascii_case(s.trim()))
            }
        }
        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                de_choice(d, $key, Self::parse, &Self::ALL.map(Self::as_str))
            }
        }
    };
}

fn is_default<T: Default + PartialEq>(v: &T) -> bool {
    *v == T::default()
}
fn default_opacity() -> u8 {
    88
}
fn is_default_opacity(v: &u8) -> bool {
    *v == default_opacity()
}

rail_choice!(RailDensity, "density", Standard => "standard", Slim => "slim", Capsule => "capsule");
rail_choice!(RailCaption, "caption", Reset => "reset", Percent => "percent", Hidden => "hidden");
rail_choice!(MetricDisplay, "metric", Auto => "auto", Remaining => "remaining", Used => "used");
rail_choice!(ThemePref, "theme", System => "system", Dark => "dark", Light => "light");

/// Rail placement and display preferences.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Rail {
    #[serde(default, skip_serializing_if = "is_default")]
    pub density: RailDensity,
    #[serde(default, skip_serializing_if = "is_default")]
    pub caption: RailCaption,
    #[serde(default, skip_serializing_if = "is_default")]
    pub metric: MetricDisplay,
    #[serde(default, skip_serializing_if = "is_default")]
    pub theme: ThemePref,
    #[serde(
        default = "default_opacity",
        skip_serializing_if = "is_default_opacity"
    )]
    pub idle_opacity: u8,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub show_capsule: bool,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub show_rank_badges: bool,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub hide_in_fullscreen: bool,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub vertical_on_side: bool,
    #[serde(default)]
    pub dock: Dock,
    /// Click-through mode.
    #[serde(default)]
    pub ghost: bool,
    /// Start with Windows.
    #[serde(default)]
    pub autostart: bool,
    /// Top-left corner of the rail. `None` means "centred on the docked edge
    /// of the primary monitor". The UI owns the exact meaning per dock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<Position>,
}

impl Default for Rail {
    fn default() -> Self {
        Self {
            dock: Dock::default(),
            ghost: false,
            autostart: false,
            position: None,
            density: RailDensity::default(),
            caption: RailCaption::default(),
            metric: MetricDisplay::default(),
            theme: ThemePref::default(),
            idle_opacity: default_opacity(),
            show_capsule: default_true(),
            show_rank_badges: default_true(),
            hide_in_fullscreen: default_true(),
            vertical_on_side: default_true(),
        }
    }
}

impl Rail {
    /// The rail settings in effect: the config values, with every value the
    /// app has stored in the [`UiState`] taking precedence.
    pub fn overlaid(&self, ui: &UiState) -> Rail {
        Rail {
            dock: ui.dock.unwrap_or(self.dock),
            ghost: ui.ghost.unwrap_or(self.ghost),
            autostart: ui.autostart.unwrap_or(self.autostart),
            position: ui.position.or(self.position),
            density: ui.density.unwrap_or(self.density),
            ..self.clone()
        }
    }
}

/// What the app itself remembers about the rail: where it was dragged to
/// and what was toggled in the menu.
///
/// This lives in its own JSON file (path supplied by the caller, normally
/// next to the snapshots) so quick toggles leave the config alone.
/// An unset field inherits the config value through [`Rail::overlaid`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct UiState {
    #[serde(
        default,
        deserialize_with = "de_lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub density: Option<RailDensity>,
    #[serde(
        default,
        deserialize_with = "de_lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub dock: Option<Dock>,
    #[serde(
        default,
        deserialize_with = "de_lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub position: Option<Position>,
    #[serde(
        default,
        deserialize_with = "de_lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub ghost: Option<bool>,
    #[serde(
        default,
        deserialize_with = "de_lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub autostart: Option<bool>,
}

/// A field that cannot be read (a value from a newer build, a wrong type)
/// is `None`, not an error.
fn de_lenient<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let value = serde_json::Value::deserialize(d)?;
    Ok(serde_json::from_value(value).ok())
}

impl UiState {
    /// Read the state file. Never fails: a missing or damaged file gives
    /// the empty state, and a single unreadable field is dropped.
    pub fn load(path: &Path) -> UiState {
        store::read_json(path).ok().flatten().unwrap_or_default()
    }

    /// Write the state file (atomic).
    pub fn save(&self, path: &Path) -> Result<(), store::StoreError> {
        store::write_json_atomic(path, self)
    }
}

/// One `[[accounts]]` entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AccountConfig {
    /// Stable key: lowercase ASCII letters, digits, `-`, `_`; starts with a
    /// letter or digit; at most [`MAX_ID_LEN`] characters; unique. Used as
    /// the snapshot file name and the history key.
    pub id: String,
    pub provider: Provider,
    /// Name on screen. Empty means "use the provider name"
    /// (see [`AccountConfig::display_label`]).
    #[serde(default)]
    pub label: String,
    /// The one or two characters in the middle of the ring.
    #[serde(default)]
    pub initial: String,
    /// Which remote sources may be used. Default: official only.
    #[serde(default, skip_serializing_if = "is_default_source")]
    pub source: SourcePref,
    /// `false` removes the account from the rail and from polling.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub enabled: bool,
    /// `true` shows the account as "수동" and never fetches it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub manual: bool,
    /// Per-profile folder for Claude, Codex or Grok.
    /// May start with `~` and contain `%VAR%` (see [`expand_path`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_dir: Option<String>,
    /// Per-account poll interval in minutes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poll_minutes: Option<u32>,
    /// Path of the provider CLI when it is not on `PATH`
    /// (same expansion as `config_dir`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exe: Option<String>,
    /// When the provider reports several pools (Antigravity: `"gemini"` and
    /// `"3p"`), the scope name of the pool the ring, the pace and the
    /// history follow. `None`: the default rule of
    /// [`crate::normalize::select_windows`]. Compared without regard to
    /// ASCII case; a name no window carries changes nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub primary_scope: Option<String>,
    /// Allow the official collector to run a provider CLI command that asks
    /// the vendor for fresh numbers and may make the CLI renew its own login
    /// while doing so (Claude: `claude -p "/usage"`). The app itself never
    /// renews a token. `None` takes the provider default (see
    /// [`AccountConfig::active_refresh`]): on for Claude, so idle Claude
    /// accounts still get fresh numbers; off for the others, which then read
    /// only what does not make their CLI renew a login.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_refresh: Option<bool>,
    /// Codex only: after an unsuccessful official query, allow a read
    /// from this profile's session files without contacting another service.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub local_fallback: bool,
}

impl AccountConfig {
    /// A minimal enabled account with the official source.
    pub fn new(
        id: impl Into<String>,
        provider: Provider,
        label: impl Into<String>,
        initial: impl Into<String>,
    ) -> Self {
        AccountConfig {
            id: id.into(),
            provider,
            label: label.into(),
            initial: initial.into(),
            source: SourcePref::Official,
            enabled: true,
            manual: false,
            config_dir: None,
            poll_minutes: None,
            exe: None,
            primary_scope: None,
            active_refresh: None,
            local_fallback: true,
        }
    }

    /// Whether the official collector may run a CLI command that can make
    /// the CLI renew its own login. The explicit setting wins; otherwise
    /// [`active_refresh_default`] for the provider.
    pub fn active_refresh(&self) -> bool {
        self.active_refresh
            .unwrap_or_else(|| active_refresh_default(self.provider))
    }

    /// `label`, or the provider's display name when the label is blank.
    pub fn display_label(&self) -> &str {
        let label = self.label.trim();
        if label.is_empty() {
            self.provider.display_name()
        } else {
            label
        }
    }

    /// True when the collectors should fetch this account.
    pub fn is_polled(&self) -> bool {
        self.enabled && !self.manual
    }
}

/// A login found on this machine, as input to [`Config::default_for_detected`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Detected {
    pub provider: Provider,
    /// Override for the generated id (made unique if it collides).
    pub id: Option<String>,
    /// Override for the generated label.
    pub label: Option<String>,
    /// Override for the generated initial.
    pub initial: Option<String>,
    /// Claude: the config directory the login lives in.
    pub config_dir: Option<String>,
    /// Add the account as manual (known to exist, cannot be queried here).
    pub manual: bool,
}

impl Detected {
    pub fn new(provider: Provider) -> Self {
        Detected {
            provider,
            id: None,
            label: None,
            initial: None,
            config_dir: None,
            manual: false,
        }
    }

    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }

    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    pub fn with_initial(mut self, initial: impl Into<String>) -> Self {
        self.initial = Some(initial.into());
        self
    }

    pub fn with_config_dir(mut self, dir: impl Into<String>) -> Self {
        self.config_dir = Some(dir.into());
        self
    }

    pub fn manual(mut self) -> Self {
        self.manual = true;
        self
    }
}

impl From<Provider> for Detected {
    fn from(provider: Provider) -> Self {
        Detected::new(provider)
    }
}

impl Config {
    /// Read, parse and validate a config file.
    pub fn load(path: &Path) -> Result<Config, ConfigError> {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(ConfigError::NotFound)
            }
            Err(e) => return Err(ConfigError::Io(e)),
        };
        Config::from_toml(&text)
    }

    /// Parse and validate config text. A leading UTF-8 byte-order mark
    /// (Notepad adds one) is ignored.
    pub fn from_toml(text: &str) -> Result<Config, ConfigError> {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let config: Config = toml::from_str(text).map_err(|e| ConfigError::Parse(e.to_string()))?;
        config.validate()?;
        Ok(config)
    }

    /// Read a config file for running the rail: everything that can be
    /// used is used, and each thing that had to be dropped or replaced is
    /// reported. See [`Config::from_toml_lenient`].
    pub fn load_lenient(path: &Path) -> Result<(Config, Vec<String>), ConfigError> {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(ConfigError::NotFound)
            }
            Err(e) => return Err(ConfigError::Io(e)),
        };
        Config::from_toml_lenient(&text)
    }

    /// Parse config text so that one bad entry cannot blank the rail.
    ///
    /// Only broken TOML syntax is an error. Otherwise the result is a valid
    /// config (it passes [`Config::validate`]) plus one Korean warning per
    /// repair:
    /// - an unreadable key in `[general]` or `[rail]` (`dock = "floating"`)
    ///   falls back to its default, the other keys are kept;
    /// - an account whose `id` or `provider` is missing, malformed or
    ///   unknown, or whose `id` repeats an earlier one, is skipped;
    /// - an unreadable optional account key falls back to its default (an
    ///   unknown `source` becomes `official`, never anything wider);
    /// - an empty `initial` is taken from the label, a long one is cut to
    ///   two characters; an out-of-range `poll_minutes` and a blank path are
    ///   dropped.
    ///
    /// [`Config::from_toml`] stays strict: use it where the user should see
    /// every problem as an error (`burndeck doctor`).
    pub fn from_toml_lenient(text: &str) -> Result<(Config, Vec<String>), ConfigError> {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let mut root: toml::Table =
            toml::from_str(text).map_err(|e| ConfigError::Parse(e.to_string()))?;
        let mut warnings = Vec::new();

        let mut general: General =
            lenient_section(root.remove("general"), "general", &mut warnings);
        if let Some(problem) = poll_problem(general.poll_minutes) {
            warnings.push(format!(
                "[general] {problem}. 기본값 {DEFAULT_POLL_MINUTES}분을 씁니다"
            ));
            general.poll_minutes = DEFAULT_POLL_MINUTES;
        }
        if let Some(toml::Value::Integer(value)) =
            root.get_mut("rail").and_then(|r| r.get_mut("idle_opacity"))
        {
            if !(60..=100).contains(value) {
                warnings.push("[rail] idle_opacity를 60~100 범위로 조정합니다".into());
                *value = (*value).clamp(60, 100);
            }
        }
        let rail: Rail = lenient_section(root.remove("rail"), "rail", &mut warnings);

        let mut accounts: Vec<AccountConfig> = Vec::new();
        let entries = match root.remove("accounts") {
            None => Vec::new(),
            Some(toml::Value::Array(entries)) => entries,
            Some(_) => {
                warnings.push(
                    "accounts는 [[accounts]] 표의 목록이어야 합니다. 계정 없이 시작합니다"
                        .to_string(),
                );
                Vec::new()
            }
        };
        for (i, entry) in entries.into_iter().enumerate() {
            let place = format!("accounts[{}]", i + 1);
            let Some(mut account) = lenient_account(entry, &place, &mut warnings) else {
                continue;
            };
            let place = format!("{place} (id \"{}\")", account.id);
            if let Some(reason) = id_problem(&account.id) {
                warnings.push(format!("{place}: {reason}. 이 계정은 건너뜁니다"));
                continue;
            }
            if let Some(first) = accounts.iter().position(|a| a.id == account.id) {
                warnings.push(format!(
                    "{place}: id가 중복됩니다 ({}번째로 읽은 계정과 같음). 이 계정은 건너뜁니다",
                    first + 1
                ));
                continue;
            }
            let initial: String = account.initial.trim().chars().take(2).collect();
            if initial.is_empty() {
                account.initial = account.display_label().chars().take(2).collect();
                warnings.push(format!(
                    "{place}: initial이 비어 있어 \"{}\"로 표시합니다",
                    account.initial
                ));
            } else if initial != account.initial.trim() {
                warnings.push(format!(
                    "{place}: initial \"{}\"이 너무 길어 \"{initial}\"로 표시합니다",
                    account.initial.trim()
                ));
                account.initial = initial;
            }
            if let Some(problem) = account.poll_minutes.and_then(poll_problem) {
                warnings.push(format!("{place}: {problem}. 기본 간격을 씁니다"));
                account.poll_minutes = None;
            }
            for (key, value) in [
                ("config_dir", &mut account.config_dir),
                ("exe", &mut account.exe),
                ("primary_scope", &mut account.primary_scope),
            ] {
                if value.as_deref().is_some_and(|v| v.trim().is_empty()) {
                    warnings.push(format!("{place}: {key}가 빈 문자열이라 무시합니다"));
                    if key != "primary_scope" {
                        account.manual = true;
                    }
                    *value = None;
                }
            }
            accounts.push(account);
        }

        let config = Config {
            general,
            rail,
            accounts,
        };
        debug_assert!(config.validate().is_ok());
        Ok((config, warnings))
    }

    /// The config as TOML text (no comments).
    pub fn to_toml(&self) -> Result<String, ConfigError> {
        toml::to_string_pretty(self).map_err(|e| ConfigError::Parse(e.to_string()))
    }

    /// [`CONFIG_HELP`] followed by [`Config::to_toml`]: the text for a
    /// first-run config file, so that the generated file explains itself.
    pub fn to_toml_with_help(&self) -> Result<String, ConfigError> {
        Ok(format!("{CONFIG_HELP}{}", self.to_toml()?))
    }

    /// Validate and write the config (atomic).
    ///
    /// **This replaces the whole file**: comments and keys this build does
    /// not know are lost. It exists to create the first config
    /// ([`Config::default_for_detected`], see also
    /// [`Config::to_toml_with_help`]); the app must not call it on a file
    /// the user may have edited. What the app changes at run time (drag
    /// position, ghost mode, autostart) goes into [`UiState`] instead.
    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        self.validate()?;
        let text = self.to_toml_with_help()?;
        store::atomic_write(path, text.as_bytes()).map_err(ConfigError::Io)
    }

    /// Save a settings edit, keeping the original bytes in a one-time backup.
    pub fn save_preserving(&self, path: &Path) -> Result<(), ConfigError> {
        let bytes = Self::disk_bytes(path)?;
        self.save_preserving_if_unchanged(path, bytes.as_deref())
            .map(|_| ())
    }

    fn disk_bytes(path: &Path) -> Result<Option<Vec<u8>>, ConfigError> {
        match std::fs::read(path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(ConfigError::Io(e)),
        }
    }

    /// Save against the exact bytes loaded by Settings. None means the file
    /// was absent. Return the next baseline without a racy post-save read.
    pub fn save_preserving_if_unchanged(
        &self,
        path: &Path,
        expected_on_disk: Option<&[u8]>,
    ) -> Result<Vec<u8>, ConfigError> {
        static WRITER: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = WRITER.lock().unwrap_or_else(|p| p.into_inner());
        self.validate()?;
        let current = Self::disk_bytes(path)?;
        if current.as_deref() != expected_on_disk {
            return Err(ConfigError::Conflict);
        }
        let Some(bytes) = current else {
            use std::io::Write;
            let bytes = self.to_toml_with_help()?.into_bytes();
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(ConfigError::Io)?;
            }
            let mut file = std::fs::File::create_new(path).map_err(|e| match e.kind() {
                std::io::ErrorKind::AlreadyExists => ConfigError::Conflict,
                _ => ConfigError::Io(e),
            })?;
            file.write_all(&bytes).map_err(ConfigError::Io)?;
            return Ok(bytes);
        };
        let existing = std::str::from_utf8(&bytes).map_err(|_| preserving::error())?;
        let updated = self.update_toml_preserving(existing)?;
        let mut backup = path.as_os_str().to_owned();
        backup.push(".bak");
        let backup = Path::new(&backup);
        match std::fs::symlink_metadata(backup) {
            Ok(metadata) if metadata.is_file() => {}
            Ok(_) => return Err(ConfigError::Io(std::io::ErrorKind::AlreadyExists.into())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                store::atomic_write(backup, existing.as_bytes()).map_err(ConfigError::Io)?;
            }
            Err(e) => return Err(ConfigError::Io(e)),
        }
        use std::io::ErrorKind;
        store::atomic_write_checked(path, updated.as_bytes(), || match std::fs::read(path) {
            Ok(actual) if actual == bytes => Ok(()),
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
            _ => Err(ErrorKind::AlreadyExists.into()),
        })
        .map_err(|e| {
            if e.kind() == ErrorKind::AlreadyExists {
                ConfigError::Conflict
            } else {
                ConfigError::Io(e)
            }
        })?;
        Ok(updated.into_bytes())
    }

    /// Patch managed fields by account ID and validate the resulting TOML.
    pub fn update_toml_preserving(&self, existing: &str) -> Result<String, ConfigError> {
        self.validate()?;
        let updated = preserving::rewrite(self, existing)?;
        if Config::from_toml(&updated).ok().as_ref() != Some(self) {
            return Err(preserving::error());
        }
        Ok(updated)
    }

    /// Check every rule and report all problems at once.
    ///
    /// Rules: poll intervals are `1..=1440` minutes; each account id is
    /// well-formed (see [`AccountConfig::id`]) and unique; each initial is
    /// one or two characters; `config_dir`, `exe` and `primary_scope` are
    /// not blank when present.
    pub fn validate(&self) -> Result<(), ConfigError> {
        let mut problems = Vec::new();
        if !(60..=100).contains(&self.rail.idle_opacity) {
            problems.push("[rail] idle_opacity는 60~100 사이여야 합니다".into());
        }
        if let Some(problem) = poll_problem(self.general.poll_minutes) {
            problems.push(format!("[general] {problem}"));
        }
        for (i, account) in self.accounts.iter().enumerate() {
            let place = format!("accounts[{}] (id \"{}\")", i + 1, account.id);
            if let Some(reason) = id_problem(&account.id) {
                problems.push(format!("{place}: {reason}"));
            } else if let Some(first) = self.accounts[..i].iter().position(|a| a.id == account.id) {
                problems.push(format!(
                    "{place}: id가 중복됩니다 (accounts[{}]와 같음). 계정마다 다른 id를 쓰세요",
                    first + 1
                ));
            }
            let initial_len = account.initial.trim().chars().count();
            if initial_len == 0 {
                problems.push(format!(
                    "{place}: initial이 비어 있습니다. 링 가운데에 넣을 1~2글자를 적으세요 (예: initial = \"A\")"
                ));
            } else if initial_len > 2 {
                problems.push(format!(
                    "{place}: initial \"{}\"이 너무 깁니다. 1~2글자만 쓸 수 있습니다",
                    account.initial.trim()
                ));
            }
            if let Some(problem) = account.poll_minutes.and_then(poll_problem) {
                problems.push(format!("{place}: {problem}"));
            }
            for (key, value) in [
                ("config_dir", &account.config_dir),
                ("exe", &account.exe),
                ("primary_scope", &account.primary_scope),
            ] {
                if value.as_deref().is_some_and(|v| v.trim().is_empty()) {
                    problems.push(format!(
                        "{place}: {key}가 빈 문자열입니다. 값을 적거나 줄을 지우세요"
                    ));
                }
            }
        }
        if problems.is_empty() {
            Ok(())
        } else {
            Err(ConfigError::Invalid(problems))
        }
    }

    /// The account with this id.
    pub fn account(&self, id: &str) -> Option<&AccountConfig> {
        self.accounts.iter().find(|a| a.id == id)
    }

    /// Enabled accounts in rail order (manual ones included).
    pub fn enabled_accounts(&self) -> impl Iterator<Item = &AccountConfig> {
        self.accounts.iter().filter(|a| a.enabled)
    }

    /// The nominal poll interval of an account in minutes: its own
    /// `poll_minutes` if set, otherwise `general.poll_minutes` raised to the
    /// provider's floor ([`Provider::poll_floor_minutes`], 30 for Gemini).
    pub fn poll_minutes_for(&self, account: &AccountConfig) -> u32 {
        account
            .poll_minutes
            .unwrap_or_else(|| {
                self.general
                    .poll_minutes
                    .max(account.provider.poll_floor_minutes())
            })
            .clamp(1, MAX_POLL_MINUTES)
    }

    /// Build a first config from the logins found on this machine.
    ///
    /// Claude aliases follow profile folders, independent of discovery order.
    /// Other providers use letter suffixes for multiple accounts.
    pub fn default_for_detected(detected: &[Detected]) -> Config {
        let mut accounts: Vec<AccountConfig> = Vec::with_capacity(detected.len());
        for (i, d) in detected.iter().enumerate() {
            let total = detected.iter().filter(|o| o.provider == d.provider).count();
            let nth = detected[..i]
                .iter()
                .filter(|o| o.provider == d.provider)
                .count();
            let name = d.provider.display_name();
            let id = if d.provider == Provider::Claude {
                claude_alias(d.config_dir.as_deref())
            } else if total == 1 {
                d.provider.as_str().to_string()
            } else {
                format!("{}-{}", d.provider.as_str(), letter_suffix(nth))
            };
            let (label, initial) = if total == 1 {
                (name.to_string(), single_initial(d.provider).to_string())
            } else if d.provider == Provider::Claude {
                let suffix = id
                    .get(7..)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("a")
                    .to_ascii_uppercase();
                (format!("{name} {suffix}"), suffix.chars().take(2).collect())
            } else {
                let first = name.chars().next().unwrap_or('?');
                (
                    format!("{name} {}", letter_suffix(nth).to_ascii_uppercase()),
                    format!("{first}{}", (nth + 1) % 10),
                )
            };
            let base = d.id.clone().unwrap_or(id);
            let mut id = base.clone();
            let mut n = 0;
            while accounts.iter().any(|a| a.id == id) {
                let suffix = if n == 0 {
                    "x".to_owned()
                } else {
                    format!("x{n}")
                };
                id = base
                    .chars()
                    .take(MAX_ID_LEN - suffix.len())
                    .collect::<String>()
                    + &suffix;
                n += 1;
            }
            let mut account = AccountConfig::new(
                id,
                d.provider,
                d.label.clone().unwrap_or(label),
                d.initial.clone().unwrap_or(initial),
            );
            account.config_dir = d.config_dir.clone();
            account.manual = d.manual;
            accounts.push(account);
        }
        Config {
            general: General::default(),
            rail: Rail::default(),
            accounts,
        }
    }
}

fn claude_alias(config_dir: Option<&str>) -> String {
    let raw = config_dir.unwrap_or(".claude");
    let folder = raw
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .trim_start_matches('.')
        .to_ascii_lowercase();
    if (folder == "claude" || folder.starts_with("claude-") || folder.starts_with("claude_"))
        && id_problem(&folder).is_none()
    {
        folder
    } else {
        // Arbitrary directory names can contain personal information.
        format!("claude-{:016x}", stable_hash(raw.as_bytes()))
    }
}

/// Stable FNV-1a for local cache keys. Never hash credentials or login identifiers.
pub fn stable_hash(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325, |hash, b| {
        (hash ^ u64::from(*b)).wrapping_mul(0x100000001b3)
    })
}

fn single_initial(provider: Provider) -> &'static str {
    match provider {
        Provider::Claude => "Cl",
        Provider::Codex => "Cx",
        Provider::Gemini => "Gm",
        Provider::Grok => "Gk",
    }
}

/// 0 -> "a", 25 -> "z", 26 -> "aa", ...
fn letter_suffix(mut n: usize) -> String {
    let mut out = Vec::new();
    loop {
        out.push(b'a' + (n % 26) as u8);
        if n < 26 {
            break;
        }
        n = n / 26 - 1;
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

fn poll_problem(minutes: u32) -> Option<String> {
    (!(1..=MAX_POLL_MINUTES).contains(&minutes))
        .then(|| format!("poll_minutes = {minutes}: 1~{MAX_POLL_MINUTES} 사이여야 합니다"))
}

/// The message of a value-level TOML error, without the source snippet.
fn toml_message(error: &toml::de::Error) -> String {
    error.message().trim().to_string()
}

/// Read a `[section]` whose keys all have defaults. A key that cannot be
/// read is dropped with a warning and the rest of the section is kept.
fn lenient_section<T>(value: Option<toml::Value>, name: &str, warnings: &mut Vec<String>) -> T
where
    T: Default + serde::de::DeserializeOwned,
{
    let mut table = match value {
        None => return T::default(),
        Some(toml::Value::Table(table)) => table,
        Some(_) => {
            warnings.push(format!("[{name}]은 표여야 합니다. 기본값을 씁니다"));
            return T::default();
        }
    };
    if let Ok(section) = toml::Value::Table(table.clone()).try_into::<T>() {
        return section;
    }
    let keys: Vec<String> = table.keys().cloned().collect();
    for key in keys {
        let mut alone = toml::Table::new();
        alone.insert(key.clone(), table[&key].clone());
        if let Err(e) = alone.try_into::<T>() {
            warnings.push(format!(
                "[{name}] {}. {key}는 기본값을 씁니다",
                toml_message(&e)
            ));
            table.remove(&key);
        }
    }
    table.try_into::<T>().unwrap_or_default()
}

/// Read one `[[accounts]]` entry. Optional keys that cannot be read fall
/// back to their defaults with a warning; if `id` or `provider` cannot be
/// read the entry is skipped (`None`).
fn lenient_account(
    value: toml::Value,
    place: &str,
    warnings: &mut Vec<String>,
) -> Option<AccountConfig> {
    let toml::Value::Table(mut table) = value else {
        warnings.push(format!("{place}: 표가 아닙니다. 이 계정은 건너뜁니다"));
        return None;
    };
    let id = table
        .get("id")
        .and_then(toml::Value::as_str)
        .unwrap_or("")
        .to_string();
    let place = format!("{place} (id \"{id}\")");
    if let Ok(account) = toml::Value::Table(table.clone()).try_into::<AccountConfig>() {
        return Some(account);
    }
    let optional: Vec<String> = table
        .keys()
        .filter(|k| !matches!(k.as_str(), "id" | "provider"))
        .cloned()
        .collect();
    let mut unsafe_default = false;
    for key in optional {
        // The key on its own, next to a known-good id and provider.
        let mut probe = toml::Table::new();
        probe.insert("id".to_string(), toml::Value::String("x".to_string()));
        probe.insert(
            "provider".to_string(),
            toml::Value::String(Provider::Claude.as_str().to_string()),
        );
        probe.insert(key.clone(), table[&key].clone());
        if let Err(e) = probe.try_into::<AccountConfig>() {
            warnings.push(format!(
                "{place}: {}. {key}는 기본값을 씁니다",
                toml_message(&e)
            ));
            unsafe_default |= matches!(
                key.as_str(),
                "config_dir" | "exe" | "manual" | "enabled" | "active_refresh" | "local_fallback"
            );
            table.remove(&key);
        }
    }
    if unsafe_default {
        table.insert("manual".into(), toml::Value::Boolean(true));
    }
    match table.try_into::<AccountConfig>() {
        Ok(account) => Some(account),
        Err(e) => {
            warnings.push(format!(
                "{place}: {}. 이 계정은 건너뜁니다",
                toml_message(&e)
            ));
            None
        }
    }
}

/// Check a local alias before using it as a snapshot file name.
pub fn id_problem(id: &str) -> Option<String> {
    if id.is_empty() {
        return Some("id가 비어 있습니다".to_string());
    }
    if id.chars().count() > MAX_ID_LEN {
        return Some(format!("id가 너무 깁니다 (최대 {MAX_ID_LEN}자)"));
    }
    let ok_char = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_';
    let starts_ok = id
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    if !starts_ok || !id.chars().all(ok_char) {
        return Some(
            "id에는 영문 소문자, 숫자, '-', '_'만 쓸 수 있고 영문자나 숫자로 시작해야 합니다 (예: \"claude-a\")"
                .to_string(),
        );
    }
    None
}

/// The trust window: a reading younger than this is live.
/// `max(3 × poll interval, 30 minutes)`, in seconds.
pub fn live_window_secs(poll_minutes: u32) -> i64 {
    (3 * i64::from(poll_minutes)).max(30) * time::MINUTE
}

/// Seconds until the next poll of an account: the nominal interval with
/// ±20% jitter. `unit` is a random number in `0.0..=1.0` supplied by the
/// caller (core has no random source); 0.5 gives the nominal interval.
pub fn jittered_poll_secs(poll_minutes: u32, unit: f64) -> i64 {
    let unit = if unit.is_finite() {
        unit.clamp(0.0, 1.0)
    } else {
        0.5
    };
    let nominal = f64::from(poll_minutes.max(1)) * 60.0;
    (nominal * (1.0 - POLL_JITTER + 2.0 * POLL_JITTER * unit)).round() as i64
}

/// Expand a path from the config.
///
/// - a leading `~` (alone or followed by `/` or `\`) becomes the value of
///   `USERPROFILE`, or `HOME` when that is not set;
/// - every `%NAME%` becomes the value of the environment variable `NAME`.
///
/// `env` is the lookup (normally `|k| std::env::var(k).ok()`); core does not
/// read the environment itself. Anything that cannot be resolved is left as
/// written.
pub fn expand_path(raw: &str, env: &dyn Fn(&str) -> Option<String>) -> String {
    let raw = raw.trim();
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    if let Some(tail) = raw.strip_prefix('~') {
        if tail.is_empty() || tail.starts_with(['/', '\\']) {
            if let Some(home) = env("USERPROFILE").or_else(|| env("HOME")) {
                out.push_str(home.trim_end_matches(['/', '\\']));
                rest = tail;
            }
        }
    }
    while let Some(start) = rest.find('%') {
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) => {
                let name = &after[..end];
                let value = if name.is_empty() { None } else { env(name) };
                match value {
                    Some(v) => {
                        out.push_str(&rest[..start]);
                        out.push_str(&v);
                    }
                    None => out.push_str(&rest[..start + end + 2]),
                }
                rest = &after[end + 1..];
            }
            None => break,
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::SourceKind;

    fn problems(text: &str) -> Vec<String> {
        match Config::from_toml(text) {
            Err(ConfigError::Invalid(p)) => p,
            other => panic!("expected Invalid, got {other:?}"),
        }
    }

    #[test]
    fn example_config_parses_and_validates() {
        let c = Config::from_toml(EXAMPLE_CONFIG).unwrap();
        assert_eq!(c.general.poll_minutes, 10);
        assert_eq!(c.rail.dock, Dock::Top);
        assert!(!c.rail.ghost);
        assert!(!c.rail.autostart);
        assert_eq!(c.rail.position, None);
        let ids: Vec<&str> = c.accounts.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "claude-a",
                "claude-b",
                "claude-c",
                "codex",
                "gemini",
                "gemini-ent",
                "grok"
            ]
        );
        let a = c.account("claude-a").unwrap();
        assert_eq!(a.provider, Provider::Claude);
        assert_eq!(a.source, SourcePref::Official, "official is the default");
        assert!(a.enabled);
        assert!(!a.manual);
        assert_eq!(a.config_dir.as_deref(), Some("~/.claude-a"));
        assert_eq!(
            c.account("claude-c").unwrap().source,
            SourcePref::OfficialThenUnofficial
        );
        assert_eq!(c.account("codex").unwrap().initial, "Cx");
        assert_eq!(c.account("gemini").unwrap().initial, "개");
        assert_eq!(c.account("gemini").unwrap().poll_minutes, Some(30));
        assert!(c.account("gemini-ent").unwrap().manual);
        assert!(!c.account("gemini-ent").unwrap().is_polled());
        assert!(c.account("grok").unwrap().exe.is_none());
        assert!(c.account("nope").is_none());
        // Every account in the example defaults to the official path first.
        assert!(c
            .accounts
            .iter()
            .all(|a| a.source.order()[0] == SourceKind::Official));
    }

    #[test]
    fn empty_file_is_a_valid_empty_config() {
        let c = Config::from_toml("").unwrap();
        assert_eq!(c, Config::default());
        assert_eq!(c.general.poll_minutes, DEFAULT_POLL_MINUTES);
        assert!(c.accounts.is_empty());
        // Notepad's byte-order mark is tolerated.
        assert_eq!(
            Config::from_toml("\u{feff}[general]\n").unwrap(),
            Config::default()
        );
    }

    #[test]
    fn minimal_account_gets_defaults() {
        let c = Config::from_toml(
            "[[accounts]]\nid = \"grok\"\nprovider = \"grok\"\ninitial = \"Gk\"\n",
        )
        .unwrap();
        let a = &c.accounts[0];
        assert_eq!(a.label, "");
        assert_eq!(a.display_label(), "Grok");
        assert_eq!(a.source, SourcePref::Official);
        assert!(a.enabled && !a.manual && a.is_polled());
        assert_eq!(
            (a.config_dir.as_ref(), a.poll_minutes, a.exe.as_ref()),
            (None, None, None)
        );
    }

    #[test]
    fn unknown_keys_are_tolerated_everywhere() {
        let c = Config::from_toml(
            r#"
            future_top_level = 1
            [general]
            poll_minutes = 5
            theme = "auto"
            [rail]
            dock = "left"
            ghost = true
            slim = true
            position = { x = -1200, y = 40, monitor = 2 }
            [future_table]
            a = 1
            [[accounts]]
            id = "codex"
            provider = "codex"
            initial = "Cx"
            price_krw = 30000
            "#,
        )
        .unwrap();
        assert_eq!(c.general.poll_minutes, 5);
        assert_eq!(c.rail.dock, Dock::Left);
        assert!(c.rail.ghost);
        assert_eq!(c.rail.position, Some(Position { x: -1200, y: 40 }));
        assert_eq!(c.accounts.len(), 1);
    }

    #[test]
    fn parse_errors_name_the_place() {
        let err = Config::from_toml("[general]\npoll_minutes = \"ten\"\n").unwrap_err();
        let ConfigError::Parse(msg) = &err else {
            panic!("{err:?}")
        };
        assert!(msg.contains("line 2"), "{msg}");
        assert!(err.to_string().starts_with("설정 파일 형식 오류"));

        let err = Config::from_toml(
            "[[accounts]]\nid = \"x\"\nprovider = \"copilot\"\ninitial = \"X\"\n",
        )
        .unwrap_err();
        let ConfigError::Parse(msg) = &err else {
            panic!("{err:?}")
        };
        assert!(msg.contains("copilot"), "{msg}");
        assert!(msg.contains("claude"), "lists the valid providers: {msg}");

        assert!(matches!(
            Config::from_toml("[[accounts]]\nprovider = \"grok\"\n"),
            Err(ConfigError::Parse(_))
        ));
        assert!(matches!(
            Config::from_toml(
                "[[accounts]]\nid = \"a\"\nprovider = \"grok\"\ninitial=\"G\"\nsource = \"both\"\n"
            ),
            Err(ConfigError::Parse(_))
        ));
    }

    #[test]
    fn duplicate_ids_are_reported_with_both_positions() {
        let p = problems(
            r#"
            [[accounts]]
            id = "claude"
            provider = "claude"
            initial = "A"
            [[accounts]]
            id = "codex"
            provider = "codex"
            initial = "Cx"
            [[accounts]]
            id = "claude"
            provider = "claude"
            initial = "B"
            "#,
        );
        assert_eq!(p.len(), 1, "{p:?}");
        assert!(p[0].contains("accounts[3]"), "{}", p[0]);
        assert!(p[0].contains("\"claude\""), "{}", p[0]);
        assert!(p[0].contains("중복"), "{}", p[0]);
        assert!(p[0].contains("accounts[1]"), "{}", p[0]);
    }

    #[test]
    fn empty_and_long_initials_are_reported() {
        let p = problems(
            r#"
            [[accounts]]
            id = "a"
            provider = "claude"
            [[accounts]]
            id = "b"
            provider = "claude"
            initial = "  "
            [[accounts]]
            id = "c"
            provider = "claude"
            initial = "ABC"
            [[accounts]]
            id = "d"
            provider = "gemini"
            initial = "개인"
            "#,
        );
        assert_eq!(p.len(), 3, "{p:?}");
        assert!(p[0].contains("accounts[1]") && p[0].contains("initial이 비어"));
        assert!(p[1].contains("accounts[2]") && p[1].contains("initial이 비어"));
        assert!(p[2].contains("accounts[3]") && p[2].contains("ABC") && p[2].contains("1~2글자"));
    }

    #[test]
    fn bad_ids_poll_intervals_and_blank_paths_are_reported_together() {
        let long_id = "a".repeat(MAX_ID_LEN + 1);
        let p = problems(&format!(
            r#"
            [general]
            poll_minutes = 0
            [[accounts]]
            id = "Claude A"
            provider = "claude"
            initial = "A"
            poll_minutes = 5000
            config_dir = " "
            [[accounts]]
            id = ""
            provider = "grok"
            initial = "G"
            exe = ""
            [[accounts]]
            id = "-x"
            provider = "grok"
            initial = "G"
            [[accounts]]
            id = "{long_id}"
            provider = "grok"
            initial = "G"
            [[accounts]]
            id = "{ok_id}"
            provider = "grok"
            initial = "G"
            "#,
            ok_id = "a".repeat(MAX_ID_LEN),
        ));
        let all = p.join("\n");
        assert_eq!(p.len(), 8, "{all}");
        assert!(all.contains("[general] poll_minutes = 0"));
        assert!(all.contains("영문 소문자"));
        assert!(all.contains("poll_minutes = 5000"));
        assert!(all.contains("config_dir가 빈 문자열"));
        assert!(all.contains("id가 비어 있습니다"));
        assert!(all.contains("exe가 빈 문자열"));
        assert!(all.contains("id가 너무 깁니다"));
        let shown = ConfigError::Invalid(p).to_string();
        assert!(shown.starts_with("설정 파일에 문제가 있습니다:\n- "));
        assert_eq!(shown.lines().count(), 9);
    }

    #[test]
    fn primary_scope_round_trips_and_must_not_be_blank() {
        let text = "[[accounts]]\nid = \"gemini\"\nprovider = \"gemini\"\ninitial = \"개\"\nprimary_scope = \"3p\"\n";
        let c = Config::from_toml(text).unwrap();
        assert_eq!(c.accounts[0].primary_scope.as_deref(), Some("3p"));
        assert!(c.to_toml().unwrap().contains("primary_scope = \"3p\""));
        // Not written when unset.
        let plain = Config::default_for_detected(&[Provider::Gemini.into()]);
        assert_eq!(plain.accounts[0].primary_scope, None);
        assert!(!plain.to_toml().unwrap().contains("primary_scope"));

        let blank = text.replace("\"3p\"", "\" \"");
        let p = problems(&blank);
        assert_eq!(p.len(), 1, "{p:?}");
        assert!(p[0].contains("primary_scope가 빈 문자열"), "{}", p[0]);
        let (c, warnings) = Config::from_toml_lenient(&blank).unwrap();
        assert_eq!(c.accounts[0].primary_scope, None);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
    }

    #[test]
    fn lenient_load_reports_structural_damage_in_korean() {
        // Sections of the wrong shape fall back to defaults.
        let (c, warnings) =
            Config::from_toml_lenient("general = 5\nrail = \"top\"\naccounts = 3\n").unwrap();
        assert_eq!(c, Config::default());
        assert_eq!(warnings.len(), 3, "{warnings:?}");
        // An entry without id or provider is skipped; the others stay.
        let (c, warnings) = Config::from_toml_lenient(
            "[[accounts]]\nprovider = \"grok\"\ninitial = \"G\"\n[[accounts]]\nid = \"Bad Id\"\nprovider = \"grok\"\ninitial = \"G\"\n[[accounts]]\nid = \"ok\"\nprovider = \"GROK\"\ninitial = \"그록스\"\nenabled = \"yes\"\n",
        )
        .unwrap();
        assert_eq!(c.accounts.len(), 1);
        assert_eq!(c.accounts[0].id, "ok");
        assert_eq!(c.accounts[0].initial, "그록");
        assert!(
            c.accounts[0].enabled,
            "unreadable flag falls back to its default"
        );
        assert_eq!(warnings.len(), 4, "{warnings:?}");
        assert!(warnings.iter().all(|w| w.contains("accounts[")));
        assert!(warnings[0].contains("건너뜁니다"));
        // Byte-order mark and NotFound behave like the strict load.
        assert!(Config::from_toml_lenient("\u{feff}[general]\n")
            .unwrap()
            .1
            .is_empty());
        assert!(matches!(
            Config::load_lenient(Path::new("no-such-dir/no-such-config.toml")),
            Err(ConfigError::NotFound)
        ));
    }

    #[test]
    fn capsule_visibility_defaults_to_shown_and_survives_preserving_saves() {
        let mut config = Config::from_toml("[rail]\n").unwrap();
        assert!(config.rail.show_capsule && Rail::default().show_capsule);
        assert!(!config.to_toml().unwrap().contains("show_capsule"));
        let dir = std::env::temp_dir().join(format!("burndeck-capsule-{}", std::process::id()));
        let path = dir.join("config.toml");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, "[rail]\n# keep\nfuture = 1\nshow_capsule = true\n").unwrap();
        for shown in [false, true] {
            config.rail.show_capsule = shown;
            assert_eq!(
                Config::from_toml(&config.to_toml().unwrap()).unwrap(),
                config
            );
            config.save_preserving(&path).unwrap();
            assert_eq!(Config::load(&path).unwrap(), config);
            assert!(std::fs::read_to_string(&path)
                .unwrap()
                .contains("# keep\nfuture = 1"));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn display_modes_default_parse_and_repair_independently() {
        let default = Config::default();
        let text = default.to_toml().unwrap();
        assert!(!text.contains("density") && !text.contains("idle_opacity"));
        assert_eq!(default.rail.idle_opacity, 88);
        assert!(
            default.rail.show_rank_badges
                && default.rail.hide_in_fullscreen
                && default.rail.vertical_on_side
        );
        let valid = "[rail]\ndensity='SLIM'\ncaption='Percent'\nmetric='USED'\ntheme='Light'\nidle_opacity=60\nshow_rank_badges=false\nvertical_on_side=false\nhide_in_fullscreen=false";
        let c = Config::from_toml(valid).unwrap();
        assert_eq!(c.rail.density, RailDensity::Slim);
        assert_eq!(c.rail.caption, RailCaption::Percent);
        assert_eq!(c.rail.metric, MetricDisplay::Used);
        assert_eq!(c.rail.theme, ThemePref::Light);
        assert!(!c.rail.show_rank_badges && !c.rail.vertical_on_side && !c.rail.hide_in_fullscreen);
        assert_eq!(Config::from_toml(&c.to_toml().unwrap()).unwrap(), c);
        for (bad, repaired) in [
            ("-1", 60),
            ("59", 60),
            ("101", 100),
            ("300", 100),
            ("'bad'", 88),
        ] {
            let input = format!("[rail]\nidle_opacity={bad}\ncaption='future'\ndensity='capsule'");
            assert!(Config::from_toml(&input).is_err());
            let (c, warnings) = Config::from_toml_lenient(&input).unwrap();
            assert_eq!(warnings.len(), 2);
            assert_eq!(c.rail.idle_opacity, repaired);
            assert_eq!(c.rail.caption, RailCaption::Reset);
            assert_eq!(c.rail.density, RailDensity::Capsule);
        }
    }

    #[test]
    fn preserves_comments_unknown_sections_and_ordered_accounts() {
        let old = "\u{feff}# header\n\n# notes\n[general] # hello\npoll_minutes = 15 # interval\nlater = [\n 1, 2\n]\n[rail]\n# keep\ndensity = 'slim' # mode\nfuture = \"\"\"\n[[accounts]]\n[rail]\n\"\"\"\n[rail.position]\nx = 10\ny = 20\n[[accounts]]\nid='a'\nprovider='claude'\ninitial='A'\n# notes below\n[notes]\nmemo='x#y'\n[[accounts]]\nid='b'\nprovider='codex'\ninitial='B'\n[[other]]\nfoo=true\n".replace('\n',"\r\n");
        let mut c = Config::from_toml(&old).unwrap();
        c.rail.position = None;
        c.rail.density = RailDensity::Capsule;
        c.general.poll_minutes = 20;
        c.accounts.swap(0, 1);
        c.accounts[0].label = "새 \"계정\"\n# two".into();
        c.accounts[0].config_dir = Some(r"C:\O'Brien\path".into());
        c.accounts
            .push(AccountConfig::new("c", Provider::Grok, "C", "C"));
        let new = c.update_toml_preserving(&old).unwrap();
        assert!(new.starts_with("\u{feff}# header\r\n\r\n# notes\r\n[general] # hello"));
        assert!(!new.replace("\r\n", "").contains('\n'));
        for keep in [
            "# keep",
            "# interval",
            "# mode",
            "later = [\r\n 1, 2\r\n]",
            "future = \"\"\"\r\n[[accounts]]\r\n[rail]\r\n\"\"\"",
            "# notes below\r\n[notes]\r\nmemo='x#y'",
            "[[other]]\r\nfoo=true",
        ] {
            assert!(new.contains(keep), "{keep}");
        }
        assert_eq!(Config::from_toml(&new).unwrap(), c);
        assert_eq!(c.update_toml_preserving(&new).unwrap(), new);
        c.accounts.clear();
        c.rail.position = Some(Position { x: -5, y: 42 });
        c.rail.density = RailDensity::Standard;
        let empty = c.update_toml_preserving(&new).unwrap();
        assert!(empty.contains("accounts = []\r\n[general]"));
        assert_eq!(Config::from_toml(&empty).unwrap(), c);
        c.accounts
            .push(AccountConfig::new("d", Provider::Codex, "D", "D"));
        let added = c.update_toml_preserving(&empty).unwrap();
        assert!(!added.contains("accounts = []"));
        assert_eq!(Config::from_toml(&added).unwrap(), c);
    }

    #[test]
    fn preserving_handles_alternate_tables_and_adjacent_headers() {
        let mut c = Config::default_for_detected(&[Provider::Codex.into()]);
        c.rail.position = Some(Position { x: -6, y: 22 });
        c.rail.density = RailDensity::Slim;
        for source in [
            "",
            "# only a header",
            "accounts = []",
            "[notes]\narray = [[1],\n [2]]\n",
            "[general]\n[rail]\n[[accounts]]\nid='old'\n",
            "[rail]\nposition.x=1\nposition.y=2\n",
            "rail.position.x=1\nrail.position.y=2\nrail.other=1\n",
            "rail = { ghost = true, other=1 } # preserve\ngeneral = { poll_minutes = 5 }\n",
            "accounts = [\n {id='old',provider='codex'},\n]\n",
            "[rail]\n'caption' = 'percent' # keep\n[rail.future]\nfoo = 3\n",
            "[[accounts]]\nlabel = \"\"\"\n[[accounts]]\n[general]\n\"\"\"\n",
        ] {
            let new = c.update_toml_preserving(source).unwrap();
            assert_eq!(Config::from_toml(&new).unwrap(), c);
            if source.contains("other") {
                assert!(new.contains("other"));
            }
            assert_eq!(c.update_toml_preserving(&new).unwrap(), new);
        }
    }

    #[test]
    fn preserving_save_conflicts_on_comment_only_changes_creation_and_deletion() {
        let dir = std::env::temp_dir().join(format!("burndeck-conflict-{}", std::process::id()));
        let path = dir.join("config.toml");
        let mut c = Config::default();
        let old = c.save_preserving_if_unchanged(&path, None).unwrap();
        assert!(matches!(
            c.save_preserving_if_unchanged(&path, None),
            Err(ConfigError::Conflict)
        ));
        let mut external = old.clone();
        external.extend_from_slice(b"# outside\n");
        std::fs::write(&path, &external).unwrap();
        c.rail.ghost = true;
        assert!(matches!(
            c.save_preserving_if_unchanged(&path, Some(&old)),
            Err(ConfigError::Conflict)
        ));
        assert_eq!(std::fs::read(&path).unwrap(), external);
        let updated = c
            .save_preserving_if_unchanged(&path, Some(&external))
            .unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), updated);
        std::fs::remove_file(&path).unwrap();
        assert!(matches!(
            c.save_preserving_if_unchanged(&path, Some(&updated)),
            Err(ConfigError::Conflict)
        ));
        assert!(!path.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn preserving_save_checks_before_writing_and_backs_up_once() {
        let dir = std::env::temp_dir().join(format!("burndeck-preserve-{}", std::process::id()));
        let path = dir.join("config.toml");
        let bak = path.with_extension("toml.bak");
        let mut c = Config::default();
        c.save_preserving(&path).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            c.to_toml_with_help().unwrap()
        );
        let original = format!("\u{feff}# custom\r\n{EXAMPLE_CONFIG}");
        std::fs::write(&path, &original).unwrap();
        c.rail.idle_opacity = 42;
        assert!(c.save_preserving(&path).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        assert!(!bak.exists());
        c.rail.idle_opacity = 70;
        std::fs::create_dir(&bak).unwrap();
        assert!(c.save_preserving(&path).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        std::fs::remove_dir(&bak).unwrap();
        c.save_preserving(&path).unwrap();
        c.rail.metric = MetricDisplay::Remaining;
        c.save_preserving(&path).unwrap();
        assert_eq!(Config::load(&path).unwrap(), c);
        assert_eq!(std::fs::read_to_string(&bak).unwrap(), original);
        std::fs::write(&path, "[broken private input").unwrap();
        assert!(!c
            .save_preserving(&path)
            .unwrap_err()
            .to_string()
            .contains("private"));
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "[broken private input"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn dock_spellings() {
        for d in Dock::ALL {
            assert_eq!(Dock::parse(&d.as_str().to_uppercase()), Some(d));
            assert_eq!(
                serde_json::to_string(&d).unwrap(),
                format!("\"{}\"", d.as_str())
            );
        }
        assert_eq!(Dock::parse("floating"), None);
        let err = Config::from_toml("[rail]\ndock = \"floating\"\n")
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("dock \"floating\"") && err.contains("\"free\""),
            "{err}"
        );
    }

    #[test]
    fn poll_interval_resolution() {
        let c = Config::from_toml(EXAMPLE_CONFIG).unwrap();
        assert_eq!(c.poll_minutes_for(c.account("claude-a").unwrap()), 10);
        assert_eq!(c.poll_minutes_for(c.account("gemini").unwrap()), 30);
        // Gemini without its own interval still gets the 30 minute floor.
        assert_eq!(c.poll_minutes_for(c.account("gemini-ent").unwrap()), 30);

        let mut c = c;
        c.general.poll_minutes = 45;
        assert_eq!(c.poll_minutes_for(c.account("gemini-ent").unwrap()), 45);
        assert_eq!(c.poll_minutes_for(c.account("codex").unwrap()), 45);
        // An explicit per-account value wins, even below the floor.
        c.accounts[4].poll_minutes = Some(5);
        assert_eq!(c.poll_minutes_for(&c.accounts[4]), 5);
    }

    #[test]
    fn live_window_and_jitter() {
        assert_eq!(live_window_secs(10), 30 * 60);
        assert_eq!(live_window_secs(5), 30 * 60);
        assert_eq!(live_window_secs(30), 90 * 60);
        assert_eq!(jittered_poll_secs(10, 0.5), 600);
        assert_eq!(jittered_poll_secs(10, 0.0), 480);
        assert_eq!(jittered_poll_secs(10, 1.0), 720);
        assert_eq!(jittered_poll_secs(10, 7.0), 720);
        assert_eq!(jittered_poll_secs(10, f64::NAN), 600);
        assert_eq!(jittered_poll_secs(0, 0.5), 60);
    }

    #[test]
    fn save_and_load_round_trip() {
        let dir =
            std::env::temp_dir().join(format!("burndeck-core-test-{}-config", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("nested").join("config.toml");
        assert!(matches!(Config::load(&path), Err(ConfigError::NotFound)));

        let mut c = Config::from_toml(EXAMPLE_CONFIG).unwrap();
        c.rail.dock = Dock::Free;
        c.rail.ghost = true;
        c.rail.position = Some(Position { x: 696, y: 8 });
        c.accounts[6].exe = Some("%LOCALAPPDATA%/Programs/grok/grok.exe".to_string());
        c.accounts[0].enabled = false;
        c.save(&path).unwrap();
        let back = Config::load(&path).unwrap();
        assert_eq!(back, c);
        assert_eq!(back.enabled_accounts().count(), 6);
        // Defaults are not written; non-defaults are.
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text.matches("enabled = false").count(), 1);
        assert_eq!(text.matches("enabled = true").count(), 0);
        assert_eq!(text.matches("manual = true").count(), 1);
        assert_eq!(text.matches("manual = false").count(), 0);
        assert_eq!(text.matches("source = ").count(), 1);
        assert!(text.contains("source = \"official-then-unofficial\""));

        // Saving an invalid config is refused and leaves the file alone.
        let mut bad = c.clone();
        bad.accounts[1].id = "claude-c".to_string();
        assert!(matches!(bad.save(&path), Err(ConfigError::Invalid(_))));
        assert_eq!(Config::load(&path).unwrap(), c);

        // The default (empty) config also survives a round trip.
        Config::default().save(&path).unwrap();
        assert_eq!(Config::load(&path).unwrap(), Config::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn default_for_detected_names_accounts() {
        let c = Config::default_for_detected(&[
            Detected::new(Provider::Claude).with_config_dir("~/.claude-a"),
            Detected::new(Provider::Claude).with_config_dir("~/.claude-b"),
            Detected::new(Provider::Claude).with_config_dir("~/.claude-c"),
            Provider::Codex.into(),
            Detected::new(Provider::Gemini)
                .with_id("gemini")
                .with_label("Gemini 개인")
                .with_initial("개"),
            Detected::new(Provider::Gemini)
                .with_id("gemini-ent")
                .with_label("Gemini 엔터")
                .with_initial("엔")
                .manual(),
            Provider::Grok.into(),
        ]);
        c.validate().unwrap();
        let rows: Vec<(&str, &str, &str)> = c
            .accounts
            .iter()
            .map(|a| (a.id.as_str(), a.label.as_str(), a.initial.as_str()))
            .collect();
        assert_eq!(
            rows,
            [
                ("claude-a", "Claude A", "A"),
                ("claude-b", "Claude B", "B"),
                ("claude-c", "Claude C", "C"),
                ("codex", "Codex", "Cx"),
                ("gemini", "Gemini 개인", "개"),
                ("gemini-ent", "Gemini 엔터", "엔"),
                ("grok", "Grok", "Gk"),
            ]
        );
        assert_eq!(c.accounts[1].config_dir.as_deref(), Some("~/.claude-b"));
        assert!(c.accounts[5].manual);
        assert!(c
            .accounts
            .iter()
            .all(|a| a.enabled && a.source == SourcePref::Official));
        assert_eq!(c.general.poll_minutes, DEFAULT_POLL_MINUTES);
        // It serialises and reads back.
        assert_eq!(Config::from_toml(&c.to_toml().unwrap()).unwrap(), c);
    }

    #[test]
    fn generated_help_covers_profile_paths_and_overall_precedence() {
        assert!(CONFIG_HELP.contains("Claude, Codex, Grok"));
        assert!(CONFIG_HELP.contains("지정한 묶음, 전체 묶음, 사용률이 높은 묶음"));
        let (config, warnings) = Config::from_toml_lenient(
            "[[accounts]]\nid='a'\nprovider='claude'\ninitial='A'\nconfig_dir=false",
        )
        .unwrap();
        assert!(!warnings.is_empty());
        assert!(config.accounts[0].manual);
    }

    #[test]
    fn claude_aliases_follow_folders_even_with_earlier_siblings() {
        let profile = |s: &str| Detected::new(Provider::Claude).with_config_dir(s);
        let b = profile(r"~\.claude-b");
        assert_eq!(
            Config::default_for_detected(std::slice::from_ref(&b)).accounts[0].id,
            "claude-b"
        );
        let c = Config::default_for_detected(&[
            Provider::Claude.into(),
            profile("~/.claude-aa"),
            b,
            profile("~/.claude-work"),
        ]);
        assert_eq!(
            c.accounts.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(),
            ["claude", "claude-aa", "claude-b", "claude-work"]
        );
        c.validate().unwrap();
    }

    #[test]
    fn default_for_detected_edge_cases() {
        assert_eq!(Config::default_for_detected(&[]), Config::default());

        let one = Config::default_for_detected(&[Provider::Claude.into()]);
        assert_eq!(one.accounts[0].id, "claude");
        assert_eq!(one.accounts[0].label, "Claude");
        assert_eq!(one.accounts[0].initial, "Cl");

        let two = Config::default_for_detected(&[Provider::Grok.into(), Provider::Grok.into()]);
        two.validate().unwrap();
        assert_eq!(two.accounts[0].initial, "G1");
        assert_eq!(two.accounts[1].initial, "G2");
        assert_eq!(two.accounts[1].id, "grok-b");

        // A colliding id override is made unique.
        let clash = Config::default_for_detected(&[
            Provider::Codex.into(),
            Detected::new(Provider::Grok).with_id("codex"),
        ]);
        clash.validate().unwrap();
        assert_eq!(clash.accounts[1].id, "codexx");

        // Many logins of one provider still give unique, valid ids.
        let many: Vec<Detected> = (0..30)
            .map(|i| {
                Detected::new(Provider::Claude)
                    .with_config_dir(format!("~/.claude-{}", letter_suffix(i)))
            })
            .collect();
        let c = Config::default_for_detected(&many);
        c.validate().unwrap();
        assert_eq!(c.accounts[25].id, "claude-z");
        assert_eq!(c.accounts[26].id, "claude-aa");
        assert_eq!(c.accounts[26].initial, "AA");
        assert_eq!(letter_suffix(27), "ab");
        assert_eq!(letter_suffix(701), "zz");
        assert_eq!(letter_suffix(702), "aaa");
    }

    #[test]
    fn expand_path_home_and_variables() {
        let env = |k: &str| match k {
            "USERPROFILE" => Some("X:\\Profile\\".to_string()),
            "LOCALAPPDATA" => Some("X:\\Local".to_string()),
            _ => None,
        };
        assert_eq!(expand_path("~/.claude-a", &env), "X:\\Profile/.claude-a");
        assert_eq!(expand_path("~\\.claude-a", &env), "X:\\Profile\\.claude-a");
        assert_eq!(expand_path("~", &env), "X:\\Profile");
        assert_eq!(expand_path("~other/x", &env), "~other/x");
        assert_eq!(
            expand_path("  %LOCALAPPDATA%/grok/grok.exe ", &env),
            "X:\\Local/grok/grok.exe"
        );
        assert_eq!(
            expand_path("a/%LOCALAPPDATA%/%LOCALAPPDATA%", &env),
            "a/X:\\Local/X:\\Local"
        );
        assert_eq!(expand_path("%NOPE%/x", &env), "%NOPE%/x");
        assert_eq!(expand_path("100%/x", &env), "100%/x");
        assert_eq!(expand_path("%%/x", &env), "%%/x");
        assert_eq!(expand_path("%NOPE%%LOCALAPPDATA%", &env), "%NOPE%X:\\Local");
        assert_eq!(expand_path("D:/plain/path", &env), "D:/plain/path");

        // HOME is the fallback; with neither, the text is left alone.
        let unix = |k: &str| (k == "HOME").then(|| "/home/t".to_string());
        assert_eq!(expand_path("~/x", &unix), "/home/t/x");
        let none = |_: &str| None;
        assert_eq!(expand_path("~/x", &none), "~/x");
    }

    #[test]
    fn local_fallback_can_be_disabled_and_reenabled_in_existing_settings() {
        let text = "# keep\n[[accounts]]\nid = \"codex\"\nprovider = \"codex\"\ninitial = \"Cx\"\n";
        let mut config = Config::from_toml(text).unwrap();
        assert!(config.accounts[0].local_fallback);
        config.accounts[0].local_fallback = false;
        let disabled = config.update_toml_preserving(text).unwrap();
        assert!(disabled.contains("local_fallback = false"));
        assert_eq!(Config::from_toml(&disabled).unwrap(), config);
        config.accounts[0].local_fallback = true;
        let enabled = config.update_toml_preserving(&disabled).unwrap();
        assert!(enabled.contains("# keep"));
        assert_eq!(Config::from_toml(&enabled).unwrap(), config);
    }

    #[test]
    fn active_refresh_defaults_on_for_claude_only() {
        let c = AccountConfig::new("c", Provider::Claude, "C", "C");
        assert!(c.active_refresh());
        let x = AccountConfig::new("x", Provider::Codex, "X", "X");
        assert!(!x.active_refresh());
        let mut off = c.clone();
        off.active_refresh = Some(false);
        assert!(!off.active_refresh());
        let parsed = Config::from_toml(
            "[[accounts]]\nid = \"a\"\nprovider = \"claude\"\ninitial = \"A\"\nactive_refresh = false\n",
        )
        .unwrap();
        assert!(!parsed.accounts[0].active_refresh());
        let default =
            Config::from_toml("[[accounts]]\nid = \"a\"\nprovider = \"claude\"\ninitial = \"A\"\n")
                .unwrap();
        assert!(default.accounts[0].active_refresh());
        assert!(!default.to_toml().unwrap().contains("active_refresh"));
    }
}
