# burndeck-collect

Turns an account from the config into a `Result<Reading, FetchError>`.
Windows only. Dependencies: `burndeck-core`, `serde`, `serde_json`, `windows` 0.58.

```rust
let ctx = Ctx::from_system(data_dir);            // %LOCALAPPDATA%\burndeck, passed in by the app
let result = fetch_account(&account, &ctx);      // one account, once
state.apply(result, ctx.now);                    // burndeck-core takes it from here
```

## Module map

| Module | What it is |
|---|---|
| `lib.rs` | `Ctx`, the collector contract, the registry (`collector(provider)`), `fetch_account`, `fetch_all` |
| `proc` | Child processes: no console window, piped stdio, extra env, hard timeout, whole tree killed through a job object. `run(&Cmd)` runs to exit and collects stdout; `Session` is a line-delimited JSON conversation |
| `exe` | Finding a CLI without a shell: account `exe` → `PATH` (npm `.cmd` shim followed to the real exe) → known install locations. One `ExeSpec` per provider |
| `http` | One HTTPS GET over WinHTTP: static host, no redirects, no cookies, timeouts, size cap, allow-listed rate-limit headers |
| `util` | Bounded file reads, JWT expiry, `first_json` for CLI output, `scan_lines_backward` for the tail of a large log |
| `detect` | `detect(ctx)` → `Vec<Detected>` for `Config::default_for_detected`; `doctor(ctx)` → `DoctorReport`. Files and exe presence only: no network, no CLI started, no identities in the report |
| `codex` | Codex uses `app-server` with a local session fallback by default. The optional unofficial collector checks `wham/usage` then the rollout log. |
| `claude` | Claude: statusline snapshot (`statusline_capture` writes it, `official` reads it), `claude -p "/usage"` only with `active_refresh` (official); `oauth/usage` then the CLI's cache block (unofficial). Also `auth_status` / `refresh_auth_status` for the login state and plan label |
| `grok` | Grok: `grok usage --json`, then ACP `_x.ai/billing` over `grok agent stdio` (official); the CLI's billing endpoint, then the CLI's log (unofficial) |
| `antigravity` | Gemini through the Antigravity CLI: `agy --log-file NUL usage --json` (official); no unofficial source |

## The contract

```rust
pub type CollectFn = fn(&AccountConfig, &Ctx) -> Result<Reading, FetchError>;
pub struct Collector { pub provider: Provider, pub official: CollectFn, pub unofficial: CollectFn }
```

