//! One layout pass records the exact hit targets and EDIT frames it paints.
//! All geometry here is in 96 DPI units, including mouse hit testing.
use super::state::*;
use crate::{
    draw::{
        self, glyph,
        parts::{self, Ink},
        Scene,
    },
    geom::{Point, Rect},
    gfx::{Align, Canvas, Cap, TextStyle},
    layout::{self, CellLayout},
    theme::{Color, Palette},
};
use burndeck_core::{
    Board, Dock, MetricDisplay, Provider, Rail, RailCaption, RailDensity, SourcePref, ThemePref,
};

fn r(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect::new(x, y, w, h)
}
#[derive(Clone, Copy, PartialEq)]
enum Style {
    Plain,
    Primary,
    Danger,
    Disabled,
}

pub fn paint(
    c: &Canvas<'_>,
    scene: &Scene<'_>,
    s: &State,
    rail: &Rail,
    scale: f32,
    offscreen: bool,
) -> Controls {
    c.transform(scale, 0., 0.);
    let mut ui = Painter {
        c,
        p: scene.palette,
        s,
        controls: Controls::default(),
        scale,
        offscreen,
    };
    ui.sidebar();
    match s.tab {
        Tab::Accounts => ui.accounts(scene.board),
        Tab::Display => ui.display(scene, rail),
        Tab::Doctor => ui.doctor(scene.board),
        Tab::System => ui.system(rail),
    }
    if s.tab != Tab::Accounts || s.draft.is_none() {
        if let Some((text, error)) = &s.toast {
            ui.text(
                r(188., 573., 588., 25.),
                text,
                12.,
                600,
                if *error { ui.p.red } else { ui.p.green },
            );
        }
    }
    ui.controls
}

struct Painter<'a, 'b> {
    c: &'a Canvas<'b>,
    p: Palette,
    s: &'a State,
    controls: Controls,
    scale: f32,
    offscreen: bool,
}

impl Painter<'_, '_> {
    fn status_color(&self, tone: StatusTone) -> Color {
        match tone {
            StatusTone::Good => self.p.green,
            StatusTone::Warn => self.p.amber,
            StatusTone::Error => self.p.red,
            StatusTone::Muted => self.p.muted,
        }
    }
    fn text(&self, rect: Rect, t: &str, size: f32, weight: u16, color: Color) {
        self.c
            .text(t, rect, Align::Left, &TextStyle::new(size, weight, color));
    }
    fn center(&self, rect: Rect, t: &str, size: f32, color: Color) {
        self.c
            .text(t, rect, Align::Center, &TextStyle::new(size, 600, color));
    }
    fn card(&self, rect: Rect) {
        self.c.fill_round_rect(rect, 11., self.p.fg.faded(0.028));
        self.c.stroke_round_rect(rect, 11., 1., self.p.border);
    }
    fn target(&mut self, rect: Rect, action: Action) -> bool {
        self.controls.hits.push((rect, action));
        self.s.hot == Some(action)
    }
    fn button(&mut self, rect: Rect, t: &str, action: Action, style: Style) {
        let hot = style != Style::Disabled && self.target(rect, action);
        let p = self.p;
        let (fill, border, color) = match style {
            Style::Plain => (p.hover.faded(0.5), p.border_strong, p.fg),
            Style::Primary => (p.amber, p.amber, p.on_amber),
            Style::Danger => (p.red.faded(0.05), p.red.faded(0.35), p.red),
            Style::Disabled => (p.hover.faded(0.3), p.border, p.muted.faded(0.57)),
        };
        self.c.fill_round_rect(rect, 7., fill);
        if hot {
            self.c.fill_round_rect(rect, 7., p.fg.faded(0.09));
        }
        self.c
            .stroke_round_rect(rect, 7., 1., if hot { color.faded(0.6) } else { border });
        self.center(rect, t, 12., color);
    }
    fn switch(&mut self, rect: Rect, title: &str, on: bool, action: Action) {
        let hot = self.target(rect, action);
        let p = self.p;
        self.text(
            r(rect.x, rect.y, rect.w - 40., rect.h),
            title,
            13.,
            600,
            if hot { p.amber } else { p.fg },
        );
        let track = r(rect.right() - 34., rect.cy() - 9., 34., 18.);
        self.c
            .fill_round_rect(track, 9., if on { p.amber } else { p.border_strong });
        self.c.fill_circle(
            Point::new(track.x + if on { 25. } else { 9. }, track.cy()),
            6.,
            if on { p.on_amber } else { p.muted },
        );
    }
    fn segments(
        &mut self,
        rect: Rect,
        options: &[&str],
        selected: Option<usize>,
        action: impl Fn(usize) -> Action,
        enabled: usize,
    ) {
        let p = self.p;
        self.c.fill_round_rect(rect, 8., p.surface_rgb);
        self.c.stroke_round_rect(rect, 8., 1., p.border_strong);
        let w = (rect.w - 4.) / options.len() as f32;
        for (i, t) in options.iter().enumerate() {
            let cell = r(rect.x + 2. + i as f32 * w, rect.y + 2., w, rect.h - 4.);
            let hot = i < enabled && self.target(cell, action(i));
            let color = if i >= enabled {
                p.muted.faded(0.44)
            } else if selected == Some(i) {
                self.c.fill_round_rect(cell, 6., p.amber.faded(0.15));
                p.amber
            } else if hot {
                self.c.fill_round_rect(cell, 6., p.hover);
                p.fg
            } else {
                p.muted
            };
            self.center(cell, t, 12., color);
        }
    }
    fn label(&self, x: f32, y: f32, w: f32, t: &str) {
        self.text(r(x, y, w, 17.), t, 11.5, 550, self.p.muted);
    }
    fn field(&mut self, field: Field, rect: Rect, hint: &'static str) {
        let p = self.p;
        let bad = field == Field::Id && self.s.problem().is_some_and(|t| t.contains("ID"));
        let color = if bad {
            p.red
        } else if self.s.focus == Some(field as usize) {
            p.amber
        } else {
            p.border_strong
        };
        self.c.fill_round_rect(rect, 7., p.surface_rgb);
        self.c.stroke_round_rect(rect, 7., 1., color);
        self.controls.inputs[field as usize] = Some((rect, hint));
        if self.offscreen {
            let value = self.s.draft.as_ref().unwrap().value(field);
            let (v, color) = if value.is_empty() {
                (hint, p.muted.faded(0.72))
            } else {
                (value, p.fg)
            };
            self.text(
                r(rect.x + 7., rect.y, rect.w - 14., rect.h),
                v,
                13.,
                400,
                color,
            );
        }
    }

