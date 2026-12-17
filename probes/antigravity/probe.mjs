#!/usr/bin/env node
// burndeck probe — Google Antigravity quota via the OFFICIAL CLI command `agy usage --json`.
//
//   source : official  (documented: https://antigravity.google/docs/cli/commands/usage , agy >= 1.5.22)
//   method : spawn the unmodified `agy` binary, read its stdout. No token / keyring / file access here.
//
// Zero dependencies, Node >= 18, ESM. Prints exactly ONE JSON object on stdout.
// Read-only: never calls `agy login` / `agy logout`, never touches ~/.gemini.
// By default the ONLY command run is `agy usage --json`.
// NOTE: the documented `agy login --status` is not purely local — agy itself POSTs to
// oauth2.googleapis.com/token to verify the saved credential (observed 2026-12-18; the Credential
// Manager entry was NOT rewritten). Because that is a token-endpoint call, the pre-check is OPT-IN
// (--precheck) and must not run on every poll: first run / after a failed read only.
//
// Usage:  node probe.mjs            normalised JSON (one `agy usage --json`)
//         node probe.mjs --timing   adds a non-secret "_timing" object (ms per step)
//         node probe.mjs --precheck run `agy login --status` first (makes agy call the OAuth token endpoint)
// Env:    BURNDECK_AGY_PATH   absolute path of the agy binary (optional)
//         BURNDECK_AGY_TIMEOUT_MS   kill the child after this many ms (default 45000)

