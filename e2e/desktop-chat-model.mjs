// End-to-end test of chat model restoration across cold restarts (simulating app updates),
// drawer switches, web-synced chats, empty new chats, and stale models on the compiled Dioxus app:
//   OBSCURIFY_API=http://127.0.0.1:8080 cargo build --no-default-features --features e2e
//   node e2e/desktop-chat-model.mjs
import { execFileSync } from 'node:child_process';
import { mkdtempSync, readFileSync, writeFileSync, rmSync, existsSync } from 'node:fs';
import { tmpdir, homedir } from 'node:os';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = dirname(dirname(fileURLToPath(import.meta.url)));
const API = process.env.OBSCURIFY_API || 'http://127.0.0.1:8080';
const BIN = process.env.OBSCURIFY_BIN || (existsSync(join(ROOT, 'target/debug/obscurify'))
  ? join(ROOT, 'target/debug/obscurify')
  : join(ROOT, 'target/release/obscurify'));
const ACCOUNT = process.env.ACCOUNT
  || readFileSync(join(homedir(), '.config/obscurify-code/e2e-account'), 'utf8').trim();

const ok = (cond, what) => {
  if (!cond) throw new Error('FAILED: ' + what);
  console.log('ok -', what);
};

// Fetch real catalogue from the live server and pick 4 distinct non-uncensored, available models
// (the `e2e` feature enables `play`, which filters out uncensored/roleplay models).
const [modelsRes, uncRes] = await Promise.all([
  fetch(API + '/models').then((r) => r.json()),
  fetch(API + '/uncensored_models').then((r) => r.json()).catch(() => ({ uncensored_models: [] })),
]);
const uncPatterns = (uncRes.uncensored_models || []).map((p) => p.toLowerCase());
const isUnc = (m) => {
  const id = (m.id || '').toLowerCase();
  const name = (m.name || '').toLowerCase();
  const cats = (m.categories || []).map((c) => c.toLowerCase());
  if (cats.includes('uncensored') || cats.includes('roleplay')) return true;
  if (id.includes('uncensored') || name.includes('uncensored') || id.includes('heretic') || name.includes('heretic')) return true;
  return uncPatterns.some((p) => p.endsWith('*') ? id.startsWith(p.slice(0, -1)) : id === p || id.endsWith('/' + p));
};
const usable = (modelsRes.data || []).filter((m) => !m.decisions && m.available !== false && !isUnc(m));
ok(usable.length >= 4, `catalogue has at least 4 usable non-uncensored models (${usable.length})`);

const shortName = (m) => (m.name || m.id).replace(/^[^:]*:\s*/, '').trim();
const [mA, mB, mC, mFav] = usable.slice(0, 4);
console.log('models:', { mA: mA.id, mB: mB.id, mC: mC.id, mFav: mFav.id });

const dataDir = mkdtempSync(join(tmpdir(), 'obs-chat-model-e2e-'));
const jsDir = mkdtempSync(join(tmpdir(), 'obs-chat-model-js-'));

function execPhase(name, bodyJs) {
  const scriptPath = join(jsDir, `${name}.js`);
  const script = `
const log = s => dioxus.send({log: String(s)});
const sleep = ms => new Promise(r => setTimeout(r, ms));
const $ = s => document.querySelector(s);
const $$ = s => [...document.querySelectorAll(s)];
const text = e => (e && e.textContent || '').trim();
const byText = (sel, t) => $$(sel).find(e => text(e).includes(t));
let failures = 0;
const ok = (c, what) => { if (!c) failures++; log((c ? 'ok - ' : 'FAILED - ') + what); return c; };
async function until(f, ms = 30000, what = '') {
  const t = Date.now();
  while (Date.now() - t < ms) {
    try { const v = f(); if (v) return v; } catch (_) {}
    await sleep(200);
  }
  throw new Error('timed out waiting for ' + what);
}
async function click(sel, t, ms = 30000) {
  const el = await until(() => { const e = t ? byText(sel, t) : $(sel); return e && !e.disabled && e; }, ms, sel + (t ? ' "' + t + '"' : ''));
  el.click();
  await sleep(300);
  return el;
}
async function type(sel, value) {
  const el = await until(() => $(sel), 30000, sel);
  el.value = value;
  el.dispatchEvent(new Event('input', {bubbles: true}));
  await sleep(200);
}
const title = () => text($('.title.model')).replace(/\\s*▾$/, '').trim();
(async () => {
  try {
${bodyJs}
  } catch (e) {
    failures++;
    log('FAILED - ' + (e && e.message ? e.message : String(e)) + ' | title=' + title());
  }
  dioxus.send({done: failures === 0});
})();
`;
  writeFileSync(scriptPath, script);
  console.log(`\n=== Phase: ${name} ===`);
  try {
    execFileSync('xvfb-run', ['-a', BIN], {
      env: { ...process.env, OBSCURIFY_DATA: dataDir, OBSCURIFY_E2E_JS: scriptPath },
      stdio: 'inherit',
      timeout: 60000,
    });
  } catch (err) {
    throw new Error(`Phase ${name} failed (status ${err.status})`);
  }
}

