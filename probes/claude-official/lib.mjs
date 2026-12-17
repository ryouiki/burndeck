// Shared helpers for the claude-official probes. Zero dependencies, Node >= 20, ESM.
// Nothing in here reads a credential file or talks to the network by itself:
// the only thing these helpers do is start the official `claude` CLI and read its stdout.
import { spawn } from 'node:child_process';
import { existsSync, readFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';

export const PROVIDER = 'claude';

/** Normalised result skeleton (the shape every burndeck probe prints). */
export function result(method, patch = {}) {
  return {
    provider: PROVIDER,
    source: 'official',
    method,
    ok: false,
    plan: null,
    windows: [],
    asOf: new Date().toISOString(),
    error: null,
    ...patch,
  };
}

export function fail(method, cls, detail, patch = {}) {
  return result(method, { ok: false, error: { class: cls, detail: String(detail).slice(0, 300) }, ...patch });
}

export const VERBOSE = process.argv.includes('--verbose') || process.argv.includes('--show-shape');

/** Exactly the normalised burndeck shape: diagnostics and per-window extras are dropped. */
export function toNormalised(r) {
  return {
    provider: r.provider,
    source: r.source,
    method: r.method,
    ok: !!r.ok,
    plan: r.plan ?? null,
    windows: (r.windows || []).map((w) => ({
      kind: w.kind, label: w.label, windowMinutes: w.windowMinutes ?? null, usedPercent: w.usedPercent ?? null, resetsAt: w.resetsAt ?? null,
    })),
    asOf: r.asOf,
    error: r.error ? { class: r.error.class, detail: r.error.detail } : null,
  };
}

/** Print one JSON object: the strict normalised shape by default, everything with --verbose. */
export function emit(r) {
  // Resolves once the text is flushed, so callers may `await emit(x); process.exit()` without truncation.
  return new Promise((resolve) => process.stdout.write(JSON.stringify(VERBOSE ? r : toNormalised(r), null, 2) + '\n', () => resolve()));
}

/**
 * Spike-safety guard for the headless `claude -p ...` probes.
 * A headless run with an EXPIRED stored login makes the CLI refresh its token and rewrite
 * .credentials.json. The probe rules forbid triggering a refresh, so those probes look at the
 * expiry first and refuse unless --allow-cli-refresh is given.
 * Reads ONLY the numeric claudeAiOauth.expiresAt (epoch ms); no token value is read into a variable
 * that outlives this function, and nothing from the file is returned except that number.
 * Returns null when there is no credentials file / no expiry (e.g. a logged-out config dir).
 */
export function storedLoginExpiresAtMs(configDir) {
  const dir = configDir || path.join(process.env.USERPROFILE || os.homedir(), '.claude');
  try {
    const e = JSON.parse(readFileSync(path.join(dir, '.credentials.json'), 'utf8'))?.claudeAiOauth?.expiresAt;
    return typeof e === 'number' && Number.isFinite(e) ? e : null;
  } catch {
    return null;
  }
}

/** Returns a normalised `expired` failure when running the CLI now would force a token refresh, else null. */
export function refuseIfCliWouldRefresh(method, configDir) {
  if (process.argv.includes('--allow-cli-refresh')) return null;
  const exp = storedLoginExpiresAtMs(configDir);
  if (exp == null || exp - Date.now() > 5 * 60_000) return null;
  return fail(method, 'expired',
    `stored login expired at ${new Date(exp).toISOString()}; a headless run would make the CLI refresh its token. ` +
    'Not started. Use `claude` once in a terminal with this config dir, or pass --allow-cli-refresh');
}

/**
 * Environment for a child `claude` process.
 *
 * When a probe is started from inside another Claude Code / Claude Desktop session, the
 * parent exports dozens of CLAUDE_* / ANTHROPIC_* variables (entrypoint, host auth, base URL,
 * session ids ...). Inheriting them makes the child behave like a nested SDK session instead
 * of "the user's CLI", so everything is dropped except an explicitly chosen CLAUDE_CONFIG_DIR.
 */
export function childEnv(configDir) {
  const env = {};
  for (const [k, v] of Object.entries(process.env)) {
    const u = k.toUpperCase();
    if (u.startsWith('CLAUDE') || u.startsWith('ANTHROPIC_')) continue;
    env[k] = v;
  }
  if (configDir) env.CLAUDE_CONFIG_DIR = configDir;
  return env;
}

/** Locate claude.exe / claude without going through a shell. */
export function findClaude() {
  if (process.env.BURNDECK_CLAUDE_BIN && existsSync(process.env.BURNDECK_CLAUDE_BIN)) {
    return process.env.BURNDECK_CLAUDE_BIN;
  }
  const names = process.platform === 'win32' ? ['claude.exe'] : ['claude'];
  const dirs = (process.env.PATH || process.env.Path || '').split(path.delimiter).filter(Boolean);
  const home = process.env.USERPROFILE || process.env.HOME || '';
  if (home) dirs.push(path.join(home, '.local', 'bin'));
  for (const d of dirs) {
    for (const n of names) {
      const p = path.join(d, n);
      if (existsSync(p)) return p;
    }
  }
  return null;
}

/**
 * Run the CLI once. Never uses a shell, always closes stdin, always kills the child on timeout.
 * Resolves { code, signal, stdout, stderr, ms, timedOut }.
 */
export function runClaude(args, { configDir = null, timeoutMs = 60_000, cwd = undefined, stdin = null } = {}) {
  return new Promise((resolve) => {
    const bin = findClaude();
    if (!bin) return resolve({ code: null, signal: null, stdout: '', stderr: 'claude binary not found', ms: 0, timedOut: false, notFound: true });
    const t0 = performance.now();
    const child = spawn(bin, args, { env: childEnv(configDir), cwd, windowsHide: true, stdio: ['pipe', 'pipe', 'pipe'] });
    let stdout = '';
    let stderr = '';
    let timedOut = false;
    child.stdout.setEncoding('utf8').on('data', (d) => { stdout += d; });
    child.stderr.setEncoding('utf8').on('data', (d) => { stderr += d; });
    const timer = setTimeout(() => {
      timedOut = true;
      killTree(child);
    }, timeoutMs);
    child.on('error', (e) => {
      clearTimeout(timer);
      resolve({ code: null, signal: null, stdout, stderr: stderr + String(e), ms: Math.round(performance.now() - t0), timedOut });
    });
    child.on('close', (code, signal) => {
      clearTimeout(timer);
      resolve({ code, signal, stdout, stderr, ms: Math.round(performance.now() - t0), timedOut });
    });
    child.stdin.on('error', () => {});
    child.stdin.end(stdin ?? '');
  });
}

function killTree(child) {
  if (child.exitCode !== null || child.pid == null) return;
  if (process.platform === 'win32') {
    // Only the process tree we started ourselves.
    spawn('taskkill', ['/PID', String(child.pid), '/T', '/F'], { windowsHide: true, stdio: 'ignore' });
  } else {
    child.kill('SIGTERM');
  }
}

/** Parse newline-delimited JSON, ignoring anything that is not a JSON object line. */
export function parseNdjson(text) {
  const out = [];
  for (const line of text.split(/\r?\n/)) {
    const s = line.trim();
    if (!s.startsWith('{')) continue;
    try { out.push(JSON.parse(s)); } catch { /* not ours */ }
  }
  return out;
}

/** Classify a window purely by its length in minutes. */
export function kindFromMinutes(min) {
  if (min == null) return 'other';
  if (min >= 270 && min <= 330) return '5h';
  if (min >= 6 * 1440 && min <= 8 * 1440) return 'weekly';
  if (min >= 27 * 1440 && min <= 32 * 1440) return 'monthly';
  return 'other';
}

export function isoFromEpochSeconds(s) {
  if (typeof s !== 'number' || !Number.isFinite(s) || s <= 0) return null;
  return new Date(s * 1000).toISOString();
}

export function clampPercent(p) {
  if (typeof p !== 'number' || !Number.isFinite(p)) return null;
  return Math.round(p * 10) / 10;
}

// ---------------------------------------------------------------- redaction (for samples only)
const UUID_RE = /[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/gi;
const EMAIL_RE = /[A-Z0-9._%+-]+@[A-Z0-9.-]+\.[A-Z]{2,}/gi;

/** Scrub identifying substrings out of one string. */
export function scrubString(s) {
  let out = s.replace(UUID_RE, '<uuid>').replace(EMAIL_RE, '<email>');
  const user = process.env.USERNAME || process.env.USER;
  if (user && user.length >= 3) out = out.split(user).join('<user>');
  return out;
}

/**
 * Deep-redact an arbitrary JSON value for a committed sample file.
 * Numbers, booleans, nulls, field names and timestamps survive; identity-ish values do not.
 * `rules` maps a key name to a placeholder or to a function(value) -> replacement.
 */
export function redact(value, rules = {}, key = '') {
  if (key in rules) {
    const r = rules[key];
    return typeof r === 'function' ? r(value) : (value == null ? value : r);
  }
  if (value === null || typeof value === 'number' || typeof value === 'boolean') return value;
  if (typeof value === 'string') return scrubString(value);
  if (Array.isArray(value)) return value.map((v) => redact(v, rules, key));
  const o = {};
  for (const [k, v] of Object.entries(value)) o[k] = redact(v, rules, k);
  return o;
}
