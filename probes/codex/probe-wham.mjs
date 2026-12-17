#!/usr/bin/env node
// burndeck probe — Codex, UNOFFICIAL path (opt-in only): undocumented ChatGPT backend endpoint
//   GET https://chatgpt.com/backend-api/wham/usage
// Reads $CODEX_HOME/auth.json READ-ONLY, uses the access token in-process and sends it ONLY to
// chatgpt.com over HTTPS. Never refreshes, never writes, never prints the token or any identity.
// If the access token is expired the probe makes NO network call and reports class "expired"
// (the fix is to let the official CLI refresh: run codex once / use the official collector).
//
// Usage: node probe-wham.mjs [--timeout-ms 15000] [--raw-out <file>] [--verbose]
//   --verbose  add latencyMs / extra / debug and per-window limitId
// Exactly ONE HTTPS request per run: no retry, no redirect following, no token refresh.
// Env:   CODEX_HOME (optional; default ~/.codex)
import { readFileSync, writeFileSync } from 'node:fs';
import { release, arch } from 'node:os';
import { join } from 'node:path';
import { classifyWindow, clampPercent, codexHome, describeDuration, emptyResult, epochToIso, redact, redactString, toNormalised } from './lib.mjs';

const args = process.argv.slice(2);
const opt = (n, d) => { const i = args.indexOf(n); return i >= 0 && args[i + 1] ? args[i + 1] : d; };
const TIMEOUT_MS = Number(opt('--timeout-ms', '15000'));
const RAW_OUT = opt('--raw-out', null);
const URL_USAGE = 'https://chatgpt.com/backend-api/wham/usage'; // fixed host: the token is never sent anywhere else
// Own name, Codex-like *shape* only (Cloudflare in front of chatgpt.com is reported to reject bare library UAs).
const USER_AGENT = `usage-probe/0.0.1 (${process.platform === 'win32' ? 'Windows' : process.platform} ${release()}; ${arch() === 'x64' ? 'x86_64' : arch()})`;

const result = emptyResult('unofficial', 'GET chatgpt.com/backend-api/wham/usage');
const debug = { timingsMs: {}, http: null };

function jwtExpMs(jwt) {
  try {
    const c = JSON.parse(Buffer.from(String(jwt).split('.')[1], 'base64url').toString('utf8'));
    return typeof c.exp === 'number' ? c.exp * 1000 : null;
  } catch { return null; }
}

function pushWindow(windows, w, bucketId, bucketName) {
  if (!w || typeof w !== 'object') return;
  const mins = typeof w.limit_window_seconds === 'number' ? Math.round(w.limit_window_seconds / 60) : null;
  const kind = classifyWindow(mins); // by duration, never by primary/secondary position
  let resetsAt = epochToIso(w.reset_at); // unix SECONDS
  if (!resetsAt && typeof w.reset_after_seconds === 'number') resetsAt = new Date(Date.now() + w.reset_after_seconds * 1000).toISOString();
  const kindLabel = kind === 'other' ? describeDuration(mins) : kind;
  windows.push({ kind, label: bucketId === 'codex' ? `Codex ${kindLabel}` : `${bucketName} ${kindLabel}`, windowMinutes: mins, usedPercent: clampPercent(w.used_percent), resetsAt, limitId: bucketId });
}

/** wham/usage JSON -> normalised windows. */
export function normaliseWham(body) {
  const windows = [];
  const rl = body && body.rate_limit;
  if (rl && typeof rl === 'object') {
    pushWindow(windows, rl.primary_window, 'codex', 'Codex');
    pushWindow(windows, rl.secondary_window, 'codex', 'Codex');
  }
  for (const extra of Array.isArray(body && body.additional_rate_limits) ? body.additional_rate_limits : []) {
    if (!extra || typeof extra !== 'object') continue;
    const id = String(extra.metered_feature || extra.limit_id || extra.limit_name || 'additional');
    const name = String(extra.limit_name || id);
    const erl = extra.rate_limit;
    if (erl && typeof erl === 'object') { pushWindow(windows, erl.primary_window, id, name); pushWindow(windows, erl.secondary_window, id, name); }
  }
  return { plan: (body && body.plan_type) || null, windows };
}

