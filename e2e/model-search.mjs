// ACCOUNT=<test account code> node e2e/model-search.mjs (test APK, DEVTOOLS=1)
import assert from 'node:assert/strict';
import { launch } from './lib.mjs';

const { ACCOUNT } = process.env;
assert.ok(ACCOUNT, 'Set ACCOUNT to a test account code');
const { page } = await launch(true);
await page.locator('.login input').fill(ACCOUNT);
await page.getByRole('button', { name: 'Sign In' }).click();
await page.locator('.title.model').waitFor();
for (const name of ['Not now', 'Not on this phone']) {
    const skipSync = page.getByRole('button', { name, exact: true });
    if (await skipSync.isVisible()) await skipSync.click();
}
await page.locator('.title.model').click();
await page.locator('.pick').first().waitFor();

const search = page.getByPlaceholder('Search models');
const rows = page.locator('.pick .grow > div:first-child');
await search.fill('glm tee');
const matches = await rows.allTextContents();
for (const version of ['5.1', '5.2', '5.3']) {
    assert.ok(matches.some((name) => name.includes(`GLM ${version}`)), `glm tee should find GLM ${version}`);
}
await search.fill('  TEE   GLM  ');
assert.deepEqual(await rows.allTextContents(), matches);
await search.fill('glm tee no-such-model');
assert.deepEqual(await rows.allTextContents(), []);
console.log(`glm tee found ${matches.length} models: ${matches.join(', ')}`);
process.exit(0);
