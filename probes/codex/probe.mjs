#!/usr/bin/env node
// burndeck probe — Codex, OFFICIAL path (default collector).
// Spawns `codex app-server` (stdio, newline-delimited JSON-RPC), performs ONE account/rateLimits/read
// and prints one normalised JSON object. The probe never opens auth.json and never sees a token:
// the official binary does all authentication (and, when it decides to, its own token refresh).
//
// Usage:  node probe.mjs [--timeout-ms 20000] [--with-account] [--detail] [--measure] [--verbose]
//                        [--client-name usage-probe] [--raw-out <file>]
//   --verbose       add latencyMs / extra / debug and per-window limitId (default output is exactly the normalised shape)
//   --with-account  also call account/read {refreshToken:false} (plan/identity for labelling; ~1 s slower)
//   --detail        omit excludeResetCreditDetails (backend also returns reset-credit detail rows)
//   --measure       (Windows) sample working set / peak / CPU of the child tree right before it is stopped
//   --client-name   clientInfo.name; NOTE the app-server forwards it to OpenAI as the User-Agent originator
//   --raw-out       write the REDACTED raw responses to this file (source of sample.redacted.json)
// Env:    BURNDECK_CODEX_BIN  full path of the codex executable (optional)
//         CODEX_HOME          which Codex home/account to read (optional; default ~/.codex)
import { writeFileSync } from 'node:fs';
import {
  classifyWindow, clampPercent, describeDuration, emptyResult, epochToIso, measureProcessTree,
  redact, redactString, resolveCodexExe, startAppServer, toNormalised,
} from './lib.mjs';

const args = process.argv.slice(2);
const flag = (n) => args.includes(n);
const opt = (n, d) => { const i = args.indexOf(n); return i >= 0 && args[i + 1] ? args[i + 1] : d; };
const TIMEOUT_MS = Number(opt('--timeout-ms', '20000'));
const RAW_OUT = opt('--raw-out', null);

const result = emptyResult('official', 'codex app-server: account/rateLimits/read');
const raw = { initialize: null, accountRead: null, rateLimitsRead: null, notifications: [], serverRequestMethods: [], stderrTail: null };
const debug = { exe: null, timingsMs: {}, child: null, shutdown: null };

/** Map a JSON-RPC error from the app-server to the widget's error classes. */
export function classifyRpcError(err) {
  const code = err && err.code;
  const m = String((err && err.message) || '').toLowerCase();
  if (/refresh token|token (is |has )?expired|token_expired|reused|invalidated|log ?in again|sign ?in again/.test(m)) return 'expired';
  if (/not logged in|login required|authentication required|unauthori[sz]ed|\b401\b|chatgpt auth|codex account authentication/.test(m)) return 'signin';
  if (/\b429\b|too many requests|rate.?limited/.test(m)) return 'ratelimited';
  if (code === -32601 || /method not found|unknown method|unknown variant|not supported|unsupported/.test(m)) return 'unsupported';
  if (/timed? ?out|dns|connect|network|socket|tls|certificate|error sending request|\b5\d\d\b|\b403\b/.test(m)) return 'network';
  return 'unknown';
}

/** GetAccountRateLimitsResponse (+ optional GetAccountResponse) -> normalised windows. */
export function normalise(rl, account) {
  const windows = [];
  const buckets = [];
  const byId = rl && rl.rateLimitsByLimitId && typeof rl.rateLimitsByLimitId === 'object' ? rl.rateLimitsByLimitId : null;
  if (byId && Object.keys(byId).length > 0) for (const [id, snap] of Object.entries(byId)) buckets.push({ id, snap });
  else if (rl && rl.rateLimits) buckets.push({ id: rl.rateLimits.limitId || 'codex', snap: rl.rateLimits });

  for (const { id, snap } of buckets) {
    if (!snap || typeof snap !== 'object') continue;
    const bucketName = snap.limitName || snap.limitId || id;
    for (const slot of ['primary', 'secondary']) { // slot is only iterated, never used to decide the kind
      const w = snap[slot];
      if (!w || typeof w !== 'object') continue;
      const mins = typeof w.windowDurationMins === 'number' ? w.windowDurationMins : null;
      const kind = classifyWindow(mins);
      const resetsAt = epochToIso(w.resetsAt); // unix SECONDS on the wire
      let used = clampPercent(w.usedPercent);
      // A reset time in the past means this reading belongs to a finished window. What has been used since
      // is unknown (other machines, cloud tasks), so report null rather than inventing 0.
      if (resetsAt && Date.parse(resetsAt) <= Date.now()) used = null;
      const kindLabel = kind === 'other' ? describeDuration(mins) : kind;
      windows.push({ kind, label: id === 'codex' ? `Codex ${kindLabel}` : `${bucketName} ${kindLabel}`, windowMinutes: mins, usedPercent: used, resetsAt, limitId: id });
    }
  }
  const main = (rl && rl.rateLimits) || {};
  const acct = account && account.account ? account.account : null;
  return {
    plan: (acct && acct.planType) || main.planType || null,
    windows,
    extra: {
      accountType: acct ? acct.type : null,
      hasEmailForLabel: !!(acct && acct.email), // the value itself is never printed by the probe
      credits: main.credits ? { hasCredits: !!main.credits.hasCredits, unlimited: !!main.credits.unlimited, balance: main.credits.balance ?? null } : null,
      rateLimitReachedType: main.rateLimitReachedType ?? null,
      ordinaryUsageAllowed: rl ? rl.ordinaryUsageAllowed ?? null : null,
      resetCreditsAvailable: rl && rl.rateLimitResetCredits ? rl.rateLimitResetCredits.availableCount ?? null : null,
      bucketIds: buckets.map((b) => b.id),
    },
  };
}

