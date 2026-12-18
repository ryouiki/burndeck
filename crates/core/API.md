# burndeck-core API reference

Pure logic. No Win32, no network, no clock, no environment access. Dependencies: `serde`, `serde_json`, `toml`.
Everything below is `burndeck_core::<module>::<item>`; the most used types are also re-exported at the crate root.

## Conventions

| Thing | Type / unit |
|---|---|
| Instant | `EpochSecs = i64`, UTC seconds. "now" is always a parameter. |
| Usage | `f64` fraction `0.0..=1.0` (never percent). `None` = provider gave no number. |
| Window length | `u32` minutes (`300`, `10080`, `43200`). |
| Pace durations | `f64` hours. `fmt` durations: `i64` seconds. |
| Local time | `LocalClock { utc_offset_secs: i32 }`, read from the OS by the caller. |
| Paths | Always passed in. Core does not know `%APPDATA%` / `%LOCALAPPDATA%`. |
| serde spelling | Enums are lowercase without separators (`"signin"`, `"ratelimited"`, `"onpace"`, `"notstarted"`), except `SourcePref` which is kebab-case (`"official-then-unofficial"`). |

Robustness rules that hold everywhere:

- **No input panics.** Timestamps are range-checked where they enter (`normalize::sane_epoch`, 2000-01-01..2100-01-01) and all instant arithmetic saturates, so junk from a provider or a damaged file gives odd text at worst.
- **Hand-written enums** (`provider`, `source`, `dock`) are read case-insensitively and fail with a Korean message that lists the valid values.
- **Stored enums** degrade instead of failing: an unknown `FetchErrorClass` reads as `unknown`, an unknown `WindowKind` as `other`.

Typical flow:

```text
start:     let (config, warnings) = Config::load_lenient(config_path)?;      // show warnings, keep running
           let rail = config.rail.overlaid(&UiState::load(ui_path));
           let mut history = History::load(history_path)?; history.prune(now);
           let key = ctx.fingerprint(account); // collect resolves local paths
           let mut state = store::load_state_or_new(dir.join(store::state_file_name(id)), id);
           if state.fingerprint != Some(key) { state = AccountState::new(id); state.fingerprint = Some(key); }
           history.bind(id, key);
collector: fetch(&AccountConfig) -> Result<Reading, FetchError>
app:       if state.apply(result, now) {                    // true = last_reading changed
               let scope = account.primary_scope.as_deref();
               if let Some(s) = history.record_recent(id, reading, scope, now) { store::append_bound_sample(path, id, &s, state.fingerprint)?; }
           }
           store::save_state(dir.join(store::state_file_name(id)), &state)?;
ui:        let board = build_board(&config, &states, &history, now, &clock);
           // drag / menu toggles: UiState { .. }.save(ui_path) — never Config::save
```

## time

- `parse_iso8601(&str) -> Option<EpochSecs>`: `YYYY-MM-DD(T|t|space)HH:MM[:SS[.fff|,fff]]` + mandatory zone `Z` / `±HH:MM` / `±HHMM` / `±HH`. Fraction truncated; `:60` reads as the next second. Rejects date-only, zone-less, impossible dates. (No range check here; `normalize::epoch_from_json` adds it.)
- `to_iso8601(EpochSecs) -> String`: `2026-12-17T05:20:00Z`, always UTC.
- `LocalClock::new(secs)`, `::from_hours(h)`, `::UTC`; `.civil(t) -> Civil { year, month, day, hour, minute, second, weekday }`, `.start_of_day(t)`, `.day_number(t)`. One fixed offset is applied to every instant (no DST table).
- `Weekday { Mon..Sun }`, `.ko()` -> `월 화 수 목 금 토 일`, `.index()` (Mon = 0).
- Helpers: `days_from_civil`, `civil_from_days`, `weekday_from_days`, `civil_utc`, `is_leap_year`, `days_in_month`, `is_valid_date`, `hours_between(from, to) -> f64` (saturating), consts `MINUTE`, `HOUR`, `DAY`.

## model

