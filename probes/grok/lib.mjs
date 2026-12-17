// Shared helpers for the burndeck Grok probes. Zero dependencies, read-only.
// Nothing in here writes to ~/.grok, refreshes a token, or prints a secret.
import { spawn } from 'node:child_process';
import { readFileSync, existsSync, openSync, fstatSync, readSync, closeSync } from 'node:fs';
import { homedir } from 'node:os';
import { join } from 'node:path';

export const GROK_HOME = process.env.GROK_HOME || join(homedir(), '.grok');

export function grokExe() {
  const exe = join(GROK_HOME, 'bin', process.platform === 'win32' ? 'grok.exe' : 'grok');
  return existsSync(exe) ? exe : null;
}

/** Installed CLI version from ~/.grok/version.json (no process spawn). */
export function installedVersion() {
  try {
    return JSON.parse(readFileSync(join(GROK_HOME, 'version.json'), 'utf8')).version || null;
  } catch {
    return null;
  }
}

/**
 * Environment for a spawned grok child:
 *  - XAI_API_KEY / GROK_API_KEY removed so the CLI reports the subscription login, not an API key.
 *  - GROK_DISABLE_AUTOUPDATER=1 (documented in 14-headless-mode.md "Update Check Suppression";
 *    the vendor's own agent SDKs inject it). The stdio agent started from $GROK_HOME/bin runs
 *    its background updater otherwise, and a widget poll must never be what updates the CLI.
 *  - GROK_MAXIMUM_VERSION pinned to the installed version (documented, tighten-only) as a
 *    second belt: even if an updater ran it could not install above the current build.
 */
export function childEnv() {
  const env = { ...process.env };
  delete env.XAI_API_KEY;
  delete env.GROK_API_KEY;
  env.GROK_DISABLE_AUTOUPDATER = '1';
  const v = installedVersion();
  if (v && !env.GROK_MAXIMUM_VERSION) env.GROK_MAXIMUM_VERSION = v;
  return env;
}