try {
  // Phase 1: Sign in with 0 chats. Verify empty chat opens on favorite/plan default after restart.
  execPhase('1-signin', `
    await until(() => $('.login input'), 30000, 'login input');
    await type('.login input', ${JSON.stringify(ACCOUNT)});
    await click('button', 'Sign In');
    await until(() => $('#composer'), 30000, 'composer');
    const notNow = byText('button', 'Not now');
    if (notNow) { notNow.click(); await sleep(300); }
    // Wait for /models and /account_tier to settle.
    await until(() => title().length > 0 && !title().includes('Loading'), 15000, 'initial model');
    await sleep(1500);
    ok(true, 'signed in, initial model: ' + title());
  `);

  // Seed favorite = mFav and hand-pick mA in settings.json with NO saved chats yet.
  const settingsPath = join(dataDir, 'settings.json');
  const s1 = JSON.parse(readFileSync(settingsPath, 'utf8'));
  s1.favorites = [mFav.id];
  s1.model = mA.id;
  writeFileSync(settingsPath, JSON.stringify(s1));

  // Phase 2: Cold restart with 0 saved chats -> open_on_plan_default still picks first favorite.
  execPhase('2-empty-restart', `
    await until(() => $('#composer'), 30000, 'composer');
    await until(() => title().includes(${JSON.stringify(shortName(mFav))}), 15000, 'favorite on empty chat');
    ok(title().includes(${JSON.stringify(shortName(mFav))}), 'empty chat restart opens on first favorite: ' + title());
  `);
  ok(JSON.parse(readFileSync(settingsPath, 'utf8')).model === mFav.id, 'settings.json saved favorite on empty chat');

  // Seed 4 saved conversations on disk while settings.json holds mFav (simulating stale settings + app update):
  // - c1 (newest, opened on cold start): Android chat on mA
  // - c2: Android chat on mB
  // - c3: web-synced chat whose messages lack per-message model, carrying extra.model = mC
  // - c4: chat whose model was removed from the catalogue
  const now = Date.now();
  writeFileSync(join(dataDir, 'chats.json'), JSON.stringify([
    { id: 'c1', title: 'Chat Alpha', updated: now },
    { id: 'c2', title: 'Chat Beta', updated: now - 1000 },
    { id: 'c3', title: 'Chat Synced Web', updated: now - 2000 },
    { id: 'c4', title: 'Chat Removed Model', updated: now - 3000 },
  ]));
  writeFileSync(join(dataDir, 'chat-c1.json'), JSON.stringify({
    id: 'c1', title: 'Chat Alpha',
    messages: [
      { role: 'user', content: 'Hi Alpha' },
      { role: 'assistant', content: 'Hello from Alpha', model: mA.id },
    ],
  }));
  writeFileSync(join(dataDir, 'chat-c2.json'), JSON.stringify({
    id: 'c2', title: 'Chat Beta',
    messages: [
      { role: 'user', content: 'Hi Beta' },
      { role: 'assistant', content: 'Hello from Beta', model: mB.id },
    ],
  }));
  writeFileSync(join(dataDir, 'chat-c3.json'), JSON.stringify({
    id: 'c3', title: 'Chat Synced Web',
    model: mC.id,
    messages: [
      { role: 'user', content: 'Hi from Web' },
      { role: 'assistant', content: 'Reply from Web' },
    ],
  }));
  writeFileSync(join(dataDir, 'chat-c4.json'), JSON.stringify({
    id: 'c4', title: 'Chat Removed Model',
    messages: [
      { role: 'user', content: 'Old question' },
      { role: 'assistant', content: 'Old reply', model: 'removed/no-longer-offered' },
    ],
  }));

  // Phase 3: Cold restart (simulating app update) with c1 active + favorite mFav + plan default competing.
  // Also test switching chats in the drawer (c2, web-synced c3, back to c1) and starting a New chat.
  execPhase('3-restart-and-drawer', `
    await until(() => $('#composer'), 30000, 'composer');
    await until(() => text($('.msg.assistant')).includes('Hello from Alpha'), 15000, 'c1 loaded');
    // Wait long enough for /models and /account_tier -> open_on_plan_default to finish.
    await sleep(2500);
    ok(title().includes(${JSON.stringify(shortName(mA))}),
      'cold restart keeps active chat model mA (not favorite/plan default): ' + title());

    // Switch to Chat Beta in drawer -> model switches to mB.
    await click('.bar .icon');
    await click('.drawer .item .grow', 'Chat Beta');
    await until(() => text($('.msg.assistant')).includes('Hello from Beta'), 10000, 'c2 loaded');
    ok(title().includes(${JSON.stringify(shortName(mB))}),
      'opening Chat Beta restores mB: ' + title());

    // Switch to web-synced Chat Synced Web -> model switches to mC (from extra.model).
    await click('.bar .icon');
    await click('.drawer .item .grow', 'Chat Synced Web');
    await until(() => text($('.msg.assistant')).includes('Reply from Web'), 10000, 'c3 loaded');
    ok(title().includes(${JSON.stringify(shortName(mC))}),
      'opening web-synced chat restores extra.model mC: ' + title());

    // Switch back to Chat Alpha -> model switches back to mA.
    await click('.bar .icon');
    await click('.drawer .item .grow', 'Chat Alpha');
    await until(() => text($('.msg.assistant')).includes('Hello from Alpha'), 10000, 'c1 reloaded');
    ok(title().includes(${JSON.stringify(shortName(mA))}),
      'switching back to Chat Alpha restores mA: ' + title());

    // Starting a New chat switches to first usable favorite (mFav).
    await click('.bar .icon');
    await click('.drawer .bar button', 'New chat');
    await until(() => title().includes(${JSON.stringify(shortName(mFav))}), 10000, 'new chat uses favorite');
    ok(title().includes(${JSON.stringify(shortName(mFav))}),
      'New chat switches to first usable favorite mFav: ' + title());
  `);

  // Phase 4: Cold restart when newest chat's model is no longer in the catalogue -> falls back to mFav.
  writeFileSync(join(dataDir, 'chats.json'), JSON.stringify([
    { id: 'c4', title: 'Chat Removed Model', updated: now + 5000 },
    { id: 'c1', title: 'Chat Alpha', updated: now },
  ]));
  execPhase('4-stale-model-fallback', `
    await until(() => $('#composer'), 30000, 'composer');
    await until(() => text($('.msg.assistant')).includes('Old reply'), 15000, 'c4 loaded');
    await until(() => title().includes(${JSON.stringify(shortName(mFav))}), 15000, 'fallback to favorite');
    ok(title().includes(${JSON.stringify(shortName(mFav))}),
      'removed conversation model falls back to first usable favorite: ' + title());
  `);
  ok(JSON.parse(readFileSync(settingsPath, 'utf8')).model === mFav.id, 'settings.json fell back to mFav');

  console.log('\nall ok');
} finally {
  rmSync(dataDir, { recursive: true, force: true });
  rmSync(jsDir, { recursive: true, force: true });
}