```rust
enum Provider { Claude, Codex, Gemini, Grok }       // .as_str() .parse() .display_name() .poll_floor_minutes()
enum SourceKind { Official, Unofficial }
enum SourcePref { Official /*default*/, Unofficial, OfficialThenUnofficial }   // .order() .allows(kind) .as_str() .parse()
enum WindowKind { Short, Long, Other }

struct UsageWindow { kind, label: String, window_minutes: Option<u32>, used: Option<f64>,
                     resets_at: Option<EpochSecs>, scope: Option<String> }
struct Reading { source: SourceKind, method: String, plan: Option<String>, windows: Vec<UsageWindow>, as_of: EpochSecs }
enum FetchErrorClass { SignIn, Expired, RateLimited, Unsupported, Network, Parse, Unknown }   // .as_str()
struct FetchError { class, detail: String }
enum Trust { Live, Stale, RateLimited, SignIn, Unknown, Manual }               // .confidence(): 1.0 / 0.6 / 0
struct AccountState { id, fingerprint: Option<u64>, last_reading, last_error, last_error_at, last_attempt, last_success }
```

**UsageWindow** — build with constructors, which clamp `used` to `0..=1` (NaN / inf -> `None`) and set `kind` from the length:

| Provider gives | Use |
|---|---|
| fraction used | `UsageWindow::from_fraction(label, minutes, 0.38)` |
| percent used | `from_percent(label, minutes, 38.0)` |
| fraction / percent remaining | `from_remaining(label, minutes, 0.62)` / `from_remaining_percent(.., 62.0)` |
| counts | `from_counts(label, minutes, remaining, total)` (`total <= 0` -> `used = None`) |
| nothing yet | `UsageWindow::new(label, minutes)` |

Chain: `.with_resets_at(t)`, `.with_resets_at_opt(opt)`, `.with_resets_in(now, wait_secs)` (saturating), `.without_sliding_reset(now)`, `.with_scope("fable")`, `.with_kind(kind)` (only when the provider does not state the length but the role is documented), `.with_used_fraction/percent`, `.with_remaining_fraction`.

- `minutes` is `Option<u32>`; pass the known length (`normalize::FIVE_HOURS_MIN`, `WEEK_MIN`, `MONTH_MIN`) whenever the provider only labels the window, otherwise no pace can be computed. `MONTH_MIN` is a nominal 30 days: pass the real length when the provider states it.
- `safe_metadata` rejects empty text, more than 48 characters, control characters, `@`, six consecutive digits or eight consecutive hexadecimal characters. Constructors and deserialization filter plans, labels and scopes. Invalid labels and scopes become `한도` and `other`.
- `scope = None` means the overall pool; set a scope for per-model / per-product pools.
- `without_sliding_reset(now)`: an untouched pool whose "reset time" is just `now + length` (Antigravity; it moves with every call) loses that reset time and becomes "not started". Tolerance 180 s. Call it last.
- `resets_at` outside the sane range is read as `None` on deserialisation and by `AccountState::apply`.

**Reading** — `Reading::new(source, method, as_of).with_plan(..).with_window(..)`. `as_of` is when the numbers were true (for a snapshot file: capture time, not read time). `.is_usable()` (at least one window has a number). Window selection takes the account's `primary_scope` (`Option<&str>`, `None` = default rule): `.selection(scope)`, `.long(scope)`, `.short(scope)`, `.extras(scope)` go by the numbers as reported; `.selection_at(scope, now)` goes by what the windows hold at `now` and is what the board draws.

**FetchError** — `FetchError::new(class, detail)` or `::sign_in / expired / rate_limited / unsupported / network / parse / unknown(detail)`. `detail` is persisted and may be shown: **never put a token, cookie, key, e-mail, account id or response body in it**; use a status code or a fixed phrase. As a second line of defence `FetchError::scrub_detail` runs in `new`, on deserialisation and in `AccountState::apply`: whitespace flattened, a word containing `@` and any run of 20 or more characters from `[A-Za-z0-9_.-]` replaced by `***`, cut at 160 characters. (A long host name or file name is scrubbed too; keep details short.)

