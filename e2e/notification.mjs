// Run with a test APK built with DEVTOOLS=1 and OBSCURIFY_API=http://127.0.0.1:8093.
// Start e2e/flaky-proxy.mjs and run adb reverse tcp:8093 tcp:8093. Replies are scripted.
import { readFileSync } from 'node:fs';
import { adb, launch, ok, sleep, PKG } from './lib.mjs';

const notifications = () => adb('shell', 'dumpsys', 'notification', '--noredact')
  .split('Notification List:')[1].split(/\n  [^ ]/)[0].split('NotificationRecord(')
  .filter(r => r.includes(`pkg=${PKG} `));
const has = channel => notifications().some(r => r.includes(`channel=${channel} `));
const waitFor = async (fn, what) => {
  for (let i = 0; i < 40; i++) {
    if (fn()) { ok(true, what); return; }
    await sleep(500);
  }
  ok(false, what);
};

const src = readFileSync(new URL('../android-res/drawable/ic_work.xml', import.meta.url), 'utf8');
const logo = readFileSync(new URL('../android-res/drawable-v24/ic_launcher_foreground.xml', import.meta.url), 'utf8');
const mark = s => s.match(/android:pathData="([^"]+)"/)[1];
ok(mark(src) === mark(logo), 'the notifications use the app logo');

let { page } = await launch(true);
const enter = () => page.getByRole('button', { name: 'Chat as a guest' }).click();
const home = () => adb('shell', 'input', 'keyevent', 'KEYCODE_HOME');
const resume = () => adb('shell', 'am', 'start', '-n', `${PKG}/dev.dioxus.main.MainActivity`);
const idle = () => page.locator('.send.stop').waitFor({ state: 'detached', timeout: 45000 });
const ask = async (tag, seconds) => {
  const response = await fetch('http://127.0.0.1:8093/__script', {
    method: 'POST',
    body: JSON.stringify([{ text: `${'word '.repeat(seconds * 4 - 1)}${tag}`, slow: seconds * 1000 }]),
  });
  ok(response.ok, 'scripted reply loaded');
  await page.locator('#composer').fill(tag);
  await page.locator('.send').click();
  await page.locator('.send.stop').waitFor();
  await page.locator('.msg.assistant').last().getByText('word', { exact: false }).first().waitFor();
};
const settings = async () => {
  await page.getByRole('button', { name: '☰', exact: true }).click();
  await page.getByRole('button', { name: 'Account', exact: true }).click();
  await page.getByRole('heading', { name: 'Notifications' }).waitFor();
  return page.getByRole('checkbox', { name: 'Answer ready in background' });
};
const answer = tag => page.locator('.msg.assistant').last().getByText(tag, { exact: false }).first().waitFor();

await enter();
await ask('foreground-finish', 32);
await sleep(11000); // Android can defer a foreground-service notification for ten seconds.
ok(!has('work') && !has('done'), 'a visible reply posts neither notification');
home();
await waitFor(() => has('work'), 'progress appears after leaving Obscurify');
resume();
await waitFor(() => !has('work'), 'progress clears on return while the reply is streaming');
await idle();
await answer('foreground-finish');
ok(!has('done'), 'a reply that finishes on screen sends no alert');

await ask('background-finish', 16);
home();
await waitFor(() => has('done') && !has('work'), 'background completion replaces progress with an answer-ready alert');
resume();
await idle();
await answer('background-finish');

let toggle = await settings();
ok(await toggle.isChecked(), 'answer-ready alerts default to on');
await toggle.uncheck();
({ page } = await launch(false));
await enter();
toggle = await settings();
ok(!await toggle.isChecked(), 'the notification choice survives a restart');
await page.getByRole('button', { name: 'Back to chat' }).click();
await ask('muted-finish', 16);
home();
await waitFor(() => has('work'), 'background processing still runs with answer-ready alerts off');
await waitFor(() => !has('work'), 'background progress clears when the muted reply ends');
ok(!has('done'), 'muted completion sends no alert');
resume();
await idle();
await answer('muted-finish');

await settings();
await page.getByRole('button', { name: 'System notification settings' }).click();
await waitFor(() => /mResumedActivity:.*com\.android\.settings|topResumedActivity=.*com\.android\.settings/
  .test(adb('shell', 'dumpsys', 'activity', 'activities')), 'system notification settings opens Android Settings');
resume();
process.exit(0);
