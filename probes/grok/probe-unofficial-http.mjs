// burndeck probe - Grok, UNOFFICIAL path #1 (opt-in): the billing endpoint the CLI itself calls.
//
//   GET https://cli-chat-proxy.grok.com/v1/billing?format=credits
//   Authorization: Bearer <access token of the `https://auth.x.ai::<client-id>` entry of auth.json>
//   x-xai-token-auth: xai-grok-cli
//
// Undocumented and reverse-engineered: it can change or disappear without notice.
// Safety properties of this script:
//   - auth.json is opened read-only; nothing is ever written to $GROK_HOME.
//   - The token is used in-process only, sent to that single HTTPS host, never printed or stored.
//   - NO refresh, ever (xAI refresh tokens are single-use; refreshing here would sign the CLI out).
//     An expired token is reported as error.class "expired" and no request is made.
//   - Exactly one HTTP request per run, redirects refused.
//
// Flags: --verbose              add `extra` (http status, latency, prepaid balance, ...)
//        --save-sample <name>   write the REDACTED raw reply next to this script (basename only)
import { readFileSync, writeFileSync } from 'node:fs';
import { join, basename, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';
import {
  GROK_HOME, result, fail, redact, redactText,
  windowsFromCreditsConfig, creditsExtra, newestBillingEntry,
} from './lib.mjs';

const SOURCE = 'unofficial';
const HOST = 'cli-chat-proxy.grok.com';
const URL_ = `https://${HOST}/v1/billing?format=credits`;
const METHOD = `http:GET ${URL_}`;
const ISSUER = 'https://auth.x.ai';
const EXPIRY_SKEW_MS = 60_000;
// Generic client name on purpose (the one live call of the spike was sent as 'burndeck-probe/0.1').
const USER_AGENT = 'usage-probe/0.1';

/** Pick the xAI OIDC entry. Never returns a `cursor::session` (Grok Build 2.x) entry. */
function pickEntry(auth) {
  const c = Object.entries(auth ?? {})
    .filter(([k, v]) => v && typeof v === 'object' && typeof v.key === 'string' && v.key.length > 0)
    .filter(([k, v]) => !k.startsWith('cursor::'))
    .filter(([k, v]) => k.startsWith(`${ISSUER}::`) || v.oidc_issuer === ISSUER)
    .map(([, v]) => v);
  c.sort((a, b) => Date.parse(b.expires_at ?? 0) - Date.parse(a.expires_at ?? 0));
  return c[0] ?? null;
}

function tokenExpiry(entry) {
  const t = Date.parse(entry.expires_at ?? '');
  if (Number.isFinite(t)) return t;
  try {
    const exp = JSON.parse(Buffer.from(entry.key.split('.')[1], 'base64url').toString('utf8')).exp;
    return typeof exp === 'number' ? exp * 1000 : NaN;
  } catch {
    return NaN;
  }
}

function saveSample(name, sample) {
  const here = dirname(fileURLToPath(import.meta.url));
  writeFileSync(join(here, basename(name)), JSON.stringify(sample, null, 2) + '\n');
}

async function main() {
  let auth;
  try {
    auth = JSON.parse(readFileSync(join(GROK_HOME, 'auth.json'), 'utf8'));
  } catch (e) {
    return fail(SOURCE, METHOD, e.code === 'ENOENT' ? 'signin' : 'parse', `cannot read auth.json: ${e.code || 'invalid JSON'}`);
  }
  const hasCursor = Object.keys(auth ?? {}).some((k) => k.startsWith('cursor::'));
  const entry = pickEntry(auth);
  if (!entry) {
    return hasCursor
      ? fail(SOURCE, METHOD, 'unsupported', 'auth.json only holds a cursor::session entry (Grok Build 2.x); this endpoint rejects that token')
      : fail(SOURCE, METHOD, 'signin', 'no https://auth.x.ai OIDC entry in auth.json; run `grok login`');
  }
  const exp = tokenExpiry(entry);
  if (!Number.isFinite(exp) || exp - Date.now() < EXPIRY_SKEW_MS) {
    return fail(SOURCE, METHOD, 'expired', 'access token in auth.json is expired; open grok once so the CLI refreshes its own session (this probe never refreshes)', {
      tokenExpiredAt: Number.isFinite(exp) ? new Date(exp).toISOString() : null,
    });
  }

  const t0 = Date.now();
  let res, text;
  try {
    res = await fetch(URL_, {
      method: 'GET',
      redirect: 'error',
      signal: AbortSignal.timeout(10_000),
      headers: {
        authorization: `Bearer ${entry.key}`,
        'x-xai-token-auth': 'xai-grok-cli',
        accept: 'application/json',
        'user-agent': USER_AGENT,
      },
    });
    text = await res.text();
  } catch (e) {
    return fail(SOURCE, METHOD, 'network', `${e.name}: ${e.cause?.code || e.message}`, { ms: Date.now() - t0 });
  }
  const ms = Date.now() - t0;
  let body = null;
  try { body = JSON.parse(text); } catch {}

  const keep = ['content-type', 'retry-after', 'cache-control', 'x-ratelimit-limit', 'x-ratelimit-remaining', 'x-ratelimit-reset', 'ratelimit-limit', 'ratelimit-remaining', 'ratelimit-reset'];
  const headers = Object.fromEntries(keep.filter((h) => res.headers.has(h)).map((h) => [h, res.headers.get(h)]));
  const si = process.argv.indexOf('--save-sample');
  if (si >= 0 && process.argv[si + 1]) {
    saveSample(process.argv[si + 1], {
      _note: 'Redacted capture. Identifiers and secrets replaced by placeholders; numbers, timestamps and field names are real.',
      request: { method: 'GET', url: URL_, headers: { authorization: 'Bearer <access-token>', 'x-xai-token-auth': 'xai-grok-cli', accept: 'application/json', 'user-agent': USER_AGENT } },
      response: { status: res.status, latencyMs: ms, headers, allHeaderNames: [...res.headers.keys()].sort(), body: body !== null ? redact(body) : redactText(text) },
    });
  }

  const extraBase = { httpStatus: res.status, ms, tokenExpiresAt: new Date(exp).toISOString(), responseKeys: body && typeof body === 'object' ? Object.keys(body) : null };
  if (res.status !== 200) {
    const cls = res.status === 401 ? 'expired'
      : res.status === 403 ? 'signin'
      : res.status === 426 ? 'unsupported'
      : res.status === 429 ? 'ratelimited'
      : res.status >= 500 ? 'network' : 'unknown';
    const ra = headers['retry-after'] ? ` retry-after=${headers['retry-after']}` : '';
    return fail(SOURCE, METHOD, cls, `HTTP ${res.status}${ra}: ${redactText(text).slice(0, 160)}`, extraBase);
  }
  if (!body || typeof body !== 'object') return fail(SOURCE, METHOD, 'parse', 'HTTP 200 but body is not JSON', extraBase);

  const cfg = body.config ?? body;
  const { windows, assumedZero } = windowsFromCreditsConfig(cfg);
  if (!windows.length) return fail(SOURCE, METHOD, 'parse', 'reply has no currentPeriod.end', extraBase);

  // Plan label: the HTTP reply may not carry one; fall back to the CLI's own log line (local, free).
  let plan = body.subscriptionTier ?? body.subscription_tier ?? cfg.subscriptionTier ?? null;
  let planSource = plan ? 'response' : null;
  if (!plan) {
    try {
      const e = newestBillingEntry(join(GROK_HOME, 'logs', 'unified.jsonl'));
      plan = e?.ctx?.subscriptionTier ?? null;
      if (plan) planSource = 'unified.jsonl';
    } catch {}
  }
  return result({ source: SOURCE, method: METHOD, ok: true, plan, windows, extra: { ...extraBase, planSource, ...creditsExtra(cfg, assumedZero) } });
}

const out = await main().catch((e) => fail(SOURCE, METHOD, 'unknown', e?.message ?? String(e)));
console.log(JSON.stringify(out, null, 2));
process.exitCode = out.ok ? 0 : 1;