**AccountState::apply(result, now) -> bool**
- Ok: `last_success = last_attempt = now`, error cleared. The reading is cleaned (`as_of > now` pulled back to `now`, usage clamped, insane reset times dropped) and replaces `last_reading` unless the stored one has a later `as_of`, or the new one has no usage number at all while the stored one has (the old values are kept and simply age). A stored reading dated after `now` is always replaced. Returns `true` iff `last_reading` changed.
- Err: sets `last_error` (detail scrubbed), `last_error_at`, `last_attempt`; keeps the reading; returns `false`.

## normalize

- `classify_window(minutes) -> WindowKind`, by duration only: `240..=360` Short; `10080` or `40000..=46000` Long; everything else Other.
- `select_windows(&[UsageWindow], primary_scope: Option<&str>) -> WindowSelection { long, short, extras }` (indices); `select_windows_at(windows, primary_scope, as_of, now)` does the same with usage as of `now`.
  - Primary **long** window, in order: a number beats no number; the pool named by `primary_scope` (ASCII case ignored); un-scoped beats scoped; most used; first.
  - Primary **short** window: the best short window **of the same pool** as the long one (same scope); only if that pool has none, the rule above over all short windows. Lock, ring and score are therefore about one pool.
  - All other windows are extras.
- `effective(&UsageWindow, as_of, now) -> Effective { used, resets_at, estimated, not_started }`:
  1. `resets_at > now`: as stored.
  2. `as_of < resets_at <= now` (reset passed since the reading): `used = 0`, `estimated = true`; Short -> `resets_at = None`; other kinds with a known length -> `resets_at + k × length`; unknown length -> `None`.
  3. `resets_at <= as_of` (usage reported after its own reset time, sentinel values): the usage stands, the reset time is unknown.
  4. No usable reset time, known length, reading at least one window old: fresh, estimated.
  5. Otherwise as stored without a reset time.
  `not_started` = result has `used == 0` and no reset time.
- `roll_forward(resets_at, minutes, now)` (saturating), `clamp_unit(f64) -> Option<f64>`.
- `sane_epoch(t) -> Option<EpochSecs>`: `Some` inside `MIN_SANE_EPOCH..MAX_SANE_EPOCH` (2000-01-01..2100-01-01).
- `epoch_from_json(&serde_json::Value) -> Option<EpochSecs>`: number = seconds / milliseconds / microseconds / nanoseconds by magnitude (`1e11`, `1e14`, `1e17`); string = ISO 8601 or a number in a string. `None` for anything outside the sane range (`0`, negatives, `"0001-01-01T00:00:00Z"`, `1e300`). `epoch_from_number(f64)`.

## pace

```text
T = window hours (effective_window_hours), h = hours to reset (>= 0), u = used, observed at as_of
e = 1 - h/T            d = u - e
b = u / max(T - h, 1)                                   // no usable history
b = 0.5·u/max(T-h,1) + 0.5·max(0, u - u_prior)/hours(prior.t -> as_of)   // with a Prior
P = min(1, u + b·h)    W = 1 - P
```

