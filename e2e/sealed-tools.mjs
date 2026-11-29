// Sealed tools (src/sealed.rs), as on the web (obscurify docs/sealed-relay.md, "Sealed tools"): with
// the tool VM pinned in the build and named by the server's /code_mode, Code Mode's web search runs
// in the VM, attested and encrypted on the phone, and never reaches our server. The replies are
// scripted (flaky-proxy.mjs), so the model costs nothing; the web searches are real.
//
// - A direct web_search and one from code (Python in the sandbox) are answered by the VM: real
//   results, no /web/tools/web_search request, the query in no request to our server but the
//   chat's own (whose replies the proxy writes here), and not in the server log.
// - Each chat gets its own tool ticket, asked for on its own private session (its secret, never
//   the cookie).
// - Encrypted chats offer Tools, since the VM runs them.
//
// EXPECT=server is the control, on a build pinned to another compose (or none): the same search goes
// to /web/tools/web_search with the query, no ticket is asked for, and an encrypted chat has no
// Tools.
//
//   OBSCURIFY_API=http://127.0.0.1:8093 DEVTOOLS=1 \
//     OBSCURIFY_SEALED_TOOLS_URL=$(cat ~/.config/obscurify-sealed-relay/runner-url) \
//     OBSCURIFY_SEALED_TOOLS_COMPOSE=$(cat ~/.config/obscurify-sealed-relay/compose-pin) \
//     ./build.sh x86_64 && adb install -r target/obscurify.apk
//   adb reverse tcp:8093 tcp:8093; TARGET=http://127.0.0.1:8253 node flaky-proxy.mjs &
//   ACCOUNT=<funded account> LOG=<server log> [EXPECT=server] node sealed-tools.mjs
import { randomBytes } from 'node:crypto';
import { readFileSync, statSync } from 'node:fs';
import { launch, ok, shot, sleep, agentSwitches, openMenu } from './lib.mjs';

const ACCOUNT = process.env.ACCOUNT;
if (!ACCOUNT) throw new Error('ACCOUNT=<funded account code or number> is required');
const SEALED = (process.env.EXPECT || 'sealed') === 'sealed';
const LOG = process.env.LOG || '';
const SLOW = Math.max(1, +(process.env.SLOW || 1));
const logAt = LOG ? statSync(LOG).size : 0;
const MODEL_SEARCH = process.env.MODEL_SEARCH || 'DeepSeek V4 Flash';
const MODEL_NAME = process.env.MODEL_NAME || 'DeepSeek: DeepSeek V4 Flash';

const ctl = (q, body) => fetch('http://127.0.0.1:8093/' + q, body ? { method: 'POST', body: JSON.stringify(body) } : {}).then((r) => r.text());
const grep = async (q) => JSON.parse(await ctl('__grep?q=' + encodeURIComponent(q)));
const toolLog = async () => JSON.parse(await ctl('__tools'));
const ofChat = (line) => / \/web\/(chat|replies)\b/.test(line);
// Words a search finds something for, with a marker that exists nowhere else.
const marker = () => 'Quokka' + randomBytes(4).toString('hex');
const MARKERS = [];

await ctl('__set');
let { page } = await launch(true);
await page.locator('.login input').fill(ACCOUNT);
await page.getByRole('button', { name: 'Sign In' }).click();
await page.waitForSelector('.tools-switch', { state: 'attached', timeout: 60000 * SLOW });
await page.getByRole('button', { name: 'Not now' }).click({ timeout: 8000 * SLOW }).catch(() => {});
await sleep(500);
await agentSwitches(page, true);
await page.locator('.title.model').click();
await page.locator('input.search').fill(MODEL_SEARCH);
await page.locator('.pick', { hasText: MODEL_NAME }).first().locator('.grow').click();
ok(true, (SEALED ? 'sealed build' : 'control build') + ', model: ' + (await page.locator('.title.model').textContent()));

const newChat = async () => { await page.locator('.bar .icon', { hasText: '＋' }).click(); await sleep(500); };
async function ask(text, replies, timeout = 600000 * SLOW) {
  await ctl('__set');
  await ctl('__script', replies);
  const before = await page.locator('.msg.assistant').count();
  await page.locator('#composer').fill(text);
  await sleep(300);
  await page.locator('.send').click();
  await page.waitForFunction((n) => document.querySelectorAll('.msg.assistant').length > n && !document.querySelector('.send.stop'), before, { timeout });
  return { reply: page.locator('.msg.assistant').last(), reqs: JSON.parse(await ctl('__log')), tools: await toolLog() };
}
// What the tool call gave the model, from the next request the app sent.
const toolResult = (reqs) => {
  const m = reqs.flatMap((r) => r.messages).filter((x) => x.role === 'tool').pop();
  return m ? String(m.content) : '';
};
const tickets = (tools) => tools.filter((t) => t.path === '/web/tools/ticket').length;
const searches = (tools) => tools.filter((t) => t.path.endsWith('/tools/web_search'));

