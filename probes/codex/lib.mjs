// Shared helpers for the burndeck Codex probes. Zero dependencies, read-only.
import { spawn, execFile } from 'node:child_process';
import { existsSync, statSync } from 'node:fs';
import { homedir, hostname, userInfo } from 'node:os';
import { delimiter, join } from 'node:path';

export function codexHome() {
  return process.env.CODEX_HOME || join(homedir(), '.codex');
}

/**
 * Find the real Codex executable so it can be spawned WITHOUT a shell.
 * Order: explicit override -> PATH (native binary only) -> known install locations.
 * A .cmd/.ps1 npm shim is never returned (it cannot be spawned without a shell).
 */
export function resolveCodexExe() {
  const win = process.platform === 'win32';
  const exeName = win ? 'codex.exe' : 'codex';
  const tried = [];
  const ok = (p) => {
    if (!p) return false;
    tried.push(p);
    try { return existsSync(p) && statSync(p).isFile(); } catch { return false; }
  };
  const override = process.env.BURNDECK_CODEX_BIN;
  if (override) return ok(override) ? { path: override, via: 'env', tried } : { path: null, via: null, tried };

  for (const dir of String(process.env.PATH || process.env.Path || '').split(delimiter)) {
    if (!dir) continue;
    const p = join(dir, exeName);
    if (ok(p)) return { path: p, via: 'PATH', tried };
  }
  const candidates = [];
  if (win) {
    const local = process.env.LOCALAPPDATA;
    const roaming = process.env.APPDATA;
    if (local) candidates.push(join(local, 'Programs', 'OpenAI', 'Codex', 'bin', exeName)); // standalone installer (seen on this machine)
    candidates.push(join(homedir(), '.codex', 'packages', 'standalone', 'current', 'bin', exeName)); // target of the above
    // npm global install: the .cmd shim wraps a vendored native binary (layout NOT verified on this machine).
    if (roaming) {
      candidates.push(join(roaming, 'npm', 'node_modules', '@openai', 'codex', 'node_modules', '@openai', 'codex-win32-x64', 'vendor', 'x86_64-pc-windows-msvc', 'codex', exeName));
      candidates.push(join(roaming, 'npm', 'node_modules', '@openai', 'codex', 'vendor', 'x86_64-pc-windows-msvc', 'codex', exeName));
    }
  } else {
    candidates.push('/opt/homebrew/bin/codex', '/usr/local/bin/codex', join(homedir(), '.local', 'bin', 'codex'));
  }
  for (const p of candidates) if (ok(p)) return { path: p, via: 'known-location', tried };
  return { path: null, via: null, tried };
}

/** Classify a quota window by its DURATION (never by primary/secondary position). */
export function classifyWindow(minutes) {
  if (typeof minutes !== 'number' || !Number.isFinite(minutes) || minutes <= 0) return 'other';
  if (minutes >= 285 && minutes <= 315) return '5h'; // 300
  if (minutes >= 9900 && minutes <= 10260) return 'weekly'; // 10080
  if (minutes >= 40320 && minutes <= 44640) return 'monthly'; // 28..31 days
  return 'other';
}

export function describeDuration(minutes) {
  if (typeof minutes !== 'number' || !Number.isFinite(minutes) || minutes <= 0) return 'unknown window';
  if (minutes % 1440 === 0) return `${minutes / 1440}d`;
  if (minutes % 60 === 0) return `${minutes / 60}h`;
  return `${minutes}m`;
}

/** Unix seconds (or ms, defensively) -> ISO-8601, or null. */
export function epochToIso(v) {
  if (typeof v !== 'number' || !Number.isFinite(v) || v <= 0) return null;
  const ms = v > 1e12 ? v : v * 1000;
  const d = new Date(ms);
  return Number.isNaN(d.getTime()) ? null : d.toISOString();
}

export function clampPercent(v) {
  if (typeof v !== 'number' || !Number.isFinite(v)) return null;
  return Math.max(0, Math.min(100, v));
}

export function emptyResult(source, method) {
  return { provider: 'codex', source, method, ok: false, plan: null, windows: [], asOf: new Date().toISOString(), error: null };
}

/**
 * Exactly the normalised burndeck shape. Diagnostics (latencyMs, extra, debug, per-window limitId ...)
 * are only added with --verbose, so a strict consumer can parse the default output as-is.
 */
