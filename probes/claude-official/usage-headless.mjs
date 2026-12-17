#!/usr/bin/env node
// OFFICIAL / documented (but marked "experimental" in the Agent SDK reference):
//   claude -p "/usage" --output-format stream-json --verbose
// The CLI answers the built-in /usage command locally (no model turn) and, for a claude.ai
// subscription login, attaches a structured `usage_report` (type SDKUsageReport) to the assistant
// message that carries the text. Docs: code.claude.com/docs/en/agent-sdk/typescript#sdkusagereport
//
// This script never touches a credential file. The CLI itself reads (and, when its access token is
// stale, refreshes) its own login - exactly as if the owner had typed `claude` in a terminal.
//
// STATUS 2026-12-18: the logged-out path was run live. The logged-in path (the one that returns
// usage_report) was NOT run: see NOTES.md. Its parser is only checked against the documented shape.
//
// usage: node usage-headless.mjs [--config-dir <dir>] [--save-sample <file>] [--timeout-ms N] [--from-file <ndjson>]
//                                [--verbose] [--allow-cli-refresh]
//   --verbose            add diagnostics (latencyMs, eventTypes ...) and per-window extras
//   --allow-cli-refresh  run even when the stored login is expired (the CLI will then refresh its own token
//                        and rewrite .credentials.json). Without it the probe refuses with class "expired".
//   --from-file     parse a recorded event stream instead of starting the CLI (offline parser test)
//   --save-sample   also write the REDACTED raw event stream (identity scrubbed) to <file>
import { mkdirSync, writeFileSync, readFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { result, fail, runClaude, parseNdjson, kindFromMinutes, clampPercent, redact, scrubString, emit, refuseIfCliWouldRefresh } from './lib.mjs';

const METHOD = 'claude -p "/usage" --output-format stream-json (usage_report)';
const argv = process.argv.slice(2);
const opt = (name) => { const i = argv.indexOf(name); return i >= 0 ? argv[i + 1] : null; };
const configDir = opt('--config-dir');
const samplePath = opt('--save-sample');
const timeoutMs = Number(opt('--timeout-ms') ?? 90_000);

// An empty working directory so no project CLAUDE.md / .mcp.json / hooks are picked up.
const here = path.dirname(fileURLToPath(import.meta.url));
const cwd = path.join(here, 'test-out', 'empty-cwd'); // created only when the CLI is really started

const args = [
  '-p', '/usage',
  '--output-format', 'stream-json', '--verbose',
  '--no-session-persistence',      // no transcript on disk
  '--safe-mode',                   // no plugins / hooks / MCP / CLAUDE.md
  '--strict-mcp-config',           // no MCP servers at all
  '--tools', '',                   // no built-in tools
  '--model', 'haiku',              // only matters if the CLI ever stops treating /usage as local
];

const fromFile = opt('--from-file');
if (!fromFile) {
  const refusal = refuseIfCliWouldRefresh(METHOD, configDir);
  if (refusal) { await emit(refusal); process.exit(0); }
}
const r = fromFile
  ? { code: 0, signal: null, stdout: readFileSync(fromFile, 'utf8'), stderr: '', ms: 0, timedOut: false }
  : (mkdirSync(cwd, { recursive: true }), await runClaude(args, { configDir, timeoutMs, cwd }));
const events = parseNdjson(r.stdout);

if (samplePath && !fromFile) await saveSample(events, r);

emit(normalise(events, r));

// ------------------------------------------------------------------------------------------
function normalise(events, r) {
  if (r.notFound) return fail(METHOD, 'unsupported', 'claude CLI not found on PATH');
  if (r.timedOut) return fail(METHOD, 'network', `no result within ${r.ms} ms (child killed)`, { latencyMs: r.ms });

  const res = events.findLast((e) => e.type === 'result') ?? null;
  const assistants = events.filter((e) => e.type === 'assistant');
  const withReport = assistants.findLast((e) => e.usage_report && typeof e.usage_report === 'object') ?? null;
  const text = assistants.flatMap((e) => (e.message?.content ?? []).filter((b) => b?.type === 'text').map((b) => b.text)).join('\n')
    || (typeof res?.result === 'string' ? res.result : '');
  const diag = {
    latencyMs: r.ms,
    exitCode: r.code,
    eventTypes: summariseTypes(events),
    modelTurns: res?.num_turns ?? null,
    costUsd: res?.total_cost_usd ?? null,
    apiDurationMs: res?.duration_api_ms ?? null,
    localCommand: res?.local_command ?? null,
    credentialExpiresAt: res?.credential_expires_at ?? null,
    rateLimitEvents: events.filter((e) => e.type === 'rate_limit_event').length,
  };

  if (!events.length) {
    return fail(METHOD, 'parse', `exit ${r.code}; no JSON events on stdout; stderr: ${scrubString(r.stderr).slice(0, 160)}`, diag);
  }
  if (!withReport) {
    // Observed 2026-12-18 (CLI 2.1.346) on a logged-out config dir: exit 0, is_error false, the text holds
    // only the local "Session" block, no usage_report, and system/init says apiKeySource "none".
    const init = events.find((e) => e.type === 'system' && e.subtype === 'init');
    if (init?.apiKeySource === 'none') {
      return fail(METHOD, 'signin', 'config dir has no login (system/init apiKeySource=none); /usage returned the session block only', diag);
    }
    const cls = classifyText(text, res);
    return fail(METHOD, cls === 'unknown' ? 'unsupported' : cls,
      `no usage_report on the /usage message (apiKeySource=${init?.apiKeySource ?? '?'}); text: ${scrubString(text).replace(/\s+/g, ' ').slice(0, 120)}`, diag);
  }

  const rl = withReport.usage_report.rate_limits;
  if (rl == null) {
    return fail(METHOD, classifyText(text, res) === 'unknown' ? 'unsupported' : classifyText(text, res),
      'usage_report.rate_limits is null (CLI could not get plan usage: rate limited, or token lacks user:profile)', diag);
  }
  if (!Array.isArray(rl.limits)) {
    return fail(METHOD, 'unsupported', 'usage_report.rate_limits.limits is null (no rows to report)', diag);
  }

  const windows = rl.limits.map(rowToWindow);
  return result(METHOD, {
    ok: true,
    plan: null, // not part of usage_report; take it from auth-status.mjs (subscriptionType / planTier)
    windows,
    extraUsage: rl.extra_usage ?? null,
    ...diag,
  });
}

// SDKUsageReport rows carry the server's meter `kind` ("session", "weekly_all", "weekly_scoped", ...)
// and `group` ("session", "weekly") but no explicit duration. The docs say to classify on `kind`,
// never on label or order, so kind/group is mapped to a duration and the duration decides the bucket.
function minutesForRow(row) {
  const k = `${row.kind ?? ''}`.toLowerCase();
  const g = `${row.group ?? ''}`.toLowerCase();
  if (k === 'session' || g === 'session' || k.includes('five_hour')) return 300;
  if (k.startsWith('weekly') || g === 'weekly' || k.includes('seven_day')) return 7 * 1440;
  if (k.startsWith('monthly') || g === 'monthly') return 30 * 1440;
  if (k.startsWith('daily') || g === 'daily') return 1440;
  return null;
}

function rowToWindow(row) {
  const windowMinutes = minutesForRow(row);
  const scope = row.scope?.model?.display_name ?? row.scope?.surface?.display_name ?? null;
  let resetsAt = null;
  if (typeof row.resets_at === 'string') {
    const t = Date.parse(row.resets_at);
    if (Number.isFinite(t)) resetsAt = new Date(t).toISOString();
  }
  return {
    kind: kindFromMinutes(windowMinutes),
    label: scope ? `${row.kind} (${scope})` : `${row.kind}`,
    windowMinutes,
    usedPercent: clampPercent(row.percent),
    resetsAt,
    // extras the real collector may want; harmless for consumers of the normalised shape
    meterKind: row.kind ?? null,
    scoped: Boolean(row.scope),
    severity: row.severity ?? null,
    isActive: row.is_active ?? null,
  };
}

function classifyText(text, res) {
  const t = `${text} ${res?.subtype ?? ''} ${(res?.errors ?? []).join(' ')}`.toLowerCase();
  if (/not logged in|please run \/login|invalid api key|authentication_failed|login (expired|reached)/.test(t)) return 'signin';
  if (/expired/.test(t)) return 'expired';
  if (/rate.?limited|too many requests|429/.test(t)) return 'ratelimited';
  if (/unknown command|isn't available|not available/.test(t)) return 'unsupported';
  if (/network|econn|enotfound|timed out|offline|fetch failed/.test(t)) return 'network';
  return 'unknown';
}

function summariseTypes(events) {
  const c = {};
  for (const e of events) {
    const k = e.subtype ? `${e.type}/${e.subtype}` : `${e.type}`;
    c[k] = (c[k] ?? 0) + 1;
  }
  return c;
}

async function saveSample(events, r) {
  // Learn this account's identity strings (in memory only) so they can be scrubbed everywhere.
  const secrets = [];
  try {
    const a = await runClaude(['auth', 'status', '--json'], { configDir, timeoutMs: 30_000 });
    const j = JSON.parse(a.stdout);
    for (const k of ['email', 'orgName', 'orgId', 'storedLoginOrganizationUuid']) {
      if (typeof j[k] === 'string' && j[k].length >= 3) secrets.push([j[k], `<${k}>`]);
    }
    if (typeof j.email === 'string' && j.email.includes('@')) secrets.push([j.email.split('@')[0], '<email-local-part>']);
  } catch { /* scrub by pattern only */ }
  const scrub = (s) => { let o = s; for (const [v, ph] of secrets) o = o.split(v).join(ph); return scrubString(o); };
  const count = (label) => (v) => (Array.isArray(v) ? `<${v.length} ${label}>` : v && typeof v === 'object' ? `<object: ${Object.keys(v).length} keys>` : v);
  const rules = {
    session_id: '<uuid>', uuid: '<uuid>', cwd: '<path>', user_message_uuid: '<uuid>',
    tools: count('tool names'), mcp_servers: count('servers'), slash_commands: count('commands'),
    agents: count('agents'), skills: count('skills'), plugins: count('plugins'), plugin_errors: count('errors'),
    memory_paths: count('paths'), capabilities: count('capabilities'), signature: '<signature>',
    original_cwd: '<path>', messaging_socket_path: '<pipe-path>', powershell_path: '<path>', id: '<id>',
  };
  const deep = (v) => (typeof v === 'string' ? scrub(v) : Array.isArray(v) ? v.map(deep) : v && typeof v === 'object' ? Object.fromEntries(Object.entries(v).map(([k, x]) => [k, deep(x)])) : v);
  const sample = {
    _note: 'Redacted capture. Real field names, numbers and timestamps; identity strings replaced by placeholders; long lists collapsed to counts.',
    _command: `claude ${args.map((a) => (a === '' ? '""' : a)).join(' ')}`,
    _exitCode: r.code,
    _latencyMs: r.ms,
    _stderrBytes: r.stderr.length,
    events: deep(redact(events, rules)),
  };
  mkdirSync(path.dirname(path.resolve(samplePath)), { recursive: true });
  writeFileSync(samplePath, JSON.stringify(sample, null, 2) + '\n');
}
