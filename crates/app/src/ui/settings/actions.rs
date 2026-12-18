use std::sync::mpsc;

use super::{
    state::{merge, Action, Field},
    App, Login, Paths, Settings, WM_LOGIN_EVENT,
};
use crate::{cli::setup, ui::place, win};
use burndeck_collect::{
    detect,
    login::{self, LoginEvent, LoginOutcome, LoginRequest},
};
use burndeck_core::{Config, MetricDisplay, Provider, RailCaption, RailDensity, ThemePref};

type Outcome = Result<(), &'static str>;

impl Settings {
    fn success(&mut self, message: impl Into<String>) {
        self.state.toast = Some((message.into(), false));
    }
    pub(super) fn error(&mut self, message: &'static str) {
        self.state.toast = Some((message.into(), true));
    }
    pub(super) fn discard_allowed(&self) -> bool {
        !self.state.dirty()
            || win::confirm_box(
                self.hwnd(),
                "계정 변경",
                "저장하지 않은 계정 변경 사항을 버릴까요?",
            )
    }
    pub(super) fn cancel(&mut self) {
        self.login.take();
        self.state.running = false;
        self.state.can_copy = false;
    }
    fn inspect(&mut self) {
        if self.state.report.is_some() {
            self.ctx.now = burndeck_collect::util::now_epoch();
            self.state.report = Some(detect::doctor(&self.ctx));
        }
        self.state.check_all(&self.ctx);
    }

    fn commit(
        &mut self,
        app: &mut App,
        next: Config,
        removed: Option<(String, Provider)>,
    ) -> Outcome {
        next.validate().map_err(|_| "설정 값을 확인하세요")?;
        if !app.options.is_demo {
            let path = &app.options.config_path;
            let bytes = next
                .save_preserving_if_unchanged(path, self.disk_bytes.as_deref())
                .map_err(|err| match err {
                    burndeck_core::ConfigError::Conflict => {
                        app.model.request_reload();
                        "외부에서 config.toml이 수정되었습니다. 설정 창을 다시 여세요"
                    }
                    _ => "설정을 저장할 수 없습니다 · 파일을 확인하세요",
                })?;
            self.disk_bytes = Some(bytes);
        }
        self.state.saved = next.clone();
        app.model.stage(|m| {
            if app.options.is_demo {
                m.states.retain(|s| {
                    m.config
                        .account(&s.id)
                        .zip(next.account(&s.id))
                        .is_some_and(|(a, b)| a.provider == b.provider)
                });
                m.config = next;
            } else {
                m.pending_config = Some(next);
                if let Some(id) = removed {
                    m.removed_accounts.push(id);
                }
            }
        });
        app.model.request_reload();
        app.refresh_board();
        Ok(())
    }

    fn save(&mut self, app: &mut App) -> Outcome {
        let next = self.state.candidate(&self.ctx)?;
        self.commit(app, next, None)?;
        self.state.select(self.state.selected, &self.ctx);
        self.success(if app.options.is_demo {
            "데모에 적용했습니다"
        } else {
            "계정 변경을 저장했습니다"
        });
        Ok(())
    }

    fn delete(&mut self, app: &mut App) -> Outcome {
        let i = self.state.selected;
        self.cancel();
        if !self.state.is_new() {
            let message="목록에서 이 계정을 삭제하고 로컬 캐시를 정리할까요?\nCLI 로그인 파일은 그대로 유지됩니다.";
            if !win::confirm_box(self.hwnd(), "이 계정 삭제", message) {
                return Ok(());
            }
            let mut next = self.state.saved.clone();
            let removed = next.accounts.remove(i);
            self.commit(app, next, Some((removed.id, removed.provider)))?;
        }
        self.state.select(i, &self.ctx);
        self.success("목록에서 계정을 제거했습니다");
        Ok(())
    }

    fn scan(&mut self, app: &mut App) -> Outcome {
        if !self.discard_allowed() {
            return Ok(());
        }
        self.cancel();
        let mut next = self.state.saved.clone();
        let first = next.accounts.len();
        self.ctx.now = burndeck_collect::util::now_epoch();
        let found = if app.options.is_demo {
            Provider::ALL.map(burndeck_core::Detected::new).to_vec()
        } else {
            detect::detect(&self.ctx)
        };
        merge(&mut next, &found, &self.ctx);
        self.inspect();
        let count = next.accounts.len() - first;
        if count == 0 {
            self.success("새로 발견된 로그인이 없습니다");
            return Ok(());
        }
        self.commit(app, next, None)?;
        self.state.select(first, &self.ctx);
        self.success(format!("로그인 {count}개를 추가했습니다"));
        Ok(())
    }