export function toNormalised(r, verbose = process.argv.includes('--verbose')) {
  if (verbose) return r;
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

// ---------- redaction (used for sample files and for error details) ----------
const UUID_RE = /[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}/g;
const EMAIL_RE = /[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}/g;
const JWT_RE = /eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}/g;
const OPAQUE_ID_RE = /\b(?:user|acct|org|account|ws|sess|rlrc|credit)[-_][A-Za-z0-9]{8,}\b/g;
const SENSITIVE_KEYS = new Map([
  ['email', '<email>'], ['accountid', '<account-id>'], ['account_id', '<account-id>'], ['chatgptaccountid', '<account-id>'],
  ['userid', '<user-id>'], ['user_id', '<user-id>'], ['workspacename', '<workspace-name>'], ['name', null],
  ['id', '<id>'], ['servername', '<host>'], ['thread_id', '<uuid>'], ['threadid', '<uuid>'], ['installationid', '<uuid>'],
]);

export function redactString(s) {
  let out = String(s);
  const home = homedir();
  let user = '';
  try { user = userInfo().username; } catch { /* ignore */ }
  for (const h of new Set([home, home.replace(/\\/g, '/'), home.replace(/\\/g, '\\\\')])) {
    if (h) out = out.split(h).join('<home>');
  }
  out = out.replace(JWT_RE, '<jwt>').replace(EMAIL_RE, '<email>').replace(UUID_RE, '<uuid>').replace(OPAQUE_ID_RE, '<id>');
  let host = '';
  try { host = hostname(); } catch { /* ignore */ }
  if (host && host.length >= 3) out = out.replace(new RegExp(host.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'), 'gi'), '<host>');
  if (user && user.length >= 3) out = out.replace(new RegExp(user.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'), 'gi'), '<user>');
  return out;
}

export function redact(value, key = '') {
  if (value === null || value === undefined) return value;
  const k = String(key).toLowerCase();
  if (typeof value === 'string') {
    if (SENSITIVE_KEYS.has(k) && SENSITIVE_KEYS.get(k)) return SENSITIVE_KEYS.get(k);
    return redactString(value);
  }
  if (typeof value !== 'object') return value;
  if (Array.isArray(value)) return value.map((v) => redact(v, key));
  const out = {};
  for (const [kk, vv] of Object.entries(value)) out[redactString(kk)] = redact(vv, kk);
  return out;
}

// ---------- minimal app-server JSON-RPC client (stdio, newline-delimited JSON) ----------

/**
 * Start `codex app-server` without a shell and complete the initialize handshake.
 * Never answers server->client requests, never sends anything except what the caller asks for.
 * Returns { ok, error?, init?, request(), stop(), pid, notifications, serverRequests, stderrTail(), exited() }.
 */
export async function startAppServer({ exePath, clientName = 'usage-probe', clientVersion = '0.0.1', timeoutMs = 20000, env = process.env, extraArgs = [], cwd = undefined } = {}) {
  const t0 = performance.now();
  const child = spawn(exePath, ['app-server', ...extraArgs], { stdio: ['pipe', 'pipe', 'pipe'], windowsHide: true, shell: false, env, cwd });
  let nextId = 1;
  const pending = new Map();
  const notifications = [];
  const serverRequests = [];
  let buf = '';
  let stderrTail = '';
  let exited = null;
  let spawnError = null;
  const exitPromise = new Promise((resolve) => {
    child.on('exit', (code, signal) => { exited = { code, signal }; resolve(); });
    child.on('error', (e) => { spawnError = e; exited = exited || { code: null, signal: null }; resolve(); });
  });
  child.stdin.on('error', () => {});
  child.stderr.setEncoding('utf8');
  child.stderr.on('data', (d) => { stderrTail = (stderrTail + d).slice(-4000); });
  child.stdout.setEncoding('utf8');
  child.stdout.on('data', (d) => {
    buf += d;
    let nl;
    while ((nl = buf.indexOf('\n')) >= 0) {
      const line = buf.slice(0, nl).trim();
      buf = buf.slice(nl + 1);
      if (!line) continue;
      let msg;
      try { msg = JSON.parse(line); } catch { continue; }
      if (!msg || typeof msg !== 'object') continue;
      const has = (k) => Object.prototype.hasOwnProperty.call(msg, k);
      if (has('id') && !msg.method && (has('result') || has('error'))) {
        const p = pending.get(msg.id);
        if (p) { pending.delete(msg.id); p(msg); }
      } else if (msg.method && has('id')) {
        serverRequests.push({ method: msg.method }); // server -> client request: deliberately unanswered
      } else if (msg.method) {
        notifications.push({ atMs: Math.round(performance.now() - t0), method: msg.method, params: msg.params ?? null });
      }
    }
  });
  const send = (obj) => { try { child.stdin.write(JSON.stringify(obj) + '\n'); } catch { /* surfaced by the deadline */ } };
  /** Resolves to {result} | {error:{code,message}} | {__timeout:true} | {__exited:true}. Never rejects. */
  const request = (method, params, ms = timeoutMs) => {
    const id = nextId++;
    const answered = new Promise((resolve) => pending.set(id, resolve));
    const msg = { id, method };
    if (params !== undefined) msg.params = params;
    send(msg);
    let timer;
    const deadline = new Promise((resolve) => { timer = setTimeout(() => { pending.delete(id); resolve({ __timeout: true }); }, ms); });
    return Promise.race([answered, deadline, exitPromise.then(() => ({ __exited: true }))]).finally(() => clearTimeout(timer));
  };
  /** Close stdin (the stdio app-server exits on EOF); escalate to a tree kill if it does not. */
  const stop = async (graceMs = 3000) => {
    const t = performance.now();
    let how = exited ? 'already-exited' : 'stdin-close';
    try { child.stdin.end(); } catch { /* ignore */ }
    await Promise.race([exitPromise, new Promise((r) => setTimeout(r, graceMs))]);
    if (!exited) {
      how = 'kill';
      if (process.platform === 'win32' && child.pid) {
        await new Promise((r) => execFile('taskkill.exe', ['/PID', String(child.pid), '/T', '/F'], { windowsHide: true }, () => r()));
      } else { try { child.kill('SIGKILL'); } catch { /* ignore */ } }
      await Promise.race([exitPromise, new Promise((r) => setTimeout(r, 3000))]);
    }
    let alive = false;
    if (child.pid) { try { process.kill(child.pid, 0); alive = true; } catch { alive = false; } }
    return { how, exitCode: exited ? exited.code : null, tookMs: Math.round(performance.now() - t), stillAlive: alive };
  };
  const handle = {
    pid: child.pid ?? null, request, stop, notifications, serverRequests,
    notify: (method, params) => send(params === undefined ? { method } : { method, params }),
    stderrTail: () => redactString(stderrTail), exited: () => exited, spawnError: () => spawnError,
    elapsedMs: () => Math.round(performance.now() - t0),
  };
  const init = await request('initialize', {
    clientInfo: { name: clientName, title: null, version: clientVersion },
    capabilities: { experimentalApi: false },
  });
  handle.initMs = handle.elapsedMs();
  if (init.result) {
    handle.notify('initialized');
    return { ...handle, ok: true, init: init.result };
  }
  let error;
  if (init.__timeout) error = { class: 'network', detail: `initialize timed out after ${timeoutMs} ms` };
  else if (init.__exited) {
    error = spawnError
      ? { class: 'unsupported', detail: `cannot spawn codex: ${spawnError.code || spawnError.name}` }
      : { class: 'unknown', detail: `app-server exited before initialize (code ${exited && exited.code}): ${redactString(stderrTail).slice(-300)}` };
  } else error = { class: 'unknown', detail: `initialize: [${init.error && init.error.code}] ${redactString((init.error && init.error.message) || '')}`.slice(0, 400) };
  return { ...handle, ok: false, error };
}

/** (Windows only) working set / peak / CPU of a process and all of its descendants. */
export function measureProcessTree(pid) {
  if (process.platform !== 'win32' || !pid) return Promise.resolve(null);
  const script = `$all = Get-CimInstance Win32_Process | Select-Object ProcessId,ParentProcessId,Name,CommandLine; ` +
    `$ids = @(${Number(pid)}); $changed = $true; while ($changed) { $changed = $false; foreach ($p in $all) { if (($ids -contains $p.ParentProcessId) -and -not ($ids -contains $p.ProcessId)) { $ids += $p.ProcessId; $changed = $true } } }; ` +
    `$r = foreach ($i in $ids) { $g = Get-Process -Id $i -ErrorAction SilentlyContinue; if ($g) { [pscustomobject]@{ name = $g.ProcessName; root = ($i -eq ${Number(pid)}); wsMB = [math]::Round($g.WorkingSet64/1MB,1); peakWsMB = [math]::Round($g.PeakWorkingSet64/1MB,1); privateMB = [math]::Round($g.PrivateMemorySize64/1MB,1); threads = $g.Threads.Count; cpuSec = [math]::Round($g.CPU,2); cmd = (($all | Where-Object { $_.ProcessId -eq $i }).CommandLine) } } }; ` +
    `ConvertTo-Json -Compress -InputObject @($r)`;
  return new Promise((resolve) => {
    execFile('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', script], { windowsHide: true, timeout: 15000 }, (err, stdout) => {
      if (err) return resolve(null);
      try {
        const rows = JSON.parse(String(stdout).trim());
        for (const r of rows) r.cmd = r.root ? undefined : redactString(String(r.cmd || '')).slice(0, 200);
        resolve(rows);
      } catch { resolve(null); }
    });
  });
}
