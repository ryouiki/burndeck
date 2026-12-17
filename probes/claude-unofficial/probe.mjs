#!/usr/bin/env node
// burndeck probe: Claude (UNOFFICIAL) - GET https://api.anthropic.com/api/oauth/usage
//
// Read-only. One GET per run, no retry, no token refresh, never touches the
// credentials file except to read it. The access token is read in-process and
// sent only to api.anthropic.com over HTTPS; it is never printed or written.
//
// Usage:
//   node probe.mjs [--config-dir <dir>] [--timeout-ms 10000] [--cli-version 2.1.346]
//                  [--verbose] [--dump-redacted <file>] [--fixture <file>]
//
//   --fixture <file>    parse a saved response body instead of calling the network
//                       (offline test of the mapper; no credentials are read)
//   --dump-redacted     write the raw response (status, headers, body) to <file>
//                       AFTER redaction
//
// (The spike-only --allow-expired diagnostic that produced sample.expired-401.redacted.json
//  was removed in the audit: an expired token is never sent.)
//
// stdout: exactly one JSON object in the normalised burndeck shape.
// stderr: optional diagnostics (--verbose), never secrets.

import { readFile, writeFile, readdir } from 'node:fs/promises';
import { homedir } from 'node:os';
import { join } from 'node:path';

// Hard-coded on purpose. Do NOT honour ANTHROPIC_BASE_URL: inside some hosts
// (e.g. the Claude desktop app) it points at a local proxy, and the token must
// only ever go to the host that issued it.
const USAGE_URL = 'https://api.anthropic.com/api/oauth/usage';
const BETA_HEADER = 'oauth-2025-04-20';
const REQUIRED_SCOPE = 'user:profile';
const EXPIRY_SKEW_MS = 60_000; // treat "expires within 60 s" as expired
const FALLBACK_CLI_VERSION = '2.1.346';

const PROVIDER = 'claude';
const SOURCE = 'unofficial';
const METHOD = 'GET api.anthropic.com/api/oauth/usage (OAuth bearer from .credentials.json)';

// ---------------------------------------------------------------- args

function parseArgs(argv) {
  const out = { verbose: false, timeoutMs: 10_000 };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    const next = () => argv[++i];
    if (a === '--config-dir') out.configDir = next();
    else if (a.startsWith('--config-dir=')) out.configDir = a.slice(13);
    else if (a === '--timeout-ms') out.timeoutMs = Number(next()) || 10_000;
    else if (a === '--cli-version') out.cliVersion = next();
    else if (a === '--dump-redacted') out.dumpRedacted = next();
    else if (a === '--fixture') out.fixture = next();
    else if (a === '--verbose') out.verbose = true;
  }
  return out;
}

const args = parseArgs(process.argv.slice(2));
const log = (...m) => { if (args.verbose) process.stderr.write(m.join(' ') + '\n'); };

// ---------------------------------------------------------------- output

function result(fields) {
  return {
    provider: PROVIDER,
    source: SOURCE,
    method: METHOD,
    ok: false,
    plan: null,
    windows: [],
    asOf: new Date().toISOString(),
    error: null,
    ...fields,
  };
}

function fail(cls, detail, extra = {}) {
  return result({ ok: false, error: { class: cls, detail }, ...extra });
}

// ---------------------------------------------------------------- redaction

const UUID_RE = /[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/gi;
const EMAIL_RE = /[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}/g;
const REQ_ID_RE = /\breq_[A-Za-z0-9]+\b/g;
const ISO_RE = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d+)?(Z|[+-]\d{2}:?\d{2})$/;
const ENUMISH_RE = /^[A-Za-z0-9_.:\- ]{1,48}$/;
const SECRET_KEY_RE = /token|secret|cookie|authorization|api[_-]?key|password|email|uuid|(^|_)id$|account|organization|org_|user(_|$)|device|name$/i;
// Free-text keys whose values are useful for error classification.
const TEXT_KEY_RE = /^(message|detail|description|title|label|display_name)$/i;

function scrubText(s) {
  return s.replace(UUID_RE, '<uuid>').replace(EMAIL_RE, '<email>').replace(REQ_ID_RE, '<request-id>');
}

