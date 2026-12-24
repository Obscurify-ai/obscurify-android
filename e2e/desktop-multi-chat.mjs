// Deterministic desktop E2E test for concurrent background chats in obscurify-android.
// Build first:
//   OBSCURIFY_API=http://127.0.0.1:18765 cargo build --no-default-features --features e2e
// Run:
//   node e2e/desktop-multi-chat.mjs
import { createServer } from 'node:http';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, readFileSync, writeFileSync, readdirSync, rmSync, existsSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = dirname(dirname(fileURLToPath(import.meta.url)));
const BIN = process.env.OBSCURIFY_BIN || join(ROOT, 'target/debug/obscurify');
const PORT = Number(process.env.MOCK_PORT || 18765);
const ok = (c, w) => { if (!c) throw new Error('FAILED: ' + w); console.log('ok -', w); };

const reqLog = [];
const cancelled = [];
const gates = new Map();
let replySeq = 0;

function readJson(req) {
  return new Promise((resolve) => {
    const chunks = [];
    req.on('data', (c) => chunks.push(c));
    req.on('end', () => {
      try { resolve(JSON.parse(Buffer.concat(chunks).toString('utf8') || '{}')); } catch { resolve({}); }
    });
  });
}

const server = createServer(async (req, res) => {
  const url = new URL(req.url || '/', `http://127.0.0.1:${PORT}`);
  const path = url.pathname;
  const json = (obj, status = 200) => {
    res.writeHead(status, { 'Content-Type': 'application/json' });
    res.end(JSON.stringify(obj));
  };

  if (path === '/health') return json({ ok: true });
  if (path === '/api/csrf-token') return json({ token: 'mock-csrf' });
  if (path === '/models') {
    return json({
      data: [{
        id: 'deepseek/deepseek-v4-flash',
        name: 'DeepSeek V4 Flash',
        is_free: true,
        tools: false,
        images: true,
        available: true,
        context_length: 64000,
        pricing: { prompt: 0, completion: 0, request: 0 },
        categories: ['Free'],
        created: 1700000000,
      }],
    });
  }
  if (path === '/frontier_models') return json({ frontier_models: [] });
  if (path === '/uncensored_models') return json({ uncensored_models: [] });
  if (path === '/get_user_balance') return json({ balance: 10.0, spendable_balance: 10.0, low_balance: false });
  if (path === '/account_tier') return json({ tier: 'pro', plan_name: 'Pro', can_access_frontier: true, can_access_uncensored: true });
  if (path === '/code_mode') return json({ enabled: false });
  if (path === '/private_setup') return json({ ask: false, new_code: false });
  if (path === '/top_ups') return json({ top_ups: [] });
  if (path === '/sync/records') return json({ epoch: 'e1', rev: 0, records: [] });
  if (path.startsWith('/web/replies/') && path.endsWith('/cancel')) {
    const id = path.split('/')[3];
    cancelled.push(id);
    return json({ ok: true });
  }
  if (path === '/web/chat/completions') {
    const body = await readJson(req);
    const prompt = String(body.messages?.at(-1)?.content ?? '');
    if (body.stream === false) {
      const title = prompt.includes('Alpha')
        ? 'Alpha mobile title'
        : prompt.includes('Beta')
          ? 'Beta mobile title'
          : 'Auto Title';
      return json({ choices: [{ message: { content: title } }] });
    }
    const id = `rep-${++replySeq}`;
    const entry = {
      id,
      prompt,
      auth: req.headers.authorization || null,
      cookie: req.headers.cookie || null,
      threadRev: body.thread?.rev ?? null,
    };
    reqLog.push(entry);
    res.writeHead(200, {
      'Content-Type': 'text/event-stream',
      'X-Obscurify-Reply': id,
      'X-Obscurify-Thread': `rev-${replySeq}`,
    });
    const first = `data: ${JSON.stringify({ choices: [{ delta: { content: `Start:${prompt}` } }] })}\n\n`;
    res.write(first);
    await new Promise((resolve) => {
      const timer = setTimeout(resolve, 30000);
      gates.set(prompt, () => { clearTimeout(timer); resolve(); });
    });
    if (!res.writableEnded) {
      const doneText = prompt.includes('Alpha')
        ? ' ALPHA_MOBILE_DONE'
        : prompt.includes('Beta')
          ? ' BETA_MOBILE_DONE'
          : ' TEMP_MOBILE_DONE';
      res.write(`data: ${JSON.stringify({ choices: [{ delta: { content: doneText }, finish_reason: 'stop' }] })}\n\n`);
      res.write('data: [DONE]\n\n');
      res.end();
    }
    return;
  }
  return json({ ok: true });
});