    fn sidebar(&mut self) {
        let p = self.p;
        let c = self.c;
        c.fill_rect(r(0., 0., 802., 602.), p.surface_rgb);
        c.fill_rect(r(0., 0., 164., 602.), p.fg.faded(0.035));
        c.fill_rect(r(163., 0., 1., 600.), p.border);
        let brand = Point::new(32., 34.);
        c.stroke_circle(brand, 10., 2.5, p.amber);
        c.fill_circle(brand, 4., p.amber);
        c.line(
            Point::new(32., 20.),
            Point::new(32., 27.),
            2.,
            p.fg,
            Cap::Round,
        );
        self.text(r(52., 16., 104., 36.), "burndeck", 19., 700, p.fg);
        for (i, (tab, title)) in [
            (Tab::Accounts, "계정 관리"),
            (Tab::Display, "표시 방법"),
            (Tab::Doctor, "수집 · 진단"),
            (Tab::System, "시스템 · 파일"),
        ]
        .into_iter()
        .enumerate()
        {
            let row = r(10., 75. + i as f32 * 48., 144., 41.);
            let hot = self.target(row, Action::Tab(tab));
            let color = if self.s.tab == tab {
                c.fill_round_rect(row, 9., p.amber.faded(0.13));
                p.amber
            } else {
                if hot {
                    c.fill_round_rect(row, 9., p.hover);
                }
                p.muted
            };
            let y = row.cy();
            let line = |x1, y1, x2, y2| {
                c.line(
                    Point::new(x1, y + y1),
                    Point::new(x2, y + y2),
                    1.6,
                    color,
                    Cap::Round,
                )
            };
            match tab {
                Tab::Accounts => {
                    c.stroke_circle(Point::new(31., y - 4.), 3.3, 1.6, color);
                    c.stroke_round_rect(r(24., y + 2., 14., 6.), 3., 1.6, color);
                }
                Tab::Display => {
                    c.stroke_round_rect(r(23., y - 7., 16., 11.), 2., 1.6, color);
                    line(31., 4., 31., 7.);
                    line(27., 7., 35., 7.);
                }
                Tab::Doctor => {
                    line(22., 0., 26., 0.);
                    line(26., 0., 29., -6.);
                    line(29., -6., 33., 6.);
                    line(33., 6., 36., 0.);
                    line(36., 0., 40., 0.);
                }
                Tab::System => {
                    glyph::paint(c, glyph::Icon::Settings, r(22., y - 9., 18., 18.), color)
                }
            }
            self.text(r(51., row.y, 98., row.h), title, 13.5, 600, color);
            if tab == Tab::Accounts {
                let badge = r(122., y - 10., 23., 20.);
                c.fill_round_rect(badge, 9., color.faded(0.12));
                self.center(badge, &self.s.count().to_string(), 11., color);
            }
        }
        if self.s.report.is_none() {
            self.text(
                r(18., 485., 133., 30.),
                "데모 · 임시 설정",
                12.,
                600,
                p.amber,
            );
        }
        c.fill_rect(r(17., 526., 130., 1.), p.border);
        self.text(
            r(17., 536., 139., 20.),
            r"%APPDATA%\burndeck",
            11.,
            400,
            p.muted,
        );
        let link = r(17., 555., 142., 28.);
        let hot = self.target(link, Action::Config);
        self.text(
            link,
            "config.toml 직접 열기 ↗",
            12.,
            600,
            if hot { p.amber } else { p.fg },
        );
    }