function redactValue(v, key = '') {
  if (v === null || typeof v === 'number' || typeof v === 'boolean') return v;
  if (Array.isArray(v)) return v.map((x) => redactValue(x, key));
  if (typeof v === 'object') {
    const o = {};
    for (const k of Object.keys(v)) o[k] = redactValue(v[k], k);
    return o;
  }
  const s = String(v);
  if (/^request_id$/i.test(key)) return '<request-id>';
  if (ISO_RE.test(s)) return s;
  if (TEXT_KEY_RE.test(key)) return scrubText(s);
  if (SECRET_KEY_RE.test(key)) return `<redacted:${key}>`;
  if (UUID_RE.test(s)) { UUID_RE.lastIndex = 0; return '<uuid>'; }
  if (EMAIL_RE.test(s)) { EMAIL_RE.lastIndex = 0; return '<email>'; }
  if (ENUMISH_RE.test(s)) return s; // short enum-like strings: plan names, group names, currency
  return `<redacted:string len=${s.length}>`;
}

const SAFE_HEADER_RE = /^(content-type|content-length|content-encoding|retry-after|cache-control|date|server|vary|via|x-should-retry|x-robots-tag|strict-transport-security|www-authenticate|anthropic-ratelimit-.*|x-ratelimit-.*|ratelimit-.*|cf-cache-status|x-envoy-upstream-service-time|server-timing)$/i;

function redactHeaders(headers) {
  const o = {};
  for (const [k, v] of headers.entries()) {
    o[k] = SAFE_HEADER_RE.test(k) ? scrubText(v) : '<redacted>';
  }
  return o;
}

// ---------------------------------------------------------------- mapping

function toIso(v) {
  if (v === null || v === undefined || v === '') return null;
  if (typeof v === 'number' && Number.isFinite(v)) {
    const ms = v < 1e12 ? v * 1000 : v; // epoch seconds vs milliseconds
    const d = new Date(ms);
    return Number.isNaN(d.getTime()) ? null : d.toISOString();
  }
  if (typeof v === 'string') {
    const d = new Date(v);
    return Number.isNaN(d.getTime()) ? null : d.toISOString();
  }
  return null;
}

// Only real finite numbers count. Strings / booleans are ignored on purpose.
function toPercent(v) {
  if (typeof v !== 'number' || !Number.isFinite(v)) return null;
  return Math.round(v * 100) / 100;
}

function pickPercent(o) {
  for (const k of ['utilization', 'percent', 'used_percent', 'used_percentage']) {
    const p = toPercent(o?.[k]);
    if (p !== null) return p;
  }
  return null;
}

// Window kind comes from the declared duration (key name / duration field),
// never from the position of the entry.
function kindFromMinutes(min) {
  if (!Number.isFinite(min) || min <= 0) return null;
  if (min >= 240 && min <= 360) return '5h';
  if (min >= 6 * 1440 && min <= 8 * 1440) return 'weekly';
  if (min >= 27 * 1440 && min <= 32 * 1440) return 'monthly';
  return 'other';
}

function kindFromText(t) {
  const s = String(t ?? '').toLowerCase();
  if (/five[_ -]?hour|(^|[^0-9])5[_ -]?h(our)?s?\b|session/.test(s)) return { kind: '5h', windowMinutes: 300 };
  if (/seven[_ -]?day|(^|[^0-9])7[_ -]?d(ay)?s?\b|week/.test(s)) return { kind: 'weekly', windowMinutes: 10080 };
  if (/month|thirty[_ -]?day|(^|[^0-9])30[_ -]?d(ay)?s?\b/.test(s)) return { kind: 'monthly', windowMinutes: null };
  return null;
}

function durationMinutes(o) {
  const table = [
    ['window_minutes', 1], ['duration_minutes', 1], ['windowMinutes', 1],
    ['window_seconds', 1 / 60], ['duration_seconds', 1 / 60], ['window_duration_seconds', 1 / 60],
    ['window_hours', 60], ['duration_hours', 60], ['window_days', 1440], ['duration_days', 1440],
  ];
  for (const [k, f] of table) {
    if (typeof o?.[k] === 'number' && Number.isFinite(o[k]) && o[k] > 0) return Math.round(o[k] * f);
  }
  return null;
}

const KEY_LABELS = {
  five_hour: '5h session (all models)',
  seven_day: 'weekly (all models)',
  seven_day_opus: 'weekly (Opus)',
  seven_day_sonnet: 'weekly (Sonnet)',
  seven_day_oauth_apps: 'weekly (OAuth apps)',
};

