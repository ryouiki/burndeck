#!/usr/bin/env node
// burndeck probe — Codex, UNOFFICIAL fallback (file scraping, zero network, zero processes).
// Reads the most recent `token_count` event that carries `rate_limits` from
//   $CODEX_HOME/sessions/**/rollout-*.jsonl
// strictly read-only. The value is only as fresh as the last Codex turn made ON THIS MACHINE, so
// `asOf` is the event's own timestamp (not "now") and `debug.staleSeconds` says how old it is.
//
// Usage: node probe-rollout.mjs [--candidates 5] [--max-scan-mb 16] [--raw-out <file>] [--verbose]
//   --verbose  add latencyMs / extra / debug (staleSeconds ...) and per-window limitId / rolledOver
// Env:   CODEX_HOME (optional; default ~/.codex)
import { closeSync, fstatSync, openSync, readdirSync, readSync, statSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { classifyWindow, clampPercent, codexHome, describeDuration, emptyResult, epochToIso, redact, redactString, toNormalised } from './lib.mjs';

const args = process.argv.slice(2);
const opt = (n, d) => { const i = args.indexOf(n); return i >= 0 && args[i + 1] ? args[i + 1] : d; };
const CANDIDATES = Number(opt('--candidates', '5'));
const MAX_SCAN = Number(opt('--max-scan-mb', '16')) * 1024 * 1024;
const RAW_OUT = opt('--raw-out', null);
const CHUNK = 256 * 1024;

const t0 = performance.now();
const result = emptyResult('unofficial', 'codex rollout log: last token_count.rate_limits');
const debug = { rolloutFiles: 0, compressedSkipped: 0, candidatesScanned: 0, bytesScanned: 0, timingsMs: {} };

/** All uncompressed rollout files, newest mtime first. (.jsonl.zst are idle/old by construction and skipped.) */
function listRollouts(root) {
  const out = [];
  const walk = (dir, depth) => {
    let entries;
    try { entries = readdirSync(dir, { withFileTypes: true }); } catch { return; }
    for (const e of entries) {
      const p = join(dir, e.name);
      if (e.isDirectory()) { if (depth < 6) walk(p, depth + 1); continue; }
      if (!e.name.startsWith('rollout-')) continue;
      if (e.name.endsWith('.jsonl.zst')) { debug.compressedSkipped++; continue; }
      if (!e.name.endsWith('.jsonl')) continue;
      try { const st = statSync(p); out.push({ path: p, mtimeMs: st.mtimeMs, size: st.size }); } catch { /* raced with Codex */ }
    }
  };
  walk(root, 0);
  out.sort((a, b) => b.mtimeMs - a.mtimeMs);
  return out;
}

/** Yield the lines of a file from the END, without reading the whole file. */
function* linesBackward(fd, size, maxBytes) {
  let pos = size;
  let tail = Buffer.alloc(0);
  let scanned = 0;
  while (pos > 0 && scanned < maxBytes) {
    const n = Math.min(CHUNK, pos);
    pos -= n;
    const b = Buffer.allocUnsafe(n);
    const got = readSync(fd, b, 0, n, pos);
    scanned += got;
    debug.bytesScanned += got;
    const buf = tail.length ? Buffer.concat([b.subarray(0, got), tail]) : b.subarray(0, got);
    let end = buf.length;
    while (end > 0) {
      const i = buf.lastIndexOf(10, end - 1);
      if (i < 0) break;
      if (end - i - 1 > 0) yield buf.subarray(i + 1, end);
      end = i;
    }
    tail = buf.subarray(0, end);
  }
  if (pos === 0 && tail.length) yield tail;
}

const NEEDLE_A = Buffer.from('"token_count"');
const NEEDLE_B = Buffer.from('"rate_limits":{');

/** Newest token_count event with a non-null rate_limits in one file (tail scan), or null. */
function lastRateLimitEvent(file) {
  let fd;
  try { fd = openSync(file.path, 'r'); } catch { return null; }
  try {
    const size = fstatSync(fd).size;
    for (const line of linesBackward(fd, size, MAX_SCAN)) {
      if (!line.includes(NEEDLE_A) || !line.includes(NEEDLE_B)) continue;
      let j;
      try { j = JSON.parse(line.toString('utf8')); } catch { continue; } // partial line while Codex is writing
      const p = j && j.payload;
      if (j.type === 'event_msg' && p && p.type === 'token_count' && p.rate_limits && typeof p.rate_limits === 'object') {
        return { timestamp: j.timestamp || null, rateLimits: p.rate_limits };
      }
    }
  } catch { /* unreadable -> treat as no event */ } finally { try { closeSync(fd); } catch { /* ignore */ } }
  return null;
}

/** rollout RateLimitSnapshot (snake_case) -> normalised windows. */
export function normaliseRollout(rl) {
  const windows = [];
  const id = rl.limit_id || 'codex';
  const bucketName = rl.limit_name || id;
  for (const slot of ['primary', 'secondary']) { // iterated only; the kind comes from window_minutes
    const w = rl[slot];
    if (!w || typeof w !== 'object') continue;
    const mins = typeof w.window_minutes === 'number' ? w.window_minutes : null;
    const kind = classifyWindow(mins);
    const resetsAt = epochToIso(w.resets_at); // unix SECONDS
    let used = clampPercent(w.used_percent);
    const rolledOver = !!(resetsAt && Date.parse(resetsAt) <= Date.now());
    // The logged window has ended since the snapshot was written. Usage in the new window is unknown
    // (this file only sees turns made on THIS machine), so the percentage is null, never an invented 0.
    if (rolledOver) used = null;
    const kindLabel = kind === 'other' ? describeDuration(mins) : kind;
    windows.push({ kind, label: id === 'codex' ? `Codex ${kindLabel}` : `${bucketName} ${kindLabel}`, windowMinutes: mins, usedPercent: used, resetsAt: rolledOver ? null : resetsAt, limitId: id, rolledOver });
  }
  return { plan: rl.plan_type || null, windows };
}

function main() {
  const root = join(codexHome(), 'sessions');
  try { statSync(root); } catch { result.error = { class: 'unsupported', detail: 'no sessions directory under CODEX_HOME (Codex never ran here?)' }; return; }
  const files = listRollouts(root);
  debug.rolloutFiles = files.length;
  debug.timingsMs.listed = Math.round(performance.now() - t0);
  if (files.length === 0) { result.error = { class: 'unsupported', detail: 'no uncompressed rollout-*.jsonl files found' }; return; }

  // Several candidates: the newest-mtime file may be a session that never received a rate-limit snapshot.
  let best = null;
  for (const f of files.slice(0, Math.max(1, CANDIDATES))) {
    debug.candidatesScanned++;
    const ev = lastRateLimitEvent(f);
    if (!ev) continue;
    const ts = Date.parse(ev.timestamp || '') || f.mtimeMs;
    if (!best || ts > best.ts) best = { ts, ev, fileMtimeMs: f.mtimeMs, fileSize: f.size };
  }
  if (!best) { result.error = { class: 'parse', detail: `no token_count event with rate_limits in the ${debug.candidatesScanned} newest rollout file(s)` }; return; }

  const n = normaliseRollout(best.ev.rateLimits);
  result.plan = n.plan;
  result.windows = n.windows;
  result.asOf = new Date(best.ts).toISOString();
  result.ok = true;
  const c = best.ev.rateLimits.credits;
  result.extra = {
    credits: c ? { hasCredits: !!c.has_credits, unlimited: !!c.unlimited, balance: c.balance ?? null } : null,
    rateLimitReachedType: best.ev.rateLimits.rate_limit_reached_type ?? null,
  };
  debug.staleSeconds = Math.round((Date.now() - best.ts) / 1000);
  debug.sourceFileSizeBytes = best.fileSize;
  if (RAW_OUT) {
    try {
      writeFileSync(RAW_OUT, JSON.stringify(redact({
        _comment: 'one line of $CODEX_HOME/sessions/YYYY/MM/DD/rollout-<local-timestamp>-<uuid>.jsonl; payload.info (token counters) omitted',
        timestamp: best.ev.timestamp, type: 'event_msg', payload: { type: 'token_count', info: '<omitted>', rate_limits: best.ev.rateLimits },
      }), null, 2) + '\n');
    } catch { /* ignore */ }
  }
}

const isMain = process.argv[1] && import.meta.url.toLowerCase().endsWith(process.argv[1].replace(/\\/g, '/').split('/').pop().toLowerCase());
if (isMain) {
  try { main(); } catch (e) { result.ok = false; result.error = { class: 'unknown', detail: redactString(String((e && e.message) || e)).slice(0, 300) }; }
  result.ok = result.ok && !result.error;
  debug.timingsMs.total = Math.round(performance.now() - t0);
  result.latencyMs = debug.timingsMs.total;
  result.debug = debug;
  process.stdout.write(JSON.stringify(toNormalised(result)) + '\n');
}
