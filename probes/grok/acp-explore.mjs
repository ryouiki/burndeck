// Dev tool (not a collector): drive `grok agent stdio` and print REDACTED JSON-RPC replies.
// Usage: node acp-explore.mjs [method[=jsonParams]] ...
//   node acp-explore.mjs                     -> initialize only
//   node acp-explore.mjs _x.ai/billing       -> initialize, then that method with {} params
// Each extra method that reaches the billing backend counts against the live-call budget.
import { acpSession, ACP_INIT_PARAMS, redact } from './lib.mjs';

const calls = process.argv.slice(2).map((a) => {
  const i = a.indexOf('=');
  return i < 0 ? { method: a, params: {} } : { method: a.slice(0, i), params: JSON.parse(a.slice(i + 1)) };
});

const s = acpSession();
const out = { pid: '<child>', steps: [] };
try {
  let t = Date.now();
  const init = await s.request('initialize', ACP_INIT_PARAMS, 15000);
  out.steps.push({ method: 'initialize', ms: Date.now() - t, reply: redact(init) });
  for (const c of calls) {
    t = Date.now();
    try {
      const r = await s.request(c.method, c.params, 15000);
      out.steps.push({ method: c.method, ms: Date.now() - t, reply: redact(r) });
    } catch (e) {
      out.steps.push({ method: c.method, ms: Date.now() - t, thrown: String(e.message) });
    }
  }
} catch (e) {
  out.error = String(e.message);
} finally {
  await s.close();
  out.notifications = [...new Set(s.notifications)];
  out.stderrBytes = s.stderr().length;
}
console.log(JSON.stringify(out, null, 2));