    fn accounts(&mut self, board: &Board) {
        let s = self.s;
        let c = self.c;
        let p = self.p;
        let ink = Ink { p: &p, s: 1. };
        c.fill_rect(r(371., 0., 1., 600.), p.border);
        self.button(
            r(180., 20., 78., 32.),
            "＋ 추가",
            Action::Add,
            Style::Primary,
        );
        self.button(
            r(266., 20., 90., 32.),
            "로그인 스캔",
            Action::Scan,
            Style::Plain,
        );
        for i in s.first..s.count().min(s.first + ROWS) {
            let a = s.account(i);
            let row = r(176., 69. + (i - s.first) as f32 * 56., 183., 51.);
            let hot = self.target(row, Action::Select(i));
            if i == s.selected {
                c.fill_round_rect(row, 9., p.amber.faded(0.075));
                c.stroke_round_rect(row, 9., 1.2, p.amber);
            } else if hot {
                c.fill_round_rect(row, 9., p.hover);
            }
            let mut mark = s.sample.clone();
            mark.provider = a.provider;
            mark.initial.clone_from(&a.initial);
            let multi = (0..s.count())
                .filter(|&j| s.account(j).provider == a.provider)
                .nth(1)
                .is_some();
            parts::chip(
                c,
                &ink,
                r(row.x + 10., row.cy() - 14., 28., 28.),
                &mark,
                multi,
            );
            let label_width = c.measure(a.display_label(), &TextStyle::new(13.5, 600, p.fg));
            self.text(
                r(223., row.y + 5., 110., 21.),
                a.display_label(),
                (13.5 * 108. / label_width).clamp(11., 13.5),
                600,
                p.fg,
            );
            self.text(r(223., row.y + 26., 110., 18.), &a.id, 11.5, 400, p.muted);
            let color = if !a.is_polled() {
                p.muted
            } else {
                let live = s.live_account(i, board).map(|v| v.trust);
                self.status_color(s.health[i].tone(a, live))
            };
            c.fill_circle(Point::new(345., row.cy()), 3.5, color);
            if !a.enabled {
                c.fill_round_rect(row.inset(1.), 8., p.surface_rgb.faded(0.48));
            }
        }
        if s.count() > ROWS {
            let step = 443. / s.count() as f32;
            c.fill_round_rect(
                r(364., 69. + step * s.first as f32, 3., step * ROWS as f32),
                1.5,
                p.border_strong,
            );
        }
        c.fill_rect(r(180., 532., 175., 1.), p.border);
        self.text(r(182., 549., 82., 32.), "순서 조정", 12., 500, p.muted);
        for (x, step) in [(277., -1), (320., 1)] {
            let enabled = !s.is_new()
                && s.selected
                    .checked_add_signed(step)
                    .is_some_and(|j| j < s.saved.accounts.len());
            self.button(
                r(x, 549., 36., 32.),
                if step < 0 { "↑" } else { "↓" },
                Action::Move(step),
                if enabled {
                    Style::Plain
                } else {
                    Style::Disabled
                },
            );
        }
        let Some(d) = &s.draft else {
            self.center(
                r(390., 243., 392., 36.),
                "표시할 계정이 없습니다",
                17.,
                p.fg,
            );
            self.center(
                r(390., 280., 392., 30.),
                "계정을 추가하거나 이 PC의 로그인을 스캔하세요",
                13.,
                p.muted,
            );
            return;
        };
        let a = &d.account;
        let health = s.health[s.selected];
        let claude = a.provider == Provider::Claude;
        let codex = a.provider == Provider::Codex;
        let gemini = a.provider == Provider::Gemini;
        self.card(r(390., 15., 392., 70.));
        let view = s.live_account(s.selected, board);
        let live = view.map(|v| v.trust);
        let mut mark = view.unwrap_or(&s.sample).clone();
        mark.provider = a.provider;
        mark.initial.clone_from(&a.initial);
        mark.rank = None;
        let multi = (0..s.count())
            .filter(|&i| s.account(i).provider == a.provider)
            .nth(1)
            .is_some();
        let ring = r(404., 28., 44., 44.);
        let badge = layout::BADGE * ring.w / layout::RING_BOX;
        draw::ring::paint(
            c,
            &ink,
            &mark,
            &CellLayout {
                index: 0,
                cell: ring,
                ring,
                caption: ring,
                badge: r(ring.right() - badge / 2., ring.y, badge, badge),
            },
            layout::DisplayPrefs {
                caption: RailCaption::Hidden,
                ..Default::default()
            },
            multi,
        );
        let title = a.display_label();
        let title_width = (c.measure(title, &TextStyle::new(17., 700, p.fg)) + 3.).min(125.);
        self.text(r(462., 26., title_width, 24.), title, 17., 700, p.fg);
        parts::pill(c, &ink, a.provider.display_name(), 469. + title_width, 38.);
        let rect = r(462., 50., 197., 23.);
        let summary = health.summary(a, live);
        let color = self.status_color(health.tone(a, live));
        let width = c.measure(&summary, &TextStyle::new(11.5, 500, color));
        let size = 11.5 * ((rect.w - 2.) / width).min(1.);
        self.text(rect, &summary, size, 500, color);
        self.switch(
            r(664., 32., 105., 36.),
            "레일 표시",
            a.enabled,
            Action::Enabled,
        );
        self.text(r(390., 95., 65., 29.), "공급자", 12., 600, p.muted);
        self.segments(
            r(455., 95., 327., 29.),
            &["Claude", "Codex", "Gemini", "Grok"],
            Provider::ALL.iter().position(|&v| v == a.provider),
            |i| Action::Provider(Provider::ALL[i]),
            4,
        );
        self.label(390., 133., 249., "표시 이름");
        self.label(655., 133., 127., "구분 문자 (1~2자)");
        self.field(
            Field::Label,
            r(390., 152., 253., 29.),
            a.provider.display_name(),
        );
        self.field(Field::Initial, r(655., 152., 127., 29.), "1~2자");
        self.label(390., 188., 137., "계정 ID");
        self.label(
            545.,
            188.,
            237.,
            if gemini {
                "수집 경로 · Gemini는 공식만 지원"
            } else {
                "수집 경로"
            },
        );
        self.field(Field::Id, r(390., 207., 143., 29.), "account-id");
        let sources = [
            SourcePref::Official,
            SourcePref::OfficialThenUnofficial,
            SourcePref::Unofficial,
        ];
        self.segments(
            r(545., 207., 237., 29.),
            &["공식", "공식→비공식", "비공식"],
            sources.iter().position(|&v| v == a.source),
            |i| Action::Source(sources[i]),
            if gemini { 1 } else { 3 },
        );
        self.label(390., 243., 392., "프로필 폴더 (config_dir)");
        if gemini {
            self.text(
                r(390., 262., 392., 29.),
                "Gemini는 단일 계정 공유",
                13.,
                400,
                p.muted,
            );
        } else {
            self.field(
                Field::Dir,
                r(390., 262., if claude { 240. } else { 328. }, 29.),
                "기본 프로필",
            );
            self.button(
                r(if claude { 637. } else { 725. }, 262., 57., 29.),
                "찾기",
                Action::Browse,
                Style::Plain,
            );
            if claude {
                self.button(
                    r(701., 262., 81., 29.),
                    if health.hook {
                        "연결됨"
                    } else {
                        "상태줄 연결"
                    },
                    Action::Hook,
                    if health.hook {
                        Style::Disabled
                    } else {
                        Style::Plain
                    },
                );
            }
        }
        self.switch(
            r(390., 300., 170., 27.),
            if codex {
                "CLI 인증 갱신 허용"
            } else {
                "자동 최신 조회"
            },
            a.active_refresh(),
            Action::Active,
        );
        self.switch(
            r(634., 300., 148., 27.),
            "수동 표시",
            a.manual,
            Action::Manual,
        );
        self.label(
            390.,
            327.,
            392.,
            if a.manual {
                "수동 표시 중에는 이 계정을 자동으로 조회하지 않습니다"
            } else if codex && a.source == SourcePref::Official {
                if a.local_fallback {
                    "공식 조회 실패 시 이 프로필의 마지막 기록과 시각을 표시합니다"
                } else {
                    "공식 CLI에서만 조회합니다. 만료 직전에는 인증 갱신이 필요합니다"
                }
            } else {
                "공식 CLI로 최신 값을 조회 (CLI가 로그인을 갱신할 수 있음)"
            },
        );
        self.label(390., 351., 92., "개별 간격(분)");
        self.label(490., 351., 140., "고급 · primary_scope");
        self.label(633., 351., 149., "CLI 경로 (exe)");
        self.field(Field::Poll, r(390., 370., 90., 28.), "기본값");
        self.field(Field::Scope, r(490., 370., 133., 28.), "gemini / 3p");
        self.field(Field::Exe, r(633., 370., 149., 28.), "자동 찾기");
        self.card(r(390., 412., 392., 107.));
        if s.running {
            self.text(
                r(404., 423., 360., 30.),
                "브라우저에서 로그인을 완료해 주세요…",
                13.,
                600,
                p.amber,
            );
            self.button(
                r(404., 467., 248., 34.),
                "URL 복사 (시크릿 창용)",
                Action::Copy,
                if s.can_copy {
                    Style::Primary
                } else {
                    Style::Disabled
                },
            );
            self.button(
                r(662., 467., 106., 34.),
                "취소",
                Action::Cancel,
                Style::Plain,
            );
        } else {
            self.text(r(404., 420., 115., 24.), "브라우저 로그인", 13., 650, p.fg);
            self.text(
                r(522., 420., 246., 24.),
                if health.cli {
                    "공식 CLI로 인증"
                } else {
                    "CLI를 찾을 수 없습니다 · 경로 확인"
                },
                11.5,
                500,
                if health.cli { p.muted } else { p.red },
            );
            if claude {
                self.label(404., 448., 203., "이메일 힌트 (--email)");
                self.field(
                    Field::Email,
                    r(404., 468., 203., 32.),
                    "선택 · 다중 계정 시 권장",
                );
            } else if codex && a.source == SourcePref::Official {
                self.switch(
                    r(404., 468., 198., 32.),
                    "실패 시 로컬 기록 사용",
                    a.local_fallback,
                    Action::LocalFallback,
                );
            } else if gemini {
                self.text(
                    r(400., 446., 372., 20.),
                    "Antigravity는 이 PC에서 Google 계정 1개만 로그인되며 앱·CLI와 공유됩니다.",
                    10.5,
                    400,
                    p.muted,
                );
            }
            self.button(
                r(617., 468., 151., 32.),
                "브라우저로 로그인",
                Action::Login,
                if health.cli {
                    Style::Primary
                } else {
                    Style::Disabled
                },
            );
        }
        if let Some(reason) = s.problem() {
            self.text(r(390., 524., 392., 21.), reason, 12., 550, p.red);
        } else if let Some((msg, err)) = &s.toast {
            self.text(
                r(390., 524., 392., 21.),
                msg,
                12.,
                550,
                if *err { p.red } else { p.green },
            );
        } else if s.dirty() {
            self.text(
                r(390., 524., 392., 21.),
                "저장하지 않은 변경 사항",
                12.,
                500,
                p.amber,
            );
        }
        self.button(
            r(390., 550., 112., 33.),
            if s.is_new() {
                "추가 취소"
            } else {
                "이 계정 삭제"
            },
            Action::Delete,
            Style::Danger,
        );
        self.button(
            r(663., 550., 119., 33.),
            "변경 저장",
            Action::Save,
            if s.running {
                Style::Disabled
            } else {
                Style::Primary
            },
        );
    }