- `compute(used, as_of, resets_at, window_minutes, now, Option<Prior>) -> Option<Pace>`; `None` for non-finite `used` or `window_minutes == 0`.
- `for_window(window_minutes: Option<u32>, &Effective, as_of, now, Option<Prior>) -> Option<Pace>`; a not-started window with a known length is computed with `h = T` (`e = 0`, `W = 1`); otherwise `None` when usage, reset time or length is missing; ignores the prior for an estimated window.
- `effective_window_hours(window_minutes, hours_left) -> f64`: the stated length, unless the reset is further away than that. Then a month-class window (`40000..=46000`) becomes the shortest calendar month (28/29/30/31 days) that holds `h`, and anything else becomes `h` itself (treated as just started). So a "monthly" window given as `MONTH_MIN` behaves correctly on day one of a 31-day month; in a 28-day month its tick starts up to two days in (at most 6.7 %p), which only the real length can fix.
- `Pace { used, window_hours, hours_left, elapsed_hours, elapsed, gap, burn_per_hour, blended, projected, waste, band, exhausts_at }`, `.waste_pp()`, `.gap_pp()`. All fractions; `burn_per_hour` is fraction per hour. `hours_left` is not clamped and equals `WindowView::hours_left`.
- `Prior { t, used }` is used only if `as_of - t >= 6 h` (relative to the reading, **not** to now: an aged reading is never its own prior) and `t >= resets_at - T`.
- `Band { Surplus, OnPace, Over, Done }`, `.ko()` -> `남는 중 / 페이스 맞음 / 과속 / 완소`. `Done` if `u >= 1`; `Surplus` if `d < -0.05`; `Over` if `d > 0.10`; the thresholds themselves are `OnPace`.
- `exhausts_at = now + (1-u)/b`, only for `Over` and only if it falls before the reset.
- Edge cases: reset passed -> `h = 0` (use `effective` first for the fresh-window view); first hour of a window divides by 1 h.

## board

```rust
fn build_board(&Config, &[AccountState], &History, now, &LocalClock) -> Board
struct Board { accounts: Vec<AccountView>, next: Option<usize>, capsule: Option<NextCapsule>,
               last_updated: Option<EpochSecs>, generated_at }
struct NextCapsule { index, title /* "Claude B" */, sub /* "62% 남음 · 1일 4시간" */ }
struct WindowView { kind, label, scope, used, elapsed, resets_at, hours_left, window_minutes, estimated, not_started }
struct AccountView {
    id, label, initial, provider, plan, source, method, trust,
    as_of, age: Option<String>, last_attempt, last_success, last_error, error_note: Option<String>,
    long: Option<WindowView>, short: Option<WindowView>, extras: Vec<WindowView>,
    pace: Option<Pace>, band: Option<Band>, locked: bool, locked_until: Option<EpochSecs>,
    score: f64, rank: Option<u8>, excluded_reason: Option<String>,
    caption: String, caption_compact: String, caption_kind: CaptionKind, status: String,
    forecast: Option<String>, queue_note: Option<String>,
}
enum CaptionKind { Reset, Age, Lock, Manual, SignIn, RateLimited, Unknown, NotStarted, Blank }
```

Invariants:
- `accounts` = enabled config accounts in **config order**; never re-sorted. `next` indexes it. States are matched by id; a missing state is `Unknown`; states without a config entry are ignored.
- Primary windows: `Reading::selection_at(account.primary_scope, now)`.
- `score = W·100 / max(h, 6) × avail × conf` (`board::score`). `avail = 0` when `locked`; `conf = Trust::confidence()`. **`W < MIN_WASTE` (0.5 %p, shown as "0%") scores 0**; the forecast uses the same threshold, so no ranked account ever reads "0% 버려질 예정".
- When the primary long window is exhausted, show `완소` and suppress the short unlock countdown. Otherwise `locked` means effective short usage is at least 95% (`LOCK_AT`). Its reset supplies `locked_until` when known. Re-evaluate both windows after either resets.
- Rank positive scores with a known long reset first. Within each group sort by descending score and keep config order for ties. Promote the best Live candidate to rank 1 only within the first nonempty group. A Stale known deadline therefore takes priority over a Live unknown deadline. Only the top three receive ranks.
- A positive score outside the top three has no exclusion reason unless its reset is unknown. An untouched window gets `미사용 · 리셋 시각 미확인` in the queue or exclusion list.
- A manual account never shows numbers, fetch times or errors, even if a snapshot exists.
- `long`/`short`/`pace` are filled whenever a reading exists, including for `SignIn` trust (draw the ring dashed). **`band` and `forecast` are set only for `Live` / `Stale`**: no amber, violet, check or forecast for numbers that do not count.
- An untouched long window without a reset time (`long.not_started`) has a pace (`W = 1`, `h = T`), can be ranked after known deadlines, and shows `미시작` instead of a countdown. `long.elapsed` is `0.0`, `resets_at` / `hours_left` are `None`.
- `last_updated` = the latest `last_success` among the shown accounts. The time of the next poll is the scheduler's; pass both to `fmt::updated_line`.