`Ctx` carries everything from outside: `now`, an environment lookup (`ctx.env`), `data_dir`
(burndeck's own folder), `home`, `client_name` (`usage-widget`). A collector never reads the
clock or the process environment directly, so tests can point it at a temporary home.

`fetch_account(account, ctx)`:

- a manual or disabled account (`!account.is_polled()`) is never fetched;
- collectors run in the order of `account.source` (`SourcePref::order()`): official first, the
  unofficial one only when the preference names it;
- with `official-then-unofficial` the unofficial collector runs only when the official one
  failed or returned no usage number;
- if nothing usable came back: a rate limit takes precedence, then a number-less reading if there is one, else the first error
  that is not `unsupported`, else the first error.

The rail and CLI use `fetch_report(&collector(account.provider), account, ctx)`. Its
`rate_limited` flag survives a usable fallback or an earlier error. The app reserves
attempts before dispatch and persists the backoff alongside each local fingerprint.

For Codex with `source = "official"`, `local_fallback` defaults to true. If the
official result has no usable numbers, read the latest dated `token_count.rate_limits`
from that profile without contacting WHAM. The reading keeps the event time and
reports `method = "rollout"`. An explicit `fetch --source official` skips this step.

What a collector returns:

- every window the provider reports, with its length in minutes; core classifies by length.
  Never classify by position (`primary` / `secondary`);
- `as_of` = when the numbers were true (`ctx.now` for a live answer, the event or capture
  time for a log or snapshot). Pass values as reported: core handles a reset that has passed;
- window labels are Korean (`5시간`, `주간`, `월간`); a per-model or per-product pool gets a
  stable `scope`;
- no usage number is an error or a reading with `used = None`, never an invented `0`;
- `FetchError::detail` is a fixed phrase or a status code. Never provider text, a path, a
  token, an e-mail or a response body. Provider text is for choosing the class only.

Not this crate's job: scheduling, back-off, skipping a cycle after `ratelimited`, storing.

## Credential rules

- Read-only towards every CLI: no refresh / login / logout call, nothing written under
  `~/.claude`, `~/.codex`, `~/.grok`, `~/.gemini`, `~/.antigravity` or a CLI's AppData folder.
- A token is read into memory, sent only to its issuer's fixed HTTPS host, and dropped. It is
  never logged, stored or put in an error. Read credential files into a struct that names
  only the fields you need.
- Expired or unverifiable token: `FetchError::expired` without a network call (`util::is_expired`).
- Unofficial HTTP: host written in the source, redirects refused, one request per fetch, no
  retry. On HTTP 429 return `ratelimited` and do not fall back to a quieter source.
- A CLI that would renew its own login when started is not started unless the account sets
  `active_refresh = true` (Codex and Grok: `StoredLogin::renewal_due`).
- Child processes go through `proc` only, started in `ctx.neutral_cwd()`.
- The name announced to vendors is `ctx.client_name`, never the project name.

## Claude capture and identity

`Ctx::fingerprint` hashes the provider, resolved profile location and executable.
The default Claude state file is next to the default directory. An explicitly
configured directory has its own state file inside it. The statusline hook carries
the fingerprint at setup. A mismatched hook or snapshot cannot populate the new
profile. The CLI usage cache also requires a nonempty account UUID in the cache and a matching
login in that profile's credentials or OAuth state. If both provide an ID,
both must match. The identifiers never leave the parser.

The hook waits up to 300 ms for stdin and up to 1.2 s for its per-alias file lock.
Both snapshot and session marks are reloaded under the lock. A failed lock still
allows display of the incoming numbers. The chain shares a 1.5 s budget with
input and capture. Setup uses hex-encoded UTF-8 to round-trip command text through
both shells. Execution uses Git Bash when available and Windows PowerShell otherwise.

Interactive sessions use one outstanding write, one queued line and a 4 MiB
line limit. The absolute deadline covers reads and writes. HTTP uses
`send_in(&ctx.children)` with a 15 s overall deadline. Shutdown stops waiting for
synchronous WinHTTP within one 50 ms polling period. An OS call already in progress
owns its handles until it returns. Cancellation is checked before further I/O.

## Grok

One usage pool per billing period, one un-scoped window. The plan
name comes with the answer. Fields that are zero are omitted by the server: a period without
`creditUsagePercent` is 0 % used. `config_dir`, when set, is the account's `GROK_HOME`.

| Path | Step | `method` | Notes |
|---|---|---|---|
| official | `grok usage --json` | `usage-cli` | The documented command. On a 1.x install ("shell route") it exits 1 by design; that is remembered in memory per CLI build (`RouteMemo`: until the build changes, for a day at most) and the next step runs |
| official | `grok agent stdio` → `initialize` → `_x.ai/billing` | `acp-billing` | A fresh agent per fetch, stopped right away. The method name is not in the bundled documentation. A build without it answers `-32601` → `unsupported` |
| unofficial | `GET cli-chat-proxy.grok.com/v1/billing?format=credits` | `billing-http` | Stored access token, 6 hour lifetime, never refreshed. Adds one scoped window per product (`grokbuild`, `grokchat`): that product's share of the same pool |
| unofficial | newest `billing: fetched credits config` line of `logs/unified.jsonl` | `cli-log` | Last resort; `as_of` is the line's own time. Not after an HTTP 429 |

- Every Grok child gets `GROK_DISABLE_AUTOUPDATER=1` (otherwise the agent rewrites the user's
  `config.toml`), `GROK_MAXIMUM_VERSION` pinned to the installed version for the managed
  install, and no `XAI_API_KEY` / `GROK_API_KEY`.
- The agent requires a stored login (`signin`). Both official routes check the JWT
  expiry and any stored expiry before allowing implicit renewal. Unknown expiry or
  less than ten minutes remaining on either clock yields `expired`. `active_refresh = true` allows it. On a PC where grok is not kept open, the
  default official path therefore stops answering six hours after the last use.
- Requests the agent sends to the client are refused with `-32601`; `authenticate` is never
  called.

## Gemini (Antigravity)

`agy --log-file NUL usage --json`, `method` `agy-usage`. The flag stops agy writing a log file
that holds the account e-mail. No plan and no account in the answer.

- One window per bucket: model group × (weekly, 5 hour). The group is the window's `scope`
  (`gemini`, `3p`, taken from the bucket ids), so `primary_scope` chooses the pool the ring
  follows. Labels: `Gemini 주간`, `Claude and GPT 5시간`.
- `used = 1 - remaining_fraction`. A disabled bucket and one that only states a count have no
  number.
- An untouched bucket has no reset time or a sliding placeholder (answer time + window
  length). Both become "no reset time" (`UsageWindow::without_sliding_reset`); none is
  invented. The reading is dated at the end of the run (`ctx.now` + run time), which is what
  the placeholder is measured against.
- The run boots the whole agy runtime. The CLI makes its own backend calls.
  Timeout 45 s, tree killed. Poll it rarely (core's floor is 30 minutes).
- Errors the tile tells apart:

  | Situation | Class | `detail` |
  |---|---|---|
  | agy not installed | `unsupported` | `antigravity::NOT_INSTALLED_DETAIL` |
  | not signed in | `signin` | `antigravity::NOT_SIGNED_IN_DETAIL` |
  | plan without personal quota (shared pool) | `unsupported` | `antigravity::NO_METERED_BUCKETS_DETAIL` |
  | offline, timeout | `network` | |

  The signed-out text was never observed (phrases come from the executable's strings). A
  failed run that says nothing recognisable counts as `signin` when the credential manager
  holds no `gemini:antigravity` entry.
- One login per OS user and no per-account home: `config_dir` is not used. The same
  collector reads whichever account agy is signed in with, an enterprise one on a work PC
  included.
- `unofficial` returns `unsupported`: the candidates are either forbidden by the vendor's FAQ
  or hold no numbers. `agy login --status` is never run (it calls the OAuth token endpoint).

## How to add a provider

The registry, the exe lookup and the detection know all four providers, and each provider
lives in one file (`claude.rs`, `codex.rs`, `grok.rs`, `antigravity.rs`). The steps for a new
path or provider:

1. Read the probe notes (`probes/<provider>/NOTES.md`) and copy the redacted samples into
   `tests/fixtures/<provider>.*.json`.
2. Write the parsers as pure functions over `&str` / `&serde_json::Value` that return
   `Result<Reading, FetchError>`, and test them against the fixtures (`include_str!`).
3. Implement `official` and `unofficial` with the existing signatures:
   - find the CLI with `exe::find(provider, account.exe.as_deref(), ctx)`; `None` → `unsupported`;
   - run it with `proc::run(&Cmd::new(path).arg(..).env(..).cwd(ctx.neutral_cwd()).timeout(..))`
     or a `proc::Session`; map failures with `ProcError::to_fetch_error` /
     `SessionError::to_fetch_error`;
   - for HTTP use `http::Request::get(HOST, path).header(..).send_in(&ctx.children)` with a `const HOST`;
     map failures with `HttpError::to_fetch_error`;
   - `account.config_dir` (through `ctx.expand_path`) selects the CLI's home when set.
4. Keep network and process use behind a small seam (see `codex::unofficial_with`) so that a
   test can prove "expired token → no request".
5. Add `#[ignore]` tests for anything live, and say in the test's doc what it touches.

`codex.rs` is the worked example of all five steps. If Claude's statusline snapshot needs a
file-name convention shared with the app, export it from `claude.rs`.

## Testing rules

- `cargo test -p burndeck-collect` uses fixtures, temporary folders and Windows system tools
  (`cmd.exe`, `ping.exe`, `sort.exe`, `findstr.exe`) only. No CLI, no network, no real home.
- Live checks are `#[ignore]` tests and the `fetch_once` example:

  | Command | Touches |
  |---|---|
  | `cargo test -p burndeck-collect -- --ignored doctor_live --nocapture` | local files only |
  | `cargo test -p burndeck-collect -- --ignored codex_rollout_live --nocapture` | local rollout logs only |
  | `cargo test -p burndeck-collect -- --ignored http_live` | `example.com`, `google.com`, `httpbin.org`; no credentials |
  | `cargo run -p burndeck-collect --example fetch_once -- codex` | starts `codex app-server` once |
  | `cargo test -p burndeck-collect -- --ignored codex_wham_live --nocapture` | one request to an unofficial endpoint |
  | `cargo test -p burndeck-collect -- --ignored claude_cache_block_live --nocapture` | reads the default account's Claude state file and login facts; prints no identity |
  | `cargo test -p burndeck-collect -- --ignored claude_auth_status_live --nocapture` | starts `claude auth status --json` once (local, renews nothing) |
  | `cargo test -p burndeck-collect -- --ignored claude_usage_cli_logged_out_live --nocapture` | starts `claude auth status` and `claude -p "/usage"` in an empty temporary config folder |
  | `cargo test -p burndeck-collect -- --ignored grok_log_live --nocapture` | local Grok CLI log only |
  | `cargo test -p burndeck-collect -- --ignored grok_official_live --nocapture` | starts `grok usage --json` and one `grok agent stdio` (one billing read by the CLI); prints step timings |
  | `cargo test -p burndeck-collect -- --ignored grok_billing_http_live --nocapture` | one request to an unofficial endpoint |
  | `cargo test -p burndeck-collect -- --ignored agy_usage_live --nocapture` | starts agy once (about 5 s, backend calls by agy itself) |

- At most one live call per unofficial endpoint per testing session, and only with an
  unexpired stored token. Never loop over them.
- Never run a command that makes a CLI renew its login (`claude -p ...` against a logged-in
  config folder, `agy login --status`, `grok agent stdio` with an expired stored login). Use an
  empty temporary config folder or fixtures.
- Fixtures and test data hold no real identity: placeholders only.
- No child process may be left running; `proc`'s tests check that the tree is gone.
- Use your own `CARGO_TARGET_DIR` when another build runs in the same workspace.
