// Prints NON-SECRET metadata about $CODEX_HOME/auth.json. Read-only. Never prints token values or identities.
import { readFileSync, statSync } from 'node:fs';
import { homedir } from 'node:os';
import { join } from 'node:path';

const home = process.env.CODEX_HOME || join(homedir(), '.codex');
const file = join(home, 'auth.json');
const out = { file: 'auth.json', ok: false };
try {
  const st = statSync(file);
  out.mtime = st.mtime.toISOString();
  out.size = st.size;
  const j = JSON.parse(readFileSync(file, 'utf8'));
  out.topLevelKeys = Object.keys(j);
  out.authMode = j.auth_mode ?? null;
  out.hasApiKey = typeof j.OPENAI_API_KEY === 'string' && j.OPENAI_API_KEY.length > 0;
  out.lastRefresh = j.last_refresh ?? null;
  const t = j.tokens || {};
  out.tokenKeys = Object.keys(t);
  const claims = (jwt) => {
    try { return JSON.parse(Buffer.from(String(jwt).split('.')[1], 'base64url').toString('utf8')); } catch { return null; }
  };
  const describe = (c) => {
    if (!c) return null;
    const d = { claimKeys: Object.keys(c) };
    if (typeof c.exp === 'number') { d.exp = new Date(c.exp * 1000).toISOString(); d.expiresInMinutes = Math.round((c.exp * 1000 - Date.now()) / 60000); }
    if (typeof c.iat === 'number') d.iat = new Date(c.iat * 1000).toISOString();
    const a = c['https://api.openai.com/auth'];
    if (a && typeof a === 'object') { d.authClaimKeys = Object.keys(a); d.planType = a.chatgpt_plan_type ?? null; }
    return d;
  };
  out.accessToken = describe(claims(t.access_token));
  out.idToken = describe(claims(t.id_token));
  out.hasAccountId = typeof t.account_id === 'string' && t.account_id.length > 0;
  out.hasRefreshToken = typeof t.refresh_token === 'string' && t.refresh_token.length > 0;
  out.ok = true;
} catch (e) { out.error = String(e && e.code || e && e.name || 'error'); }
console.log(JSON.stringify(out, null, 2));