    fn heading(&self, t: &str, note: &str) {
        self.text(r(188., 16., 576., 31.), t, 21., 700, self.p.fg);
        self.text(r(188., 49., 576., 22.), note, 12., 450, self.p.muted);
    }
    fn row(&self, y: f32, title: &str) {
        self.text(r(205., y, 163., 32.), title, 13., 600, self.p.fg);
    }
    fn display(&mut self, scene: &Scene<'_>, v: &Rail) {
        self.heading(
            "표시 방법",
            "변경하면 미리보기와 바탕 화면 레일에 바로 적용됩니다.",
        );
        let p = self.p;
        let c = self.c;
        let preview = r(188., 85., 588., 106.);
        c.fill_round_rect(preview, 12., p.initial(Provider::Gemini).faded(0.12));
        c.stroke_round_rect(preview, 12., 1., p.border);
        let layout = layout::rail_with(
            scene.board,
            1.,
            layout::Limits {
                width: 800.,
                height: 760.,
            },
            0,
            scene.display,
        );
        let body = layout.body;
        let k = ((preview.w - 34.) / body.w)
            .min((preview.h - 18.) / body.h)
            .min(1.18);
        let s = self.scale;
        c.transform(
            s * k,
            s * (preview.cx() - body.cx() * k),
            s * (preview.cy() - body.cy() * k),
        );
        draw::rail::paint(c, scene, &layout, &Default::default(), true);
        c.transform(s, 0., 0.);
        self.card(r(188., 205., 588., 133.));
        let choice = |y| r(382., y, 377., 32.);
        let toggle = |y| r(205., y, 554., 32.);
        self.row(216., "레일 형태");
        self.segments(
            choice(216.),
            &["표준 (56px)", "슬림 (40px)", "캡슐만"],
            RailDensity::ALL.iter().position(|&x| x == v.density),
            Action::Density,
            3,
        );
        self.row(256., "도킹 위치");
        self.segments(
            r(382., 256., 278., 32.),
            &["상단", "하단", "좌측", "우측", "자유"],
            Dock::ALL.iter().position(|&x| x == v.dock),
            Action::Dock,
            5,
        );
        self.button(
            r(670., 256., 89., 32.),
            "위치 초기화",
            Action::Reset,
            Style::Plain,
        );
        self.switch(
            toggle(296.),
            "좌·우 도킹 시 세로 레일",
            v.vertical_on_side,
            Action::Vertical,
        );
        self.card(r(188., 349., 588., 126.));
        self.row(358., "수치 표기 기준");
        self.segments(
            choice(358.),
            &["기본", "잔여율 (남음)", "사용률 (사용)"],
            MetricDisplay::ALL.iter().position(|&x| x == v.metric),
            Action::Metric,
            3,
        );
        self.row(397., "링 아래 캡션");
        self.segments(
            choice(397.),
            &["남은 시간", "퍼센트", "숨김"],
            RailCaption::ALL.iter().position(|&x| x == v.caption),
            Action::Caption,
            3,
        );
        self.switch(
            r(205., 436., 258., 32.),
            "지금 추천 캡슐 표시",
            v.show_capsule || v.density == RailDensity::Capsule,
            Action::Capsule,
        );
        self.switch(
            r(495., 436., 264., 32.),
            "순위 배지 표시 (1·2·3)",
            v.show_rank_badges,
            Action::Rank,
        );
        self.card(r(188., 486., 588., 85.));
        self.row(493., "창 테마");
        self.segments(
            choice(493.),
            &["시스템", "다크", "라이트"],
            ThemePref::ALL.iter().position(|&x| x == v.theme),
            Action::Theme,
            3,
        );
        self.row(531., "대기 시 투명도");
        let stops = [60, 70, 80, 88, 95, 100];
        self.segments(
            choice(531.),
            &["60%", "70%", "80%", "88%", "95%", "100%"],
            stops.iter().position(|&x| x == v.idle_opacity),
            |i| Action::Opacity(stops[i]),
            6,
        );
    }

