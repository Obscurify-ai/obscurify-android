// Run on a disposable emulator with a test account. No inference or payments.
import { launch, ok, sleep } from './lib.mjs';
import { readFileSync } from 'node:fs';
const account = readFileSync(process.env.ACCOUNT_FILE, 'utf8').trim();
const { page } = await launch(true);
await page.locator('.login input').fill(account);
await page.locator('.login button.go').click();
await page.waitForSelector('#composer', { timeout: 60000 });
await page.addLocatorHandler(page.getByText('Not now', { exact: true }), button => button.click());
await page.locator('.title.model').click();
await page.locator('.toggles:not(.providers) .chip', {hasText: /^Free/}).click();
await page.locator('.pick .price').first().waitFor();
const rows = await page.locator('.pick .price').allTextContents();
ok(rows.length > 0 && rows.every(row => row.includes('Free')), 'every free search result has a free price');
ok(!await page.locator('.pick', {hasText: /Lyria/i}).count(), 'music generation is absent from free chat');
if (process.env.E) await page.screenshot({path: process.env.E + '/picker.png'});
await page.locator('.pick').first().click();
await page.locator('.bar .icon').first().click();
await page.locator('.drawer .foot .account').click();
await page.waitForSelector('.section .big');
let value;
for (let i = 0; i < 20 && value !== process.env.EXPECTED_BALANCE; i++) {
    await sleep(500);
    const account = page.locator('.on-account');
    value = await (await account.count() ? account : page.locator('.section .big').first()).textContent();
}
ok(value === process.env.EXPECTED_BALANCE, 'account value matches the balance without unused plan credit');
if (process.env.E) await page.locator('.section').filter({has:page.locator('.big')}).first().screenshot({path:process.env.E + '/balance.png'});
process.exit(0);
