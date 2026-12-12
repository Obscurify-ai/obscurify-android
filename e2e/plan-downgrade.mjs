// End-to-end test of moving down a plan on the Account screen: the plan held stays until the month
// paid for ends, nothing is charged or refunded, the screen says when it changes, and "Keep" takes it
// back. Needs a dev server whose database is reachable through the dev Postgres container:
//   OBSCURIFY_API=http://127.0.0.1:8099 DEVTOOLS=1 ./build.sh x86_64 && adb install -r target/obscurify.apk
//   adb reverse tcp:8099 tcp:8099 && DB=<dev database> node e2e/plan-downgrade.mjs
import { execFileSync } from 'node:child_process';
import { launch, ok, shot, sleep, wordsOn } from './lib.mjs';

const DB = process.env.DB || 'obscurify';
const sql = (q) => execFileSync('docker', ['exec', '-i', 'obscurify-postgres-dev', 'psql', '-U', 'obscurify', '-d', DB, '-tAX', '-F', '|', '-c', q], { encoding: 'utf8' }).trim();

const { page } = await launch(true);
await page.getByText('Create one').click();
await page.locator('.check input').check();
await page.getByRole('button', { name: 'Create Account' }).click();
await wordsOn(page, '.number', 20000);
await page.locator('.check input').check();
await page.getByRole('button', { name: 'Start Chatting' }).click();
await page.waitForSelector('#composer');

const id = sql("SELECT id FROM users WHERE NOT is_session ORDER BY created_at DESC LIMIT 1");
sql(`UPDATE users SET balance = balance + 100, own_money = own_money + 100, pro_access_until = NULL WHERE id = '${id}'`);
const balance = () => Number(sql(`SELECT balance FROM users WHERE id = '${id}'`));

await page.locator('.bar .icon').first().click();
await page.locator('.foot button', { hasText: 'Account' }).click();
await page.waitForSelector('.big');
const row = (name) => page.locator('.section .row', { hasText: new RegExp(`^\\s*${name} · `) });

// Buy Pro, then move down to Basic.
await row('Pro').getByRole('button', { name: /Upgrade|Switch/ }).click();
await page.getByRole('button', { name: /^Pay \$/ }).click();
for (let i = 0; i < 40 && sql(`SELECT account_tier FROM users WHERE id = '${id}'`) !== 'pro'; i++) await sleep(500);
await page.waitForSelector('.section .row .ok:has-text("Current")', { timeout: 20000 });
const paid = balance();
ok(sql(`SELECT account_tier FROM users WHERE id = '${id}'`) === 'pro', `on Pro (balance ${paid})`);

await row('Basic').getByRole('button', { name: /Upgrade|Switch/ }).click();
const ask = page.locator('p.muted', { hasText: 'Switch to Basic on' });
await ask.waitFor({ timeout: 10000 });
ok(/You keep your plan until then\. Nothing is charged or refunded\./.test(await ask.innerText()), `it asks: ${await ask.innerText()}`);
shot('plan-downgrade-ask');
await page.locator('.section button.go', { hasText: 'Switch' }).click();
const waits = page.locator('p.muted', { hasText: 'Changes to Basic on' });
await waits.waitFor({ timeout: 20000 });
ok(sql(`SELECT account_tier, pending_plan_id IS NOT NULL FROM users WHERE id = '${id}'`) === 'pro|t', 'still on Pro, Basic waits for the renewal');
ok(balance() === paid, 'nothing charged or refunded');
shot('plan-downgrade-waiting');

// Keep Pro: the move is forgotten.
await page.getByRole('button', { name: /^Keep / }).click();
for (let i = 0; i < 40 && sql(`SELECT pending_plan_id IS NULL FROM users WHERE id = '${id}'`) !== 't'; i++) await sleep(500);
ok(sql(`SELECT account_tier, pending_plan_id IS NULL FROM users WHERE id = '${id}'`) === 'pro|t', 'Keep takes it back');
await page.locator('p.muted', { hasText: 'Renews' }).waitFor({ timeout: 20000 });
ok(balance() === paid, 'still nothing charged');
console.log('all ok');
process.exit(0);
