//! Editor state. A draft never leaks into an unrelated instant preference save.
use crate::{cli::setup, demo, geom::Rect};
use burndeck_collect::{claude, codex, detect, exe, grok, path_key, Ctx};
use burndeck_core::{
    config::{id_problem, MAX_POLL_MINUTES},
    AccountConfig, AccountView, Board, Config, Detected, Provider, SourcePref, Trust,
};

pub const ROWS: usize = 8;
pub const SIZE: (i32, i32) = (800, 600);
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab {
    Accounts,
    Display,
    Doctor,
    System,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    Tab(Tab),
    Add,
    Scan,
    Select(usize),
    Move(isize),
    Provider(Provider),
    Source(SourcePref),
    Enabled,
    Active,
    LocalFallback,
    Manual,
    Browse,
    Hook,
    Login,
    Copy,
    Cancel,
    Delete,
    Save,
    Density(usize),
    Dock(usize),
    Reset,
    Vertical,
    Metric(usize),
    Caption(usize),
    Capsule,
    Rank,
    Theme(usize),
    Opacity(u8),
    Poll(u32),
    Doctor,
    Autostart,
    Ghost,
    Fullscreen,
    Config,
    Data,
    Log,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Field {
    Label,
    Initial,
    Id,
    Dir,
    Poll,
    Scope,
    Exe,
    Email,
}
pub const FIELDS: [Field; 8] = [
    Field::Label,
    Field::Initial,
    Field::Id,
    Field::Dir,
    Field::Poll,
    Field::Scope,
    Field::Exe,
    Field::Email,
];
#[derive(Default)]
pub struct Controls {
    pub hits: Vec<(Rect, Action)>,
    pub inputs: [Option<(Rect, &'static str)>; FIELDS.len()],
}
impl Controls {
    pub fn hit(&self, (x, y): (i32, i32), scale: f32) -> Option<Action> {
        self.hits
            .iter()
            .find(|(r, _)| r.contains(x as f32 / scale, y as f32 / scale))
            .map(|&(_, a)| a)
    }
}

fn optional(value: &str) -> Option<String> {
    (!value.trim().is_empty()).then(|| value.trim().to_owned())
}
fn profile(ctx: &Ctx, a: &AccountConfig) -> String {
    path_key(&match a.provider {
        Provider::Claude => claude::login_dir(a, ctx),
        Provider::Codex => codex::codex_home(a, ctx),
        Provider::Grok => grok::grok_home(a, ctx),
        Provider::Gemini => ctx.home.clone(),
    })
}

/// Use the collector's default aliases and compare the expanded login
/// folders, so even a renamed account is recognized by a later scan.
pub fn merge(config: &mut Config, found: &[Detected], ctx: &Ctx) {
    for mut a in Config::default_for_detected(found).accounts {
        if config
            .accounts
            .iter()
            .any(|other| other.provider == a.provider && profile(ctx, other) == profile(ctx, &a))
        {
            continue;
        }
        if config.account(&a.id).is_some() {
            a.id = suggest(config, a.provider, ctx).id;
        }
        config.accounts.push(a);
    }
}

fn duplicate_profile(config: &Config, a: &AccountConfig, skip: Option<usize>, ctx: &Ctx) -> bool {
    if a.provider == Provider::Gemini {
        return false;
    }
    let key = profile(ctx, a);
    config
        .accounts
        .iter()
        .enumerate()
        .any(|(i, b)| Some(i) != skip && b.provider == a.provider && profile(ctx, b) == key)
}

fn suggest(config: &Config, provider: Provider, ctx: &Ctx) -> AccountConfig {
    let name = provider.as_str();
    let first = !config.accounts.iter().any(|a| a.provider == provider);
    for n in 0.. {
        let suffix = if n < 26 {
            char::from(b'a' + n as u8).to_string()
        } else {
            (n + 1).to_string()
        };
        if n == 0 && !first {
            continue;
        }
        let id = if n == 0 && provider != Provider::Claude {
            name.to_owned()
        } else {
            format!("{name}-{suffix}")
        };
        let dir = (n > 0 && provider != Provider::Gemini).then(|| format!("~/.{id}"));
        if config.account(&id).is_some() {
            continue;
        }
        let initial = if first && provider != Provider::Claude {
            provider.display_name()[..1].to_owned()
        } else {
            suffix.to_uppercase().chars().take(2).collect()
        };
        let mut label = provider.display_name().to_owned();
        if !first || provider == Provider::Claude {
            label.push(' ');
            label.push_str(&initial);
        }
        let mut a = AccountConfig::new(id, provider, label, initial);
        a.config_dir = dir;
        if duplicate_profile(config, &a, None, ctx) {
            continue;
        }
        return a;
    }
    unreachable!()
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum StatusTone {
    Good,
    Warn,
    Error,
    Muted,
}

pub struct DoctorStatus<'a> {
    pub cli: bool,
    pub version: &'a str,
    pub tone: StatusTone,
    pub badge: String,
    pub note: &'a str,
}

#[derive(Clone, Copy, Default)]
pub struct Health {
    pub logged: bool,
    pub expired: bool,
    pub renewal: Option<codex::RenewalReason>,
    pub hook: bool,
    pub cli: bool,
}
impl Health {
    fn check(ctx: &Ctx, report: Option<&detect::DoctorReport>, a: &AccountConfig) -> Self {
        let Some(report) = report else {
            return Self {
                logged: !a.manual,
                cli: true,
                hook: a.id != "claude-b",
                expired: false,
                renewal: None,
            };
        };
        let mut renewal = None;
        let (logged, expired) = match a.provider {
            Provider::Claude => {
                let login = claude::stored_login(&claude::login_dir(a, ctx));
                (login.has_token, login.expired(ctx.now))
            }
            Provider::Codex => {
                let login = codex::stored_login(&codex::codex_home(a, ctx));
                renewal = login.renewal_reason(ctx.now);
                (
                    login.has_tokens,
                    renewal == Some(codex::RenewalReason::Expired),
                )
            }
            Provider::Gemini => (
                report.provider(a.provider).is_some_and(|r| r.logged_in()),
                false,
            ),
            Provider::Grok => {
                let login = grok::stored_login(&grok::grok_home(a, ctx));
                (
                    login.any_login(),
                    login.expires_at.is_some_and(|t| t <= ctx.now),
                )
            }
        };
        let cli = if a.exe.is_some() {
            exe::find(a.provider, a.exe.as_deref(), ctx).is_some()
        } else {
            report.provider(a.provider).is_some_and(|r| r.exe_found())
        };
        Self {
            logged,
            expired,
            renewal,
            cli,
            hook: setup::statusline_connected(a, ctx),
        }
    }
    pub fn tone(self, a: &AccountConfig, live: Option<Trust>) -> StatusTone {
        if a.manual {
            StatusTone::Muted
        } else if self.renewal.is_some() && self.cli && self.logged {
            StatusTone::Warn
        } else if !self.cli || !self.logged || live == Some(Trust::SignIn) {
            StatusTone::Error
        } else if self.expired || (a.provider == Provider::Claude && !self.hook) {
            StatusTone::Warn
        } else {
            StatusTone::Good
        }
    }
    pub fn summary(self, a: &AccountConfig, live: Option<Trust>) -> String {
        if a.manual {
            return "수동 표시".into();
        } else if !self.cli {
            return "CLI 없음".into();
        } else if !self.logged {
            return "로그인 필요".into();
        } else if let Some(reason) = self.renewal {
            return match reason {
                codex::RenewalReason::Expired => "토큰 만료",
                codex::RenewalReason::Expiring => "인증 갱신 필요 · 만료 임박",
                codex::RenewalReason::UnknownExpiry => "만료 시각 미확인",
            }
            .into();
        } else if live == Some(Trust::SignIn) {
            return "로그인 필요 · 최근 조회 실패".into();
        }
        let mut msg = if self.expired {
            "로그인 만료 확인 필요"
        } else {
            "로그인 확인됨"
        }
        .to_owned();
        if a.provider == Provider::Claude {
            msg.push_str(if self.hook {
                " · 상태줄 연결됨"
            } else {
                " · 상태줄 미연결"
            });
        }
        msg
    }
}
pub struct Draft {
    pub account: AccountConfig,
    poll: String,
    pub email: String,
}
impl Draft {
    fn new(account: AccountConfig) -> Self {
        Self {
            poll: account
                .poll_minutes
                .map(|v| v.to_string())
                .unwrap_or_default(),
            account,
            email: String::new(),
        }
    }
    pub fn value(&self, f: Field) -> &str {
        let a = &self.account;
        match f {
            Field::Label => &a.label,
            Field::Initial => &a.initial,
            Field::Id => &a.id,
            Field::Dir => a.config_dir.as_deref().unwrap_or_default(),
            Field::Poll => &self.poll,
            Field::Scope => a.primary_scope.as_deref().unwrap_or_default(),
            Field::Exe => a.exe.as_deref().unwrap_or_default(),
            Field::Email => &self.email,
        }
    }
    fn set(&mut self, f: Field, v: String) {
        let a = &mut self.account;
        let opt = |s: String| (!s.is_empty()).then_some(s);
        match f {
            Field::Label => a.label = v,
            Field::Initial => a.initial = v,
            Field::Id => a.id = v,
            Field::Dir => a.config_dir = opt(v),
            Field::Exe => a.exe = opt(v),
            Field::Scope => a.primary_scope = opt(v),
            Field::Poll => {
                a.poll_minutes = optional(&v).map(|v| v.parse().unwrap_or(0));
                self.poll = v;
            }
            Field::Email => self.email = v,
        }
    }
}

pub struct State {
    pub saved: Config,
    pub selected: usize,
    pub draft: Option<Draft>,
    pub first: usize,
    pub tab: Tab,
    pub hot: Option<Action>,
    pub focus: Option<usize>,
    pub toast: Option<(String, bool)>,
    pub report: Option<detect::DoctorReport>,
    pub health: Vec<Health>,
    pub sample: AccountView,
    pub running: bool,
    pub can_copy: bool,
}
impl State {
    pub fn new(config: Config, ctx: &Ctx, demo: bool) -> Self {
        let mut state = Self {
            saved: config,
            selected: 0,
            draft: None,
            first: 0,
            tab: Tab::Accounts,
            hot: None,
            focus: None,
            toast: None,
            report: (!demo).then(|| detect::doctor(ctx)),
            health: Vec::new(),
            sample: demo::board(demo::Variant::Mockup).accounts.remove(1),
            running: false,
            can_copy: false,
        };
        state.select(0, ctx);
        state
    }
    pub fn count(&self) -> usize {
        self.saved.accounts.len() + usize::from(self.is_new())
    }
    pub fn is_new(&self) -> bool {
        self.draft.is_some() && self.selected == self.saved.accounts.len()
    }
    pub fn dirty(&self) -> bool {
        self.draft
            .as_ref()
            .is_some_and(|d| self.saved.accounts.get(self.selected) != Some(&d.account))
    }
    pub fn account(&self, i: usize) -> &AccountConfig {
        if i == self.selected {
            &self.draft.as_ref().unwrap().account
        } else {
            &self.saved.accounts[i]
        }
    }
    pub fn live_account<'a>(&self, i: usize, board: &'a Board) -> Option<&'a AccountView> {
        let saved = self.saved.accounts.get(i)?;
        if i == self.selected {
            let draft = &self.draft.as_ref()?.account;
            if draft.id != saved.id
                || draft.provider != saved.provider
                || draft.config_dir != saved.config_dir
                || draft.exe != saved.exe
                || draft.manual != saved.manual
            {
                return None;
            }
        }
        board.account(&saved.id)
    }
    pub fn doctor_status(&self, provider: Provider, board: &Board) -> DoctorStatus<'_> {
        let report = self.report.as_ref().and_then(|v| v.provider(provider));
        let cli = report.is_none_or(|v| v.exe_found());
        let count = report.map_or_else(
            || {
                self.saved
                    .accounts
                    .iter()
                    .filter(|a| a.provider == provider && !a.manual)
                    .count()
            },
            |v| v.logins.iter().filter(|l| l.present).count(),
        );
        let expired =
            report.is_some_and(|v| v.logins.iter().any(|l| l.token_expired == Some(true)));
        let version = report.and_then(|v| v.version.as_deref()).unwrap_or("");
        let sign_in = self.report.is_some()
            && count > 0
            && board.accounts.iter().any(|a| {
                a.provider == provider
                    && a.trust == Trust::SignIn
                    && !a
                        .last_error
                        .as_ref()
                        .is_some_and(|e| e.codex_renewal_pending(provider))
            });
        let note = if sign_in {
            "로컬 자격은 있으나 최근 조회에서 로그인 필요 응답"
        } else if expired {
            "만료된 로그인이 있습니다 · CLI 로그인을 확인하세요"
        } else if let Some(v) = report {
            v.notes
                .first()
                .or_else(|| {
                    v.logins
                        .iter()
                        .filter(|l| l.present || count == 0)
                        .find_map(|l| l.notes.first())
                })
                .map_or("저장된 로그인 확인됨", String::as_str)
        } else {
            "데모 진단 · 실제 로그인 파일을 읽지 않습니다"
        };
        let tone = if sign_in {
            StatusTone::Error
        } else if cli && count > 0 && !expired {
            StatusTone::Good
        } else {
            StatusTone::Warn
        };
        let badge = if sign_in {
            "재로그인 필요".into()
        } else {
            format!("로그인 {count}개")
        };
        DoctorStatus {
            cli,
            version,
            tone,
            badge,
            note,
        }
    }
    pub fn check_all(&mut self, ctx: &Ctx) {
        self.health = (0..self.count())
            .map(|i| Health::check(ctx, self.report.as_ref(), self.account(i)))
            .collect();
    }
    fn reveal(&mut self) {
        self.first = self
            .first
            .min(self.selected)
            .max((self.selected + 1).saturating_sub(ROWS))
            .min(self.count().saturating_sub(ROWS));
    }
    pub fn select(&mut self, index: usize, ctx: &Ctx) {
        self.selected = index.min(self.saved.accounts.len().saturating_sub(1));
        self.draft = self
            .saved
            .accounts
            .get(self.selected)
            .cloned()
            .map(Draft::new);
        self.reveal();
        self.check_all(ctx);
        self.toast = None;
    }
    pub fn add(&mut self, ctx: &Ctx) {
        self.selected = self.saved.accounts.len();
        self.draft = Some(Draft::new(suggest(&self.saved, Provider::Claude, ctx)));
        self.reveal();
        self.check_all(ctx);
    }
    pub fn provider(&mut self, p: Provider, ctx: &Ctx) {
        if self.account(self.selected).provider == p {
            return;
        }
        let new = self.is_new();
        let draft = self.draft.as_mut().unwrap();
        let mut a = suggest(&self.saved, p, ctx);
        if !new {
            a.id = draft.account.id.clone();
            a.label = draft.account.label.clone();
            a.initial = draft.account.initial.clone();
            a.enabled = draft.account.enabled;
            a.manual = draft.account.manual;
        }
        *draft = Draft::new(a);
        self.check_all(ctx);
    }
    pub fn edit(&mut self, f: Field, v: String, ctx: &Ctx) {
        if let Some(d) = self.draft.as_mut() {
            d.set(f, v);
            self.toast = None;
            if matches!(f, Field::Exe | Field::Dir | Field::Id) {
                self.health[self.selected] = Health::check(ctx, self.report.as_ref(), &d.account);
            }
        }
    }
    pub fn problem(&self) -> Option<&'static str> {
        let a = &self.draft.as_ref()?.account;
        if id_problem(&a.id).is_some() {
            return Some("ID는 영문 소문자·숫자·-·_ 1~32자");
        }
        if self
            .saved
            .accounts
            .iter()
            .enumerate()
            .any(|(i, b)| i != self.selected && b.id == a.id)
        {
            return Some("계정 ID가 중복됩니다");
        }
        if !(1..=2).contains(&a.initial.trim().chars().count()) {
            return Some("구분 문자는 1~2자입니다");
        }
        if a.poll_minutes
            .is_some_and(|v| !(1..=MAX_POLL_MINUTES).contains(&v))
        {
            return Some("간격은 1~1440분입니다");
        }
        None
    }
    pub fn candidate(&self, ctx: &Ctx) -> Result<Config, &'static str> {
        if let Some(reason) = self.problem() {
            return Err(reason);
        }
        let mut config = self.saved.clone();
        let mut a = self
            .draft
            .as_ref()
            .ok_or("계정을 선택하세요")?
            .account
            .clone();
        for field in [&mut a.config_dir, &mut a.exe, &mut a.primary_scope] {
            *field = field.as_deref().and_then(optional);
        }
        if duplicate_profile(&config, &a, Some(self.selected), ctx) {
            return Err("같은 공급자의 다른 계정이 이미 이 프로필 폴더를 사용합니다");
        }
        if a.provider == Provider::Claude && profile(ctx, &a) == path_key(&ctx.home.join(".claude"))
        {
            a.config_dir = None;
        }
        if a.provider == Provider::Gemini {
            a.config_dir = None;
            a.source = SourcePref::Official;
        }
        if self.is_new() {
            config.accounts.push(a)
        } else {
            config.accounts[self.selected] = a;
        }
        config.validate().map_err(|_| "계정 설정을 확인하세요")?;
        Ok(config)
    }
}
