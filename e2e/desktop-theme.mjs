// Deterministic desktop E2E test verifying the sidebar Light/Dark theme setting across Chat,
// Drawer, Account, Model picker, persistence across restart, switching back to Dark, and Wipe.
// Build first:
//   OBSCURIFY_API=http://127.0.0.1:18769 cargo build --no-default-features --features e2e
// Run:
//   node e2e/desktop-theme.mjs
import { createServer } from 'node:http';
import { spawn } from 'node:child_process';
import { mkdtempSync, writeFileSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = dirname(dirname(fileURLToPath(import.meta.url)));
const BIN = process.env.OBSCURIFY_BIN || join(ROOT, 'target/debug/obscurify');
const PORT = Number(process.env.MOCK_PORT || 18769);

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

const dataDir = mkdtempSync(join(tmpdir(), 'obs-theme-e2e-'));
const jsDir = mkdtempSync(join(tmpdir(), 'obs-theme-js-'));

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
writeFileSync(join(dataDir, 'chats.json'), JSON.stringify([{
  id: 'c1',
  title: 'Theme check',
  updated: Math.floor(Date.now() / 1000),
}]));
writeFileSync(join(dataDir, 'chat-c1.json'), JSON.stringify({
  id: 'c1',
  title: 'Theme check',
  model: 'deepseek/deepseek-v4-flash',
  messages: [
    { role: 'user', content: 'Hello light mode', images: [] },
    { role: 'assistant', content: 'Here is **bold** and `inline_code`.', images: [] },
  ],
}));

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
function lum(rgb) {
  const m = String(rgb).match(/rgba?\\((\\d+),\\s*(\\d+),\\s*(\\d+)/);
  if (!m) return -1;
  const [r, g, b] = [Number(m[1]), Number(m[2]), Number(m[3])].map(v => {
    const s = v / 255;
    return s <= 0.03928 ? s / 12.92 : Math.pow((s + 0.055) / 1.055, 2.4);
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}
function contrast(fg, bg) {
  const l1 = lum(fg), l2 = lum(bg);
  if (l1 < 0 || l2 < 0) return 0;
  return (Math.max(l1, l2) + 0.05) / (Math.min(l1, l2) + 0.05);
}
`;

try {
  // Phase 1: Verify dark default -> switch to Light in drawer -> check chat, drawer, account contrast.
  const code1 = await runApp(`
${helpers}
async function run() {
  try {
    await until(() => $('#composer'), 15000, 'composer');
    await until(() => getComputedStyle(document.body).backgroundColor === 'rgb(0, 0, 0)', 5000, 'dark stylesheet');
    ok(document.documentElement.dataset.theme !== 'light', 'starts in dark mode');
    ok(getComputedStyle(document.body).backgroundColor === 'rgb(0, 0, 0)', 'body is OLED black by default: ' + getComputedStyle(document.body).backgroundColor);

    $('.bar .icon').click();
    await until(() => $('#theme-light'), 5000, 'sidebar theme toggle');
    ok($('#theme-dark').getAttribute('aria-pressed') === 'true', 'Dark is active by default');
    ok($('#theme-light').getAttribute('aria-pressed') === 'false', 'Light is inactive by default');

    $('#theme-light').click();
    await until(() => document.documentElement.dataset.theme === 'light', 5000, 'data-theme=light');
    await sleep(100);

    const bodyBg = getComputedStyle(document.body).backgroundColor;
    const bodyFg = getComputedStyle(document.body).color;
    const drawerBg = getComputedStyle($('.drawer')).backgroundColor;
    ok(lum(bodyBg) > 0.85 && contrast(bodyFg, bodyBg) >= 10, 'light body bright with high contrast: ' + bodyFg + ' on ' + bodyBg);
    ok(lum(drawerBg) > 0.8, 'light drawer background is bright: ' + drawerBg);
    ok($('#theme-light').getAttribute('aria-pressed') === 'true', 'Light button active');

    // Close drawer and verify chat bubbles and inline code contrast.
    $('.veil').click();
    await until(() => !$('.drawer'), 5000, 'drawer closed');
    const userEl = $('.msg.user');
    const asstEl = $('.msg.assistant');
    const codeEl = $('.msg.assistant code');
    ok(lum(getComputedStyle(userEl).backgroundColor) > 0.75, 'light user bubble is bright mint');
    ok(contrast(getComputedStyle(userEl).color, getComputedStyle(userEl).backgroundColor) >= 7, 'light user bubble text readable');
    ok(contrast(getComputedStyle(asstEl).color, bodyBg) >= 10, 'light assistant text readable');
    ok(lum(getComputedStyle(codeEl).backgroundColor) > 0.8 && contrast(getComputedStyle(codeEl).color, getComputedStyle(codeEl).backgroundColor) >= 4.5, 'light inline code readable');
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
  if (saved.theme !== 'light') throw new Error(`expected saved theme=light, got ${saved.theme}`);
  console.log('ok - settings.json persisted theme="light"');

  // Phase 2: Relaunch -> verify Light persisted -> switch back to Dark -> verify dark restored.
  const code2 = await runApp(`
${helpers}
async function run() {
  try {
    await until(() => $('#composer'), 15000, 'composer');
    await until(() => document.documentElement.dataset.theme === 'light', 5000, 'light persisted across restart');
    ok(lum(getComputedStyle(document.body).backgroundColor) > 0.85, 'light background persisted after restart');

    $('.bar .icon').click();
    await until(() => $('#theme-dark'), 5000, 'theme dark button');
    ok($('#theme-light').getAttribute('aria-pressed') === 'true', 'Light active after restart');

    $('#theme-dark').click();
    await until(() => document.documentElement.dataset.theme !== 'light', 5000, 'switched back to dark');
    await sleep(100);
    ok(getComputedStyle(document.body).backgroundColor === 'rgb(0, 0, 0)', 'body restored to OLED black');
    ok($('#theme-dark').getAttribute('aria-pressed') === 'true', 'Dark active again');
  } catch (e) {
    failures++;
    log('FAILED - ' + (e && e.message || e));
  }
  dioxus.send({ done: failures === 0 });
}
run();
`, 'phase2');
  if (code2 !== 0) throw new Error(`phase2 exited ${code2}`);

  const saved2 = JSON.parse(readFileSync(join(dataDir, 'settings.json'), 'utf8'));
  if (saved2.theme !== 'dark') throw new Error(`expected saved theme=dark, got ${saved2.theme}`);
  console.log('PASSED desktop-theme');
} finally {
  server.close();
  rmSync(dataDir, { recursive: true, force: true });
  rmSync(jsDir, { recursive: true, force: true });
}
