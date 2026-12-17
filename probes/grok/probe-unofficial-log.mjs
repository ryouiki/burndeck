// burndeck probe - Grok, UNOFFICIAL path #2 (opt-in): passive log scrape.
//
// Reads the newest `billing: fetched credits config` line of $GROK_HOME/logs/unified.jsonl.
// Zero network, zero token access, read-only. The value is only as fresh as the last time the
// grok CLI itself fetched billing (TUI start, /usage, or an ACP `_x.ai/billing` call), so `asOf`
// is the LOG LINE's timestamp, not "now".
//
// Flags: --verbose          add `extra` (age, prepaid balance, ...)
//        --max-age-min <n>  report ok:false/"expired" when the line is older than n minutes
import { join } from 'node:path';
import { GROK_HOME, result, fail, windowsFromCreditsConfig, creditsExtra, newestBillingEntry } from './lib.mjs';

const SOURCE = 'unofficial';
const METHOD = 'file:~/.grok/logs/unified.jsonl (billing: fetched credits config)';

function argNum(flag) {
  const i = process.argv.indexOf(flag);
  const n = i >= 0 ? Number(process.argv[i + 1]) : NaN;
  return Number.isFinite(n) ? n : null;
}

function main() {
  const file = join(GROK_HOME, 'logs', 'unified.jsonl');
  let entry;
  try {
    entry = newestBillingEntry(file);
  } catch (e) {
    return fail(SOURCE, METHOD, e.code === 'ENOENT' ? 'unsupported' : 'unknown', `cannot read unified.jsonl: ${e.code || e.message}`);
  }
  if (!entry) return fail(SOURCE, METHOD, 'unsupported', 'no "billing: fetched credits config" line in unified.jsonl (CLI has not fetched billing, or this build logs differently)');

  const cfg = entry.ctx.config;
  const { windows, assumedZero } = windowsFromCreditsConfig(cfg);
  if (!windows.length) return fail(SOURCE, METHOD, 'parse', 'log line has no currentPeriod.end');

  const now = Date.now();
  const asOf = new Date(entry.ts).toISOString();
  const ageMin = Math.round((now - Date.parse(asOf)) / 60000);
  const w = windows[0];
  let rolledOver = false;
  // The logged period has already ended: the percentage belongs to a previous window.
  // Project the next reset from the fixed anchor and drop the stale percentage.
  if (Date.parse(w.resetsAt) <= now && w.windowMinutes) {
    rolledOver = true;
    const step = w.windowMinutes * 60000;
    const periods = Math.floor((now - Date.parse(w.resetsAt)) / step) + 1;
    w.resetsAt = new Date(Date.parse(w.resetsAt) + periods * step).toISOString();
    w.usedPercent = null;
  }
  const extra = { ageMinutes: ageMin, rolledOver, loggedByCliVersion: entry.ver ?? null, ...creditsExtra(cfg, assumedZero) };
  const plan = entry.ctx.subscriptionTier ?? entry.ctx.subscription_tier ?? null;
  const maxAge = argNum('--max-age-min');
  if (maxAge != null && ageMin > maxAge) {
    return result({ source: SOURCE, method: METHOD, ok: false, plan, windows, asOf, error: { class: 'expired', detail: `newest billing log line is ${ageMin} min old (limit ${maxAge})` }, extra });
  }
  return result({ source: SOURCE, method: METHOD, ok: true, plan, windows, asOf, extra });
}

let out;
try { out = main(); } catch (e) { out = fail(SOURCE, METHOD, 'unknown', e?.message ?? String(e)); }
console.log(JSON.stringify(out, null, 2));
process.exitCode = out.ok ? 0 : 1;