await new Promise((resolve) => server.listen(PORT, '127.0.0.1', resolve));

const dataDir = mkdtempSync(join(tmpdir(), 'obs-multi-chat-e2e-'));
const jsDir = mkdtempSync(join(tmpdir(), 'obs-multi-chat-js-'));

// Seed signed-in session cookie (no private wallet seed needed for cookie-mode deterministic test).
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

const driverPath = join(jsDir, 'driver.js');
writeFileSync(driverPath, `
const log = s => dioxus.send({log: String(s)});
const sleep = ms => new Promise(r => setTimeout(r, ms));
const $ = s => document.querySelector(s);
const $$ = s => [...document.querySelectorAll(s)];
let failures = 0;
const ok = (c, what) => { if (!c) failures++; log((c ? 'ok - ' : 'FAILED - ') + what); return c; };
async function until(f, ms = 20000, what = '') {
  const t = Date.now();
  while (Date.now() - t < ms) {
    try { const v = f(); if (v) return v; } catch (_) {}
    await sleep(100);
  }
  throw new Error('timed out waiting for ' + what);
}
async function sendPrompt(text) {
  const c = await until(() => $('#composer'), 15000, 'composer');
  c.value = text;
  c.dispatchEvent(new Event('input', {bubbles: true}));
  await sleep(100);
  const btn = await until(() => $('button.send:not(.stop)'), 10000, 'send button');
  btn.click();
}
(async () => {
  try {
    await until(() => $('#composer'), 20000, 'initial composer');
    // 1. Start Chat A
    await sendPrompt('Alpha mobile prompt');
    await until(() => $('button.send.stop'), 10000, 'Chat A stop button');
    await until(() => document.body.textContent.includes('Start:Alpha mobile prompt'), 10000, 'Chat A stream chunk');
    ok($$('.continue').length === 0, 'no Continue button while Chat A streams');

    // 2. Tap + mid-stream to open New Chat B without stopping Chat A
    const plusBtn = $$('.bar button.icon').find(b => b.textContent.includes('＋'));
    ok(!!plusBtn, 'new chat button exists');
    plusBtn.click();
    await until(() => $('button.send:not(.stop)'), 10000, 'Chat B send button ready immediately');
    ok($$('.continue').length === 0, 'no Continue button after switching from Chat A');

    // 3. Send Chat B concurrently
    await sendPrompt('Beta mobile prompt');
    await until(() => $('button.send.stop'), 10000, 'Chat B stop button');
    await until(() => document.body.textContent.includes('Start:Beta mobile prompt'), 10000, 'Chat B stream chunk');

    // 4. Open Drawer and verify pulsing .busy-dot appears on BOTH chats
    const menuBtn = $$('.bar button.icon').find(b => b.textContent.includes('☰'));
    menuBtn.click();
    await until(() => $('.drawer'), 10000, 'drawer open');
    await until(() => $$('.drawer .busy-dot').length === 2, 10000, 'two busy dots in drawer');
    ok($$('.drawer .busy-dot').length === 2, 'drawer displays 2 pulsing busy dots');

    // 5. Switch to Temp Chat C from Drawer and send a 3rd concurrent chat
    $('#temp').click();
    await until(() => $('#composer').placeholder.includes('Temporary'), 10000, 'temp chat opened');
    await sendPrompt('Temp mobile prompt');
    await until(() => document.body.textContent.includes('Start:Temp mobile prompt'), 10000, 'Temp C stream chunk');
    ok($$('.continue').length === 0, 'no Continue button with 3 chats running');

    // Open drawer with 3 busy dots and tell host to release gates after inspection
    menuBtn.click();
    await until(() => $$('.drawer .busy-dot').length === 3, 10000, 'three busy dots in drawer');
    ok($$('.drawer .busy-dot').length === 3, 'drawer displays 3 pulsing busy dots incl. temp');

    // Close drawer back to Temp C and stop ONLY Temp C
    $('.drawer .veil, .veil').click();
    await until(() => !$('div.drawer'), 10000, 'drawer closed');
    $('button.send.stop').click();
    await until(() => $('button.send:not(.stop)'), 10000, 'Temp C stopped');

    // Tell host to complete A and B
    dioxus.send({host: 'release-ab'});
    await sleep(600);

    // Open drawer and confirm both A and B finished (0 busy dots)
    menuBtn.click();
    await until(() => $('.drawer'), 10000, 'drawer open again');
    await until(() => $$('.drawer .busy-dot').length === 0, 15000, 'all background chats completed');
    ok($$('.drawer .busy-dot').length === 0, 'zero busy dots once A and B finished');

    // Switch back to Alpha and verify its full answer with zero cross-talk
    const alphaRow = $$('.drawer .item').find(el => el.textContent.includes('Alpha mobile'));
    ok(!!alphaRow, 'Alpha chat listed in drawer');
    alphaRow.querySelector('.grow').click();
    await until(() => document.body.textContent.includes('ALPHA_MOBILE_DONE'), 10000, 'Alpha completed text');
    ok(!document.body.textContent.includes('BETA_MOBILE_DONE'), 'Alpha has no Beta leak');
    ok(!document.body.textContent.includes('TEMP_MOBILE_DONE'), 'Alpha has no Temp leak');

    // Switch to Beta and verify its full answer
    menuBtn.click();
    await until(() => $('.drawer'), 10000, 'drawer open for Beta');
    const betaRow = $$('.drawer .item').find(el => el.textContent.includes('Beta mobile'));
    ok(!!betaRow, 'Beta chat listed in drawer');
    betaRow.querySelector('.grow').click();
    await until(() => document.body.textContent.includes('BETA_MOBILE_DONE'), 10000, 'Beta completed text');
    ok(!document.body.textContent.includes('ALPHA_MOBILE_DONE'), 'Beta has no Alpha leak');
  } catch (e) {
    failures++;
    log('FAILED - ' + (e && e.message ? e.message : String(e)));
  }
  dioxus.send({done: failures === 0});
})();
`);