function labelForKey(key, kind) {
  if (KEY_LABELS[key]) return KEY_LABELS[key];
  const suffix = key.replace(/^(five_hour|seven_day)_?/, '').replace(/_/g, ' ').trim();
  const base = kind === '5h' ? '5h session' : kind === 'weekly' ? 'weekly' : kind === 'monthly' ? 'monthly' : key;
  return suffix && suffix !== key ? `${base} (${suffix})` : base;
}

function isWindowObject(v) {
  return v !== null && typeof v === 'object' && !Array.isArray(v) &&
    ('utilization' in v || 'resets_at' in v || 'percent' in v || 'used_percentage' in v);
}

function mapUsage(body) {
  const windows = [];
  const notes = [];
  if (body === null || typeof body !== 'object' || Array.isArray(body)) {
    return { windows, notes, recognised: false };
  }
  let recognised = false;

  // 1) named top-level windows: five_hour, seven_day, seven_day_<scope>, ...
  for (const key of Object.keys(body)) {
    const v = body[key];
    if (key === 'extra_usage' || key === 'limits') continue;
    // `spend` (usage-credit money meter: { used, limit, percent, enabled, ... }) carries a `percent` but is
    // not a quota window. Seen with enabled:false in the CLI's cached copy; the enabled shape is unobserved.
    if (key === 'spend') { recognised = true; if (v?.enabled !== true) notes.push('spend present but not enabled'); else notes.push('spend enabled: shape unverified, not mapped'); continue; }
    if (v === null) { if (/^(five_hour|seven_day)/.test(key)) recognised = true; continue; }
    if (!isWindowObject(v)) continue;
    recognised = true;
    const byText = kindFromText(key);
    const dur = durationMinutes(v);
    const kind = (dur !== null ? kindFromMinutes(dur) : null) ?? byText?.kind ?? 'other';
    const windowMinutes = dur ?? byText?.windowMinutes ?? null;
    windows.push({
      kind,
      label: labelForKey(key, kind),
      windowMinutes,
      usedPercent: pickPercent(v),
      resetsAt: toIso(v.resets_at ?? v.resetsAt ?? v.reset_at),
      _key: key,
    });
  }

  // 2) newer limits[] array (shape not confirmed live; parsed defensively)
  if (Array.isArray(body.limits)) {
    recognised = true;
    for (const e of body.limits) {
      if (e === null || typeof e !== 'object' || Array.isArray(e)) continue;
      const usedPercent = pickPercent(e);
      const resetsAt = toIso(e.resets_at ?? e.resetsAt ?? e.reset_at);
      if (usedPercent === null && resetsAt === null) continue;
      const dur = durationMinutes(e) ?? durationMinutes(e.window);
      const text = [e.group, e.window, e.kind, e.type, e.period, e.id, e.name]
        .filter((x) => typeof x === 'string').join(' ');
      const byText = kindFromText(text);
      const kind = (dur !== null ? kindFromMinutes(dur) : null) ?? byText?.kind ?? 'other';
      const windowMinutes = dur ?? byText?.windowMinutes ?? null;
      // Observed in the CLI's own cached copy of this response: scope.model = { id: null, display_name: "..." }.
      const model = typeof e?.scope?.model?.id === 'string' ? e.scope.model.id
        : typeof e?.scope?.model?.display_name === 'string' ? e.scope.model.display_name
        : typeof e?.scope?.model === 'string' ? e.scope.model : null;
      const group = typeof e.group === 'string' ? e.group : null;
      const base = kind === '5h' ? '5h session' : kind === 'weekly' ? 'weekly' : kind === 'monthly' ? 'monthly' : (group ?? 'limit');
      const label = `${base} (${model ?? 'all models'})`;
      // skip when a named window already describes the same thing
      const dup = windows.some((w) => w.kind === kind && w.usedPercent === usedPercent && w.resetsAt === resetsAt);
      if (dup) continue;
      windows.push({ kind, label, windowMinutes, usedPercent, resetsAt, _key: 'limits[]' });
    }
  }

  // 3) extra usage (pay-as-you-go overage): a calendar-month budget
  const xu = body.extra_usage;
  if (xu !== null && typeof xu === 'object' && !Array.isArray(xu)) {
    recognised = true;
    if (xu.is_enabled === true) {
      let pct = toPercent(xu.utilization);
      if (pct === null && typeof xu.used_credits === 'number' && typeof xu.monthly_limit === 'number' && xu.monthly_limit > 0) {
        pct = toPercent((xu.used_credits / xu.monthly_limit) * 100);
      }
      windows.push({
        kind: 'monthly',
        label: 'extra usage (monthly spend limit)',
        windowMinutes: null, // calendar month, not a fixed number of minutes
        usedPercent: pct,
        resetsAt: toIso(xu.resets_at),
        _key: 'extra_usage',
      });
    } else {
      notes.push('extra_usage present but not enabled');
    }
  }

  return { windows, notes, recognised };
}

