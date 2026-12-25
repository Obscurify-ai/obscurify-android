// Deterministic desktop E2E test verifying the Language setting across Account, Drawer, Chat,
// Model picker, and persistence across restart.
// Build first:
//   OBSCURIFY_API=http://127.0.0.1:18768 cargo build --no-default-features --features e2e
// Run:
//   node e2e/desktop-language.mjs
import { createServer } from 'node:http';
import { spawn } from 'node:child_process';
import { mkdtempSync, writeFileSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = dirname(dirname(fileURLToPath(import.meta.url)));
const BIN = process.env.OBSCURIFY_BIN || join(ROOT, 'target/debug/obscurify');
const PORT = Number(process.env.MOCK_PORT || 18768);

const server = createServer((req, res) => {
  const path = new URL(req.url || '/', `http://127.0.0.1:${PORT}`).pathname;
  const json = (obj) => {
    res.writeHead(200, { 'Content-Type': 'application/json', 'Access-Control-Allow-Origin': '*' });
    res.end(JSON.stringify(obj));
  };
  if (path === '/models') {
    return json({
      data: [{
        id: 'deepseek/deepseek-v4-flash',
        name: 'DeepSeek V4 Flash',
        providers: ['Host'],
        is_free: true,
        tools: true,
        images: true,
        available: true,
        context_length: 128000,
        pricing: { prompt: 0, completion: 0, request: 0 },
        categories: ['Zero retention'],
        created: 1700000000,
      }],
    });
  }
  if (path === '/frontier_models') return json({ frontier_models: [] });
  if (path === '/uncensored_models') return json({ uncensored_models: [] });
  if (path === '/code_mode') return json({ enabled: false });
  if (path === '/private_setup') return json({ ask: false, new_code: false });
  if (path === '/top_ups') return json({ top_ups: [] });
  if (path === '/sync/records') return json({ epoch: 'e1', rev: 0, records: [] });
  if (path === '/get_user_balance') return json({ balance: 12.0, spendable_balance: 12.0, low_balance: false });
  if (path === '/account_tier') return json({ tier: 'pro', plan_name: 'Pro', can_access_frontier: true, can_access_uncensored: true });
  if (path === '/available_tiers') return json({ tiers: [] });
  if (path === '/referral_info') return json({});
  if (path === '/auto_refill_status') return json({ active: false });
  if (path === '/web/api_keys') return json({ key_limits: false, api_keys: [] });
  if (path === '/transactions/summary') return json({ periods: [], has_more: false });
  return json({ ok: true });
});

await new Promise((resolve) => server.listen(PORT, '127.0.0.1', resolve));

const dataDir = mkdtempSync(join(tmpdir(), 'obs-lang-e2e-'));
const jsDir = mkdtempSync(join(tmpdir(), 'obs-lang-js-'));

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
writeFileSync(join(dataDir, 'chats.json'), '[]');

function runApp(driverCode, label) {
  const driverPath = join(jsDir, `${label}.js`);
  writeFileSync(driverPath, driverCode);
  return new Promise((resolve, reject) => {
    const child = spawn('xvfb-run', ['-a', BIN], {
      env: {
        ...process.env,
        LC_ALL: 'en_US.UTF-8',
        LANG: 'en_US.UTF-8',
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

const helpers = `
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
    await sleep(20);
  }
  throw new Error('timeout waiting for ' + what);
}
`;

try {
  // Phase 1: Switch from English (auto) -> Simplified Chinese -> verify UI across screens -> persist.
  const code1 = await runApp(`
${helpers}
async function run() {
  try {
    await until(() => $('#composer'), 15000, 'composer');
    ok($('#composer').placeholder === 'Message', 'starts in English (Message)');

    $('.bar .icon').click();
    await until(() => $('.drawer .foot .account'), 5000, 'drawer account');
    $('.drawer .foot .account').click();
    await until(() => $('#language-select'), 5000, 'language select');

    const sel = $('#language-select');
    ok(sel.options.length === 11, 'language picker offers Auto + 10 languages (' + sel.options.length + ')');
    sel.value = 'zh';
    sel.dispatchEvent(new Event('change', { bubbles: true }));

    await until(() => $('#language-section h2')?.textContent === '语言', 5000, 'Account switched to Chinese');
    await until(() => document.documentElement.lang === 'zh-CN', 5000, 'html lang zh-CN');
    ok(document.documentElement.lang === 'zh-CN', 'html lang updated to zh-CN');
    ok($('.bar .title')?.textContent === '账户', 'Account title translated to 账户');

    // Back to chat -> verify composer, drawer, and model picker in Chinese.
    $('.bar .icon').click();
    await until(() => $('#composer')?.placeholder === '输入消息', 5000, 'composer placeholder in Chinese');
    ok($('.empty')?.textContent?.includes('随便问点什么'), 'empty state translated to Chinese');

    $('.title.model').click();
    await until(() => $('.drawer .title')?.textContent === '模型', 5000, 'model picker title in Chinese');
    ok($('.search')?.placeholder === '搜索模型', 'model search placeholder in Chinese');
    $('.drawer .bar .icon').click();
    await until(() => !$('div.drawer'), 5000, 'picker closed');

    $('.bar .icon').click();
    await until(() => $('.drawer .title')?.textContent === '对话', 5000, 'drawer title in Chinese');
    ok(true, 'Drawer, Chat, Account, and Model picker all render in Chinese');
  } catch (e) {
    failures++;
    log('FAILED - ' + (e && e.message || e));
  }
  dioxus.send({ done: failures === 0 });
}
run();
`, 'phase1');
  if (code1 !== 0) throw new Error(`phase1 exited ${code1}`);

  const saved = JSON.parse(readFileSync(join(dataDir, 'settings.json'), 'utf8'));
  if (saved.language !== 'zh') throw new Error(`expected saved language=zh, got ${saved.language}`);
  console.log('ok - settings.json persisted language="zh"');

  // Phase 2: Relaunch -> verify Chinese persisted -> switch to Spanish, Japanese, then back to Auto.
  const code2 = await runApp(`
${helpers}
async function run() {
  try {
    await until(() => $('#composer'), 15000, 'composer');
    ok($('#composer').placeholder === '输入消息', 'Chinese persisted across restart');
    await until(() => document.documentElement.lang === 'zh-CN', 5000, 'html lang zh-CN on restart');

    $('.bar .icon').click();
    await until(() => $('.drawer .foot .account'), 5000, 'drawer account');
    $('.drawer .foot .account').click();
    await until(() => $('#language-select'), 5000, 'language select');

    const sel = $('#language-select');
    sel.value = 'es';
    sel.dispatchEvent(new Event('change', { bubbles: true }));
    await until(() => $('#language-section h2')?.textContent === 'Idioma', 5000, 'Spanish applied');
    await until(() => document.documentElement.lang === 'es', 5000, 'html lang es');
    ok(document.documentElement.lang === 'es', 'html lang updated to es');

    sel.value = 'ja';
    sel.dispatchEvent(new Event('change', { bubbles: true }));
    await until(() => $('#language-section h2')?.textContent === '言語', 5000, 'Japanese applied');
    await until(() => document.documentElement.lang === 'ja', 5000, 'html lang ja');
    ok(document.documentElement.lang === 'ja', 'html lang updated to ja');

    sel.value = 'auto';
    sel.dispatchEvent(new Event('change', { bubbles: true }));
    await until(() => $('#language-section h2')?.textContent === 'Language', 5000, 'Auto restored English');
    await until(() => document.documentElement.lang === 'en', 5000, 'html lang en');
    ok(document.documentElement.lang === 'en', 'html lang restored to en');
  } catch (e) {
    failures++;
    log('FAILED - ' + (e && e.message || e));
  }
  dioxus.send({ done: failures === 0 });
}
run();
`, 'phase2');
  if (code2 !== 0) throw new Error(`phase2 exited ${code2}`);
  console.log('PASSED desktop-language');
} finally {
  server.close();
  rmSync(dataDir, { recursive: true, force: true });
  rmSync(jsDir, { recursive: true, force: true });
}
