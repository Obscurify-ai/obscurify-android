// Deterministic desktop E2E test verifying startup preloading & instant first clicks in obscurify-android.
// Build first:
//   OBSCURIFY_API=http://127.0.0.1:18766 cargo build --no-default-features --features e2e
// Run:
//   node e2e/desktop-first-click.mjs
import { createServer } from 'node:http';
import { createHash, generateKeyPairSync } from 'node:crypto';
import { gzipSync } from 'node:zlib';
import { spawn } from 'node:child_process';
import { mkdtempSync, writeFileSync, existsSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = dirname(dirname(fileURLToPath(import.meta.url)));
const BIN = process.env.OBSCURIFY_BIN || join(ROOT, 'target/debug/obscurify');
const PORT = Number(process.env.MOCK_PORT || 18766);

const models = Array.from({ length: 450 }, (_, i) => ({
  id: i === 0 ? 'deepseek/deepseek-v4-flash' : `vendor-${i % 10}/model-${i}`,
  name: i === 0 ? 'DeepSeek V4 Flash' : `Vendor ${i % 10}: Model ${i}`,
  providers: [`Host ${i % 5}`],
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
let sawGzipOnModels = false;
let issuedHitAt = 0;

// Real 2048-bit RSA keyset so private::tick() -> Manager::start() -> restore() executes 90 real RSA blind ops.
const { publicKey: rsaPubDer } = generateKeyPairSync('rsa', {
  modulusLength: 2048,
  publicKeyEncoding: { type: 'spki', format: 'der' },
});
const rsaKeyId = createHash('sha256').update(rsaPubDer).digest('hex').slice(0, 16);
const rsaPubB64u = rsaPubDer.toString('base64url');
const issuedRecords = Array.from({ length: 15 }, (_, i) => ({
  kind: 'withdraw',
  nonce: `nonce-${i}`,
  created: 1700000000 + i,
  request: {
    amount_cents: 60,
    nonce: `nonce-${i}`,
    blanks: Array.from({ length: 6 }, () => ({
      denomination_cents: 10,
      key_id: rsaKeyId,
      blinded_message: 'AAAA',
      dust: false,
    })),
  },
  answer: { change_cents: 0, dust_millicents: 0, family: 'paid', signed: [] },
}));

const server = createServer((req, res) => {
  const url = new URL(req.url || '/', `http://127.0.0.1:${PORT}`);
  const path = url.pathname;
  record(path);
  const json = (obj, status = 200) => {
    const body = Buffer.from(JSON.stringify(obj));
    const ae = String(req.headers['accept-encoding'] || '');
    if (path === '/models' && ae.includes('gzip')) {
      sawGzipOnModels = true;
      const gz = gzipSync(body);
      res.writeHead(status, {
        'Content-Type': 'application/json',
        'Content-Encoding': 'gzip',
        'Access-Control-Allow-Origin': '*',
      });
      res.end(gz);
      return;
    }
    res.writeHead(status, {
      'Content-Type': 'application/json',
      'Access-Control-Allow-Origin': '*',
    });
    res.end(body);
  };
  if (path === '/health') return json({ ok: true });
  if (path === '/sandbox/runner.html') {
    res.writeHead(200, { 'Content-Type': 'text/html' });
    return res.end('<!doctype html><html><body>ok</body></html>');
  }
  if (path === '/models') return json({ data: models });
  if (path === '/frontier_models') return json({ frontier_models: frontier });
  if (path === '/uncensored_models') return json({ uncensored_models: uncensored });
  if (path === '/code_mode') return json({ enabled: true, separate: true, base: `http://127.0.0.1:${PORT}` });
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
  if (path === '/tokens') return json({ token: 'mock-api-key' });
  if (path === '/u/keys') {
    return json({
      scheme: 'RSABSSA-SHA384-PSS-Deterministic',
      paid: [{ denomination_cents: 10, key_id: rsaKeyId, public_key_der: rsaPubB64u }],
      promo: [],
    });
  }
  if (path === '/u/issued') {
    issuedHitAt = Date.now();
    return json(issuedRecords);
  }
  if (path === '/u/sessions/unclaimed') return json([]);
  if (path === '/u/spent') return json({ hashes: [] });
  if (path === '/snapshot') {
    return json({ hits: Object.fromEntries(hits), sawGzipOnModels, issuedHitAt });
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
  tools: true,
  code: true,
  encrypted: false,
  notify_ready: false,
}));
writeFileSync(join(dataDir, 'ai-consent.json'), 'true');
writeFileSync(join(dataDir, 'code-offer-seen.json'), 'true');
writeFileSync(join(dataDir, 'private-setup-later.json'), 'true');

const convs = [];
for (let i = 0; i < 60; i++) {
  const id = `c-${i}`;
  const updated = Date.now() - i * 60000;
  convs.push({ id, title: `Conversation ${i}`, updated });
  writeFileSync(join(dataDir, `chat-${id}.json`), JSON.stringify({
    id,
    title: `Conversation ${i}`,
    messages: [
      { role: 'user', content: i === 59 ? 'Tell me about quokkabody search warming' : `Prompt ${i}` },
      { role: 'assistant', content: `Reply ${i}` },
    ],
  }));
}
writeFileSync(join(dataDir, 'chats.json'), JSON.stringify(convs));

function runApp(driverCode, label) {
  const driverPath = join(jsDir, `${label}.js`);
  writeFileSync(driverPath, driverCode);
  return new Promise((resolve, reject) => {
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
    const timer = setTimeout(() => { child.kill('SIGTERM'); reject(new Error(`${label} timed out`)); }, 60000);
    child.on('error', (err) => { clearTimeout(timer); reject(err); });
    child.on('exit', (code) => { clearTimeout(timer); resolve(code ?? 1); });
  });
}

const commonHelpers = `
const log = s => dioxus.send({log: String(s)});
const sleep = ms => new Promise(r => setTimeout(r, ms));
const $ = s => document.querySelector(s);
const $$ = s => [...document.querySelectorAll(s)];
const twoRaf = () => new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
let failures = 0;
const ok = (c, w) => { if (!c) failures++; log((c ? 'ok - ' : 'FAILED - ') + w); };
async function until(f, ms = 15000, what = '') {
  const t = Date.now();
  while (Date.now() - t < ms) {
    try { const v = f(); if (v) return v; } catch {}
    await sleep(10);
  }
  throw new Error('timeout waiting for ' + what);
}
`;

try {
  // Run 1: Cold start (no models-cache.json) — tap menus immediately on mount with zero settle sleep.
  const coldCode = `
${commonHelpers}
async function run() {
  try {
    await until(() => $('#composer') && $('.bar .icon') && $('button.plus'), 15000, 'chat composer');

    // Immediate first tap on + menu right after mount.
    const tPlus = performance.now();
    $('button.plus').click();
    await until(() => $('.plus-menu.open'), 5000, '+ menu open');
    await twoRaf();
    const plusMs = Math.round(performance.now() - tPlus);
    ok(plusMs < 150, 'cold immediate first tap + menu painted in ' + plusMs + 'ms');
    $('button.plus').click();
    await until(() => !$('.plus-menu.open'), 5000, '+ menu closed');

    // Before opening Drawer, verify startup did not stampede Account-only endpoints.
    const snapBeforeDrawer = await (await fetch('http://127.0.0.1:${PORT}/snapshot')).json();
    ok((snapBeforeDrawer.hits['/web/api_keys'] || 0) === 0, 'startup skipped /web/api_keys until Drawer (' + (snapBeforeDrawer.hits['/web/api_keys'] || 0) + ')');
    ok((snapBeforeDrawer.hits['/transactions/summary'] || 0) === 0, 'startup skipped /transactions/summary until Drawer (' + (snapBeforeDrawer.hits['/transactions/summary'] || 0) + ')');

    // Immediate first tap on Drawer (60 chats) right after mount.
    const tDrawer = performance.now();
    $('.bar .icon').click();
    await until(() => $$('.drawer .item').length === 60, 5000, '60 drawer items');
    await twoRaf();
    const drawerMs = Math.round(performance.now() - tDrawer);
    ok(drawerMs < 200, 'cold immediate first tap Drawer (60 items) painted in ' + drawerMs + 'ms');
    const tDrawerBack = performance.now();
    $('.veil').click();
    await until(() => !$('div.drawer'), 5000, 'drawer closed');
    await twoRaf();
    const drawerBackMs = Math.round(performance.now() - tDrawerBack);
    ok(drawerBackMs < 80, 'first-time Drawer Back closed in ' + drawerBackMs + 'ms (<80ms)');

    // Immediate first tap on Model picker; wait for /models preload to populate 400 rows and verify delegation.
    $('.title.model').click();
    await until(() => $$('.pick').length >= 400, 10000, '400+ offered model rows');
    const pickCount = $$('.pick').length;
    ok(pickCount === 400, 'cold run rendered ' + pickCount + ' offered model rows');

    // Test delegated star toggle and model selection.
    const firstRow = $$('.pick')[1];
    const pickedId = firstRow.dataset.modelId;
    const pickedName = firstRow.querySelector('.grow > div').textContent.trim();
    firstRow.querySelector('button.star').click();
    await until(() => firstRow.querySelector('button.star').textContent.trim() === '★', 5000, 'delegated star toggled');
    ok(true, 'delegated click toggled favorite star for ' + pickedId);
    // Unstar so the warm launch opens directly on All (400 rows) instead of 1 favorite.
    firstRow.querySelector('button.star').click();
    await until(() => firstRow.querySelector('button.star').textContent.trim() === '☆', 5000, 'delegated star untoggled');

    // First-time Back close on 400-row Model picker.
    const tPickerBack = performance.now();
    $('.drawer .bar .icon').click();
    await until(() => !$('div.drawer'), 5000, 'picker closed via Back');
    await twoRaf();
    const pickerBackMs = Math.round(performance.now() - tPickerBack);
    ok(pickerBackMs < 80, 'first-time Model picker (400 rows) Back closed in ' + pickerBackMs + 'ms (<80ms)');

    // Reopen and verify delegated selection.
    $('.title.model').click();
    await until(() => $$('.pick').length === 400, 5000, '400 model rows reopened');
    const pickRow = $$('.pick')[1];
    pickRow.querySelector('.grow').click();
    await until(() => !$('div.drawer'), 5000, 'picker closed after selection');
    await until(() => $('.title.model').textContent.includes(pickedName), 5000, 'title updated to picked model');
    ok(true, 'delegated click selected model ' + pickedName);

    // KaTeX must stay unloaded during normal chat navigation (on-demand only).
    ok(!window.katex, 'window.katex stayed unloaded at startup without math replies');

    // Verify startup catalog + balance/tier fetches happened once (with gzip on /models).
    const snapStartup = await (await fetch('http://127.0.0.1:${PORT}/snapshot')).json();
    ok(snapStartup.sawGzipOnModels === true, 'client requested gzip on /models and decoded compressed catalog');
    ok((snapStartup.hits['/get_user_balance'] || 0) === 1, 'startup fetched /get_user_balance once (' + snapStartup.hits['/get_user_balance'] + ')');
    ok((snapStartup.hits['/account_tier'] || 0) === 1, 'startup fetched /account_tier once (' + snapStartup.hits['/account_tier'] + ')');

    // Check drawer search works via lazy index warmed on Drawer open, and Account preloads after Drawer open.
    $('.bar .icon').click();
    await until(() => $('#chat-find'), 5000, 'drawer search input');
    const find = $('#chat-find');
    find.value = 'quokkabody';
    find.dispatchEvent(new Event('input', { bubbles: true }));
    await until(() => $$('.drawer .item').length === 1 && $('.drawer .item').textContent.includes('Conversation 59'), 5000, 'search hit from warmed index');
    ok(true, 'drawer body search found Conversation 59 via warmed index');

    await until(async () => {
      const s = await (await fetch('http://127.0.0.1:${PORT}/snapshot')).json();
      return (s.hits['/web/api_keys'] || 0) >= 1 && (s.hits['/transactions/summary'] || 0) >= 1;
    }, 5000, 'Drawer preload_account_once');
    const snapBeforeAccount = await (await fetch('http://127.0.0.1:${PORT}/snapshot')).json();

    // Check Account shows preloaded state with zero Loading text.
    $('.drawer .foot .account').click();
    await until(() => $('.section h2')?.textContent === 'Notifications', 5000, 'account screen');
    await until(() => document.body.textContent.includes('$42.50'), 5000, 'balance visible');
    const text = document.body.textContent;
    ok(text.includes('Default') && text.includes('sk-...1234'), 'Account shows preloaded API key');
    ok(text.includes('Pro') && text.includes('$3.25 of $20.00'), 'Account shows preloaded plan');
    ok(text.includes('$1.25'), 'Account shows preloaded daily transaction summary');
    ok(!/Loading…|Loading\\.\\.\\./.test(text), 'Account shows zero Loading text');

    // First-time Back from Account to Chat.
    const tAccountBack = performance.now();
    $('button[aria-label="Back to chat"]').click();
    await until(() => $('#composer'), 5000, 'back to chat composer');
    await twoRaf();
    const accountBackMs = Math.round(performance.now() - tAccountBack);
    ok(accountBackMs < 100, 'first-time Account Back returned to chat in ' + accountBackMs + 'ms (<100ms)');

    await sleep(300);
    const snap = await (await fetch('http://127.0.0.1:${PORT}/snapshot')).json();
    for (const ep of ['/models', '/frontier_models', '/uncensored_models', '/code_mode', '/get_user_balance', '/account_tier']) {
      ok((snap.hits[ep] || 0) >= 1, 'preloaded at startup: ' + ep + ' (' + (snap.hits[ep] || 0) + ')');
    }
    const keysDelta = (snap.hits['/web/api_keys'] || 0) - (snapBeforeAccount.hits['/web/api_keys'] || 0);
    const txDelta = (snap.hits['/transactions/summary'] || 0) - (snapBeforeAccount.hits['/transactions/summary'] || 0);
    ok(keysDelta === 1, 'opening Account fetched /web/api_keys once, not twice (' + keysDelta + ')');
    ok(txDelta === 1, 'opening Account fetched /transactions/summary once, not twice (' + txDelta + ')');
  } catch (e) {
    failures++;
    log('FAILED - ' + (e && e.message || e) + ' ' + (e && e.stack || ''));
  }
  dioxus.send({ done: failures === 0 });
}
run();
`;

  const code1 = await runApp(coldCode, 'cold-start');
  if (code1 !== 0) throw new Error(`cold-start exited ${code1}`);
  if (!existsSync(join(dataDir, 'models-cache.json'))) {
    throw new Error('FAILED: models-cache.json was not written during cold start');
  }
  console.log('ok - models-cache.json persisted for warm launch');

  const modelsBeforeWarm = hits.get('/models') || 0;

  // Run 2: Warm launch with models-cache.json present — immediate Model picker tap renders 400 rows at once.
  const warmCode = `
${commonHelpers}
async function run() {
  try {
    await until(() => $('#composer') && $('.title.model'), 15000, 'warm chat composer');
    const tModels = performance.now();
    $('.title.model').click();
    await until(() => $$('.pick').length >= 400, 5000, '400 cached model rows');
    await twoRaf();
    const modelsMs = Math.round(performance.now() - tModels);
    const pickCount = $$('.pick').length;
    ok(pickCount === 400, 'warm immediate first tap Model picker rendered ' + pickCount + ' rows in ' + modelsMs + 'ms (after 2 rAFs)');
    ok(modelsMs < 100, 'warm Model picker (400 rows) painted in ' + modelsMs + 'ms (<100ms on software Xvfb)');
    const tBack = performance.now();
    $('.drawer .bar .icon').click();
    await until(() => !$('div.drawer'), 5000, 'warm picker closed via Back');
    await twoRaf();
    const backMs = Math.round(performance.now() - tBack);
    ok(backMs < 80, 'warm Model picker (400 rows) Back closed in ' + backMs + 'ms (<80ms)');
    await sleep(300);
    const snap = await (await fetch('http://127.0.0.1:${PORT}/snapshot')).json();
    const delta = (snap.hits['/models'] || 0) - ${modelsBeforeWarm};
    ok(delta <= 1, 'Model picker made no extra /models refetch (' + delta + ')');
  } catch (e) {
    failures++;
    log('FAILED - ' + (e && e.message || e) + ' ' + (e && e.stack || ''));
  }
  dioxus.send({ done: failures === 0 });
}
run();
`;

  const code2 = await runApp(warmCode, 'warm-start');
  if (code2 !== 0) throw new Error(`warm-start exited ${code2}`);

  // Run 3: Real RSA-2048 blind-voucher restore concurrency — UI taps stay responsive (<100ms) while
  // private::tick() executes 90 real RSA-2048 blind ops on tokio-rt-worker instead of Thread-2.
  issuedHitAt = 0;
  writeFileSync(join(dataDir, 'unlinkable-seed.json'), JSON.stringify('01'.repeat(32)));
  writeFileSync(join(dataDir, 'account-kind.json'), JSON.stringify('code'));
  const rsaCode = `
${commonHelpers}
async function run() {
  try {
    await until(() => $('#composer') && $('.bar .icon') && $('.title.model') && $('button.plus'), 15000, 'rsa chat composer');
    // Wait until Root's 5s startup private::tick() hits /u/issued and starts the 90 RSA-2048 blind ops.
    await until(async () => {
      const s = await (await fetch('http://127.0.0.1:${PORT}/snapshot')).json();
      return (s.hits['/u/issued'] || 0) >= 1;
    }, 15000, '/u/issued hit');
    await sleep(30);

    const tPlus = performance.now();
    $('button.plus').click();
    await until(() => $('.plus-menu.open'), 2000, '+ menu during RSA');
    await twoRaf();
    const plusMs = Math.round(performance.now() - tPlus);
    ok(plusMs < 100, 'during 90 RSA blind ops, + menu painted in ' + plusMs + 'ms (<100ms)');
    $('button.plus').click();

    const tDrawer = performance.now();
    $('.bar .icon').click();
    await until(() => $$('.drawer .item').length === 60, 2000, 'Drawer during RSA');
    await twoRaf();
    const drawerMs = Math.round(performance.now() - tDrawer);
    ok(drawerMs < 150, 'during 90 RSA blind ops, 60-item Drawer painted in ' + drawerMs + 'ms (<150ms)');

    const tBack = performance.now();
    $('.veil').click();
    await until(() => !$('div.drawer'), 2000, 'Drawer Back during RSA');
    await twoRaf();
    const backMs = Math.round(performance.now() - tBack);
    ok(backMs < 100, 'during 90 RSA blind ops, Drawer Back closed in ' + backMs + 'ms (<100ms)');

    const tModels = performance.now();
    $('.title.model').click();
    await until(() => $$('.pick').length === 400, 2000, 'Models during RSA');
    await twoRaf();
    const modelsMs = Math.round(performance.now() - tModels);
    ok(modelsMs < 120, 'during 90 RSA blind ops, 400-row Model picker painted in ' + modelsMs + 'ms (<120ms)');

    const tMBack = performance.now();
    $('.drawer .bar .icon').click();
    await until(() => !$('div.drawer'), 2000, 'Models Back during RSA');
    await twoRaf();
    const mBackMs = Math.round(performance.now() - tMBack);
    ok(mBackMs < 100, 'during 90 RSA blind ops, Model picker Back closed in ' + mBackMs + 'ms (<100ms)');
  } catch (e) {
    failures++;
    log('FAILED - ' + (e && e.message || e) + ' ' + (e && e.stack || ''));
  }
  dioxus.send({ done: failures === 0 });
}
run();
`;
  const code3 = await runApp(rsaCode, 'rsa-restore');
  if (code3 !== 0) throw new Error(`rsa-restore exited ${code3}`);
  console.log('PASSED desktop-first-click');
} finally {
  server.close();
  rmSync(dataDir, { recursive: true, force: true });
  rmSync(jsDir, { recursive: true, force: true });
}