`derive_trust(manual, Option<&AccountState>, live_secs, now) -> Trust`, with `live_secs = config::live_window_secs(poll) = max(3 × poll, 30 min)`:
1. manual -> `Manual`.
2. No usable reading: last error `SignIn`/`Expired` -> `SignIn`; `RateLimited` -> `RateLimited`; else `Unknown`.
3. Usable reading and a newer `SignIn` error -> `SignIn`. No other class overrides, `RateLimited` included: the value just ages and scores like any stale value, and the reason shows in `error_note`.
4. Reading age `< live_secs` -> `Live`, else `Stale`. A reading dated more than `FUTURE_TOLERANCE_SECS` (5 min) after `now` is `Stale` and its age reads `시각 불명`.

Strings (all Korean, produced by `fmt`):

| Field | Content |
|---|---|
| `caption` | Manual `수동`; no data: the reason of the last error (`로그인 필요`, `토큰 만료`, `조회 제한`, `연결 실패`, `형식 오류`, `지원 안 됨`, `오류`) or `미확인` when nothing was tried; locked: countdown `45분` or `잠김`; Stale: `9시간 전` (`시각 불명`); Live: time to long reset `1일 3시간`, `미시작`, or `—` |
| `caption_compact` | the same caption for the 44 px rail cell, where the long form does not fit: `1일18h`, `3h20분`, `45분`, `5h전`, `불명`, `로그인`, `만료`, `제한`, `끊김`, `형식`, `미지원`, `오류`; `수동`, `미확인`, `미시작`, `잠김`, `—` unchanged |
| `status` | `자동 조회 꺼짐` / same as caption when there is no data / age when stale / `남는 중`, `페이스 맞음`, `과속 +12%p`, `완소`, `미시작` / `—` |
| `age` | `6분 전` for any account with a reading (hover card) |
| `error_note` | reason of the last failed attempt, also next to a live or stale value |
| `forecast` | `이 속도면 리셋 때 54%가 버려져요` / `이 속도면 토 15시쯤 소진돼요` / `이 속도면 리셋 전에 다 써요` / `한도를 다 썼어요` / `리셋된 것으로 추정돼요` / not started: `아직 쓰지 않았어요 · …`; `None` without pace or data |
| `queue_note` | ranked only: `54% 버려질 예정`, plus ` · 급하진 않음` when more than 72 h remain; `미사용 · 리셋 시각 미확인` |
| `excluded_reason` | no data: same as caption; locked: `45분 뒤 풀림` / `잠김`; no long window: `한도 정보 없음`; long window without a number: `사용량 정보 없음`; usage but no reset time or length: `리셋 정보 없음`; stale with no waste: `9시간 전 값`; live with no waste: `순항` / `과속` / `완소` |

`Board` helpers: `.next_account()`, `.account(id)`, `.ranked()` (rank 1 first), `.excluded()`, `.excluded_line()` -> `제외: Codex 42분 뒤 풀림 · Claude A 순항`.

## config

```rust
struct Config { general: General { poll_minutes /*10*/ }, rail: Rail { dock, ghost, autostart, position: Option<Position{x,y}>,
                density: RailDensity, caption: RailCaption, metric: MetricDisplay, theme: ThemePref,
                idle_opacity: u8, show_capsule: bool, show_rank_badges: bool, hide_in_fullscreen: bool, vertical_on_side: bool },
                accounts: Vec<AccountConfig> }
enum RailDensity { Standard, Slim, Capsule }
enum RailCaption { Reset, Percent, Hidden }
enum MetricDisplay { Auto, Remaining, Used }
enum ThemePref { System, Dark, Light }
enum Dock { Top /*default*/, Bottom, Left, Right, Free }             // .as_str() .parse()
struct AccountConfig { id, provider, label, initial, source: SourcePref /*official*/, enabled /*true*/, manual /*false*/, active_refresh: Option<bool>,
                       config_dir: Option<String>, poll_minutes: Option<u32>, exe: Option<String>,
                       primary_scope: Option<String>, local_fallback: bool /*true for the default Codex path*/ }
struct UiState { density: Option<RailDensity>, dock: Option<Dock>, position: Option<Position>, ghost: Option<bool>, autostart: Option<bool> }
enum ConfigError { NotFound, Io(io::Error), Parse(String), Invalid(Vec<String>) }   // Display is Korean
```

