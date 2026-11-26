// Code Mode in an encrypted chat on private sessions, as on the web (obscurify
// tests/e2e/web-encrypted-tools.mjs), against a dev server with the real TEE gateway:
//
// - Encrypted on: Code is on, the server-run tools (web search, the marketplace) are not offered.
// - The model has to run code to answer (the SHA-256 of a marker word): it writes a tagged call
//   inside the encrypted text, the phone runs it in its sandbox, the result goes back encrypted,
//   and every step's receipt checks (Encrypted).
// - Nothing the phone sends has the marker or the digests (the proxy sees every request); the
//   chat's requests, attestations and receipts carry a session secret and never the cookie; each
//   sealed request states its output limit; no tool request reaches the server.
// - The chat keeps its tool-call tag (saved with it): after a restart it goes on, and a step the
//   app was killed in the middle of is read and parsed with the same tag.
// - With LOG and DB: the marker and digests are in neither the server log nor the database.
//
//   TARGET=http://127.0.0.1:8251 node e2e/flaky-proxy.mjs &   (test APK with OBSCURIFY_API=http://127.0.0.1:8093,
//   adb reverse tcp:8093 tcp:8093)
//   adb root; ACCOUNT=<funded account> LOG=<server log> DB=<its database> node e2e/encrypted-tools.mjs
import { execFileSync } from 'node:child_process';
import { createHash, randomBytes } from 'node:crypto';
import { mkdirSync, readFileSync, statSync } from 'node:fs';
import { launch, ok, sleep, openMenu, adb, PKG } from './lib.mjs';

const ctl = (q) => fetch('http://127.0.0.1:8093/' + q).then((r) => r.text());
const SHOTS = process.env.SHOTS || `${process.env.HOME}/Work/obscurify/screenshots/encrypted-tools`;
mkdirSync(SHOTS, { recursive: true });
const shot = (name) => execFileSync('sh', ['-c', `adb exec-out screencap -p > ${SHOTS}/${name}.png`]);
const sha256 = (s) => createHash('sha256').update(s).digest('hex');
const LOG = process.env.LOG || '';
const logAt = LOG ? statSync(LOG).size : 0;
// Easy for a model to copy exactly, and nowhere else.
const MARKER = 'Quokka' + randomBytes(4).toString('hex');
const DIGEST = sha256(MARKER);
const DIGEST2 = sha256(DIGEST);
const SECRETS = [MARKER, DIGEST, DIGEST2];
const grep = async (q) => JSON.parse(await ctl('__grep?q=' + encodeURIComponent(q)));
const ofChat = (line) => / \/web\/(chat|tee|replies)\b/.test(line);
const files = `/data/user/0/${PKG}/files`;
const chatFile = () => JSON.parse(adb('shell', `cat $(grep -l '"toolTag"' ${files}/chat-*.json | head -1)`));

let { page } = await launch(true);
await ctl('__set');
await page.locator('.login input').fill(process.env.ACCOUNT);
await page.getByRole('button', { name: 'Sign In' }).click();
await page.waitForSelector('.tools-switch', { state: 'attached', timeout: 30000 });
// A number account is offered an account code once (account-code.mjs tests it): not now.
await page.getByRole('button', { name: 'Not now' }).click({ timeout: 8000 }).catch(() => {});
await sleep(500);
const idle = () => page.waitForFunction(() => !document.querySelector('.send.stop'), null, { timeout: 400000 });
const type = async (text) => {
  await sleep(400);
  await page.locator('#composer').fill(text);
  await sleep(400);
  await page.locator('.send').click();
  await page.waitForSelector('.send.stop', { timeout: 10000 }).catch(() => {});
};
const say = async (text) => { await type(text); await idle(); await sleep(300); };
const last = () => page.locator('.msg.assistant').last();
const lastChip = () => last().locator('.tee-chip');
const settled = () => page.waitForFunction(() => {
  const c = [...document.querySelectorAll('.msg.assistant')].pop()?.querySelector('.tee-chip');
  return c && !c.classList.contains('wait');
}, null, { timeout: 240000 });

// 1. Encrypted on, GLM 5.3 Flash: Code on, Tools off and saying why.
await page.locator('.bar .icon').first().click();
await page.locator('#encrypted').click();
await page.waitForSelector('.title.model .verify-mark', { timeout: 5000 });
await page.locator('.veil').click({ position: { x: 380, y: 400 } }).catch(() => {});
await sleep(300);
await page.locator('.title.model').click();
await page.locator('.chip', { hasText: /^All$/ }).click();
await page.locator('.pick', { hasText: 'GLM 5.3 Flash TEE' }).first().locator('.grow').click();
await openMenu(page);
const tools = page.locator('.tools-switch');
const code = page.locator('.code-switch');
ok((await tools.getAttribute('aria-checked')) === 'false' && (await tools.getAttribute('aria-disabled')) === 'true', 'the Tools switch is off in an encrypted chat');
ok((await code.getAttribute('aria-checked')) === 'true', 'the Code switch is on');
shot('android-1-switches');
await tools.click({ force: true });
await sleep(300);
const said = await page.locator('.toast').textContent({ timeout: 3000 }).catch(() => '');
ok(said.includes("Encrypted chats can't use tools"), 'tapping Tools says why: ' + said);
await page.locator('.menu-veil').click({ position: { x: 10, y: 10 } }).catch(() => {});
await sleep(300);

