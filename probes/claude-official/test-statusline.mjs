#!/usr/bin/env node
// Offline test for statusline-capture.mjs + statusline-snapshot.mjs.
// Pipes realistic stdin documents (built from sample.statusline-stdin.documented.json) into the
// capture helper exactly the way Claude Code does (JSON on stdin, text on stdout) and checks the
// snapshot. Writes only below ./test-out/snapshots. No network, no CLI, no credentials.
//
// usage: node test-statusline.mjs
import { spawnSync } from 'node:child_process';
import { readFileSync, rmSync, mkdirSync, existsSync, readdirSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const outDir = path.join(here, 'test-out', 'snapshots');
rmSync(outDir, { recursive: true, force: true });
mkdirSync(outDir, { recursive: true });

const base = JSON.parse(readFileSync(path.join(here, 'sample.statusline-stdin.documented.json'), 'utf8'));
delete base._note; delete base._observed;
const nowS = Math.floor(Date.now() / 1000);
const R5 = nowS + 3 * 3600 + 120;        // 5h window resets in ~3h
const R7 = nowS + 4 * 86400 + 600;       // weekly window resets in ~4d

function doc({ session = 'sess-A', apiMs = 2300, limits } = {}) {
  const d = structuredClone(base);
  d.session_id = session;
  d.cost.total_api_duration_ms = apiMs;
  if (limits === undefined) delete d.rate_limits; else d.rate_limits = limits;
  return JSON.stringify(d);
}
function capture(stdin, extra = [], label = 'acct-test') {
  const t0 = performance.now();
  const r = spawnSync(process.execPath, [path.join(here, 'statusline-capture.mjs'), '--label', label, '--out-dir', outDir, ...extra],
    { input: stdin, encoding: 'utf8' });
  return { ...r, ms: performance.now() - t0 };
}
function snap(label = 'acct-test') { return JSON.parse(readFileSync(path.join(outDir, `${label}.json`), 'utf8')); }
function probe(label = 'acct-test', extra = []) {
  const r = spawnSync(process.execPath, [path.join(here, 'statusline-snapshot.mjs'), '--label', label, '--dir', outDir, '--verbose', ...extra], { encoding: 'utf8' });
  return JSON.parse(r.stdout);
}

let pass = 0, failN = 0;
function check(name, cond, info = '') {
  if (cond) { pass++; console.log(`  ok   ${name}`); } else { failN++; console.log(`  FAIL ${name} ${info}`); }
}

console.log('1. reader before any snapshot exists');
let p = probe('nobody');
check('ok=false, class unknown', p.ok === false && p.error.class === 'unknown', JSON.stringify(p.error));

console.log('2. session start: stdin has no rate_limits yet');
let r = capture(doc({ limits: undefined }));
check('exit 0', r.status === 0);
check('prints model only', r.stdout.trim() === '[Opus]', JSON.stringify(r.stdout));
check('placeholder snapshot, rate_limits null', snap().rate_limits === null && snap().capturedAt === null);
p = probe();
check('reader: ok=false, class unsupported', p.ok === false && p.error.class === 'unsupported');

console.log('3. first API response: both windows');
r = capture(doc({ apiMs: 2300, limits: { five_hour: { used_percentage: 23.5, resets_at: R5 }, seven_day: { used_percentage: 41.2, resets_at: R7 } } }));
check('status text shows both', /^\[Opus\] 5h 24% \(3h0\dm\) \| 7d 41% \(4d0h\)$/.test(r.stdout.trim()), JSON.stringify(r.stdout));
let s = snap();
check('snapshot has both windows', s.rate_limits.five_hour.used_percentage === 23.5 && s.rate_limits.seven_day.resets_at === R7);
check('no raw session id / cwd in snapshot', !JSON.stringify(s).includes('sess-A') && !JSON.stringify(s).includes('<path>'));
p = probe();
check('reader ok, 2 windows', p.ok === true && p.windows.length === 2);
check('reader classifies by duration', p.windows[0].kind === '5h' && p.windows[0].windowMinutes === 300 && p.windows[1].kind === 'weekly' && p.windows[1].windowMinutes === 10080);
check('reader converts epoch seconds to ISO', p.windows[0].resetsAt === new Date(R5 * 1000).toISOString());
console.log('     normalised:', JSON.stringify(p.windows.map((w) => [w.kind, w.usedPercent, w.resetsAt])));

console.log('4. same session, non-API re-render (vim/permission toggle): nothing changes on disk');
const before = readFileSync(path.join(outDir, 'acct-test.json'), 'utf8');
r = capture(doc({ apiMs: 2300, limits: { five_hour: { used_percentage: 23.5, resets_at: R5 }, seven_day: { used_percentage: 41.2, resets_at: R7 } } }));
check('file untouched', readFileSync(path.join(outDir, 'acct-test.json'), 'utf8') === before);

console.log('5. new API response in the same session: values move');
r = capture(doc({ apiMs: 9100, limits: { five_hour: { used_percentage: 31, resets_at: R5 }, seven_day: { used_percentage: 43, resets_at: R7 } } }));
s = snap();
check('5h 31, 7d 43', s.rate_limits.five_hour.used_percentage === 31 && s.rate_limits.seven_day.used_percentage === 43);

console.log('6. an old idle session of the same account re-renders with stale (lower) numbers');
capture(doc({ session: 'sess-OLD', apiMs: 500, limits: { five_hour: { used_percentage: 5, resets_at: R5 }, seven_day: { used_percentage: 30, resets_at: R7 } } }));
// first sighting of sess-OLD counts as fresh (it could be a brand-new session) -> accepted once ...
capture(doc({ session: 'sess-A', apiMs: 12000, limits: { five_hour: { used_percentage: 33, resets_at: R5 }, seven_day: { used_percentage: 44, resets_at: R7 } } }));
// ... but from now on its unchanged api_ms marks it as not fresh:
capture(doc({ session: 'sess-OLD', apiMs: 500, limits: { five_hour: { used_percentage: 5, resets_at: R5 }, seven_day: { used_percentage: 30, resets_at: R7 } } }));
s = snap();
check('stale re-render ignored (still 33 / 44)', s.rate_limits.five_hour.used_percentage === 33 && s.rate_limits.seven_day.used_percentage === 44, JSON.stringify(s.rate_limits));

console.log('7. stale session still pointing at the PREVIOUS 5h window');
capture(doc({ session: 'sess-OLD', apiMs: 500, limits: { five_hour: { used_percentage: 99, resets_at: R5 - 5 * 3600 } } }));
check('older window ignored', snap().rate_limits.five_hour.used_percentage === 33);

console.log('8. only one window present: the other one is kept');
capture(doc({ apiMs: 15000, limits: { five_hour: { used_percentage: 40, resets_at: R5 } } }));
s = snap();
check('5h updated, 7d kept', s.rate_limits.five_hour.used_percentage === 40 && s.rate_limits.seven_day.used_percentage === 44);

console.log('9. new 5h window (resets_at moved forward) with a lower percentage');
capture(doc({ session: 'sess-OLD', apiMs: 500, limits: { five_hour: { used_percentage: 2, resets_at: R5 + 5 * 3600 } } }));
check('later window wins even when not fresh', snap().rate_limits.five_hour.used_percentage === 2);

console.log('10. gateway spend_limit passthrough');
capture(doc({ apiMs: 20000, limits: { spend_limit: { used_percentage: 62.8, resets_at: nowS + 9 * 86400, used_usd: 314.12, limit_usd: 500, period: 'monthly' } } }), [], 'acct-gw');
p = probe('acct-gw');
check('monthly window from period', p.ok && p.windows[0].kind === 'monthly' && p.windows[0].usedPercent === 62.8, JSON.stringify(p.windows));

console.log('11. reader after the stored reset time has passed');
p = probe('acct-test', ['--now', new Date((R5 + 6 * 3600) * 1000).toISOString()]);
const w5 = p.windows.find((w) => w.kind === '5h');
check('5h reported as rolled over (unknown %, no reset)', w5.usedPercent === null && w5.resetsAt === null && w5.rolledOverSinceCapture === true);
check('weekly untouched', p.windows.find((w) => w.kind === 'weekly').usedPercent === 44);

console.log('12. --tee: stdin comes back byte-identical, snapshot still written');
const teeIn = doc({ session: 'sess-T', apiMs: 100, limits: { five_hour: { used_percentage: 11, resets_at: R5 }, seven_day: { used_percentage: 12, resets_at: R7 } } });
r = capture(teeIn, ['--tee'], 'acct-tee');
check('stdout === stdin', r.stdout === teeIn);
check('snapshot written', snap('acct-tee').rate_limits.five_hour.used_percentage === 11);

console.log('13. --chain: the existing statusline command keeps the display');
const chainCmd = `"${process.execPath}" -e "let s='';process.stdin.on('data',d=>s+=d).on('end',()=>console.log('EXISTING:'+JSON.parse(s).model.display_name))"`;
r = capture(teeIn, ['--chain', chainCmd], 'acct-chain');
check('chained output shown', r.stdout.trim() === 'EXISTING:Opus', JSON.stringify(r.stdout + r.stderr));
r = capture(teeIn, ['--chain', 'this-command-does-not-exist-xyz'], 'acct-chain');
check('broken chain falls back to own text', r.status === 0 && r.stdout.startsWith('[Opus] 5h 11%'), JSON.stringify(r.stdout));

console.log('14. garbage / empty stdin never breaks the status line');
r = capture('not json at all');
check('exit 0 + fallback text', r.status === 0 && r.stdout.trim() === '[Claude]', JSON.stringify(r.stdout));
r = capture('');
check('empty stdin: exit 0 + fallback text', r.status === 0 && r.stdout.trim() === '[Claude]');
check('good snapshot survived', snap().rate_limits.seven_day.used_percentage === 44);

console.log('15. malformed window objects are dropped');
capture(doc({ apiMs: 30000, limits: { five_hour: null, seven_day: { used_percentage: 'x', resets_at: 'y' }, weird: 7 } }), [], 'acct-bad');
check('nothing captured', snap('acct-bad').rate_limits === null);

console.log('16. label sanitising (no path escape)');
capture(teeIn, [], '..\\..\\evil/name');
check('file stays inside out-dir', existsSync(path.join(outDir, '_.._evil_name.json')), readdirSync(outDir).join(','));

console.log('17. no temp files left behind');
check('no *.tmp', readdirSync(outDir).every((f) => !f.endsWith('.tmp')), readdirSync(outDir).join(','));

console.log('18. latency of one invocation (node start + read + atomic write)');
const times = [];
for (let i = 0; i < 12; i++) {
  times.push(capture(doc({ apiMs: 40000 + i, limits: { five_hour: { used_percentage: 41 + i, resets_at: R5 + 5 * 3600 }, seven_day: { used_percentage: 44, resets_at: R7 } } })).ms);
}
times.sort((a, b) => a - b);
console.log(`     median ${times[6].toFixed(0)} ms, min ${times[0].toFixed(0)} ms, max ${times.at(-1).toFixed(0)} ms (12 runs, includes spawnSync overhead)`);
check('median under the 300 ms statusline debounce', times[6] < 300);

console.log(`\n${pass} passed, ${failN} failed`);
process.exitCode = failN ? 1 : 0;