// 1. A direct web_search.
const q1 = `${marker()} quokka Rottnest Island`;
MARKERS.push(q1.split(' ')[0]);
let r = await ask('Look up quokkas on Rottnest Island.', [{ tools: [{ name: 'web_search', args: { query: q1 } }] }, { text: 'Quokkas live on Rottnest Island.' }]);
let result = toolResult(r.reqs);
ok(await r.reply.locator('.tool-call .tool-name', { hasText: 'web_search' }).count() > 0, 'the reply shows the web_search call');
ok(/"results"\s*:\s*\[\s*\{/.test(result) && /"url"/.test(result), 'the search came back with results: ' + result.slice(0, 160));
if (SEALED) {
  ok(searches(r.tools).length === 0, 'no web search request reached our server: ' + JSON.stringify(r.tools.map((t) => t.path)));
  ok(tickets(r.tools) === 1, 'the chat asked for a tool ticket: ' + JSON.stringify(r.tools.map((t) => t.path)));
} else {
  ok(searches(r.tools).some((t) => t.body.query === q1), 'the control build sent the search to our server');
  ok(tickets(r.tools) === 0, 'and asked for no ticket');
}
shot('sealed-1-direct');

// 2. The same from code: Python in the sandbox calls tools.web_search. Same chat, so its ticket.
const q2 = `${marker()} quokka diet`;
MARKERS.push(q2.split(' ')[0]);
r = await ask('Use code to search what quokkas eat.', [
  { code: `r = await tools.web_search(${JSON.stringify(q2)})\nprint("results:", len(r["results"]))\nprint(r["results"][0]["url"])` },
  { text: 'They eat leaves and grasses.' },
]);
result = toolResult(r.reqs);
ok(/results: [1-9]/.test(result) && /https?:\/\//.test(result), 'code got results from tools.web_search: ' + result.slice(0, 160));
if (SEALED) {
  ok(searches(r.tools).length === 0 && tickets(r.tools) === 0, 'from code too: no search request, and the chat kept its ticket: ' + JSON.stringify(r.tools.map((t) => t.path)));
} else {
  ok(searches(r.tools).some((t) => t.body.query === q2), 'the control build sent it to our server');
}

// 3. Another chat: its own ticket, on its own session.
await newChat();
const q3 = `${marker()} quokka population`;
MARKERS.push(q3.split(' ')[0]);
r = await ask('How many quokkas are there?', [{ tools: [{ name: 'web_search', args: { query: q3 } }] }, { text: 'About ten thousand.' }]);
ok(/"results"/.test(toolResult(r.reqs)), 'the second chat\'s search came back with results');
if (SEALED) {
  ok(tickets(r.tools) === 1 && searches(r.tools).length === 0, 'a second chat asks for a ticket of its own: ' + JSON.stringify(r.tools.map((t) => t.path)));
  const asked = await grep('POST /web/tools/ticket');
  ok(asked.length === 2, 'two tickets in all, one per chat: ' + asked.length);
  const withSecret = (await grep('Bearer sk-unl1_')).filter((l) => l.startsWith('POST /web/tools/ticket'));
  const withCookie = (await grep('"cookie"')).filter((l) => l.startsWith('POST /web/tools/ticket'));
  ok(withSecret.length === 2 && withCookie.length === 0, `each ticket was asked for with a private session's secret (${withSecret.length}), none with the cookie (${withCookie.length})`);
}

// 4. What our server saw. The proxy writes the chat's replies here, so the queries are in the
//    chat's own requests only (they're in its history); in nothing else.
for (const m of MARKERS) {
  const lines = await grep(m);
  if (SEALED) ok(lines.every(ofChat), `${m}: only in the chat's own requests: ` + lines.filter((l) => !ofChat(l)).join(' | '));
  else ok(lines.some((l) => l.includes('/web/tools/web_search')), `${m}: the control build sent it in a tool request`);
}
if (LOG) {
  const log = readFileSync(LOG).subarray(logAt).toString();
  ok(log.length > 0, 'the server log grew while the test ran');
  if (SEALED) ok(!MARKERS.some((m) => log.includes(m)), 'the server log has none of the queries');
}

// 5. Encrypted: Tools are offered when the VM runs them, and not otherwise.
await page.locator('.bar .icon').first().click();
await page.locator('#encrypted').click();
await page.waitForSelector('.title.model .verify-mark', { timeout: 10000 * SLOW });
await page.locator('.veil').click({ position: { x: 380, y: 400 } }).catch(() => {});
await sleep(300);
await page.locator('.title.model').click();
await page.locator('.chip', { hasText: /^All$/ }).click();
await page.locator('.pick', { hasText: 'GLM 5.3 Flash TEE' }).first().locator('.grow').click();
await openMenu(page);
const tools = page.locator('.tools-switch');
const [checked, disabled] = [await tools.getAttribute('aria-checked'), await tools.getAttribute('aria-disabled')];
if (SEALED) ok(checked === 'true' && disabled !== 'true', `an encrypted chat has Tools on (checked ${checked}, disabled ${disabled})`);
else ok(checked === 'false' && disabled === 'true', `the control build's encrypted chat has no Tools (checked ${checked}, disabled ${disabled})`);
shot('sealed-2-encrypted-switches');
await page.locator('.menu-veil').click({ position: { x: 10, y: 10 } }).catch(() => {});
console.log('all ok');
process.exit(0);