import { spawn } from 'node:child_process';
import { existsSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const PROVIDER = 'antigravity';
const METHOD = 'agy usage --json';
const TIMEOUT_MS = Number(process.env.BURNDECK_AGY_TIMEOUT_MS) || 45_000;
const MAX_OUTPUT = 1024 * 1024; // 1 MiB cap per stream
const WANT_TIMING = process.argv.includes('--timing');
const SKIP_PRECHECK = !process.argv.includes('--precheck'); // opt-in, see header

// ---------- helpers ----------------------------------------------------------------------------

function findAgy() {
  const fromEnv = process.env.BURNDECK_AGY_PATH;
  if (fromEnv) return existsSync(fromEnv) ? fromEnv : null;
  const exe = process.platform === 'win32' ? 'agy.exe' : 'agy';
  const candidates = [];
  if (process.platform === 'win32' && process.env.LOCALAPPDATA) {
    candidates.push(path.join(process.env.LOCALAPPDATA, 'agy', 'bin', exe)); // observed install location
  }
  candidates.push(path.join(os.homedir(), '.local', 'bin', exe));
  for (const dir of (process.env.PATH || '').split(path.delimiter)) {
    if (dir) candidates.push(path.join(dir, exe));
  }
  for (const c of candidates) {
    try { if (existsSync(c)) return c; } catch { /* ignore */ }
  }
  return null;
}

/** Never let an e-mail address, id or long opaque string leave this process. */
function sanitize(text) {
  return String(text ?? '')
    .replace(/[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}/g, '<email>')
    .replace(/[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/gi, '<uuid>')
    .replace(/[A-Za-z0-9_\-.]{40,}/g, '<redacted>')
    .replace(/\s+/g, ' ')
    .trim()
    .slice(0, 300);
}

function killTree(child) {
  if (!child || child.exitCode !== null || child.killed) return;
  try {
    if (process.platform === 'win32') {
      // agy boots an in-process language server and may own helpers: kill the whole tree we started.
      spawn('taskkill', ['/PID', String(child.pid), '/T', '/F'], { stdio: 'ignore', windowsHide: true });
    } else {
      child.kill('SIGKILL');
    }
  } catch { /* ignore */ }
}

/** Run agy once. stdin closed, neutral cwd, auto-update off, hard timeout, output cap. */
function run(bin, args, timeoutMs) {
  return new Promise((resolve) => {
    const started = Date.now();
    let child;
    try {
      child = spawn(bin, args, {
        cwd: os.tmpdir(), // not the project dir: agy initialises a "workspace" for its cwd
        env: { ...process.env, AGY_CLI_DISABLE_AUTO_UPDATE: 'true', NO_COLOR: '1' },
        stdio: ['ignore', 'pipe', 'pipe'],
        windowsHide: true,
        shell: false,
      });
    } catch (e) {
      resolve({ spawnError: e, ms: Date.now() - started });
      return;
    }
    let out = '';
    let err = '';
    let timedOut = false;
    let done = false;
    const timer = setTimeout(() => { timedOut = true; killTree(child); }, timeoutMs);
    child.stdout.on('data', (d) => { if (out.length < MAX_OUTPUT) out += d.toString('utf8'); });
    child.stderr.on('data', (d) => { if (err.length < MAX_OUTPUT) err += d.toString('utf8'); });
    const finish = (extra) => {
      if (done) return;
      done = true;
      clearTimeout(timer);
      resolve({ out, err, timedOut, ms: Date.now() - started, ...extra });
    };
    child.on('error', (e) => finish({ spawnError: e }));
    child.on('close', (code, signal) => finish({ code, signal }));
  });
}

/** Window string / bucket id / bucket name -> minutes. Position in the array is never used. */
function windowMinutesOf(bucket) {
  const tryOne = (s) => {
    if (typeof s !== 'string' || !s) return null;
    const t = s.toLowerCase();
    let m = t.match(/(?:^|[^a-z0-9])(\d+)\s*(?:h|hr|hrs|hour|hours)(?:$|[^a-z])/);
    if (m) return Number(m[1]) * 60;
    m = t.match(/(?:^|[^a-z0-9])(\d+)\s*(?:d|day|days)(?:$|[^a-z])/);
    if (m) return Number(m[1]) * 1440;
    m = t.match(/(?:^|[^a-z0-9])(\d+)\s*(?:m|min|mins|minute|minutes)(?:$|[^a-z])/);
    if (m) return Number(m[1]);
    if (/five[\s-]*hour/.test(t)) return 300;
    if (/week/.test(t)) return 10080;
    if (/month/.test(t)) return 43200;
    if (/dai?ly|\bday\b/.test(t)) return 1440;
    if (/hourly/.test(t)) return 60;
    return null;
  };
  return tryOne(bucket.window) ?? tryOne(bucket.id) ?? tryOne(bucket.name);
}

function kindOf(minutes) {
  if (minutes === 300) return '5h';
  if (minutes === 10080) return 'weekly';
  if (minutes !== null && minutes >= 40320 && minutes <= 44640) return 'monthly';
  return 'other';
}

function round2(n) { return Math.round(n * 100) / 100; }

/**
 * Observed live (agy 1.5.32): an UNTOUCHED bucket either has no reset_time at all, or reports
 * reset_time == "time of this request + window length" (it slides forward on every call).
 * That is not a real reset moment, so it is reported as null.
 */
function normaliseReset(resetTime, usedPercent, minutes, nowMs) {
  if (typeof resetTime !== 'string' || !resetTime) return null;
  const t = Date.parse(resetTime);
  if (Number.isNaN(t)) return null;
  if (usedPercent === 0 && minutes !== null) {
    const sliding = Math.abs(t - (nowMs + minutes * 60_000)) < 3 * 60_000;
    if (sliding) return null;
  }
  return new Date(t).toISOString();
}

function toWindows(groups, nowMs) {
  const windows = [];
  for (const group of Array.isArray(groups) ? groups : []) {
    for (const b of Array.isArray(group?.buckets) ? group.buckets : []) {
      if (!b || typeof b !== 'object') continue;
      const minutes = windowMinutesOf(b);
      let usedPercent = null;
      if (b.disabled !== true && typeof b.remaining_fraction === 'number' && Number.isFinite(b.remaining_fraction)) {
        usedPercent = round2(Math.min(100, Math.max(0, (1 - b.remaining_fraction) * 100)));
      }
      // remaining_amount (count-based plans) has no denominator -> usedPercent stays null.
      const kind = kindOf(minutes);
      // bucket.name is "Weekly Limit Remaining" etc. — misleading next to a *used* percentage, so only
      // fall back to it when the window length is not one we recognise.
      let label = [group?.name, kind === 'other' ? (b.name || b.id) : kind].filter(Boolean).join(' / ') || 'bucket';
      if (b.disabled === true) label += ' (disabled)';
      else if (usedPercent === null && typeof b.remaining_amount === 'number') label += ` (${b.remaining_amount} remaining)`;
      windows.push({
        kind,
        label,
        windowMinutes: minutes,
        usedPercent,
        resetsAt: normaliseReset(b.reset_time, usedPercent, minutes, nowMs),
      });
    }
  }
  return windows;
}

/** Fallback when command.data is missing: the tab-separated text (`response`, same as `agy usage`). */
function groupsFromText(text) {
  const byGroup = new Map();
  for (const line of String(text || '').split(/\r?\n/)) {
    const cols = line.split('\t');
    if (cols.length < 3) continue;
    const [groupName, bucketName, remaining, reset] = cols.map((c) => c.trim());
    const pct = remaining.match(/^(\d+(?:\.\d+)?)\s*%$/);
    const bucket = { name: bucketName };
    if (pct) bucket.remaining_fraction = Number(pct[1]) / 100;
    if (reset) bucket.reset_time = reset;
    if (!byGroup.has(groupName)) byGroup.set(groupName, { name: groupName, buckets: [] });
    byGroup.get(groupName).buckets.push(bucket);
  }
  return [...byGroup.values()];
}

function classifyFailure(text) {
  const t = String(text || '');
  if (/not logged in|not signed in|sign in to|please sign in|login required|run .{0,12}agy login|unauthenticated|\b401\b/i.test(t)) return 'signin';
  if (/invalid_grant|token (?:has )?expired|reauth|authentication expired|credentials? (?:have |has )?expired/i.test(t)) return 'expired';
  if (/\b429\b|rate.?limit|too many requests/i.test(t)) return 'ratelimited';
  if (/gemini api key|isn.t available when|unknown (?:sub)?command|unknown flag|flag provided but not defined|not supported|eligib|permission_denied|\b403\b/i.test(t)) return 'unsupported';
  if (/no such host|dial tcp|connection refused|connection reset|i\/o timeout|deadline exceeded|tls|proxy|network|unavailable|ENOTFOUND|ECONN|ETIMEDOUT/i.test(t)) return 'network';
  return 'unknown';
}

// ---------- main -------------------------------------------------------------------------------

async function main() {
  const result = {
    provider: PROVIDER,
    source: 'official',
    method: METHOD,
    ok: false,
    plan: null, // `agy usage` does not expose the plan tier (only the statusLine payload does)
    windows: [],
    asOf: new Date().toISOString(),
    error: null,
  };
  const timing = {};
  const fail = (cls, detail) => { result.ok = false; result.error = { class: cls, detail: sanitize(detail) }; return result; };
  const finish = () => { if (WANT_TIMING) result._timing = timing; return result; };

  const bin = findAgy();
  if (!bin) { fail('unsupported', 'agy CLI not found (set BURNDECK_AGY_PATH or install Antigravity CLI >= 1.5.22)'); return finish(); }

  // Step 1 (opt-in; cheap, ~0.5 s, no language-server boot): documented `agy login --status`, exit 0 / 1.
  if (!SKIP_PRECHECK) {
    const st = await run(bin, ['login', '--status'], 15_000);
    timing.loginStatusMs = st.ms;
    if (st.spawnError) { fail('unsupported', `cannot start agy: ${st.spawnError.code || st.spawnError.message}`); return finish(); }
    if (st.timedOut) { fail('unknown', 'agy login --status timed out'); return finish(); }
    const text = `${st.out}\n${st.err}`;
    const unknownCmd = /unknown (?:sub)?command|flag provided but not defined|unknown flag/i.test(text);
    if (st.code === 1 && !unknownCmd) {
      // Observed live: `login --status` VERIFIES the saved credential against oauth2.googleapis.com, so it
      // also exits 1 when the machine is offline ("Error: could not verify saved credentials: ... dial tcp ...").
      // Exit code alone therefore cannot tell "offline" from "not signed in" — look at the text.
      if (/could not verify saved credentials/i.test(text) || classifyFailure(text) === 'network') {
        fail('network', `agy login --status could not verify the saved credentials: ${text}`);
      } else {
        fail('signin', `agy login --status exited 1 (not signed in on this machine): ${text}`);
      }
      return finish();
    }
    // exit 0 -> signed in. Any other exit / "unknown command" (agy < 1.5.28) -> fall through to the real read.
  }

  // Step 2: the one real read.
  // `--log-file <null device>` (global flag, must come BEFORE the subcommand): without it every run adds a
  // ~19 KB cli-<timestamp>.log (containing the account e-mail) to ~/.gemini/antigravity-cli/log and
  // re-points cli.log at it. Verified on Windows with NUL; /dev/null is the untested POSIX equivalent.
  const nullDevice = process.platform === 'win32' ? 'NUL' : '/dev/null';
  const r = await run(bin, ['--log-file', nullDevice, 'usage', '--json'], TIMEOUT_MS);
  timing.usageMs = r.ms;
  result.asOf = new Date().toISOString();
  const nowMs = Date.now();

  if (r.spawnError) { fail('unsupported', `cannot start agy: ${r.spawnError.code || r.spawnError.message}`); return finish(); }
  if (r.timedOut) { fail('network', `agy usage --json did not finish within ${TIMEOUT_MS} ms (child killed)`); return finish(); }

  const combined = `${r.out}\n${r.err}`;
  let doc = null;
  const firstBrace = r.out.indexOf('{');
  if (firstBrace >= 0) {
    try { doc = JSON.parse(r.out.slice(firstBrace)); } catch { doc = null; }
  }

  if (!doc || typeof doc !== 'object') {
    if (r.code !== 0) { fail(classifyFailure(combined), `agy usage exited ${r.code}: ${combined}`); return finish(); }
    fail('parse', 'agy usage --json printed no JSON object');
    return finish();
  }

  const status = typeof doc.status === 'string' ? doc.status : '';
  const data = doc.command && typeof doc.command === 'object' ? doc.command.data : null;
  let groups = data && Array.isArray(data.groups) ? data.groups : null;
  if (!groups && typeof doc.response === 'string') groups = groupsFromText(doc.response);

  if (status && status !== 'SUCCESS') {
    const msg = [doc.error, doc.message, doc.response].filter((x) => typeof x === 'string').join(' ') || combined;
    fail(classifyFailure(msg), `agy usage status=${status} exit=${r.code}: ${msg}`);
    return finish();
  }
  if (r.code !== 0 && !groups) { fail(classifyFailure(combined), `agy usage exited ${r.code}: ${combined}`); return finish(); }

  const windows = toWindows(groups, nowMs);
  if (windows.length === 0) {
    // Changelog 1.5.30: shared-pool Google Workspace plans return informational groups without metered buckets.
    fail('unsupported', 'agy usage returned no metered quota buckets for this account/plan');
    return finish();
  }
  result.ok = true;
  result.windows = windows;
  return finish();
}

main()
  .catch((e) => ({
    provider: PROVIDER, source: 'official', method: METHOD, ok: false, plan: null, windows: [],
    asOf: new Date().toISOString(), error: { class: 'unknown', detail: sanitize(e && e.message) },
  }))
  .then((res) => { process.stdout.write(JSON.stringify(res, null, 2) + '\n'); });
