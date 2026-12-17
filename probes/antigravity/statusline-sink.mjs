#!/usr/bin/env node
// burndeck probe — Google Antigravity quota via the OFFICIAL, documented `statusLine` callback.
//
//   source : official  (documented: https://antigravity.google/docs/cli/statusline )
//   method : agy runs this script (`cmd /c` on Windows, `sh -c` elsewhere) on every agent-state change
//            of an INTERACTIVE session and pipes the session JSON to stdin. Push-based: no polling,
//            no network call and no credential access by the widget.
//
// The owner must opt in by adding this to ~/.gemini/antigravity-cli/settings.json THEMSELVES
// (this probe never edits that file):
//   "statusLine": { "type": "command",
//                   "command": "node <repo>\\probes\\antigravity\\statusline-sink.mjs",
//                   "stack_with_default": true }
//
// Modes
//   (default, when launched by agy)  writes the normalised snapshot atomically to
//        $BURNDECK_STATUSLINE_OUT (if set) and prints NOTHING, so the built-in status line stays as is.
//   --print                          prints the normalised JSON object on stdout (for testing).
//   BURNDECK_STATUSLINE_RAW=<file>   also writes the raw payload with identifying values replaced.
//
// Zero dependencies, Node >= 18, ESM. Must finish well inside agy's 5 s limit.

import { writeFileSync, renameSync } from 'node:fs';

const PRINT = process.argv.includes('--print');

function sanitize(text) {
  return String(text ?? '')
    .replace(/[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}/g, '<email>')
    .replace(/[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/gi, '<uuid>')
    .replace(/[A-Za-z0-9_\-.]{40,}/g, '<redacted>');
}

const KEY_PLACEHOLDER = {
  email: '<email>', session_id: '<uuid>', conversation_id: '<uuid>', conversation_title: '<title>',
  cwd: '<path>', transcript_path: '<path>', current_dir: '<path>', project_dir: '<path>',
};

function redact(value, key) {
  if (key && key in KEY_PLACEHOLDER && value != null) return KEY_PLACEHOLDER[key];
  if (Array.isArray(value)) return value.map((v) => redact(v));
  if (value && typeof value === 'object') {
    return Object.fromEntries(Object.entries(value).map(([k, v]) => [k, redact(v, k)]));
  }
  return typeof value === 'string' ? sanitize(value) : value;
}

function minutesFromId(id) {
  const t = String(id || '').toLowerCase();
  let m = t.match(/(?:^|[^a-z0-9])(\d+)\s*h(?:$|[^a-z])/);
  if (m) return Number(m[1]) * 60;
  m = t.match(/(?:^|[^a-z0-9])(\d+)\s*d(?:$|[^a-z])/);
  if (m) return Number(m[1]) * 1440;
  if (/week/.test(t)) return 10080;
  if (/month/.test(t)) return 43200;
  if (/dai?ly/.test(t)) return 1440;
  return null;
}

function kindOf(minutes) {
  if (minutes === 300) return '5h';
  if (minutes === 10080) return 'weekly';
  if (minutes !== null && minutes >= 40320 && minutes <= 44640) return 'monthly';
  return 'other';
}

// Bucket-id prefixes observed in `agy usage --json` on 2026-12-18 (agy 1.5.32).
const GROUP_LABEL = { gemini: 'Gemini Models', '3p': 'Claude and GPT models' };

function normalise(payload) {
  const nowMs = Date.now();
  const result = {
    provider: 'antigravity', source: 'official', method: 'agy statusLine callback',
    ok: false, plan: null, windows: [], asOf: new Date(nowMs).toISOString(), error: null,
  };
  if (!payload || typeof payload !== 'object') {
    result.error = { class: 'parse', detail: 'statusLine payload is not a JSON object' };
    return result;
  }
  if (typeof payload.plan_tier === 'string' && payload.plan_tier) result.plan = payload.plan_tier;
  const quota = payload.quota && typeof payload.quota === 'object' ? payload.quota : null;
  if (!quota || Object.keys(quota).length === 0) {
    result.error = { class: 'unsupported', detail: 'statusLine payload has no quota buckets (not loaded yet, or plan without metered buckets)' };
    return result;
  }
  for (const [id, b] of Object.entries(quota)) {
    if (!b || typeof b !== 'object') continue;
    const minutes = minutesFromId(id);
    let usedPercent = null;
    if (b.disabled !== true && typeof b.remaining_fraction === 'number' && Number.isFinite(b.remaining_fraction)) {
      usedPercent = Math.round(Math.min(100, Math.max(0, (1 - b.remaining_fraction) * 100)) * 100) / 100;
    }
    let resetsAt = null;
    const t = typeof b.reset_time === 'string' ? Date.parse(b.reset_time) : NaN;
    if (!Number.isNaN(t)) {
      // An untouched bucket reports "now + window length": not a real reset moment (seen with `agy usage`).
      const sliding = usedPercent === 0 && minutes !== null && Math.abs(t - (nowMs + minutes * 60_000)) < 3 * 60_000;
      if (!sliding) resetsAt = new Date(t).toISOString();
    }
    const prefix = id.replace(/-[^-]*$/, '');
    const kind = kindOf(minutes);
    let label = `${GROUP_LABEL[prefix] || prefix} / ${kind === 'other' ? id : kind}`;
    if (b.disabled === true) label += ' (disabled)';
    else if (usedPercent === null && typeof b.remaining_amount === 'number') label += ` (${b.remaining_amount} remaining)`;
    result.windows.push({ kind, label, windowMinutes: minutes, usedPercent, resetsAt });
  }
  result.ok = result.windows.length > 0;
  if (!result.ok) result.error = { class: 'parse', detail: 'no usable quota buckets in statusLine payload' };
  return result;
}

function writeAtomic(file, text) {
  const tmp = `${file}.${process.pid}.tmp`;
  writeFileSync(tmp, text, 'utf8');
  renameSync(tmp, file);
}

let raw = '';
process.stdin.setEncoding('utf8');
process.stdin.on('data', (d) => { if (raw.length < 1024 * 1024) raw += d; });
process.stdin.on('end', () => {
  let payload = null;
  try { payload = JSON.parse(raw); } catch { payload = null; }
  const result = normalise(payload);
  try {
    if (process.env.BURNDECK_STATUSLINE_RAW && payload) {
      writeAtomic(process.env.BURNDECK_STATUSLINE_RAW, JSON.stringify(redact(payload), null, 2) + '\n');
    }
    if (process.env.BURNDECK_STATUSLINE_OUT) {
      writeAtomic(process.env.BURNDECK_STATUSLINE_OUT, JSON.stringify(result, null, 2) + '\n');
    }
  } catch { /* never break the user's status line */ }
  if (PRINT) process.stdout.write(JSON.stringify(result, null, 2) + '\n');
  // otherwise print nothing: an empty output keeps/clears the custom line and exit code 0 is not a "failure".
});
