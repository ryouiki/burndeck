// burndeck probe - Grok, OFFICIAL path (default collector).
//
// One read through the vendor's own CLI binary; this script never opens auth.json and never
// talks to an xAI host itself.
//   Step 1  `grok usage --json`              documented command (user guide 17-sessions.md).
//                                            On the "shell route" (legacy 1.x stable) it exits 1 with
//                                            "can't show your plan's usage here yet" BY DESIGN.
//   Step 2  `grok agent stdio` (ACP)         documented protocol (15-agent-mode.md) -> initialize ->
//           extension method `_x.ai/billing` NOT listed in the bundled docs; -32601 = absent.
//
// Flags: --strict   documented command only, no ACP fallback
//        --verbose  add an `extra` object (per-step timings, prepaid balance, ...)
import {
  grokExe, run, acpSession, ACP_INIT_PARAMS, result, fail, redactText,
  windowsFromUsageJson, windowsFromCreditsConfig, creditsExtra,
} from './lib.mjs';

const SOURCE = 'official';
const M_CLI = 'cli:grok usage --json';
const M_ACP = 'acp:grok agent stdio -> _x.ai/billing';
const STRICT = process.argv.includes('--strict');

async function viaCli(exe) {
  const r = await run(exe, ['usage', '--json'], { timeoutMs: 15000 });
  const step = { step: M_CLI, exitCode: r.code, ms: r.ms };
  if (r.spawnError) return { step, error: { class: 'unsupported', detail: `spawn failed: ${r.spawnError.code || r.spawnError.message}` }, fallthrough: false };
  if (r.timedOut) return { step, error: { class: 'network', detail: 'grok usage --json timed out after 15 s' }, fallthrough: true };
  const text = `${r.stderr}\n${r.stdout}`;
  if (r.code === 0) {
    if (/managed by your team/i.test(text)) return { step, error: { class: 'unsupported', detail: 'Usage limits are managed by your team.' }, fallthrough: false };
    let j = null;
    try { j = JSON.parse(r.stdout); } catch {}
    const windows = windowsFromUsageJson(j);
    if (windows) return { step, ok: { plan: typeof j.plan === 'string' ? j.plan : null, windows, extra: { payAsYouGo: j.payAsYouGo ?? null } } };
    return { step, error: { class: 'parse', detail: `unexpected stdout from grok usage --json: ${redactText(r.stdout).slice(0, 160)}` }, fallthrough: true };
  }
  if (/can't show your plan's usage here yet/i.test(text)) return { step, error: { class: 'unsupported', detail: 'shell route: `grok usage` cannot report plan usage on this CLI build (exit 1)' }, fallthrough: true };
  if (/can't report usage yet/i.test(text)) return { step, error: { class: 'unsupported', detail: 'background service too old to report usage (exit 1)' }, fallthrough: true };
  if (/not signed in|sign in|log ?in/i.test(text)) return { step, error: { class: 'signin', detail: redactText(r.stderr) || 'not signed in' }, fallthrough: false };
  return { step, error: { class: 'unknown', detail: `exit ${r.code}: ${redactText(r.stderr)}` }, fallthrough: true };
}

async function viaAcp() {
  const t0 = Date.now();
  const step = { step: M_ACP, ms: 0 };
  let s;
  try {
    s = acpSession();
    await s.request('initialize', ACP_INIT_PARAMS, 8000);
    step.initMs = Date.now() - t0;
    const reply = await s.request('_x.ai/billing', {}, 8000);
    step.ms = Date.now() - t0;
    if (reply.error) {
      const { code, message } = reply.error;
      step.rpcError = code;
      if (code === -32601) return { step, error: { class: 'unsupported', detail: '_x.ai/billing not implemented by this CLI build (JSON-RPC -32601)' } };
      const m = String(message ?? '');
      const cls = /auth|sign|log ?in|401|unauthor|credential/i.test(m) ? 'signin'
        : /429|rate/i.test(m) ? 'ratelimited'
        : /network|connect|dns|timed? ?out/i.test(m) ? 'network' : 'unknown';
      return { step, error: { class: cls, detail: `JSON-RPC ${code}: ${redactText(m)}` } };
    }
    const cfg = reply.result?.config;
    const { windows, assumedZero } = windowsFromCreditsConfig(cfg);
    if (!windows.length) return { step, error: { class: 'parse', detail: 'billing reply has no currentPeriod.end' } };
    const plan = reply.result.subscription_tier ?? reply.result.subscriptionTier ?? null;
    return { step, ok: { plan, windows, extra: creditsExtra(cfg, assumedZero) } };
  } catch (e) {
    step.ms = Date.now() - t0;
    return { step, error: { class: e.cls || 'unknown', detail: redactText(e.message) } };
  } finally {
    if (s) await s.close();
  }
}

async function main() {
  const exe = grokExe();
  if (!exe) return fail(SOURCE, M_CLI, 'unsupported', 'grok CLI not installed ($GROK_HOME/bin/grok not found)');
  const steps = [];
  const a = await viaCli(exe);
  steps.push({ ...a.step, outcome: a.ok ? 'ok' : a.error.class });
  if (a.ok) return result({ source: SOURCE, method: M_CLI, ok: true, plan: a.ok.plan, windows: a.ok.windows, extra: { steps, ...a.ok.extra } });
  if (STRICT || !a.fallthrough) return result({ source: SOURCE, method: M_CLI, ok: false, error: a.error, extra: { steps } });
  const b = await viaAcp();
  steps.push({ ...b.step, outcome: b.ok ? 'ok' : b.error.class });
  if (b.ok) return result({ source: SOURCE, method: M_ACP, ok: true, plan: b.ok.plan, windows: b.ok.windows, extra: { steps, ...b.ok.extra } });
  return result({ source: SOURCE, method: M_ACP, ok: false, error: b.error, extra: { steps, firstError: a.error } });
}

const out = await main().catch((e) => fail(SOURCE, M_CLI, 'unknown', e?.message ?? String(e)));
console.log(JSON.stringify(out, null, 2));
process.exitCode = out.ok ? 0 : 1;
