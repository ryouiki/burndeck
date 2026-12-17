#!/usr/bin/env node
// OFFICIAL collector, read side: turns a snapshot written by statusline-capture.mjs into the
// normalised burndeck JSON. One local file read; no process spawn, no network, no credential.
//
// usage: node statusline-snapshot.mjs --label <account> [--dir <snapshot dir>] [--now <ISO time>] [--verbose]
//   --verbose  add ageSeconds / account / claudeCodeVersion and per-window capturedAt / rolledOverSinceCapture
//   --dir   default: %LOCALAPPDATA%\burndeck\claude  (BURNDECK_CLAUDE_SNAPSHOT_DIR overrides)
//   --now   pretend "now" is this instant (tests only)
import { readFileSync } from 'node:fs';
import path from 'node:path';
import os from 'node:os';
import { result, fail, kindFromMinutes, isoFromEpochSeconds, clampPercent, emit } from './lib.mjs';

const METHOD = 'statusline stdin capture (rate_limits) -> snapshot file';
const argv = process.argv.slice(2);
const opt = (n) => { const i = argv.indexOf(n); return i >= 0 ? argv[i + 1] : null; };
const label = (opt('--label') || 'default').replace(/[^A-Za-z0-9._-]/g, '_');
const dir = opt('--dir') || process.env.BURNDECK_CLAUDE_SNAPSHOT_DIR || defaultDir();
const nowMs = opt('--now') ? Date.parse(opt('--now')) : Date.now();

emit(read());

function defaultDir() {
  if (process.platform === 'win32') {
    return path.join(process.env.LOCALAPPDATA || path.join(os.homedir(), 'AppData', 'Local'), 'burndeck', 'claude');
  }
  return path.join(process.env.XDG_STATE_HOME || path.join(os.homedir(), '.local', 'state'), 'burndeck', 'claude');
}

// Field name -> window length. The statusline contract names the windows by their duration
// (five_hour, seven_day) and gives spend_limit an explicit `period`, so the length comes from the
// field's meaning, never from the order in which fields appear.
function minutesFor(name, w) {
  if (name === 'five_hour') return 300;
  if (name === 'seven_day') return 7 * 1440;
  if (name === 'spend_limit') return { daily: 1440, weekly: 7 * 1440, monthly: 30 * 1440 }[w.period] ?? null;
  const m = /^(\d+|one|five|seven|thirty)_(hour|day)/.exec(name);
  if (m) {
    const n = { one: 1, five: 5, seven: 7, thirty: 30 }[m[1]] ?? Number(m[1]);
    return n * (m[2] === 'hour' ? 60 : 1440);
  }
  return null;
}

function read() {
  const file = path.join(dir, `${label}.json`);
  let text;
  try { text = readFileSync(file, 'utf8'); } catch (e) {
    if (e.code === 'ENOENT') {
      return fail(METHOD, 'unknown', 'no snapshot yet: statusline hook not installed for this account, or no interactive session has run since');
    }
    return fail(METHOD, 'unknown', `cannot read snapshot (${e.code})`);
  }
  let snap;
  try { snap = JSON.parse(text); } catch { return fail(METHOD, 'parse', 'snapshot is not valid JSON (half-written file should be impossible: writes are atomic)'); }
  if (!snap || snap.schema !== 1) return fail(METHOD, 'parse', `unknown snapshot schema ${snap?.schema}`);

  if (!snap.rate_limits || !Object.keys(snap.rate_limits).length) {
    // The hook ran but Claude Code has not handed over any window. Documented reasons: no API response
    // yet in that session, or the login is not a Pro/Max/Ultra subscription (API key, Team/Enterprise ...).
    return fail(METHOD, 'unsupported', 'statusline ran but stdin carried no rate_limits (no API response yet, or not a Pro/Max/Ultra login)', {
      asOf: snap.writtenAt ?? new Date(nowMs).toISOString(),
    });
  }

  const nowS = Math.floor(nowMs / 1000);
  const windows = [];
  for (const [name, w] of Object.entries(snap.rate_limits)) {
    const windowMinutes = minutesFor(name, w);
    const expired = typeof w.resets_at === 'number' && w.resets_at <= nowS;
    windows.push({
      kind: kindFromMinutes(windowMinutes),
      label: name,
      windowMinutes,
      // After the stored reset time the old percentage is meaningless: the window has rolled over. What has
      // been used since is UNKNOWN (the same account may be used on other PCs / web / desktop app), so the
      // value is null, never an invented 0. The UI may show "reset (estimated)" from rolledOverSinceCapture.
      usedPercent: expired ? null : clampPercent(w.used_percentage),
      resetsAt: expired ? null : isoFromEpochSeconds(w.resets_at),
      capturedAt: w.captured_at ?? null,
      ...(expired ? { rolledOverSinceCapture: true } : {}),
    });
  }
  // stable order for display: shortest window first, unknown lengths last
  windows.sort((a, b) => (a.windowMinutes ?? Infinity) - (b.windowMinutes ?? Infinity));

  const asOf = snap.capturedAt ?? snap.writtenAt ?? null;
  return result(METHOD, {
    ok: true,
    plan: null, // the statusline JSON has no plan field; join with auth-status.mjs (subscriptionType)
    windows,
    asOf: asOf ?? new Date(nowMs).toISOString(),
    ageSeconds: asOf ? Math.max(0, Math.round((nowMs - Date.parse(asOf)) / 1000)) : null,
    account: snap.account ?? label,
    claudeCodeVersion: snap.source?.claudeCodeVersion ?? null,
  });
}