    fn doctor(&mut self, board: &Board) {
        let p = self.p;
        self.heading(
            "수집 · 진단",
            "이 PC에 설치된 CLI와 저장된 로그인 상태를 확인합니다.",
        );
        self.card(r(188., 86., 588., 81.));
        self.row(98., "기본 조회 간격");
        let minutes = [5, 10, 15, 30];
        self.segments(
            r(382., 98., 377., 32.),
            &["5분", "10분", "15분", "30분"],
            minutes
                .iter()
                .position(|&x| x == self.s.saved.general.poll_minutes),
            |i| Action::Poll(minutes[i]),
            4,
        );
        self.label(
            205.,
            137.,
            538.,
            "Gemini 하한 30분 · 실제 간격은 ±20% 지터 적용",
        );
        self.text(r(188., 180., 320., 32.), "공급자 진단", 15., 650, p.fg);
        self.button(
            r(674., 180., 102., 32.),
            "다시 검사",
            Action::Doctor,
            Style::Plain,
        );
        for (i, provider) in Provider::ALL.into_iter().enumerate() {
            let y = 224. + i as f32 * 83.;
            self.card(r(188., y, 588., 73.));
            self.c
                .fill_round_rect(r(204., y + 17., 39., 39.), 10., p.chip(provider));
            draw::logo::paint_provider_logo(
                self.c,
                provider,
                r(211., y + 24., 25., 25.),
                p.initial(provider),
            );
            let DoctorStatus {
                cli,
                version,
                tone,
                badge,
                note,
            } = self.s.doctor_status(provider, board);
            self.text(
                r(258., y + 10., 110., 24.),
                provider.display_name(),
                15.,
                650,
                p.fg,
            );
            self.text(
                r(369., y + 10., 249., 24.),
                &format!("{}  {version}", if cli { "CLI 설치됨" } else { "CLI 없음" }),
                12.,
                500,
                p.muted,
            );
            let color = self.status_color(tone);
            self.text(r(258., y + 37., 501., 22.), note, 12., 400, p.muted);
            self.c.fill_circle(Point::new(667., y + 22.), 3.5, color);
            self.text(r(679., y + 10., 87., 24.), &badge, 12., 600, color);
        }
    }