- **Strict**: `Config::load(path)`, `Config::from_toml(text)` (parse + validate, BOM tolerated, unknown keys ignored). Any problem is an error. For `burndeck doctor` and tests.
- **Lenient**: `Config::load_lenient(path)`, `Config::from_toml_lenient(text) -> Result<(Config, Vec<String>), ConfigError>`. Only broken TOML syntax (or I/O) is an error; otherwise the result is a valid config plus one Korean warning per repair: an unreadable key in `[general]` / `[rail]` falls back to its default; an account with a missing / malformed / unknown `id` or `provider`, or a duplicate `id`, is skipped; an unreadable optional account key falls back to its default (unknown `source` -> `official`); empty `initial` comes from the label, a long one is cut; out-of-range `poll_minutes` and blank paths are dropped. Malformed path, polling permission or active refresh fields disable polling for the repaired account. The rail uses this at startup. Strict hot reload preserves the previous configuration on errors. The CLI uses strict loading.
- `.to_toml()`, `.to_toml_with_help()` (`CONFIG_HELP` comment block + TOML), `.validate()`.
- Use `.save(path)` for first-run creation. It replaces the whole file.
- For settings edits, `.update_toml_preserving(existing)` returns validated TOML with account fields patched by ID, retaining comments and extension tables. Settings passes the original bytes to .save_preserving_if_unchanged(path, expected_on_disk) and uses the returned bytes for the next edit. `.save_preserving(path)` atomically saves the result and keeps the first original in `config.toml.bak`. Quick menu changes still go into `UiState`.
- Display choices default to the first listed variant. Idle opacity defaults to 88 and accepts 60 through 100. All three display flags default to true.
- `UiState::load(path) -> UiState` (never fails: missing / damaged file = empty, an unreadable field = `None`), `.save(path)` (atomic JSON), `Rail::overlaid(&UiState) -> Rail` (stored values win over the config).
- Validation (all problems reported at once): id `[a-z0-9][a-z0-9_-]*`, at most 32 chars, unique; `initial` 1 or 2 characters; `poll_minutes` `1..=1440`; `config_dir` / `exe` / `primary_scope` not blank when present.
- `primary_scope`: which pool the ring, the pace and the history follow when the provider reports several (Antigravity `"gemini"` / `"3p"`). Unset: the default selection rule.
- `.account(id)`, `.enabled_accounts()`, `.poll_minutes_for(&account)` = account override, else `general.poll_minutes` raised to the provider floor (Gemini 30).
- `AccountConfig::new(id, provider, label, initial)`, `.display_label()` (provider name when the label is blank), `.is_polled()` (`enabled && !manual`).
- `Config::default_for_detected(&[Detected])`: `Detected::new(provider).with_id(..).with_label(..).with_initial(..).with_config_dir(..).manual()`; `Provider` converts with `.into()`. Claude aliases come from profile names (`.claude` → `claude`, `.claude-b` → `claude-b`, `.claude-work` → `claude-work`). Other folder names outside the supported grammar receive a hashed suffix. Explicit aliases take precedence.
- `live_window_secs(poll_minutes)`, `jittered_poll_secs(poll_minutes, unit_0_to_1)` (±20%, caller supplies the random number).
- `expand_path(raw, &|k| std::env::var(k).ok())`: leading `~` -> `USERPROFILE` (or `HOME`), `%NAME%` -> environment. Apply to `config_dir` and `exe` before use.
- `EXAMPLE_CONFIG`: a commented sample that the tests parse.

## store

The rail checks `AccountState.fingerprint` on startup and reload. The collector hashes the provider and resolved local profile and executable paths. Login IDs and emails are never inputs. A missing or mismatched fingerprint starts a new state and series. A different login inside the same folder with the same executable cannot be detected by this key.

