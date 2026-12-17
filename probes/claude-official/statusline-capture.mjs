#!/usr/bin/env node
// burndeck statusline capture helper  (OFFICIAL path: documented statusline stdin contract)
//
// Claude Code runs the configured `statusLine.command`, pipes a JSON document to stdin and shows
// whatever the command prints. For claude.ai subscribers that JSON carries
//   rate_limits.five_hour / rate_limits.seven_day  { used_percentage: 0-100, resets_at: <unix seconds> }
// (docs: https://code.claude.com/docs/en/statusline#available-data). This helper copies those
// numbers into a per-account snapshot file that the burndeck app only has to read.
//
// It makes no network call, reads no credential, and stores no identity: only the label you pass.
//
//   node statusline-capture.mjs --label <account> [--out-dir <dir>] [--tee | --chain "<command>"] [--quiet]
//
//   --label    account label = snapshot file name. Default: basename of CLAUDE_CONFIG_DIR, else "default".
//   --out-dir  snapshot directory. Default: %LOCALAPPDATA%\burndeck\claude (or ~/.local/state/burndeck/claude).
//              BURNDECK_CLAUDE_SNAPSHOT_DIR overrides the default as well.
//   --tee      print the stdin JSON back unchanged, so an existing statusline keeps working:
//                 node statusline-capture.mjs --label a --tee | <your existing statusline command>
//              (recommended way to chain: the existing command stays in the shell Claude Code picked)
//   --chain    run "<command>" ourselves with the same stdin and print its stdout. Uses the platform
//              shell (cmd.exe on Windows!), so prefer --tee for bash/PowerShell statuslines.
//   --quiet    print nothing (only useful for tests)
//
// Always exits 0 and always prints something unless --quiet: a failing or silent statusline command
// blanks the user's status line.
import { mkdirSync, readFileSync, writeFileSync, renameSync, unlinkSync } from 'node:fs';
import { createHash } from 'node:crypto';
import { spawnSync } from 'node:child_process';
import path from 'node:path';
import os from 'node:os';

const SCHEMA = 1;
const SAME_WINDOW_TOLERANCE_S = 90;   // resets_at within this many seconds = same window
const SESSION_KEEP_MS = 8 * 86400_000; // per-session bookkeeping outlives the longest (7-day) window
const MAX_SESSIONS = 200;

const argv = process.argv.slice(2);
const flag = (n) => argv.includes(n);
const opt = (n) => { const i = argv.indexOf(n); return i >= 0 && i + 1 < argv.length ? argv[i + 1] : null; };

const raw = readStdin();
let input = null;
try { input = JSON.parse(raw); } catch { /* keep null: still print a status text */ }

// 1) keep the user's display alive first, whatever happens to the snapshot afterwards
if (flag('--tee')) process.stdout.write(raw);

// 2) snapshot (never throws)
let snap = null;
try { snap = input && typeof input === 'object' ? capture(input) : null; } catch { /* stay silent */ }

// 3) status text
if (!flag('--tee') && !flag('--quiet')) {
  const chain = opt('--chain');
  let text = null;
  if (chain) text = runChain(chain, raw);
  if (text == null) text = ownText(input, snap);
  process.stdout.write(text.endsWith('\n') ? text : text + '\n');
}
process.exitCode = 0;

// ------------------------------------------------------------------------------------------------
function readStdin() {
  try { return readFileSync(0, 'utf8'); } catch { return ''; }
}

function label() {
  const l = opt('--label')
    || (process.env.CLAUDE_CONFIG_DIR ? path.basename(process.env.CLAUDE_CONFIG_DIR.replace(/[\\/]+$/, '')) : '')
    || 'default';
  // file-name safe, no path tricks
  return l.replace(/^\.+/, '').replace(/[^A-Za-z0-9._-]/g, '_').slice(0, 48) || 'default';
}

function outDir() {
  const explicit = opt('--out-dir') || process.env.BURNDECK_CLAUDE_SNAPSHOT_DIR;
  if (explicit) return explicit;
  if (process.platform === 'win32') {
    const base = process.env.LOCALAPPDATA || path.join(os.homedir(), 'AppData', 'Local');
    return path.join(base, 'burndeck', 'claude');
  }
  return path.join(process.env.XDG_STATE_HOME || path.join(os.homedir(), '.local', 'state'), 'burndeck', 'claude');
}

function num(v) { return typeof v === 'number' && Number.isFinite(v) ? v : null; }

/** Pick the documented window objects out of stdin; anything malformed is dropped. */
function incomingWindows(input) {
  const rl = input.rate_limits;
  const out = {};
  if (!rl || typeof rl !== 'object') return out;
  for (const [name, w] of Object.entries(rl)) {
    if (!w || typeof w !== 'object') continue;
    const used = num(w.used_percentage);
    const resets = num(w.resets_at);
    if (used == null && resets == null) continue;
    const win = { used_percentage: used, resets_at: resets };
    // gateway spend limit extras (optional per docs)
    for (const k of ['used_usd', 'limit_usd', 'period']) if (w[k] != null) win[k] = w[k];
    out[name] = win;
  }
  return out;
}