    fn system(&mut self, v: &Rail) {
        let p = self.p;
        self.heading(
            "시스템 · 파일",
            "시작 동작과 레일이 보이는 방식을 관리합니다.",
        );
        self.card(r(188., 88., 588., 176.));
        for (i, (title, value, action)) in [
            ("Windows 시작 시 실행", v.autostart, Action::Autostart),
            (
                "유령 모드 (마우스 클릭 통과 · Ctrl+Alt+B로 해제)",
                v.ghost,
                Action::Ghost,
            ),
            (
                "전체 화면 앱 실행 시 자동 숨김",
                v.hide_in_fullscreen,
                Action::Fullscreen,
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let y = 98. + 52. * i as f32;
            self.switch(r(206., y, 550., 50.), title, value, action);
            if i < 2 {
                self.c.fill_rect(r(206., y + 51., 550., 1.), p.border);
            }
        }
        self.text(r(188., 287., 410., 32.), "설정과 데이터", 15., 650, p.fg);
        self.card(r(188., 328., 588., 201.));
        for (i, (path, title, action)) in [
            (
                r"%APPDATA%\burndeck\config.toml",
                "config.toml 열기 ↗",
                Action::Config,
            ),
            (
                r"%LOCALAPPDATA%\burndeck",
                "데이터 폴더 열기 ↗",
                Action::Data,
            ),
            ("burndeck.log", "로그 파일 열기 ↗", Action::Log),
        ]
        .into_iter()
        .enumerate()
        {
            let y = 344. + i as f32 * 48.;
            self.text(r(206., y, 373., 33.), path, 13., 500, p.fg);
            self.button(r(606., y, 150., 33.), title, action, Style::Plain);
        }
        self.label(
            206.,
            490.,
            530.,
            "설정을 처음 저장할 때 원본을 config.toml.bak에 자동으로 백업합니다.",
        );
    }
}