try {
  // Spawn the app directly so we can release gates on E2E-HOST messages.
  const { spawn } = await import('node:child_process');
  const child = spawn('xvfb-run', ['-a', BIN], {
    env: {
      ...process.env,
      GDK_BACKEND: 'x11',
      WAYLAND_DISPLAY: '',
      WEBKIT_DISABLE_DMABUF_RENDERER: '1',
      WEBKIT_DISABLE_COMPOSITING_MODE: '1',
      OBSCURIFY_DATA: dataDir,
      OBSCURIFY_E2E_JS: driverPath,
    },
    stdio: ['ignore', 'inherit', 'pipe'],
  });
  let stderr = '';
  let doneOk = null;
  child.stderr.on('data', (d) => {
    const text = d.toString('utf8');
    stderr += text;
    process.stderr.write(text);
    if (text.includes('E2E-HOST release-ab')) {
      gates.get('Alpha mobile prompt')?.();
      gates.get('Beta mobile prompt')?.();
      gates.get('Temp mobile prompt')?.();
      writeFileSync(join(dataDir, 'e2e-shot-done'), 'host');
    }
    const m = text.match(/E2E-DONE (\S+)/);
    if (m) doneOk = m[1] === 'ok';
  });
  const code = await new Promise((resolve) => child.on('exit', resolve));
  ok(code === 0 && doneOk === true, `desktop e2e exited ok (code=${code}, done=${doneOk})`);

  // Verify no thread rev leaked across concurrent chats.
  ok(reqLog.length === 3, `saw 3 completion requests (${reqLog.length})`);
  ok(reqLog.every((r) => r.threadRev === null), 'no concurrent chat inherited another chat thread rev');
  ok(cancelled.length === 1 && cancelled[0] === 'rep-3', `Stop cancelled only Temp Chat C (cancelled=${JSON.stringify(cancelled)})`);

  // Verify A and B persisted to disk, while Temp Chat C never wrote to disk.
  const chatFiles = readdirSync(dataDir).filter((f) => f.startsWith('chat-') && f.endsWith('.json'));
  ok(chatFiles.length === 2, `exactly 2 chat files persisted (${JSON.stringify(chatFiles)})`);
  const contents = chatFiles.map((f) => readFileSync(join(dataDir, f), 'utf8'));
  ok(contents.some((c) => c.includes('ALPHA_MOBILE_DONE')), 'Alpha persisted on disk');
  ok(contents.some((c) => c.includes('BETA_MOBILE_DONE')), 'Beta persisted on disk');
  ok(!contents.some((c) => c.includes('Temp mobile prompt')), 'Temp chat never persisted on disk');
  ok(!existsSync(join(dataDir, 'pending.json')), 'pending.json cleared after completion');
  console.log('desktop-multi-chat.mjs PASSED');
} finally {
  for (const fn of gates.values()) fn();
  server.close();
  rmSync(dataDir, { recursive: true, force: true });
  rmSync(jsDir, { recursive: true, force: true });
}