const UUID = /[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/gi;
const EMAIL = /[\w.+-]+@[\w-]+\.[\w.]+/g;
const JWT = /eyJ[\w-]+\.[\w-]+\.[\w-]*/g;
const SECRET_KEY = /(token|secret|key|authorization|cookie|password|id_token)$/i;
const PRIVATE_KEY = /^(email|first_?name|last_?name|display_?name|user_?name|given_?name|family_?name|user_?id|team_?id|principal_?id|device_?id|agent_?id|agentInstanceId|hostname|currentWorkingDirectory|profile_image_asset_id|sub|jti|cwd|path|home)$/i;

/** Deep-copy a value replacing anything identifying or secret with placeholders. */
export function redact(v, key = '') {
  if (v === null || v === undefined) return v;
  if (Array.isArray(v)) return v.map((x) => redact(x, key));
  if (typeof v === 'object') {
    const o = {};
    for (const [k, x] of Object.entries(v)) o[k.replace(UUID, '<uuid>')] = redact(x, k);
    return o;
  }
  if (typeof v === 'string') {
    if (SECRET_KEY.test(key)) return '<secret>';
    if (PRIVATE_KEY.test(key)) return `<${key}>`;
    return v
      .replace(JWT, '<jwt>')
      .replace(UUID, '<uuid>')
      .replace(EMAIL, '<email>')
      .replace(/([A-Za-z]:\\Users\\)[^\\"]+/g, '$1<user>')
      .replace(/(\/(?:home|Users)\/)[^/"]+/g, '$1<user>');
  }
  return v;
}

/** Redact a free-text error string (stderr etc.). */
export function redactText(s) {
  return String(s ?? '')
    .replace(JWT, '<jwt>')
    .replace(UUID, '<uuid>')
    .replace(EMAIL, '<email>')
    .replace(/([A-Za-z]:\\Users\\)[^\\"\s]+/g, '$1<user>')
    .trim()
    .slice(0, 400);
}

/** Kill a child we started, including anything it spawned (Windows: whole tree). */
function killTree(child) {
  if (!child || child.exitCode !== null || child.pid == null) return;
  try {
    if (process.platform === 'win32') {
      spawn('taskkill', ['/PID', String(child.pid), '/T', '/F'], { stdio: 'ignore', windowsHide: true });
    } else {
      child.kill('SIGKILL');
    }
  } catch {}
}

/** Run a command once, capture stdout/stderr with a size cap and a hard timeout. */
export function run(exe, args, { timeoutMs = 15000, capBytes = 128 * 1024 } = {}) {
  return new Promise((resolve) => {
    const t0 = Date.now();
    let child;
    try {
      child = spawn(exe, args, { env: childEnv(), stdio: ['ignore', 'pipe', 'pipe'], windowsHide: true });
    } catch (e) {
      resolve({ spawnError: e, code: null, stdout: '', stderr: '', ms: 0, timedOut: false });
      return;
    }
    let out = '', err = '', timedOut = false, done = false;
    const finish = (code, spawnError) => {
      if (done) return;
      done = true;
      clearTimeout(timer);
      resolve({ spawnError, code, stdout: out, stderr: err, ms: Date.now() - t0, timedOut });
    };
    const timer = setTimeout(() => { timedOut = true; killTree(child); }, timeoutMs);
    child.stdout.on('data', (d) => { if (out.length < capBytes) out += d.toString('utf8'); });
    child.stderr.on('data', (d) => { if (err.length < capBytes) err += d.toString('utf8'); });
    child.on('error', (e) => finish(null, e));
    child.on('close', (code) => finish(code));
  });
}

/**
 * Minimal ACP (JSON-RPC 2.0, newline-delimited) client over `grok agent stdio`.
 * Always kills the child it started. Requests from the agent are answered with -32601
 * so the agent never blocks on us.
 */
export function acpSession({ startTimeoutMs = 10000 } = {}) {
  const exe = grokExe();
  if (!exe) throw Object.assign(new Error('grok executable not found'), { cls: 'unsupported' });
  const child = spawn(exe, ['agent', 'stdio'], { env: childEnv(), stdio: ['pipe', 'pipe', 'pipe'], windowsHide: true });
  let buf = '', stderr = '', nextId = 1, exited = false;
  const pending = new Map();
  const notifications = [];
  const failAll = (e) => { for (const p of pending.values()) p.reject(e); pending.clear(); };
  child.on('error', (e) => { exited = true; failAll(Object.assign(e, { cls: 'unsupported' })); });
  child.on('close', (code) => {
    exited = true;
    failAll(Object.assign(new Error(`grok agent stdio exited (code ${code}): ${redactText(stderr)}`), { cls: 'unknown' }));
  });
  child.stdin.on('error', () => {}); // EPIPE after the agent died is reported through 'close', not as a crash
  child.stderr.on('data', (d) => { if (stderr.length < 65536) stderr += d.toString('utf8'); });
  child.stdout.on('data', (d) => {
    buf += d.toString('utf8');
    let i;
    while ((i = buf.indexOf('\n')) >= 0) {
      const line = buf.slice(0, i).trim();
      buf = buf.slice(i + 1);
      if (!line) continue;
      let msg;
      try { msg = JSON.parse(line); } catch { continue; }
      if (msg.id !== undefined && (msg.result !== undefined || msg.error !== undefined) && pending.has(msg.id)) {
        const p = pending.get(msg.id);
        pending.delete(msg.id);
        clearTimeout(p.timer);
        p.resolve(msg);
      } else if (msg.method && msg.id !== undefined) {
        // agent -> client request: we implement nothing.
        try { child.stdin.write(JSON.stringify({ jsonrpc: '2.0', id: msg.id, error: { code: -32601, message: 'Method not found' } }) + '\n'); } catch {}
      } else if (msg.method) {
        notifications.push(msg.method);
      }
    }
  });
  const request = (method, params, timeoutMs = startTimeoutMs) =>
    new Promise((resolve, reject) => {
      if (exited) return reject(Object.assign(new Error('agent not running'), { cls: 'unknown' }));
      const id = nextId++;
      const timer = setTimeout(() => {
        pending.delete(id);
        reject(Object.assign(new Error(`timeout after ${timeoutMs} ms waiting for ${method}`), { cls: 'network' }));
      }, timeoutMs);
      pending.set(id, { resolve, reject, timer });
      child.stdin.write(JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n');
    });
  const close = () =>
    new Promise((resolve) => {
      if (exited) return resolve();
      const hard = setTimeout(() => { killTree(child); resolve(); }, 3000);
      child.once('close', () => { clearTimeout(hard); resolve(); });
      try { child.stdin.end(); } catch {}
      setTimeout(() => { if (!exited) { try { child.kill(); } catch {} } }, 500);
    });
  return { request, close, pid: child.pid, notifications, stderr: () => stderr };
}

export const ACP_INIT_PARAMS = {
  protocolVersion: 1,
  clientCapabilities: { fs: { readTextFile: false, writeTextFile: false }, terminal: false },
  // Generic name on purpose: the agent may forward clientInfo to the vendor. Which name the real app
  // announces is the owner's decision (the first spike runs sent 'burndeck-probe', see the samples).
  clientInfo: { name: 'usage-probe', version: '0.0.1' },
};

/** Normalised output helpers ------------------------------------------------ */

export const VERBOSE = process.argv.includes('--verbose');

/** Exactly the normalised burndeck shape; `extra` is appended only with --verbose. */
export function result(base) {
  return {
    provider: 'grok',
    source: base.source,
    method: base.method,
    ok: !!base.ok,
    plan: base.plan ?? null,
    windows: base.windows ?? [],
    asOf: base.asOf ?? new Date().toISOString(),
    error: base.error ?? null,
    ...(VERBOSE && base.extra ? { extra: base.extra } : {}),
  };
}

const PERIOD_MINUTES = { hourly: 60, '5h': 300, daily: 1440, weekly: 10080, monthly: 43200 };

/**
 * Map the documented `grok usage --json` object to normalised windows.
 * Shape (third-party captures of Grok Build 2.0.x; NOT observed on this machine):
 *   { status:"ok", plan, period:"weekly", usedPercent, resetsAt, payAsYouGo, partialFailure:null }
 * Returns null when the object is not an acceptable reading.
 */
export function windowsFromUsageJson(j) {
  if (!j || j.status !== 'ok' || (j.partialFailure ?? null) !== null) return null;
  const used = num(j.usedPercent);
  if (used == null || used < 0 || used > 100) return null;
  const period = String(j.period ?? '').toLowerCase();
  const minutes = PERIOD_MINUTES[period] ?? null;
  const kind = kindFromMinutes(minutes);
  return [{
    kind,
    label: kind === 'weekly' ? 'Weekly usage pool' : (period ? `${period} usage` : 'Usage limit'),
    windowMinutes: minutes,
    usedPercent: used,
    resetsAt: iso(j.resetsAt),
  }];
}

export function fail(source, method, cls, detail, extra) {
  return result({ source, method, ok: false, error: { class: cls, detail: redactText(detail) }, extra });
}

/** Classify a window by its duration in minutes (never by position). */
export function kindFromMinutes(m) {
  if (m == null || !Number.isFinite(m)) return 'other';
  if (Math.abs(m - 300) <= 30) return '5h';
  if (Math.abs(m - 10080) <= 720) return 'weekly';
  if (m >= 27 * 1440 && m <= 32 * 1440) return 'monthly';
  return 'other';
}

function num(x) {
  if (x == null) return null;
  if (typeof x === 'number') return Number.isFinite(x) ? x : null;
  if (typeof x === 'string' && x.trim() !== '' && Number.isFinite(Number(x))) return Number(x);
  if (typeof x === 'object' && 'val' in x) return num(x.val);
  return null;
}

function iso(x) {
  if (!x) return null;
  const d = new Date(x);
  return Number.isNaN(d.getTime()) ? null : d.toISOString();
}

/**
 * Map the legacy "credits config" object (cli-chat-proxy /v1/billing?format=credits,
 * ACP x.ai/billing, and the `billing: fetched credits config` log line all share it)
 * to normalised windows. `cfg` is the inner `config` object.
 */
export function windowsFromCreditsConfig(cfg) {
  const p = cfg?.currentPeriod ?? {};
  const start = iso(p.start ?? cfg?.billingPeriodStart);
  const end = iso(p.end ?? cfg?.billingPeriodEnd);
  if (!end) return { windows: [], assumedZero: false };
  let minutes = start ? Math.round((Date.parse(end) - Date.parse(start)) / 60000) : null;
  const t = String(p.type ?? '');
  if (minutes == null) {
    if (/WEEKLY/i.test(t)) minutes = 10080;
    else if (/MONTHLY/i.test(t)) minutes = 43200;
  }
  let used = num(cfg.creditUsagePercent);
  // The server omits creditUsagePercent when it is 0 (proto3 default). A valid period with
  // no percent field therefore means 0 %, flagged so the UI can show it as "assumed".
  const assumedZero = used == null;
  if (assumedZero) used = 0;
  const kind = kindFromMinutes(minutes);
  return {
    assumedZero,
    windows: [{
      kind,
      label: kind === 'weekly' ? 'Weekly usage pool' : (t || 'Usage period'),
      windowMinutes: minutes,
      usedPercent: used,
      resetsAt: end,
    }],
  };
}

/** Log scrape ---------------------------------------------------------------- */

export const BILLING_LOG_MSG = 'billing: fetched credits config';
const CHUNK = 256 * 1024;
const MAX_SCAN = 64 * 1024 * 1024;

/**
 * Scan unified.jsonl backwards in chunks and return the newest parsed
 * `billing: fetched credits config` entry ({ts, ver, ctx:{config, subscriptionTier}}), or null.
 * Opens the file read-only; the CLI keeps appending to it concurrently.
 */
export function newestBillingEntry(file) {
  const fd = openSync(file, 'r');
  try {
    let pos = fstatSync(fd).size, carry = Buffer.alloc(0), scanned = 0;
    while (pos > 0 && scanned < MAX_SCAN) {
      const len = Math.min(CHUNK, pos);
      pos -= len;
      const buf = Buffer.alloc(len);
      readSync(fd, buf, 0, len, pos);
      scanned += len;
      const data = Buffer.concat([buf, carry]);
      // The first line of `data` may be cut unless we are at the start of the file.
      const firstNl = pos > 0 ? data.indexOf(0x0a) : -1;
      if (pos > 0 && firstNl < 0) { carry = data; continue; } // one line longer than the chunk
      carry = pos > 0 ? data.subarray(0, firstNl + 1) : Buffer.alloc(0);
      const lines = data.subarray(firstNl + 1).toString('utf8').split('\n');
      for (let i = lines.length - 1; i >= 0; i--) {
        const line = lines[i];
        if (!line.includes(BILLING_LOG_MSG)) continue;
        try {
          const j = JSON.parse(line);
          if (j.msg === BILLING_LOG_MSG && j.ctx?.config) return j;
        } catch { /* torn or foreign line */ }
      }
    }
    return null;
  } finally {
    closeSync(fd);
  }
}

export function creditsExtra(cfg, assumedZero) {
  return {
    usedPercentAssumedZero: assumedZero,
    periodType: cfg?.currentPeriod?.type ?? null,
    periodStart: iso(cfg?.currentPeriod?.start ?? cfg?.billingPeriodStart),
    prepaidBalance: num(cfg?.prepaidBalance),
    onDemandCap: num(cfg?.onDemandCap),
    onDemandUsed: num(cfg?.onDemandUsed),
    isUnifiedBillingUser: cfg?.isUnifiedBillingUser ?? null,
    productUsage: Array.isArray(cfg?.productUsage) ? cfg.productUsage : null,
  };
}
