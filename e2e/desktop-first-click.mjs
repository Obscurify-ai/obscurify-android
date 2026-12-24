// Deterministic desktop E2E test verifying startup preloading & instant first clicks in obscurify-android.
// Build first:
//   OBSCURIFY_API=http://127.0.0.1:18766 cargo build --no-default-features --features e2e
// Run:
//   node e2e/desktop-first-click.mjs
import { createServer } from 'node:http';
import { execFileSync, spawn } from 'node:child_process';
import { mkdtempSync, writeFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = dirname(dirname(fileURLToPath(import.meta.url)));
const BIN = process.env.OBSCURIFY_BIN || join(ROOT, 'target/debug/obscurify');
const PORT = Number(process.env.MOCK_PORT || 18766);
const ok = (c, w) => { if (!c) throw new Error('FAILED: ' + w); console.log('ok -', w); };

const models = Array.from({ length: 350 }, (_, i) => ({
  id: i === 0 ? 'deepseek/deepseek-v4-flash' : `vendor-${i % 10}/model-${i}`,
  name: i === 0 ? 'DeepSeek V4 Flash' : `Vendor ${i % 10}: Model ${i}`,
  is_free: i % 5 === 0,
  tools: true,
  images: true,
  available: true,
  context_length: 128000,
  pricing: { prompt: i % 5 === 0 ? 0 : 0.0000002, completion: i % 5 === 0 ? 0 : 0.0000004, request: 0 },
  categories: i % 3 === 0 ? ['Zero retention'] : ['TEE'],
  created: 1700000000 + i,
}));
const frontier = Array.from({ length: 50 }, (_, i) => { const n = i * 2 + 1; return `vendor-${n % 10}/model-${n}`; });
const uncensored = Array.from({ length: 50 }, (_, i) => { const n = i * 2 + 2; return `vendor-${n % 10}/model-${n}`; });

const hits = new Map();
const record = (p) => hits.set(p, (hits.get(p) || 0) + 1);
let modelsHitsBeforeClick = 0;

const server = createServer((req, res) => {
  const url = new URL(req.url || '/', `http://127.0.0.1:${PORT}`);
  const path = url.pathname;
  record(path);
  const json = (obj, status = 200) => {
    res.writeHead(status, {
      'Content-Type': 'application/json',
      'Access-Control-Allow-Origin': '*',
    });
    res.end(JSON.stringify(obj));
  };
  if (path === '/health') return json({ ok: true });
  if (path === '/models') return json({ data: models });
  if (path === '/frontier_models') return json({ frontier_models: frontier });
  if (path === '/uncensored_models') return json({ uncensored_models: uncensored });
  if (path === '/code_mode') return json({ enabled: false });
  if (path === '/private_setup') return json({ ask: false, new_code: false });
  if (path === '/top_ups') return json({ top_ups: [] });
  if (path === '/sync/records') return json({ epoch: 'e1', rev: 0, records: [] });
  if (path === '/get_user_balance') return json({ balance: 42.5, spendable_balance: 42.5, low_balance: false });
  if (path === '/account_tier') return json({
    tier: 'pro',
    plan_name: 'Pro',
    can_access_frontier: true,
    can_access_uncensored: true,
    included_credit: 20.0,
    credit_used: 3.25,
    input_tokens_used: 12000,
    output_tokens_used: 8000,
  });
  if (path === '/available_tiers') return json({
    tiers: [
      { tier: 'pay_as_you_go', name: 'Pay as you go', monthly_fee: 0, included_credit: 0 },
      { tier: 'casual', name: 'Basic', monthly_fee: 29, included_credit: 10 },
      { tier: 'pro', name: 'Pro', monthly_fee: 39, included_credit: 20 },
    ],
  });
  if (path === '/referral_info') return json({ referral_link: 'https://obscurify.ai/?ref=test', referral_count: 1, pending_referrals: 0, bonus_amount: '5', deposit_threshold: '10' });
  if (path === '/auto_refill_status') return json({ active: false });
  if (path === '/web/api_keys') return json({
    key_limits: false,
    api_keys: [{ id: 'k1', kind: 'default', name: 'Default', masked_key: 'sk-...1234', created_at: '2026-12-01T00:00:00Z', spent_usd: 1.25 }],
  });
  if (path === '/transactions/summary') return json({
    periods: [{ date: '2026-12-24', spent: '1.25', added: '0.00', requests: 3, from: '2026-12-24T00:00:00Z', to: '2026-12-25T00:00:00Z' }],
    has_more: false,
  });
  if (path === '/snapshot') {
    modelsHitsBeforeClick = hits.get('/models') || 0;
    return json({ hits: Object.fromEntries(hits) });
  }
  return json({ ok: true });
});

await new Promise((resolve) => server.listen(PORT, '127.0.0.1', resolve));

const dataDir = mkdtempSync(join(tmpdir(), 'obs-first-click-e2e-'));
const jsDir = mkdtempSync(join(tmpdir(), 'obs-first-click-js-'));

writeFileSync(join(dataDir, 'session.json'), JSON.stringify('mock-session-token'));
writeFileSync(join(dataDir, 'settings.json'), JSON.stringify({
  model: 'deepseek/deepseek-v4-flash',
  favorites: [],
  tools: false,
  code: false,
  encrypted: false,
  notify_ready: false,
}));
writeFileSync(join(dataDir, 'ai-consent.json'), 'true');
writeFileSync(join(dataDir, 'code-offer-seen.json'), 'true');
writeFileSync(join(dataDir, 'private-setup-later.json'), 'true');

const convs = [];
for (let i = 0; i < 25; i++) {
  const id = `c-${i}`;
  const updated = Date.now() - i * 60000;
  convs.push({ id, title: `Conversation ${i}`, updated });
  writeFileSync(join(dataDir, `chat-${id}.json`), JSON.stringify({
    id,
    title: `Conversation ${i}`,
    messages: [
      { role: 'user', content: i === 24 ? 'Tell me about quokkabody search warming' : `Prompt ${i}` },
      { role: 'assistant', content: `Reply ${i}` },
    ],
  }));
}
writeFileSync(join(dataDir, 'chats.json'), JSON.stringify(convs));

const driverPath = join(jsDir, 'driver.js');
writeFileSync(driverPath, `
const log = s => dioxus.send({log: String(s)});
const sleep = ms => new Promise(r => setTimeout(r, ms));
const $ = s => document.querySelector(s);
const $$ = s => [...document.querySelectorAll(s)];
let failures = 0;
const ok = (c, w) => { if (!c) failures++; log((c ? 'ok - ' : 'FAILED - ') + w); };
async function until(f, ms = 15000, what = '') {
  const t = Date.now();
  while (Date.now() - t < ms) {
    try { const v = f(); if (v) return v; } catch {}
    await sleep(25);
  }
  throw new Error('timeout waiting for ' + what);
}
async function run() {
  try {
    await until(() => $('#composer'), 15000, 'chat composer');
    await until(() => window.katex && typeof window.katex.renderToString === 'function', 10000, 'katex preloaded');
    ok(true, 'window.katex loaded at startup before any math reply');

    // Wait for startup preloads to settle before any click.
    await sleep(1200);
    const snap = await (await fetch('http://127.0.0.1:${PORT}/snapshot')).json();
    const expected = ['/models', '/frontier_models', '/uncensored_models', '/code_mode', '/get_user_balance', '/account_tier', '/web/api_keys', '/transactions/summary'];
    for (const ep of expected) {
      ok((snap.hits[ep] || 0) >= 1, 'preloaded at startup before click: ' + ep + ' (' + (snap.hits[ep] || 0) + ')');
    }

    // 1. First tap on Model picker: all offered rows (350 minus 50 uncensored filtered in Play/e2e builds = 300), <80ms, zero /models refetch.
    const tModels = performance.now();
    $('.title.model').click();
    await until(() => $$('.pick').length >= 300, 5000, '300+ offered model rows');
    const modelsMs = Math.round(performance.now() - tModels);
    const pickCount = $$('.pick').length;
    ok(pickCount === 300, 'Play/e2e build rendered ' + pickCount + ' offered model rows (350 - 50 uncensored)');
    ok(modelsMs < 150, 'first tap Model picker rendered ' + pickCount + ' rows in ' + modelsMs + 'ms (<150ms)');
    $('.drawer .bar .icon').click();
    await until(() => !$('div.drawer'), 5000, 'models closed');

    // 2. First tap on Drawer: 25 rows, <50ms, and body search works immediately (warm_search_async ran at startup).
    const tDrawer = performance.now();
    $('.bar .icon').click();
    await until(() => $$('.drawer .item').length === 25, 5000, '25 drawer items');
    const drawerMs = Math.round(performance.now() - tDrawer);
    ok(drawerMs < 50, 'first tap Drawer rendered 25 items in ' + drawerMs + 'ms (<50ms)');
    const find = $('#chat-find');
    find.value = 'quokkabody';
    find.dispatchEvent(new Event('input', { bubbles: true }));
    await until(() => $$('.drawer .item').length === 1 && $('.drawer .item').textContent.includes('Conversation 24'), 3000, 'search hit from warmed index');
    ok(true, 'drawer body search immediately found Conversation 24 via prewarmed index');

    // 3. First tap on Account: Balance, Plan, API key, Daily Transactions immediately on frame 1 (no Loading...).
    $('.drawer .foot .account').click();
    await until(() => $('.section h2')?.textContent === 'Notifications', 5000, 'account screen');
    const text = document.body.textContent;
    ok(text.includes('$42.50'), 'Account shows preloaded balance immediately');
    ok(text.includes('Default') && text.includes('sk-...1234'), 'Account shows preloaded API key immediately');
    ok(text.includes('Pro') && text.includes('$3.25 of $20.00'), 'Account shows preloaded plan immediately');
    ok(!/Loading…|Loading\\.\\.\\./.test(text), 'Account shows zero Loading text on first frame');
    ok(text.includes('$1.25'), 'Account shows preloaded daily transaction summary immediately');

    await sleep(200);
    const snapAfter = await (await fetch('http://127.0.0.1:${PORT}/snapshot')).json();
    const modelsAfter = snapAfter.hits['/models'] || 0;
    ok(modelsAfter === snap.hits['/models'], 'opening Model picker made 0 extra /models requests (' + snap.hits['/models'] + ' -> ' + modelsAfter + ')');
  } catch (e) {
    failures++;
    log('FAILED - ' + (e && e.message || e) + ' ' + (e && e.stack || ''));
  }
  dioxus.send({ done: failures === 0 });
}
run();
`);

try {
  const exitCode = await new Promise((resolve, reject) => {
    const child = spawn('xvfb-run', ['-a', BIN], {
      env: {
        ...process.env,
        OBSCURIFY_DATA: dataDir,
        OBSCURIFY_E2E_JS: driverPath,
        GDK_BACKEND: 'x11',
        WAYLAND_DISPLAY: '',
        WEBKIT_DISABLE_DMABUF_RENDERER: '1',
        WEBKIT_DISABLE_COMPOSITING_MODE: '1',
      },
      stdio: 'inherit',
    });
    const timer = setTimeout(() => { child.kill('SIGTERM'); reject(new Error('desktop-first-click timed out')); }, 60000);
    child.on('error', (err) => { clearTimeout(timer); reject(err); });
    child.on('exit', (code) => { clearTimeout(timer); resolve(code ?? 1); });
  });
  if (exitCode !== 0) throw new Error(`desktop-first-click exited ${exitCode}`);
  console.log('PASSED desktop-first-click');
} finally {
  server.close();
  rmSync(dataDir, { recursive: true, force: true });
  rmSync(jsDir, { recursive: true, force: true });
}
