#!/usr/bin/env node
// Spike helper (NOT a collector): keeps ONE `codex app-server` child alive for a while to measure
//   - cold vs warm latency of account/rateLimits/read
//   - idle memory / CPU of a long-lived child (Windows)
//   - which notifications arrive unprompted (e.g. account/rateLimits/updated)
// Performs exactly two rate-limit reads and one account/read. Prints a JSON report (redacted).
//
// Usage: node spike-longlived.mjs [--hold-ms 60000] [--raw-out <file>]
import { writeFileSync } from 'node:fs';
import { measureProcessTree, redact, resolveCodexExe, startAppServer } from './lib.mjs';

const args = process.argv.slice(2);
const opt = (n, d) => { const i = args.indexOf(n); return i >= 0 && args[i + 1] ? args[i + 1] : d; };
const HOLD_MS = Number(opt('--hold-ms', '60000'));
const RAW_OUT = opt('--raw-out', null);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const slim = (rows) => (rows || []).map((r) => ({ name: r.name, root: r.root, wsMB: r.wsMB, peakWsMB: r.peakWsMB, privateMB: r.privateMB, threads: r.threads, cpuSec: r.cpuSec, cmd: r.cmd }));

const report = { ok: false, timingsMs: {}, memory: {}, notifications: [], shutdown: null };
const raw = {};
const exe = resolveCodexExe();
if (!exe.path) { console.log(JSON.stringify({ ok: false, error: 'codex executable not found' })); process.exit(0); }

const srv = await startAppServer({ exePath: exe.path, timeoutMs: 20000 });
report.timingsMs.initialize = srv.initMs;
try {
  if (!srv.ok) { report.error = srv.error; } else {
    let t = performance.now();
    const cold = await srv.request('account/rateLimits/read', { excludeResetCreditDetails: true });
    report.timingsMs.rateLimitsCold = Math.round(performance.now() - t);
    report.timingsMs.spawnToFirstAnswer = srv.elapsedMs();
    raw.rateLimitsCold = cold.result ?? { __error: cold.error ?? cold };

    t = performance.now();
    const acct = await srv.request('account/read', { refreshToken: false });
    report.timingsMs.accountRead = Math.round(performance.now() - t);
    raw.accountRead = acct.result ?? { __error: acct.error ?? acct };

    report.memory.afterFirstRead = slim(await measureProcessTree(srv.pid));
    await sleep(HOLD_MS);
    report.memory.afterHold = slim(await measureProcessTree(srv.pid));
    report.heldMs = srv.elapsedMs();

    t = performance.now();
    const warm = await srv.request('account/rateLimits/read', {}); // no excludeResetCreditDetails -> detail rows
    report.timingsMs.rateLimitsWarmWithDetails = Math.round(performance.now() - t);
    raw.rateLimitsWarmWithDetails = warm.result ?? { __error: warm.error ?? warm };
    report.ok = !!(cold.result && warm.result);
  }
} finally {
  report.shutdown = await srv.stop();
  report.notifications = srv.notifications.map((n) => ({ atMs: n.atMs, method: n.method }));
  raw.notifications = srv.notifications;
  raw.serverRequestMethods = srv.serverRequests.map((r) => r.method);
  raw.stderrTail = srv.stderrTail();
}
if (RAW_OUT) { try { writeFileSync(RAW_OUT, JSON.stringify(redact(raw), null, 2) + '\n'); } catch { /* ignore */ } }
console.log(JSON.stringify(redact(report), null, 1));
