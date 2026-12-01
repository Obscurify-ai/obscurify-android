// Opening a saved chat from the drawer or restarting the app (such as after an update) restores
// that conversation's model instead of overwriting it with the plan default or first favorite.
//   OBSCURIFY_API=https://<dev server> DEVTOOLS=1 ./build.sh x86_64 && adb install -r target/obscurify.apk
//   ACCOUNT=<account code> node e2e/chat-model.mjs
import { execFileSync } from 'node:child_process';
import { launch, ok, sleep, PKG } from './lib.mjs';

const ACCOUNT = process.env.ACCOUNT;
if (!ACCOUNT) throw new Error('ACCOUNT=<account code or number> is required');
const files = `/data/user/0/${PKG}/files`;
const writeFile = (name, data) => execFileSync('adb', ['shell', `cat > ${files}/${name}`], { input: JSON.stringify(data) });
const readFile = (name) => JSON.parse(execFileSync('adb', ['shell', `cat ${files}/${name}`], { encoding: 'utf8' }));
const title = async (page) => (await page.locator('.title.model').innerText()).replace(' ▾', '').trim();

let { page } = await launch(true);
await page.locator('.login input').fill(ACCOUNT);
await page.getByRole('button', { name: 'Sign In' }).click();
await page.waitForSelector('#composer', { timeout: 30000 });
await page.getByRole('button', { name: 'Not now' }).click({ timeout: 4000 }).catch(() => {});
await sleep(2000);

// Pick three distinct usable models from the picker.
await page.locator('.title.model').click();
await page.locator('.toggles:not(.providers) .chip', { hasText: /^All$/ }).click();
const picks = await page.locator('.drawer .pick:not(.locked)').evaluateAll((els) =>
  els.slice(0, 10).map((el) => ({
    name: (el.querySelector('.grow > div:first-child')?.textContent || '').trim().replace(/^[^:]*:\s*/, ''),
  }))
);
ok(picks.length >= 3, `picker lists at least 3 usable models (${picks.length})`);
// Star the third model as favorite, pick the first to discover its id in settings.json, etc.
const pickByIndex = async (i) => {
  await page.locator('.drawer .pick:not(.locked)').nth(i).locator('.grow').click();
  await sleep(300);
  return readFile('settings.json').model;
};
const mA = await pickByIndex(0);
await page.locator('.title.model').click();
await page.locator('.toggles:not(.providers) .chip', { hasText: /^All$/ }).click();
const mB = await pickByIndex(1);
await page.locator('.title.model').click();
await page.locator('.toggles:not(.providers) .chip', { hasText: /^All$/ }).click();
const mFav = await pickByIndex(2);

const settings = readFile('settings.json');
settings.favorites = [mFav];
settings.model = mFav;
writeFile('settings.json', settings);

const now = Date.now();
writeFile('chats.json', [
  { id: 'c1', title: 'Chat Alpha', updated: now },
  { id: 'c2', title: 'Chat Beta', updated: now - 1000 },
]);
writeFile('chat-c1.json', {
  id: 'c1', title: 'Chat Alpha',
  messages: [{ role: 'user', content: 'Hi A' }, { role: 'assistant', content: 'Reply A', model: mA }],
});
writeFile('chat-c2.json', {
  id: 'c2', title: 'Chat Beta',
  messages: [{ role: 'user', content: 'Hi B' }, { role: 'assistant', content: 'Reply B', model: mB }],
});

// Cold restart: active chat c1 must keep mA (not mFav or plan default).
({ page } = await launch(false));
await page.waitForSelector('#composer', { timeout: 30000 });
await sleep(2500);
ok((await title(page)).includes(picks[0].name), `restart keeps active chat model (${picks[0].name}): ${await title(page)}`);

// Switch to c2 in drawer: model switches to mB.
await page.locator('.bar .icon').click();
await page.locator('.drawer .item .grow', { hasText: 'Chat Beta' }).click();
await sleep(400);
ok((await title(page)).includes(picks[1].name), `opening Chat Beta restores its model (${picks[1].name}): ${await title(page)}`);

// Switch back to c1: model switches back to mA.
await page.locator('.bar .icon').click();
await page.locator('.drawer .item .grow', { hasText: 'Chat Alpha' }).click();
await sleep(400);
ok((await title(page)).includes(picks[0].name), `switching back restores Chat Alpha model (${picks[0].name}): ${await title(page)}`);

// New chat uses first usable favorite (mFav).
await page.locator('.bar .icon').click();
await page.getByRole('button', { name: 'New chat' }).click();
await sleep(400);
ok((await title(page)).includes(picks[2].name), `New chat opens on first favorite (${picks[2].name}): ${await title(page)}`);

console.log('all ok');
process.exit(0);