function stripInternal(windows) {
  return windows.map(({ _key, ...w }) => w);
}

function planFromCredentials(oauth) {
  const sub = typeof oauth?.subscriptionType === 'string' ? oauth.subscriptionType : null;
  const tier = typeof oauth?.rateLimitTier === 'string' ? oauth.rateLimitTier : null;
  if (!sub && !tier) return null;
  const mult = tier?.match(/(\d+)x/i)?.[1];
  if (sub) return mult ? `${sub} ${mult}x` : sub;
  return tier;
}

// ---------------------------------------------------------------- errors

function classifyHttp(status, bodyJson, bodyText, headers) {
  const type = bodyJson?.error?.type ?? bodyJson?.type ?? '';
  const msg = scrubText(String(bodyJson?.error?.message ?? bodyJson?.message ?? bodyText ?? '').slice(0, 200));
  const retryAfter = headers.get('retry-after');
  const tail = `HTTP ${status}${type ? ' ' + type : ''}${msg ? ': ' + msg : ''}`;
  if (status === 401) {
    return /expire/i.test(msg) ? ['expired', tail] : ['signin', tail];
  }
  if (status === 403) return ['unsupported', tail];
  if (status === 429) return ['ratelimited', `${tail}${retryAfter ? ` (retry-after: ${retryAfter})` : ''}`];
  if (status === 404 || status === 405 || status === 410) return ['unsupported', tail];
  if (status >= 500) return ['network', tail];
  return ['unknown', tail];
}

// ---------------------------------------------------------------- main

async function detectCliVersion() {
  if (args.cliVersion) return args.cliVersion;
  try {
    const names = await readdir(join(homedir(), '.local', 'share', 'claude', 'versions'));
    const vers = names.filter((n) => /^\d+\.\d+\.\d+$/.test(n))
      .sort((a, b) => a.localeCompare(b, undefined, { numeric: true }));
    if (vers.length) return vers[vers.length - 1];
  } catch { /* not a native install; fall through */ }
  return FALLBACK_CLI_VERSION;
}

