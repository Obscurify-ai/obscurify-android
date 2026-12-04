// A $5 account chats privately on the phone. The private wallet takes $1 from the account at a time
// until it holds $2 (unlinkable-inference 0.4), not the whole $5, so the account's own API key keeps working; Account
// shows the balance and where it is: on the account (what the API key spends) and in this phone's
// private wallet (Obscurify contact 1284: the balance said $5 while the key got 402).
//   OBSCURIFY_API=http://127.0.0.1:8233 DEVTOOLS=1 ./build.sh x86_64 && adb install -r target/obscurify.apk
//   UPSTREAM_PORT=8141 DB=<dev database> [PAID_MODEL=…] node e2e/wallet-split.mjs
import http from 'node:http';
import { execFileSync } from 'node:child_process';
import { launch, adb, ok, shot, sleep, agentSwitches, wordsOn } from './lib.mjs';
import { accountKey } from '../../obscurify-cli/lib/account.mjs';

const PORT = +(process.env.UPSTREAM_PORT || 8141);
const DB = process.env.DB || 'obscurify_wt_wallet_refill';
const sql = (q) => execFileSync('docker', ['exec', '-i', 'obscurify-postgres-dev', 'psql', '-U', 'obscurify', '-d', DB, '-tAX', '-c', q], { encoding: 'utf8' }).trim();
let chats = [];
const recorder = http.createServer((req, res) => {
  if (/^\/web\/(chat|tools|replies)/.test(req.url)) chats.push({ auth: req.headers.authorization || '', cookie: req.headers.cookie || '' });
  const up = http.request({ host: '127.0.0.1', port: PORT, method: req.method, path: req.url, headers: { ...req.headers, host: `127.0.0.1:${PORT}` } }, (r) => { res.writeHead(r.statusCode, r.headers); r.pipe(res); });
  up.on('error', () => res.destroy());
  req.pipe(up);
});
await new Promise((r) => recorder.listen(0, '127.0.0.1', r));
adb('reverse', 'tcp:8233', `tcp:${recorder.address().port}`);

const { page } = await launch(true);
await page.getByText('Create one').click();
await page.locator('.check input').check();
await page.getByRole('button', { name: 'Create Account' }).click();
const code = await wordsOn(page, '.number', 40000);
const id = sql('SELECT id FROM users WHERE NOT is_session ORDER BY created_at DESC LIMIT 1');
sql(`DELETE FROM transactions WHERE user_id = '${id}'; UPDATE users SET balance = 5 WHERE id = '${id}'; INSERT INTO transactions (user_id, amount, transaction_type) VALUES ('${id}', 5, 'deposit')`);
const balance = () => Number(sql(`SELECT balance FROM users WHERE id = '${id}'`));
await page.locator('.check input').check();
await page.getByRole('button', { name: 'Start Chatting' }).click();
await page.waitForSelector('#composer');
await agentSwitches(page, false);

const PAID = process.env.PAID_MODEL || 'DeepSeek V4 Flash';
await page.locator('.title.model').click();
await sleep(500);
await page.locator('input.search').fill(PAID);
await page.locator('.drawer .pick:not(.locked)').filter({ hasNotText: /abliterated|thinking|preview/i }).first().locator('.grow').click();
await sleep(500);
await page.locator('#composer').fill('Reply with exactly the word: apple');
await sleep(300);
await page.locator('.send').click();
await page.waitForFunction(() => document.querySelectorAll('.msg.assistant, .msg.err').length > 0 && !document.querySelector('.send.stop'), null, { timeout: 120000 });
const said = (await page.locator('.msg.assistant, .msg.err').last().innerText()).trim();
ok(/apple/i.test(said), `the chat answers (${said.slice(0, 60)})`);
ok(chats.length > 0 && chats.every((c) => /^Bearer sk-unl1_/.test(c.auth) && !c.cookie), '  privately: a session secret, no cookie');
ok(balance() === 3, `the wallet took $2, $1 at a time, not the whole $5 (account holds ${balance()})`);

await page.locator('.bar .icon').first().click();
await page.locator('.foot button', { hasText: 'Account' }).click();
await page.waitForSelector('.balance-split', { timeout: 30000 });
await sleep(1000);
const dollars = async (sel) => Number((await page.locator(sel).first().textContent()).replace(/[^0-9.]/g, ''));
const total = await dollars('.big');
const onAccount = await dollars('.balance-split .on-account');
const inWallet = await dollars('.balance-split .in-wallet');
shot('wallet-split');
ok(onAccount === 3, `Account shows what is on the account: $${onAccount}`);
ok(inWallet > 1.9 && inWallet <= 2, `  and what this phone's private wallet holds: $${inWallet}`);
ok(Math.abs(total - (onAccount + inWallet)) < 0.011, `  adding up to the balance shown ($${total})`);
// Under the two amounts, a link to why the balance is in two places, opened in the browser.
const how = page.locator('.balance-how', { hasText: 'How this works' });
ok(await how.isVisible(), 'a "How this works" link sits under them');
adb('logcat', '-c');
await how.click();
let opened = '';
for (let i = 0; i < 20 && !opened.includes('your-balance-and-your-api-key'); i++) { await sleep(500); opened = adb('shell', "logcat -d | grep -o 'capturedLink=[^ ]*' || true"); }
ok(/blog\/unlinkable_inference#your-balance-and-your-api-key/.test(opened), '  and opens the part of the article that explains it');
await launch(false, true);
// The account's API key spends the balance. The next time the app opens, this phone's wallet
// money goes back to the balance with nothing to tap, and the key works again.
const UP = `http://127.0.0.1:${PORT}`;
const post = (path, body, headers = {}) => fetch(UP + path, { method: 'POST', headers: { 'Content-Type': 'application/json', ...headers }, body: JSON.stringify(body) });
const key = (await (await post('/generate_token', { account_key: accountKey(code) })).json()).token;
const apiCall = () => post('/v1/chat/completions', { model: process.env.API_MODEL || 'meta-llama/llama-3.1-8b-instruct', max_tokens: 5, messages: [{ role: 'user', content: 'Say hi' }] }, { Authorization: 'Bearer ' + key });
ok((await apiCall()).status === 200, 'the API key works');
sql(`UPDATE users SET balance = 0 WHERE id = '${id}'`);
ok((await apiCall()).status === 402, '  until it has spent the balance');
await launch(false);
let back = 0;
for (let i = 0; i < 60 && !(back > 1); i++) { await sleep(1000); back = balance(); }
ok(back > 1.5 && back <= 2, `the app gave this phone's wallet money back to the balance on opening: $${back}`);
ok((await apiCall()).status === 200, '  and the key works again');
recorder.close();
process.exit(0);