- `History::bind(id, fingerprint)` drops an incompatible series. `record_recent(id, reading, scope, now)` applies the eight-day retention and future tolerance at admission. `append_bound_sample(path, id, sample, fingerprint)` writes the fingerprint on the same JSONL line. The original unbound methods remain available for standalone series and fixtures.

- `atomic_write(path, bytes)`: temp file in the same directory, then rename; creates parent directories; no fsync.
- `write_json_atomic(path, &T)`, `read_json::<T>(path) -> Result<Option<T>, StoreError>` (`None` = file missing; BOM ignored; empty or damaged = `Format`).
- `save_state`; `load_state_or_new(path, id) -> AccountState` (**never fails**: missing, damaged, unreadable or foreign-id file = a new state; the caller must check the fingerprint); `load_state` (strict, for diagnostics); `save_reading` / `load_reading` (raw readings, use `claude::bound_snapshot` for configured accounts); `state_file_name(id)` -> `<id>.json`.
- `Sample { t, used /*json "u"*/, resets_at /*json "r"*/ }`, `Sample::from_reading(&Reading, primary_scope)` (primary long window).
- `History`: `load(path)`, `record(id, sample) -> bool`, `record_reading(id, &Reading, primary_scope) -> Option<Sample>`, `prior(id, resets_at, window_minutes, as_of) -> Option<Prior>`, `prune(now)`, `retain_accounts(|id| ..)`, `save(path)` (atomic rewrite), `samples(id)`, `len()`, `from_jsonl` / `to_jsonl`.
  - `load`: missing file = empty; read as bytes, each line on its own: torn lines, invalid UTF-8, BOM, NUL padding and repeated instants are skipped or cleaned.
  - `record` keeps the list ordered and accepts out-of-order samples; it refuses a second sample for the same instant and one that is unchanged within 5 minutes of the sample before it.
  - `prior` takes the **reading's `as_of`**, not now. Among samples at least 6 h older than the reading, inside the window and with a reset time within 30 min of the current one, it picks the one closest to 24 h before the reading.
  - `prune(now)` drops samples older than 8 days and samples dated more than 5 minutes after `now`. Call it after `load` and about once a day.
- `append_sample(path, id, &Sample)`: appends one line `{"id":"claude-b","t":1797484800,"u":0.38,"r":1797585600}`; starts a new line first if a crash left the file without a final line break.
- `StoreError { Io, Format }`.

## fmt (Korean)

| Function | Example |
|---|---|
| `duration(secs)` | `1일 3시간`, `2일`, `3시간 20분`, `45분`, `곧` (< 1 min); truncates |
| `duration_hours(h)` | same, from fractional hours |
| `age(secs)` | `방금`, `6분 전`, `9시간 전`, `2일 전` |
| `duration_compact(secs)` / `age_compact(secs)` | rail-cell notation: `1일18h`, `2일`, `3h20분`, `45분`, `곧` / `방금`, `6분전`, `9h전`, `2일전` |
| `clock_time(t, clock)` | `14:26` |
| `weekday_time(t, clock)` | `금 18:00` |
| `reset_stamp(t, now, clock)` | `금 18:00`; 7 days or more ahead: `1/14 18:00` |
| `reset_line(t, now, clock)` | `금 18:00 리셋` |
| `percent(f)` / `percent_opt(opt)` | `38%` / `—` |
| `used_line(u)` / `remaining(u)` | `38% 사용` / `62% 남음` |
| `gap_pp(d)` / `over_pace(d)` | `+12%p` / `과속 +12%p` |
| `forecast_waste(w)` | `이 속도면 리셋 때 55%가 버려져요` |
| `forecast_exhaust(t, clock)` / `exhaust_stamp` | `이 속도면 토 15시쯤 소진돼요` / `토 15시쯤 소진` |
| `forecast_full()` / `forecast_done()` / `forecast_estimated()` / `forecast_not_started()` | fixed sentences |
| `waste_planned(w)` | `55% 버려질 예정` |
| `not_started_note()` | `미사용 · 리셋 시각 미확인` |
| `next_sub(u, secs_left)` / `next_sub_not_started(u)` | `62% 남음 · 1일 3시간` / `100% 남음 · 미시작` |
| `unlock_in(secs)` | `45분 뒤 풀림` |
| `stale_value(age_secs)` | `9시간 전 값` |
| `error_reason(class)` | `로그인 필요`, `토큰 만료`, `조회 제한`, `지원 안 됨`, `연결 실패`, `형식 오류`, `오류` |
| `error_reason_compact(class)` | `로그인`, `만료`, `제한`, `미지원`, `끊김`, `형식`, `오류` |
| `updated_line(last, next, clock)` | `마지막 갱신 14:18 · 다음 14:26` (`next = None`: first half only) |
| `excluded_line(pairs)` | `제외: Codex 45분 뒤 풀림 · Claude A 순항` |

