// Offline self-test: no network, no real credentials, no grok process.
// Exercises the mappers with the synthetic shapes in sample.*.redacted.json and the
// non-network branches of the unofficial probes against fixture GROK_HOME folders.
import { spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import assert from 'node:assert/strict';
import { windowsFromCreditsConfig, windowsFromUsageJson, kindFromMinutes, redact } from './lib.mjs';

const here = dirname(fileURLToPath(import.meta.url));
let n = 0;
const t = (name, fn) => { fn(); n++; console.log(`ok - ${name}`); };
const runProbe = (script, home, args = []) => {
  const r = spawnSync(process.execPath, [join(here, script), ...args], { env: { ...process.env, GROK_HOME: resolve(here, 'fixtures', home) }, encoding: 'utf8' });
  return { code: r.status, json: JSON.parse(r.stdout) };
};

t('kindFromMinutes classifies by duration', () => {
  assert.equal(kindFromMinutes(300), '5h');
  assert.equal(kindFromMinutes(10080), 'weekly');
  assert.equal(kindFromMinutes(43200), 'monthly');
  assert.equal(kindFromMinutes(1440), 'other');
  assert.equal(kindFromMinutes(null), 'other');
});

t('credits config (ACP sample) -> one weekly window', () => {
  const s = JSON.parse(readFileSync(join(here, 'sample.acp-billing.redacted.json'), 'utf8'));
  const { windows, assumedZero } = windowsFromCreditsConfig(s.reply.result.config);
  assert.equal(assumedZero, false);
  assert.deepEqual(windows, [{ kind: 'weekly', label: 'Weekly usage pool', windowMinutes: 10080, usedPercent: 25, resetsAt: '2026-12-21T08:00:00.123Z' }]);
});

t('credits config without creditUsagePercent -> 0 %, flagged', () => {
  const { windows, assumedZero } = windowsFromCreditsConfig({ currentPeriod: { type: 'USAGE_PERIOD_TYPE_WEEKLY', start: '2026-12-14T08:00:00.123456+00:00', end: '2026-12-21T08:00:00.123456+00:00' } });
  assert.equal(assumedZero, true);
  assert.equal(windows[0].usedPercent, 0);
  assert.equal(windows[0].kind, 'weekly');
});

t('credits config without a period -> no window', () => {
  assert.deepEqual(windowsFromCreditsConfig({ creditUsagePercent: 5 }).windows, []);
});

t('grok usage --json (third-party shape, unverified here) -> weekly window', () => {
  const w = windowsFromUsageJson({ status: 'ok', plan: 'Premium', period: 'weekly', usedPercent: 31.25, resetsAt: '2026-12-20T12:00:00Z', partialFailure: null });
  assert.deepEqual(w, [{ kind: 'weekly', label: 'Weekly usage pool', windowMinutes: 10080, usedPercent: 31.25, resetsAt: '2026-12-20T12:00:00.000Z' }]);
  assert.equal(windowsFromUsageJson({ status: 'ok', usedPercent: 140, period: 'weekly', partialFailure: null }), null);
  assert.equal(windowsFromUsageJson({ status: 'ok', usedPercent: 10, period: 'weekly', partialFailure: { reason: 'x' } }), null);
});

t('redact hides ids, emails, tokens, keeps numbers', () => {
  const r = redact({ email: 'test@example.invalid', user_id: 'x', refresh_token: 'abc', n: 3, s: 'id 123e4567-e89b-12d3-a456-426614174000 here' });
  assert.deepEqual(r, { email: '<email>', user_id: '<user_id>', refresh_token: '<secret>', n: 3, s: 'id <uuid> here' });
});

t('http probe: expired token -> class "expired", no request', () => {
  const { code, json } = runProbe('probe-unofficial-http.mjs', 'home-expired');
  assert.equal(code, 1);
  assert.equal(json.ok, false);
  assert.equal(json.source, 'unofficial');
  assert.equal(json.error.class, 'expired');
});

t('http probe: cursor::session only -> class "unsupported", no request', () => {
  const { json } = runProbe('probe-unofficial-http.mjs', 'home-cursor');
  assert.equal(json.error.class, 'unsupported');
});

t('http probe: no auth.json -> class "signin", no request', () => {
  const { json } = runProbe('probe-unofficial-http.mjs', 'home-log');
  assert.equal(json.error.class, 'signin');
});

t('log probe: torn last line skipped, ended period rolled forward', () => {
  const dir = mkdtempSync(join(tmpdir(), 'burndeck-test-'));
  try {
    mkdirSync(join(dir, 'logs'));
    const { line } = JSON.parse(readFileSync(join(here, 'sample.log-line.redacted.json'), 'utf8'));
    line.ts = '2020-01-01T12:00:00.123Z';
    line.ctx.config.currentPeriod.start = '2019-12-30T08:00:00Z';
    line.ctx.config.currentPeriod.end = '2020-01-06T08:00:00Z';
    writeFileSync(join(dir, 'logs', 'unified.jsonl'), JSON.stringify(line) + '\n{"ts":');
    const { code, json } = runProbe('probe-unofficial-log.mjs', dir);
    assert.equal(code, 0);
    assert.equal(json.plan, 'SuperGrok');
    assert.equal(json.asOf, '2020-01-01T12:00:00.123Z');
    assert.equal(json.windows[0].kind, 'weekly');
    assert.equal(json.windows[0].usedPercent, null); // period already over
    assert.ok(Date.parse(json.windows[0].resetsAt) > Date.now());
    assert.equal(new Date(json.windows[0].resetsAt).toISOString().slice(11, 19), '08:00:00');
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

t('log probe: no log file -> class "unsupported"', () => {
  const { json } = runProbe('probe-unofficial-log.mjs', 'home-expired');
  assert.equal(json.error.class, 'unsupported');
});

console.log(`\n${n} checks passed`);
