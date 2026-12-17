#!/usr/bin/env node
// OFFICIAL / documented, but it SPENDS QUOTA: one real model turn in headless mode, read the
// `rate_limit_event` the CLI puts on the stream-json output
// (Agent SDK reference: SDKRateLimitEvent { type: "rate_limit_event", rate_limit_info: { status,
//  resetsAt?, utilization?, ... } }; Python reference adds rate_limit_type / overage_* and says the
//  event is "emitted when rate limit status changes").
//
//   !! A ping is a real request. It consumes subscription usage and, when no 5-hour window is open,
//   !! it STARTS one. Never poll with this. Manual "refresh now" button only.
//
// STATUS 2026-12-18: the success path was NOT run live (see NOTES.md). Verified here: the
// logged-out path and the parser against a fixture built from the documented type.
//
// usage: node headless-ping.mjs [--config-dir <dir>] [--from-file <ndjson>] [--i-know-this-spends-quota]
//                               [--verbose] [--allow-cli-refresh]
import { readFileSync, mkdirSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { result, fail, runClaude, parseNdjson, kindFromMinutes, isoFromEpochSeconds, clampPercent, scrubString, emit, refuseIfCliWouldRefresh } from './lib.mjs';

const METHOD = 'claude -p (1 haiku turn) --output-format stream-json -> rate_limit_event';
const argv = process.argv.slice(2);
const opt = (n) => { const i = argv.indexOf(n); return i >= 0 ? argv[i + 1] : null; };
const configDir = opt('--config-dir');
const fromFile = opt('--from-file');

let events, r = { code: 0, ms: 0, stderr: '' };
if (fromFile) {
  events = parseNdjson(readFileSync(fromFile, 'utf8'));
} else {
  if (!argv.includes('--i-know-this-spends-quota')) {
    await emit(fail(METHOD, 'unsupported', 'refusing to run: pass --i-know-this-spends-quota (a ping uses quota and can start a 5-hour window)'));
    process.exit(0);
  }
  const refusal = refuseIfCliWouldRefresh(METHOD, configDir);
  if (refusal) { await emit(refusal); process.exit(0); }
  const here = path.dirname(fileURLToPath(import.meta.url));
  const cwd = path.join(here, 'test-out', 'empty-cwd');
  mkdirSync(cwd, { recursive: true });
  r = await runClaude([
    '-p', 'ok',
    '--output-format', 'stream-json', '--verbose',
    '--model', 'haiku',
    '--no-session-persistence', '--safe-mode', '--strict-mcp-config', '--tools', '',
    '--system-prompt', 'Reply with the single word: ok',
  ], { configDir, timeoutMs: 90_000, cwd });
  events = parseNdjson(r.stdout);
}
emit(normalise(events, r));

function minutesForType(t) {
  const s = `${t ?? ''}`.toLowerCase();
  if (s === 'five_hour') return 300;
  if (s.startsWith('seven_day')) return 7 * 1440;
  return null;
}

function normalise(events, r) {
  if (r.notFound) return fail(METHOD, 'unsupported', 'claude CLI not found on PATH');
  if (r.timedOut) return fail(METHOD, 'network', `no result within ${r.ms} ms (child killed)`);
  const res = events.findLast((e) => e.type === 'result') ?? null;
  const init = events.find((e) => e.type === 'system' && e.subtype === 'init') ?? null;
  const rl = events.filter((e) => e.type === 'rate_limit_event' && e.rate_limit_info && typeof e.rate_limit_info === 'object');
  const diag = {
    latencyMs: r.ms, exitCode: r.code,
    modelTurns: res?.num_turns ?? null, costUsd: res?.total_cost_usd ?? null,
    rateLimitEvents: rl.length,
    rateLimitInfoKeys: [...new Set(rl.flatMap((e) => Object.keys(e.rate_limit_info)))],
    statuses: rl.map((e) => e.rate_limit_info.status ?? null),
  };
  if (!events.length) return fail(METHOD, 'parse', `exit ${r.code}; no JSON events; stderr: ${scrubString(r.stderr).slice(0, 160)}`, diag);

  if (!rl.length) {
    const text = `${res?.result ?? ''} ${(res?.errors ?? []).join(' ')}`;
    if (init?.apiKeySource === 'none' || /not logged in|\/login/i.test(text)) return fail(METHOD, 'signin', scrubString(text).trim().slice(0, 160) || 'not logged in', diag);
    if (res?.is_error) return fail(METHOD, /429|rate.?limit|hit your/i.test(text) ? 'ratelimited' : 'unknown', scrubString(text).trim().slice(0, 160), diag);
    return fail(METHOD, 'unsupported', 'turn succeeded but the stream carried no rate_limit_event (docs: emitted when the status changes; API-key logins have none)', diag);
  }

  // One event describes ONE window (rate_limit_type). Keep the newest event per window type.
  const byType = new Map();
  for (const e of rl) byType.set(e.rate_limit_info.rateLimitType ?? e.rate_limit_info.rate_limit_type ?? 'unknown', e.rate_limit_info);
  const windows = [...byType.entries()].map(([type, info]) => {
    const windowMinutes = minutesForType(type);
    const util = typeof info.utilization === 'number' ? info.utilization : null;   // documented as a 0.0-1.0 fraction
    return {
      kind: kindFromMinutes(windowMinutes),
      label: type,
      windowMinutes,
      usedPercent: util == null ? (info.status === 'rejected' ? 100 : null) : clampPercent(util <= 1 ? util * 100 : util),
      resetsAt: isoFromEpochSeconds(info.resetsAt ?? info.resets_at),
      status: info.status ?? null,
    };
  });
  return result(METHOD, { ok: true, plan: null, windows, ...diag });
}