    fn login(&mut self, app: &mut App) -> Outcome {
        let next = self.state.candidate(&self.ctx)?;
        let a = next.accounts[self.state.selected].clone();
        if app.options.is_demo {
            self.save(app)?;
            self.success("데모 · 실제 로그인 없이 계정을 적용했습니다");
            return Ok(());
        }
        let account = (a.id.clone(), a.provider);
        let mut req = LoginRequest::new(a);
        req.email_hint = self
            .state
            .draft
            .as_mut()
            .map(|d| std::mem::take(&mut d.email))
            .filter(|e| !e.trim().is_empty());
        let hwnd = self.hwnd().0 as isize;
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);
        let generation = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let (tx, events) = mpsc::channel();
        let handle = login::start_login(req, self.ctx.clone(), move |event| {
            if tx.send(event).is_ok() {
                win::post(hwnd, WM_LOGIN_EVENT, generation, 0);
            }
        })
        .map_err(|_| "로그인을 시작할 수 없습니다")?;
        self.login = Some(Login {
            _handle: handle,
            account,
            generation,
            events,
            url: None,
        });
        self.state.running = true;
        Ok(())
    }

    pub(super) fn receive(&mut self, app: &mut App) {
        // A cancelled attempt's queued wake-up cannot read its successor's
        // URL or replace its result. Events are owned by one receiver.
        while let Some(login) = &mut self.login {
            let Ok(event) = login.events.try_recv() else {
                break;
            };
            match event {
                LoginEvent::AuthUrl(url) => {
                    login.url = Some(url);
                    self.state.can_copy = true;
                }
                LoginEvent::Finished(outcome) => {
                    let (id, provider) = login.account.clone();
                    self.cancel();
                    match outcome {
                        LoginOutcome::Success => {
                            // The CLI already changed credentials, even if saving
                            // the draft subsequently fails with a conflict.
                            app.model.update(|m| m.invalidate_login(id, provider));
                            app.refresh_board();
                            match self.save(app) {
                                Ok(()) => self.success("로그인 완료 · 상태를 갱신했습니다"),
                                Err(e) => {
                                    app.model.request_reload();
                                    self.error(e);
                                }
                            }
                            app.model.request_refresh();
                            self.inspect();
                        }
                        LoginOutcome::Cancelled => self.success("로그인을 취소했습니다"),
                        LoginOutcome::TimedOut => self.error("로그인 시간이 초과되었습니다"),
                        LoginOutcome::Failed(_) => {
                            self.error("로그인 실패 · CLI와 프로필 폴더를 확인하세요")
                        }
                    }
                }
            }
        }
    }

    fn preferences(&mut self, app: &mut App, action: Action) -> Outcome {
        use Action::*;
        let mut next = self.state.saved.clone();
        let rail = &mut next.rail;
        let previous = self.effective(app);
        let exit_capsule_only = action == Capsule && previous.density == RailDensity::Capsule;
        match action {
            Density(i) => rail.density = RailDensity::ALL[i],
            Dock(i) => {
                rail.dock = burndeck_core::Dock::ALL[i];
                rail.position = None;
            }
            Reset => {
                rail.dock = previous.dock;
                rail.position = None;
            }
            Vertical => rail.vertical_on_side = !rail.vertical_on_side,
            Metric(i) => rail.metric = MetricDisplay::ALL[i],
            Caption(i) => rail.caption = RailCaption::ALL[i],
            Capsule if exit_capsule_only => {
                rail.show_capsule = false;
                rail.density = RailDensity::Standard;
            }
            Capsule => rail.show_capsule = !rail.show_capsule,
            Rank => rail.show_rank_badges = !rail.show_rank_badges,
            Theme(i) => rail.theme = ThemePref::ALL[i],
            Opacity(value) => rail.idle_opacity = value,
            Poll(minutes) => next.general.poll_minutes = minutes,
            Autostart => {
                rail.autostart = !previous.autostart;
            }
            Ghost => rail.ghost = !previous.ghost,
            Fullscreen => rail.hide_in_fullscreen = !rail.hide_in_fullscreen,
            _ => unreachable!(),
        }
        if action == Autostart && !app.options.is_demo {
            crate::worker::autostart::change(next.rail.autostart, || self.commit(app, next, None))?;
        } else {
            self.commit(app, next, None)?;
        }
        // A choice can equal the TOML default but supersede a sparse ui.json
        // override. Reconcile those explicit choices even without a TOML diff.
        match action {
            _ if matches!(action, Density(_)) || exit_capsule_only => {
                app.stored.ui.density = None;
                app.reset_strip();
                app.reseat();
            }
            Dock(_) | Reset => {
                app.stored.ui.dock = None;
                app.stored.ui.position = None;
                app.dock = self.state.saved.rail.dock;
                app.reset_strip();
                let (w, h) = app.rail_body_size();
                let area = app.work;
                let mut anchor = place::default_anchor(app.dock, (w, h), area, app.scale);
                if matches!(
                    app.dock,
                    burndeck_core::Dock::Left
                        | burndeck_core::Dock::Right
                        | burndeck_core::Dock::Free
                ) {
                    anchor.1 = area.top + (area.height() - h) / 2;
                }
                app.anchor = anchor;
                app.reseat();
            }
            Ghost => {
                app.stored.ui.ghost = None;
                app.apply_ghost(self.state.saved.rail.ghost);
            }
            Theme(_) => {
                app.options.theme = None;
                app.sync();
            }
            _ => {}
        }
        app.save_state();
        app.rail_dirty = true;
        self.success(if app.options.is_demo {
            "데모에 적용했습니다"
        } else {
            "변경 사항을 저장했습니다"
        });
        Ok(())
    }

    pub(super) fn act(&mut self, app: &mut App, action: Action) -> Outcome {
        use Action::*;
        if !matches!(action, Copy | Cancel | Delete | Select(_) | Add | Scan)
            && self.login.is_some()
        {
            self.cancel();
        }
        match action {
            Tab(t) => {
                self.state.tab = t;
                if t == super::state::Tab::Doctor {
                    self.inspect();
                }
            }
            Select(i) => {
                if self.state.selected != i && self.discard_allowed() {
                    self.cancel();
                    self.state.select(i, &self.ctx);
                }
            }
            Add => {
                if self.discard_allowed() {
                    self.cancel();
                    self.state.add(&self.ctx);
                }
            }
            Scan => return self.scan(app),
            Move(step) => {
                let i = self.state.selected;
                let Some(j) = i
                    .checked_add_signed(step)
                    .filter(|&j| j < self.state.saved.accounts.len())
                else {
                    return Ok(());
                };
                if self.state.is_new() {
                    return Err("새 계정을 먼저 저장하세요");
                }
                let mut next = self.state.saved.clone();
                next.accounts.swap(i, j);
                self.commit(app, next, None)?;
                let draft = self.state.draft.take();
                self.state.select(j, &self.ctx);
                self.state.draft = draft;
                self.state.check_all(&self.ctx);
                self.success("계정 순서를 저장했습니다");
            }
            Provider(p) => self.state.provider(p, &self.ctx),
            Enabled | Manual | Active | LocalFallback | Source(_) => {
                let a = &mut self.state.draft.as_mut().unwrap().account;
                match action {
                    Enabled => a.enabled = !a.enabled,
                    Manual => a.manual = !a.manual,
                    Active => a.active_refresh = Some(!a.active_refresh()),
                    LocalFallback => a.local_fallback = !a.local_fallback,
                    Source(source) => a.source = source,
                    _ => unreachable!(),
                }
            }
            Browse => {
                let a = self.state.account(self.state.selected);
                let dir = a.config_dir.as_deref().map(|s| self.ctx.expand_path(s));
                if let Some(path) =
                    win::pick_folder(self.hwnd(), "프로필 폴더 선택", dir.as_deref())
                {
                    self.state
                        .edit(Field::Dir, self.ctx.display_path(&path), &self.ctx);
                }
            }
            Hook => {
                if self.state.dirty() {
                    self.save(app)?;
                }
                if app.options.is_demo {
                    self.state.health[self.state.selected].hook = true;
                    self.success("데모 · 실제 상태줄 파일은 변경하지 않습니다");
                } else {
                    let summary = setup::apply_statusline_for_account(
                        self.state.account(self.state.selected),
                        &self.ctx,
                    )
                    .map_err(|_| "상태줄 연결 실패 · Claude 설정을 확인하세요")?;
                    self.inspect();
                    self.success(format!("상태줄 연결 · {summary}"));
                }
            }
            Login => return self.login(app),
            Copy => {
                if let Some(url) = self.login.as_ref().and_then(|l| l.url.as_deref()) {
                    if !win::copy_to_clipboard(self.hwnd(), url) {
                        return Err("클립보드에 복사할 수 없습니다");
                    }
                    self.success("로그인 URL 복사 완료 · 다른 사람과 공유하지 마세요");
                }
            }
            Cancel => {
                self.cancel();
                self.success("로그인을 취소했습니다");
            }
            Delete => return self.delete(app),
            Save => return self.save(app),
            Doctor => {
                self.inspect();
                self.success("진단을 완료했습니다");
            }
            Config | Data | Log => {
                if app.options.is_demo {
                    return Err("데모에서는 실제 설정과 데이터 파일을 열지 않습니다");
                }
                let paths = Paths::from_env().ok_or("데이터 폴더를 찾을 수 없습니다")?;
                let ok = match action {
                    Config => win::open_file(&app.options.config_path),
                    Data => win::open_folder(&paths.data_dir),
                    _ => paths.log_file().is_file() && win::open_file(&paths.log_file()),
                };
                if !ok {
                    return Err("파일 또는 폴더를 열 수 없습니다");
                }
            }
            _ => return self.preferences(app, action),
        }
        Ok(())
    }
}
