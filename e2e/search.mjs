// End-to-end Android test of hybrid conversation search (BM25 word-prefix + local
// BAAI/bge-small-en-v1.5 semantic embeddings + Recent sort + jump/flash matched message)
// and thread titles written by the conversation's own model.
//
// Build APK against dev server (`OBSCURIFY_API=http://127.0.0.1:8143 DEVTOOLS=1 ./build.sh x86_64`),
// `adb reverse tcp:8143 tcp:8143`, install, then:
//   ACCOUNT=<account code> node e2e/search.mjs
import { execFileSync } from 'node:child_process';
import { launch, adb, ok, shot, sleep, agentSwitches, PKG } from './lib.mjs';

const files = `/data/user/0/${PKG}/files`;
const cat = (name) => execFileSync('adb', ['shell', `cat ${files}/${name} 2>/dev/null || true`], { encoding: 'utf8' });

let { page } = await launch(true);

if (process.env.ACCOUNT) {
  await page.locator('.login input').fill(process.env.ACCOUNT);
  await page.getByRole('button', { name: 'Sign In' }).click();
} else {
  await page.getByRole('button', { name: /guest/i }).click();
}
await page.waitForSelector('#composer', { timeout: 30000 });
await page.getByRole('button', { name: 'Not now' }).click({ timeout: 4000 }).catch(() => {});
await agentSwitches(page, false);

const idle = () => page.waitForFunction(() => !document.querySelector('.send.stop'), null, { timeout: 90000 });
const ask = async (text) => {
  await page.locator('#composer').fill(text);
  await sleep(250);
  await page.locator('.send').click();
  await page.waitForSelector('.send.stop', { timeout: 8000 }).catch(() => {});
  await idle();
};

// 1. Send a long prompt in Chat 1 (about Monero XMR subaddress vouchers) -> model writes a clean title.
const p1 = 'Explain in one short sentence how Monero subaddresses keep blind voucher deposits private.';
await ask(p1);

await page.waitForFunction(() => {
  try {
    return true;
  } catch { return false; }
});
let titled = '';
for (let i = 0; i < 30; i++) {
  await sleep(500);
  const raw = cat('chats.json');
  if (raw) {
    const list = JSON.parse(raw);
    const c = list[0] ? JSON.parse(cat(`chat-${list[0].id}.json`) || '{}') : {};
    if (c.autoTitle) { titled = list[0].title; break; }
  }
}
ok(Boolean(titled) && titled !== p1.slice(0, 60), `the conversation's model wrote the thread title: "${titled}"`);

// 2. Second chat with distinct topic ("display flickering at 144Hz") and two turns so we can jump to a message.
await page.locator('.bar .icon', { hasText: '＋' }).click();
await sleep(400);
await ask('Why does an external DisplayPort monitor keep flickering at 144Hz? Reply in one sentence.');
await ask('Give one quick troubleshooting step in one sentence.');

// Open drawer and test keyword prefix ("flick" -> "flickering") + snippet + jump/flash.
await page.locator('.bar .icon').first().click();
await page.waitForSelector('#chat-find', { timeout: 5000 });
await page.locator('#chat-find').fill('flick');
await sleep(400);
const kwCount = await page.locator('.drawer .item').count();
ok(kwCount >= 1, `keyword prefix "flick" found ${kwCount} chat(s)`);
const snip = (await page.locator('.drawer .item .snip').first().textContent().catch(() => '')) || '';
ok(/flicker/i.test(snip), `search result shows matched message snippet: "${snip}"`);

// Recent chip toggles cleanly.
await page.locator('.findbar .chip', { hasText: 'Recent' }).click();
ok((await page.locator('.findbar .chip', { hasText: 'Recent' }).getAttribute('aria-pressed')) === 'true', 'Recent chip turns on');
await page.locator('.findbar .chip', { hasText: 'Recent' }).click();

// Tap hit -> opens conversation and flashes the matched message.
await page.locator('.drawer .item .grow').first().click();
await page.waitForSelector('.msg.flash', { timeout: 5000 });
ok(await page.locator('.msg.flash').count() >= 1, 'tapping a search hit scrolls to and flashes the matched message');
shot('search-flash');

// 3. Reopen drawer -> search query persisted; now run a pure semantic query ("pay with cryptocurrency coin")
//    which shares ZERO words with the first chat if its model title doesn't literally say all three!
await page.locator('.bar .icon').first().click();
await page.waitForSelector('#chat-find', { timeout: 5000 });
ok((await page.locator('#chat-find').inputValue()) === 'flick', 'reopening the drawer preserves the search query');
await page.locator('.findbar .clear').click();
ok((await page.locator('#chat-find').inputValue()) === '', 'clear button resets search');

await page.locator('#chat-find').fill('anonymous digital currency payment');
let semFound = false;
for (let i = 0; i < 60; i++) {
  await sleep(1000);
  const texts = await page.locator('.drawer .item').allTextContents();
  if (texts.some((t) => /monero|subaddress|voucher/i.test(t))) { semFound = true; break; }
}
ok(semFound, 'local BAAI/bge-small-en-v1.5 semantic search on the phone finds the Monero chat by meaning');
const vecSize = +execFileSync('adb', ['shell', `wc -c < ${files}/search-vectors.bin 2>/dev/null || echo 0`], { encoding: 'utf8' }).trim();
ok(vecSize > 384, `semantic vectors saved on device (${vecSize} bytes)`);
shot('search-semantic');

// 4. Wipe deletes chats AND search-vectors.bin.
await page.locator('#wipe').click();
await page.locator('#wipe-yes').click();
await sleep(1500);
const vecAfterWipe = +execFileSync('adb', ['shell', `wc -c < ${files}/search-vectors.bin 2>/dev/null || echo 0`], { encoding: 'utf8' }).trim();
ok(vecAfterWipe === 0, 'Wipe deletes search-vectors.bin from device storage');

console.log('all ok');
process.exit(0);
