// A reply that fails for want of credit opens Add funds at once (nothing to find or tap), with
// the failed message left in the chat. A free model keeps answering and opens nothing.
// Needs a dev server (the server repo's worktree) and an app built against it:
//   OBSCURIFY_API=http://127.0.0.1:8123 DEVTOOLS=1 ./build.sh x86_64 && adb install -r target/obscurify.apk
//   adb reverse tcp:8123 tcp:8123
//   DB=<dev database> [FREE_MODEL=<name>] [PAID_MODEL=<name>] [SHOTS=<dir>] node e2e/out-of-credit.mjs
import { execFileSync } from 'node:child_process';
import { launch, ok, shot, sleep, agentSwitches, wordsOn } from './lib.mjs';

const DB = process.env.DB || 'obscurify_sync';
const SHOTS = process.env.SHOTS;
const sql = (q) => execFileSync('docker', ['exec', '-i', 'obscurify-postgres-dev', 'psql', '-U', 'obscurify', '-d', DB, '-tAX', '-c', q], { encoding: 'utf8' }).trim();
const FREE = process.env.FREE_MODEL || 'Meta: Llama 3.3 70b Instruct';
const PAID = process.env.PAID_MODEL || 'DeepSeek V4 Pro';
const PRICEY = process.env.PRICEY_MODEL || 'Qwen3.7 Max';

let { page } = await launch(true);
await page.getByText('Create one').click();
await page.locator('.check input').check();
await page.getByRole('button', { name: 'Create Account' }).click();
await wordsOn(page, '.number', 40000);
const id = sql('SELECT id FROM users WHERE NOT is_session ORDER BY created_at DESC LIMIT 1');
const setBalance = (b) => sql(`DELETE FROM transactions WHERE user_id = '${id}'; UPDATE users SET balance = ${b} WHERE id = '${id}'; INSERT INTO transactions (user_id, amount, transaction_type) SELECT '${id}', ${b}, 'deposit' WHERE ${b} > 0`);
setBalance(0);
await page.locator('.check input').check();
await page.getByRole('button', { name: 'Start Chatting' }).click();
await page.waitForSelector('#composer');
await agentSwitches(page, false);

const pick = async (name) => {
  await page.locator('.title.model').click();
  await sleep(500);
  await page.locator('input.search').fill(name);
  await page.locator('.drawer .pick:not(.locked)').filter({ hasNotText: /abliterated|thinking|preview/i }).first().locator('.grow').click();
  await sleep(500);
};
const send = async (text) => {
  await page.locator('#composer').fill(text);
  await sleep(300);
  await page.locator('.send').click();
};
const title = () => page.locator('.bar .title').first().innerText().then((t) => t.trim()).catch(() => '');

// A free model answers: no screen opens.
await pick(FREE);
await send('Reply with exactly the word: mango');
await page.waitForFunction(() => /mango/i.test(document.body.innerText) && !document.querySelector('.send.stop'), null, { timeout: 120000 });
await sleep(1500);
ok(/mango/i.test(await page.locator('.msg.assistant').last().innerText()) && await page.locator('#composer').count() === 1, 'a free model answers and the chat stays open');

// A paid model with nothing to pay with: Add funds opens by itself, the question stays in the chat.
await pick(PAID);
await send('Reply with exactly the word: lemon');
await page.waitForFunction(() => document.querySelector('.bar .title')?.textContent.trim() === 'Add funds', null, { timeout: 120000 });
ok(true, 'out of credit: Add funds opened by itself');
if (SHOTS) execFileSync('sh', ['-c', `adb exec-out screencap -p > ${SHOTS}/android-add-funds.png`]);
else shot('out-of-credit-funds');
await page.locator('.bar .icon').first().click();   // back to Account
await sleep(500);
await page.locator('.bar .icon').first().click();   // and to the chat
await page.waitForSelector('#composer');
const said = (await page.locator('.msg.err').last().innerText()).trim();
ok(/balance|nothing was sent|funds/i.test(said), `the failed message is still in the chat, saying why (${said.slice(0, 80)})`);
ok((await page.locator('.msg.user').last().innerText()).includes('lemon'), 'and so is the question, to send again after paying');
ok((await title()) !== 'Add funds', 'back in the chat the screen does not open again by itself');

// Money added: the same question goes through.
setBalance(5);
await send('Reply with exactly the word: lemon');
await page.waitForFunction(() => /lemon/i.test([...document.querySelectorAll('.msg.assistant')].pop()?.innerText || '') && !document.querySelector('.send.stop'), null, { timeout: 120000 });
ok(true, 'after paying, the question is answered');

console.log('all ok');
process.exit(0);