// 2. The model must run code for the answer.
await say(`Use run_code (Python, hashlib) to compute the SHA-256 hex digest of the exact string ${MARKER} and print it. Then reply with the 64-character hex digest and nothing else.`);
await settled();
const text1 = await last().textContent();
ok(text1.includes(DIGEST), 'the answer is the digest the code computed: ' + text1.slice(-200));
ok(await last().locator('.run.ok').count() > 0, 'the code ran in the sandbox on the phone');
ok((await lastChip().textContent()).trim().startsWith('Encrypted'), 'the answer says Encrypted: ' + await lastChip().textContent());
const sent = JSON.parse(await ctl('__log'));
ok(sent.length >= 2 && sent.every((b) => b.messages.every((m) => /^04[0-9a-f]{184,}$/.test(m.content) && Object.keys(m).join() === 'role,content')), `every message of every request (${sent.length}) is ciphertext`);
ok(sent.every((b) => !('tools' in b) && !('tool_choice' in b) && !('web_search' in b)), 'no tools, tool_choice or web search in any request');
ok(sent.every((b) => Number.isInteger(b.max_tokens) && b.max_tokens > 0 && b.max_tokens <= 32000), 'each request states its output limit: ' + sent.map((b) => b.max_tokens).join());
const tag = chatFile().toolTag;
ok(/^tool_call_[0-9a-f]{8}$/.test(tag || ''), 'the chat keeps a tool-call tag: ' + tag);
await lastChip().click();
await sleep(500);
shot('android-2-encrypted-code-answer');
await lastChip().click();

// 3. A restart between turns: the same tag, and the history with its tool calls still works.
({ page } = await launch(false));
await page.waitForSelector('.tee-chip', { timeout: 30000 });
await say('Use run_code again: compute the SHA-256 hex digest of the digest you just gave (as a 64-character hex string) and reply with the new digest only.');
await settled();
ok((await last().textContent()).includes(DIGEST2), 'the second answer (after a restart) is right');
ok((await lastChip().textContent()).trim().startsWith('Encrypted'), 'the second answer says Encrypted');
ok(chatFile().toolTag === tag, 'the tag survives a restart');

// 4. Killed mid-step: opened again, the held step is read with its key and parsed with the tag.
await type('Use run_code to print the numbers from 1 to 40 multiplied by 7, one per line, then reply with the sum of those numbers only.');
let held = false;
for (let i = 0; i < 120 && !held; i++) {
  await sleep(500);
  const p = adb('shell', `cat ${files}/pending.json 2>/dev/null || true`);
  held = p.includes('"sealed"') && p.includes('"code":true');
}
ok(held, 'the app is killed while an encrypted Code Mode step is held on the server');
({ page } = await launch(false));
await page.waitForFunction(() => /5[,\s]?740/.test([...document.querySelectorAll('.msg.assistant')].pop()?.textContent || '') && !document.querySelector('.send.stop'), null, { timeout: 400000 }).catch(() => {});
const text3 = await last().textContent();
ok(/5[,\s]?740/.test(text3), 'the answer picked up after a kill is right (5740): ' + text3.slice(-200));
await settled();
ok((await lastChip().textContent()).trim().startsWith('Encrypted'), 'the picked-up answer says Encrypted: ' + await lastChip().textContent());
ok(!(await page.locator('#msgs').textContent()).includes(tag), 'no tag text shows in any answer');
ok(chatFile().toolTag === tag, 'the tag is the same after all of it');
await last().scrollIntoViewIfNeeded().catch(() => {});
shot('android-3-after-restarts');

// 5. What left the phone: session secrets only, never the cookie, no tool request, no secrets.
const own = (await grep('/web/')).filter(ofChat);
const withSecret = (await grep('Bearer sk-unl1_')).filter(ofChat);
const withCookie = (await grep('"cookie"')).filter(ofChat);
ok(own.some((l) => l.includes('/web/tee/attestation')) && own.some((l) => l.includes('/web/tee/receipts/')) && own.some((l) => l.includes('/web/chat/completions')), `the chat's attestations, requests and receipts went (${own.length})`);
ok(withSecret.length === own.length, `all of them with a session secret (${withSecret.length} of ${own.length})`);
ok((await grep('"cookie"')).some((l) => !ofChat(l)), 'the proxy sees the cookie where the app sends it (account requests)');
ok(withCookie.length === 0, 'none with the cookie: ' + withCookie.join(' | '));
ok(!(await grep('/tools/')).length, 'no tool request reached the server');
for (const s of SECRETS) ok((await grep(s)).length === 0, 'never left the phone: ' + s.slice(0, 12) + '…');
if (LOG) {
  const log = readFileSync(LOG).subarray(logAt).toString();
  ok(log.length > 0 && !SECRETS.some((s) => log.includes(s)), 'the server log has neither the marker nor the digests');
}
if (process.env.DB) {
  const dump = execFileSync('docker', ['exec', 'obscurify-postgres-dev', 'pg_dump', '--data-only', '-U', 'obscurify', process.env.DB], { maxBuffer: 1 << 30, stdio: ['ignore', 'pipe', 'ignore'] }).toString();
  ok(dump.length > 0 && !SECRETS.some((s) => dump.includes(s)), 'the database has neither the marker nor the digests');
}
console.log('encrypted-tools: all passed');
process.exit(0);