async function main() {
  const exe = resolveCodexExe();
  debug.exe = { found: !!exe.path, via: exe.via, path: exe.path ? redactString(exe.path) : null };
  if (!exe.path) { result.error = { class: 'unsupported', detail: 'codex executable not found (set BURNDECK_CODEX_BIN)' }; return; }

  // --disable <feature> (repeatable) is passed through to `codex app-server --disable <feature>`.
  const extraArgs = [];
  args.forEach((a, i) => { if (a === '--disable' && args[i + 1]) extraArgs.push('--disable', args[i + 1]); });
  const srv = await startAppServer({ exePath: exe.path, clientName: opt('--client-name', 'usage-probe'), timeoutMs: TIMEOUT_MS, extraArgs });
  debug.timingsMs.initialized = srv.initMs;
  try {
    if (!srv.ok) { result.error = srv.error; return; }
    raw.initialize = srv.init;

    const accountP = flag('--with-account') ? srv.request('account/read', { refreshToken: false }) : null;
    const limits = await srv.request('account/rateLimits/read', flag('--detail') ? {} : { excludeResetCreditDetails: true });
    debug.timingsMs.rateLimits = srv.elapsedMs();
    let account = null;
    if (accountP) {
      const a = await accountP;
      debug.timingsMs.account = srv.elapsedMs();
      if (a.result) { account = a.result; raw.accountRead = a.result; } else if (a.error) raw.accountRead = { __error: a.error };
    }
    if (limits.__timeout) { result.error = { class: 'network', detail: `account/rateLimits/read timed out after ${TIMEOUT_MS} ms` }; return; }
    if (limits.__exited) { result.error = { class: 'unknown', detail: `app-server exited during read: ${srv.stderrTail().slice(-300)}` }; return; }
    if (limits.error) {
      raw.rateLimitsRead = { __error: limits.error };
      let cls = classifyRpcError(limits.error);
      if (cls === 'unknown' && account && account.account === null && account.requiresOpenaiAuth) cls = 'signin';
      result.error = { class: cls, detail: `account/rateLimits/read: [${limits.error.code}] ${redactString(limits.error.message || '')}`.slice(0, 400) };
      if (account) result.plan = normalise(null, account).plan;
      return;
    }
    raw.rateLimitsRead = limits.result;
    try {
      const n = normalise(limits.result, account);
      result.plan = n.plan; result.windows = n.windows; result.extra = n.extra;
      result.ok = true;
    } catch (e) {
      result.error = { class: 'parse', detail: String((e && e.message) || e).slice(0, 200) };
    }
  } finally {
    if (flag('--measure') && srv.pid && !srv.exited()) debug.child = await measureProcessTree(srv.pid);
    debug.shutdown = await srv.stop();
    debug.timingsMs.stopped = srv.elapsedMs();
    debug.notificationMethods = [...new Set(srv.notifications.map((n) => n.method))];
    raw.notifications = srv.notifications;
    raw.serverRequestMethods = srv.serverRequests.map((r) => r.method);
    raw.stderrTail = srv.stderrTail();
  }
}

const isMain = process.argv[1] && import.meta.url.toLowerCase().endsWith(process.argv[1].replace(/\\/g, '/').split('/').pop().toLowerCase());
if (isMain) {
  try { await main(); } catch (e) { result.error = { class: 'unknown', detail: redactString(String((e && e.message) || e)).slice(0, 300) }; }
  result.ok = result.ok && !result.error;
  result.asOf = new Date().toISOString();
  result.latencyMs = debug.timingsMs.rateLimits ?? null;
  result.debug = debug;
  if (RAW_OUT) { try { writeFileSync(RAW_OUT, JSON.stringify(redact(raw), null, 2) + '\n'); } catch { /* ignore */ } }
  process.stdout.write(JSON.stringify(toNormalised(result)) + '\n');
}