async function main() {
  let auth;
  try { auth = JSON.parse(readFileSync(join(codexHome(), 'auth.json'), 'utf8')); }
  catch (e) { result.error = { class: 'signin', detail: `cannot read auth.json (${(e && e.code) || 'parse error'}); credentials may live in the OS keyring or Codex is signed out` }; return; }
  const tokens = auth && auth.tokens;
  const access = tokens && tokens.access_token;
  if (typeof access !== 'string' || !access) { result.error = { class: 'signin', detail: `auth.json has no ChatGPT access token (auth_mode=${redactString(String(auth && auth.auth_mode))})` }; return; }
  const exp = jwtExpMs(access);
  debug.tokenExpiresInMinutes = exp ? Math.round((exp - Date.now()) / 60000) : null;
  if (exp && exp - Date.now() < 60_000) { result.error = { class: 'expired', detail: 'access token expired; needs a fresh Codex CLI session (this probe never refreshes)' }; return; }

  const headers = { Authorization: `Bearer ${access}`, Accept: 'application/json', 'User-Agent': USER_AGENT };
  if (typeof tokens.account_id === 'string' && tokens.account_id) headers['chatgpt-account-id'] = tokens.account_id;

  const t = performance.now();
  let res; let text;
  try {
    res = await fetch(URL_USAGE, { method: 'GET', headers, redirect: 'error', signal: AbortSignal.timeout(TIMEOUT_MS) });
    text = await res.text();
  } catch (e) {
    result.error = { class: 'network', detail: redactString(String((e && e.cause && e.cause.code) || (e && e.name) || e)).slice(0, 120) };
    return;
  } finally { debug.timingsMs.http = Math.round(performance.now() - t); }

  const ctype = res.headers.get('content-type') || '';
  debug.http = { status: res.status, contentType: ctype.split(';')[0], bytes: text.length, server: res.headers.get('server'), cfMitigated: res.headers.get('cf-mitigated') };
  if (res.status === 401) { result.error = { class: 'expired', detail: 'HTTP 401: token rejected; let the Codex CLI refresh it (never refresh here)' }; return; }
  if (res.status === 429) { result.error = { class: 'ratelimited', detail: `HTTP 429 (retry-after: ${res.headers.get('retry-after') || 'n/a'})` }; return; }
  if (res.status === 403 || !/json/i.test(ctype)) { result.error = { class: res.status === 403 ? 'unsupported' : 'parse', detail: `HTTP ${res.status} ${ctype.split(';')[0]}: likely a Cloudflare challenge / blocked client, not an auth problem` }; return; }
  if (!res.ok) { result.error = { class: res.status >= 500 ? 'network' : 'unknown', detail: `HTTP ${res.status}: ${redactString(text).slice(0, 160)}` }; return; }

  let body;
  try { body = JSON.parse(text); } catch { result.error = { class: 'parse', detail: 'response is not JSON' }; return; }
  if (RAW_OUT) { try { writeFileSync(RAW_OUT, JSON.stringify(redact(body), null, 2) + '\n'); } catch { /* ignore */ } }
  const n = normaliseWham(body);
  result.plan = n.plan;
  result.windows = n.windows;
  result.extra = {
    allowed: body.rate_limit ? body.rate_limit.allowed ?? null : null,
    limitReached: body.rate_limit ? body.rate_limit.limit_reached ?? null : null,
    credits: body.credits ? { hasCredits: !!body.credits.has_credits, unlimited: !!body.credits.unlimited, balance: body.credits.balance ?? null } : null,
    topLevelKeys: Object.keys(body),
  };
  result.ok = true;
}

const isMain = process.argv[1] && import.meta.url.toLowerCase().endsWith(process.argv[1].replace(/\\/g, '/').split('/').pop().toLowerCase());
if (isMain) {
  try { await main(); } catch (e) { result.ok = false; result.error = { class: 'unknown', detail: redactString(String((e && e.message) || e)).slice(0, 200) }; }
  result.ok = result.ok && !result.error;
  result.asOf = new Date().toISOString();
  result.latencyMs = debug.timingsMs.http ?? null;
  result.debug = debug;
  process.stdout.write(JSON.stringify(toNormalised(result)) + '\n');
}