function capture(input) {
  const dir = outDir();
  const file = path.join(dir, `${label()}.json`);
  const nowMs = Date.now();
  const nowIso = new Date(nowMs).toISOString();
  const nowS = Math.floor(nowMs / 1000);

  let prev = null;
  try { prev = JSON.parse(readFileSync(file, 'utf8')); } catch { /* first run or unreadable */ }
  if (!prev || prev.schema !== SCHEMA || typeof prev !== 'object') prev = null;

  const incoming = incomingWindows(input);
  const sid = typeof input.session_id === 'string'
    ? createHash('sha256').update(input.session_id).digest('hex').slice(0, 10) : 'unknown';
  const apiMs = num(input.cost?.total_api_duration_ms);
  const prevSess = prev?.sessions?.[sid] ?? null;

  // "fresh" = this invocation follows a new API response of this session. rate_limits only change
  // with API responses, while the statusline also re-runs for vim-mode / permission-mode / timer
  // events of an idle session whose numbers may be hours old.
  const fresh = prevSess == null || (apiMs != null && (prevSess.api_ms == null || apiMs > prevSess.api_ms));

  const windows = { ...(prev?.rate_limits ?? {}) };
  let changed = false;
  for (const [name, inc] of Object.entries(incoming)) {
    const old = windows[name];
    if (shouldTake(old, inc, fresh, nowS)) {
      const same = old && old.used_percentage === inc.used_percentage && old.resets_at === inc.resets_at;
      windows[name] = { ...inc, captured_at: fresh || !same ? nowIso : old.captured_at };
      if (!same || fresh) changed = true;
    }
  }

  const haveWindows = Object.keys(windows).length > 0;
  // Nothing new and a snapshot already exists: do not touch the disk
  // (statusline runs often; the app watches this file).
  if (prev && !changed) return prev;

  const sessions = { ...(prev?.sessions ?? {}) };
  sessions[sid] = { api_ms: apiMs, seen_at: nowIso };
  const trimmed = Object.fromEntries(
    Object.entries(sessions)
      .filter(([, v]) => nowMs - Date.parse(v.seen_at) < SESSION_KEEP_MS)
      .sort((a, b) => String(b[1].seen_at).localeCompare(String(a[1].seen_at)))
      .slice(0, MAX_SESSIONS),
  );
  const newest = Object.values(windows).map((w) => w.captured_at).filter(Boolean).sort().at(-1) ?? null;

  const next = {
    schema: SCHEMA,
    account: label(),
    capturedAt: newest,                                            // newest window confirmation; null = nothing captured yet
    writtenAt: nowIso,
    rate_limits: haveWindows ? windows : null,                     // null = hook works, no API response yet
    source: {
      kind: 'claude-code-statusline',
      claudeCodeVersion: typeof input.version === 'string' ? input.version : null,
      modelId: typeof input.model?.id === 'string' ? input.model.id : null,
    },
    sessions: trimmed,
  };
  writeAtomic(dir, file, JSON.stringify(next, null, 2) + '\n');
  return next;
}

/**
 * Merge rule for one window.
 *  - nothing stored, or stored window already past its reset  -> take
 *  - incoming belongs to a LATER window (resets_at moved forward) -> take
 *  - incoming belongs to an EARLIER window (stale idle session)   -> ignore
 *  - same window: take when it follows a new API response (fresh), or when usage went up
 *    (usage inside one window normally only grows, so a lower non-fresh value is an old reading)
 */
function shouldTake(old, inc, fresh, nowS) {
  if (!old) return true;
  if (old.resets_at != null && old.resets_at <= nowS) return true;
  if (inc.resets_at != null && old.resets_at != null) {
    if (inc.resets_at > old.resets_at + SAME_WINDOW_TOLERANCE_S) return true;
    if (inc.resets_at < old.resets_at - SAME_WINDOW_TOLERANCE_S) return false;
  }
  if (fresh) return true;
  return (inc.used_percentage ?? -1) > (old.used_percentage ?? -1);
}

function writeAtomic(dir, file, text) {
  mkdirSync(dir, { recursive: true });
  const tmp = `${file}.${process.pid}.tmp`;
  writeFileSync(tmp, text);
  // rename() replaces the target atomically on NTFS and POSIX. On Windows it can fail with
  // EPERM/EBUSY/EACCES while another process has the target open, so retry briefly, then give up.
  for (let i = 0; i < 5; i++) {
    try { renameSync(tmp, file); return; } catch (e) {
      if (!['EPERM', 'EBUSY', 'EACCES'].includes(e.code) || i === 4) break;
      Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 15 * (i + 1));
    }
  }
  try { unlinkSync(tmp); } catch { /* nothing to clean */ }
}

function runChain(command, stdinText) {
  try {
    const r = spawnSync(command, { input: stdinText, shell: true, encoding: 'utf8', timeout: 4000, windowsHide: true });
    if (r.status === 0 && typeof r.stdout === 'string' && r.stdout.trim() !== '') return r.stdout;
  } catch { /* fall through to our own text */ }
  return null;
}

function ownText(input, snap) {
  const model = input?.model?.display_name ?? 'Claude';
  const nowS = Math.floor(Date.now() / 1000);
  const parts = [];
  const rl = snap?.rate_limits ?? {};
  const show = (name, tag) => {
    const w = rl[name];
    if (!w || w.used_percentage == null) return;
    if (w.resets_at != null && w.resets_at <= nowS) return;
    parts.push(`${tag} ${Math.round(w.used_percentage)}%${w.resets_at ? ' ' + left(w.resets_at - nowS) : ''}`);
  };
  show('five_hour', '5h');
  show('seven_day', '7d');
  show('spend_limit', 'spend');
  return parts.length ? `[${model}] ${parts.join(' | ')}` : `[${model}]`;
}

function left(sec) {
  if (sec <= 0) return '';
  const d = Math.floor(sec / 86400), h = Math.floor((sec % 86400) / 3600), m = Math.floor((sec % 3600) / 60);
  return d ? `(${d}d${h}h)` : h ? `(${h}h${String(m).padStart(2, '0')}m)` : `(${m}m)`;
}
