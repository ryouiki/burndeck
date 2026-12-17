#!/usr/bin/env node
// OFFICIAL / documented: `claude auth status --json`
// (cli-reference: "Show authentication status as JSON ... Exits with code 0 if logged in, 1 if not",
//  fields configDirectory (>= 2.1.268), authMethod, loginExpiresAt (>= 2.1.318)).
//
// One local read, no model call. Used by burndeck to (a) decide whether a config dir is logged in,
// (b) label the account, (c) show a "sign in again soon" badge. It carries NO quota numbers, so
// `windows` is always empty; the extra `account` block is burndeck-specific.
//
// usage:  node auth-status.mjs [--config-dir <dir>] [--verbose] [--show-shape]
//   --verbose      add the `account` block, exitCode and latencyMs (default: exactly the normalised shape)
//   --show-shape   also print the redacted raw JSON (field names + value types) under `rawShape`
import { result, fail, runClaude, redact, emit } from './lib.mjs';

const METHOD = 'claude auth status --json';
const args = process.argv.slice(2);
const cfgIdx = args.indexOf('--config-dir');
const configDir = cfgIdx >= 0 ? args[cfgIdx + 1] : null;
const showShape = args.includes('--show-shape');

const r = await runClaude(['auth', 'status', '--json'], { configDir, timeoutMs: 30_000 });

let out;
if (r.notFound) {
  out = fail(METHOD, 'unsupported', 'claude CLI not found on PATH');
} else if (r.timedOut) {
  out = fail(METHOD, 'unknown', `timed out after ${r.ms} ms`);
} else {
  let j = null;
  try { j = JSON.parse(r.stdout); } catch { /* handled below */ }
  if (!j || typeof j !== 'object') {
    out = fail(METHOD, 'parse', `exit ${r.code}, stdout was not JSON (${r.stdout.length} bytes)`);
  } else {
    const loggedIn = j.loggedIn === true;
    const usable = loggedIn && j.authMethod === 'claude.ai';
    out = result(METHOD, {
      ok: usable,
      plan: typeof j.subscriptionType === 'string' ? j.subscriptionType : null,
      error: usable ? null
        : !loggedIn ? { class: 'signin', detail: `not logged in (exit ${r.code}, authMethod=${j.authMethod})` }
        : { class: 'unsupported', detail: `authMethod=${j.authMethod}: no subscription windows for this credential` },
      account: {
        loggedIn,
        authMethod: j.authMethod ?? null,
        apiProvider: j.apiProvider ?? null,
        // identity is deliberately NOT echoed; burndeck keeps it in memory only for the label
        hasEmail: typeof j.email === 'string' && j.email.length > 0,
        hasOrg: typeof j.orgId === 'string' && j.orgId.length > 0,
        loginExpiresAt: j.loginExpiresAt ?? null,
        configDirectoryIsDefault: configDir == null,
        configDirectoryMatchesRequest: configDir == null ? null : samePath(j.configDirectory, configDir),
      },
      exitCode: r.code,
      latencyMs: r.ms,
    });
    if (showShape) {
      // allowlist: only these string fields keep their value, every other string becomes a placeholder
      const KEEP = new Set(['authMethod', 'apiProvider', 'subscriptionType', 'planTier', 'loginExpiresAt']);
      const PLACEHOLDER = { email: '<email>', orgId: '<uuid>', orgName: '<org-name>', configDirectory: '<config-dir>' };
      out.rawShape = Object.fromEntries(Object.entries(j).map(([k, v]) => {
        if (typeof v !== 'string' || KEEP.has(k)) return [k, typeof v === 'object' && v !== null ? redact(v) : v];
        return [k, PLACEHOLDER[k] ?? `<string:${v.length}>`];
      }));
    }
  }
}
emit(out);

function samePath(a, b) {
  if (typeof a !== 'string' || typeof b !== 'string') return false;
  const n = (p) => p.replace(/[\\/]+/g, '/').replace(/\/$/, '').toLowerCase();
  return n(a) === n(b);
}
