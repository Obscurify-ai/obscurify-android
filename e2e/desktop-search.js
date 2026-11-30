// Drives the compiled Dioxus mobile app end-to-end against a live Obscurify server:
//   OBSCURIFY_API=http://127.0.0.1:8143 cargo build --release --no-default-features --features e2e
//   OBSCURIFY_DATA=/tmp/obs-mob-e2e OBSCURIFY_E2E_JS=e2e/desktop-search.js xvfb-run -a target/release/obscurify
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
    await sleep(250);
  }
  throw new Error('timed out waiting for ' + what);
}

async function click(sel, t, ms = 30000) {
  const el = await until(() => { const e = t ? byText(sel, t) : $(sel); return e && !e.disabled && e; }, ms, sel + (t ? ' "' + t + '"' : ''));
  el.click();
  await sleep(400);
  return el;
}

async function type(sel, value) {
  const el = await until(() => $(sel), 30000, sel);
  el.value = value;
  el.dispatchEvent(new Event('input', {bubbles: true}));
  await sleep(300);
}

const replies = () => $$('.msg.assistant, .msg.err');
const answering = () => !!$('.send.stop');

async function switchesOff() {
  await click('.plus');
  for (const sel of ['.code-switch', '.tools-switch']) {
    const el = $(sel);
    if (el && el.classList.contains('on')) { el.click(); await sleep(250); }
  }
  if ($('.menu-veil')) { $('.menu-veil').click(); await sleep(250); }
}

async function ask(prompt, firstConsent = false) {
  const before = replies().length;
  await type('#composer', prompt);
  await click('.send');
  if (firstConsent) {
    const agree = await until(() => byText('.sheet.consent button', 'Agree and send'), 4000, 'consent').catch(() => null);
    if (agree) { agree.click(); await sleep(300); }
  }
  await until(() => replies().length > before && !answering() && replies().at(-1).querySelector('.meta'), 90000, 'answer');
  await sleep(500);
}

(async () => {
  try {
    await until(() => $('.login') || $('#composer'), 30000, 'initial screen');
    if ($('.login')) await click('button.guest');
    await until(() => $('#composer'), 15000, 'composer');
    await switchesOff();

    // 1. First conversation: Monero subaddresses -> model writes thread title.
    const p1 = 'Explain in one short sentence how Monero subaddresses keep blind voucher deposits private.';
    await ask(p1, true);

    await click('.bar .icon');
    await until(() => $('.drawer'), 5000, 'drawer');
    const rawFallback = p1.slice(0, 60);
    await until(() => {
      const t = text($('.drawer .item .grow'));
      return t && t !== rawFallback && !t.startsWith('Explain in one short sentence');
    }, 25000, 'model-written thread title');
    const moneroTitle = text($('.drawer .item .grow'));
    ok(Boolean(moneroTitle) && moneroTitle !== rawFallback, 'the conversation model wrote the thread title: ' + moneroTitle);
    // 2. Second conversation: DisplayPort flickering at 144Hz (two turns).
    await click('.drawer .bar button', 'New chat');
    await sleep(400);
    await ask('Why does an external DisplayPort monitor keep flickering at 144Hz? Reply in one sentence.');
    await ask('Give one quick troubleshooting step in one sentence.');

    // 3. Keyword prefix ("flick" -> "flickering") + snippet + Recent chip + jump/flash.
    await click('.bar .icon');
    await until(() => $('#chat-find'), 5000, '#chat-find');
    await type('#chat-find', 'flick');
    await until(() => $$('.drawer .item .snip').length >= 1, 5000, 'keyword snippet');
    const snip = text($('.drawer .item .snip'));
    ok(/flicker/i.test(snip), 'keyword prefix "flick" shows matched snippet: ' + snip);

    await click('.findbar .chip', 'Recent');
    ok($('.findbar .chip').getAttribute('aria-pressed') === 'true', 'Recent chip turns on');
    await click('.findbar .chip', 'Recent');
    ok($('.findbar .chip').getAttribute('aria-pressed') === 'false', 'Recent chip turns off');

    await click('.drawer .item .grow');
    const flashed = await until(() => $('.msg.flash'), 5000, 'flashed matched message');
    ok(!!flashed, 'tapping search result scrolls to and flashes matched message (idx=' + flashed.dataset.idx + ')');

    // 4. Reopen drawer -> clear button -> pure semantic search with zero shared words.
    await click('.bar .icon');
    await until(() => $('#chat-find'), 5000, '#chat-find');
    ok($('#chat-find').value === 'flick', 'search query persists across drawer reopen');
    await click('.findbar .clear');
    ok($('#chat-find').value === '', 'clear button resets search input');

    await type('#chat-find', 'pay with cryptocurrency coin');
    await until(() => {
      const items = $$('.drawer .item');
      return items.length >= 1 && text(items[0]).includes(moneroTitle.slice(0, 12));
    }, 60000, 'semantic hit for Monero chat');
    ok(text($('.drawer .item')).includes(moneroTitle.slice(0, 12)), 'local BAAI/bge-small-en-v1.5 semantic search found Monero chat with zero shared words');

    // 5. Long-press (contextmenu) rename sets manual title cleanly.
    await click('.findbar .clear');
    await sleep(300);
    const firstGrow = $('.drawer .item .grow');
    firstGrow.dispatchEvent(new MouseEvent('contextmenu', {bubbles: true, cancelable: true}));
    await until(() => $('.rename-input'), 5000, 'rename input');
    await type('.rename-input', 'Pinned Display Thread');
    await click('#rename-save');
    await until(() => byText('.drawer .item', 'Pinned Display Thread'), 5000, 'renamed item');
    ok(!!byText('.drawer .item', 'Pinned Display Thread'), 'long-press rename updates conversation title');
  } catch (e) {
    failures++;
    log('FAILED - ' + (e && e.message ? e.message : String(e)) + ' | dom=' + (document.body && document.body.innerHTML.slice(0, 300)));
  }
  dioxus.send({done: failures === 0});
})();