Constants: `DASH`, `SEP`, `MANUAL`, `MANUAL_ENTRY`, `SIGN_IN_NEEDED`, `UNKNOWN`, `RATE_LIMITED`, `LOCKED`, `CRUISING`, `NOT_STARTED`, `NO_LIMIT_INFO`, `NO_RESET_INFO`, `NO_USAGE_INFO`, `AGE_UNKNOWN`, `AGE_UNKNOWN_COMPACT`, `ESTIMATED`, `NEXT_HEADING` (`지금`), `NEXT_NONE`, `QUEUE_HEADING` (`지금 태울 순서`), `EXCLUDED_PREFIX`, `NOT_URGENT`.

## Notes for the collectors

- Return every window the provider reports; core picks the primary ones.
- Give each window its length in minutes even when the provider only names it.
- Mark per-model or per-product pools with `with_scope`. Keep the scope names stable: they are what the user writes in `primary_scope`. Antigravity: `"gemini"` and `"3p"`, one scope per group, on both the weekly and the 5 h bucket of that group (core pairs long and short by scope).
- Read timestamps with `normalize::epoch_from_json`; it rejects sentinels and junk.
- Antigravity (and any provider that does the same): finish each bucket with `.without_sliding_reset(now)`, and pass a missing `reset_time` as `None`. An untouched pool then shows as `미시작` and still enters the burn order.
- `as_of` must be the capture time of the data, not the time of the read.
- A response without any usage number may be returned either as `Err(FetchError::parse(..))` / `unsupported` or as an `Ok` reading with `used = None`; neither erases the last good values.
- Honour `AccountConfig::is_polled()` and `SourcePref::order()`; never call the unofficial path unless `source` allows it.
- Expired token: return `FetchError::expired(..)` without a network call.
- `FetchError` detail: a status code or a fixed phrase. Never a token, e-mail, URL with a query string or response body.

## Notes for the UI

- Draw from `Board` only; do not recompute pace, rank or strings.
- Ring arc = `long.used`, time tick = `long.elapsed`, amber gap = from `used` to `elapsed` when `band == Some(Surplus)` (`band` is `None` unless the trust is Live or Stale).
- Texture from `trust`: Live solid; Stale dashed + clock; RateLimited / Unknown / Manual dotted + `?` (no value to draw); SignIn red dot, with the last ring dashed when `long` is present.
- `caption_kind` selects the caption glyph (clock, lock, `?`). The rail cell shows `caption_compact`; `caption` is the long form for wider places.
- `estimated` windows carry the `추정` marker (`fmt::ESTIMATED`); `not_started` windows the `미시작` one (`fmt::NOT_STARTED`).
- Hover card header: `age` + `method`; show `error_note` when present.
- Panel footer: `fmt::updated_line(board.last_updated, next_poll_time, &clock)`.
- Rail position, dock and ghost mode use `UiState::save` and `config.rail.overlaid(&ui_state)`. The worker applies `rail.autostart` on config changes and the menu reads the registry directly.
- Rebuild the board on new data and on the minute tick (captions count down); it is cheap and allocation-light.