async function main() {
  // ---- offline fixture mode: test the mapper without credentials or network
  if (args.fixture) {
    let body;
    try { body = JSON.parse(await readFile(args.fixture, 'utf8')); }
    catch (e) { return fail('parse', `fixture unreadable: ${e.code ?? e.name}`); }
    const payload = body && typeof body === 'object' && 'body' in body && 'status' in body ? body.body : body;
    const { windows, notes, recognised } = mapUsage(payload);
    log('fixture notes:', JSON.stringify(notes));
    if (!recognised) return fail('parse', 'fixture has no recognised usage fields');
    return result({ ok: true, method: METHOD + ' [fixture]', windows: stripInternal(windows) });
  }

  // ---- 1) credentials (read-only)
  const configDir = args.configDir || process.env.CLAUDE_CONFIG_DIR || join(homedir(), '.claude');
  const credPath = join(configDir, '.credentials.json');
  let creds;
  try {
    creds = JSON.parse(await readFile(credPath, 'utf8'));
  } catch (e) {
    if (e.code === 'ENOENT') return fail('signin', 'no .credentials.json in config dir (never logged in, or credentials live in the OS keychain)');
    if (e instanceof SyntaxError) return fail('parse', '.credentials.json is not valid JSON (possibly mid-write by the CLI)');
    return fail('unknown', `cannot read .credentials.json: ${e.code ?? e.name}`);
  }
  const oauth = creds?.claudeAiOauth;
  const token = typeof oauth?.accessToken === 'string' ? oauth.accessToken : '';
  const plan = planFromCredentials(oauth);
  if (!token) return fail('signin', 'claudeAiOauth.accessToken missing (logged out, or API-key login)', { plan });

  // ---- 2) scope check (setup-token / inference-only tokens cannot call this)
  const scopes = Array.isArray(oauth.scopes) ? oauth.scopes : [];
  if (!scopes.includes(REQUIRED_SCOPE)) {
    return fail('unsupported', `token lacks ${REQUIRED_SCOPE} scope (inference-only login); usage endpoint not callable`, { plan });
  }

  // ---- 3) expiry check: never call the network with an expired token, never refresh
  const expiresAt = typeof oauth.expiresAt === 'number' ? oauth.expiresAt : null;
  const now = Date.now();
  if (expiresAt !== null) {
    const leftMin = Math.round((expiresAt - now) / 60000);
    log(`token expiresAt: ${new Date(expiresAt).toISOString()} (${leftMin} min from now)`);
    if (expiresAt - now <= EXPIRY_SKEW_MS) {
      return fail('expired',
        `access token expired at ${new Date(expiresAt).toISOString()} (${Math.abs(leftMin)} min ago); ` +
        'no network call made; run Claude Code once with this config dir to get a fresh token', { plan });
    }
  }

  // ---- 4) ONE GET, no retry, no redirect following
  const version = await detectCliVersion();
  const t0 = performance.now();
  let res, text;
  try {
    res = await fetch(USAGE_URL, {
      method: 'GET',
      headers: {
        Authorization: `Bearer ${token}`,
        'anthropic-beta': BETA_HEADER,
        Accept: 'application/json',
        'User-Agent': `claude-code/${version}`,
      },
      redirect: 'error',
      signal: AbortSignal.timeout(args.timeoutMs),
    });
    text = await res.text();
  } catch (e) {
    const code = e?.cause?.code ?? e?.code ?? e?.name ?? 'error';
    const isTimeout = e?.name === 'TimeoutError' || e?.name === 'AbortError';
    return fail('network', isTimeout ? `timeout after ${args.timeoutMs} ms` : `request failed: ${code}`, { plan });
  }
  const latencyMs = Math.round(performance.now() - t0);
  log(`HTTP ${res.status} in ${latencyMs} ms; user-agent claude-code/${version}`);
  log('response header names:', [...res.headers.keys()].join(', '));

  let json = null;
  try { json = JSON.parse(text); } catch { /* handled below */ }

  if (args.dumpRedacted) {
    const dump = {
      _note: 'redacted by probe.mjs; numbers, timestamps and field names are real',
      request: { method: 'GET', url: USAGE_URL, headers: { Authorization: 'Bearer <access-token>', 'anthropic-beta': BETA_HEADER, Accept: 'application/json', 'User-Agent': `claude-code/${version}` } },
      status: res.status,
      latencyMs,
      headers: redactHeaders(res.headers),
      body: json !== null ? redactValue(json) : `<non-JSON body, ${text.length} chars>`,
    };
    await writeFile(args.dumpRedacted, JSON.stringify(dump, null, 2) + '\n', 'utf8');
    log('wrote redacted dump:', args.dumpRedacted);
  }

  if (!res.ok) {
    const [cls, detail] = classifyHttp(res.status, json, json === null ? text : '', res.headers);
    return fail(cls, detail, { plan });
  }
  if (json === null) return fail('parse', `HTTP ${res.status} but body is not JSON (${text.length} chars)`, { plan });

  const { windows, notes, recognised } = mapUsage(json);
  log('top-level keys:', Object.keys(json).join(', '));
  log('mapped from keys:', windows.map((w) => w._key).join(', '));
  if (notes.length) log('notes:', notes.join('; '));
  if (!recognised) return fail('parse', `HTTP 200 but no recognised usage fields (keys: ${Object.keys(json).slice(0, 12).join(', ')})`, { plan });

  return result({ ok: true, plan, windows: stripInternal(windows) });
}

let out;
try {
  out = await main();
} catch (e) {
  out = fail('unknown', `probe crashed: ${e?.name ?? 'Error'}`);
}
process.stdout.write(JSON.stringify(out, null, 2) + '\n');
process.exitCode = out.ok ? 0 : 1;
