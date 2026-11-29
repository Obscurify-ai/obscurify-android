// Shared by the e2e scripts: drives the installed app's WebView with Playwright's Android support.
import { _android } from 'playwright';
import { execFileSync } from 'node:child_process';
import { randomBytes, createHash } from 'node:crypto';

// PKG=ai.obscurify.play drives the Play build.
export const PKG = process.env.PKG || 'ai.obscurify.android';
export const adb = (...a) => execFileSync('adb', a, { encoding: 'utf8' }).trim();
export const sleep = ms => new Promise(r => setTimeout(r, ms));
export const ok = (cond, what) => { if (!cond) throw new Error('FAILED: ' + what); console.log('ok -', what); };
export const shot = name => execFileSync('sh', ['-c', `adb exec-out screencap -p > /tmp/obs-e2e-${name}.png`]);
// ANDROID_SERIAL picks the device when several are attached (adb reads it too).
export const device = (await _android.devices()).find(d => !process.env.ANDROID_SERIAL || d.serial() === process.env.ANDROID_SERIAL);
// SLOW=N stretches launch's waits and the page's default timeout N times, for an emulator without
// hardware acceleration.
const SLOW = Math.max(1, +(process.env.SLOW || 1));

/** Restarts the app (wiping its data with `clear`) and returns its page. */
export async function launch(clear, keep) {
  if (!keep) adb('shell', 'am', 'force-stop', PKG);
  if (clear) adb('shell', 'pm', 'clear', PKG);
  // The app asks on its first long answer, and that dialog would sit in front of the test.
  if (clear) { adb('shell', 'input', 'keyevent', 'KEYCODE_HOME'); try { adb('shell', 'pm', 'grant', PKG, 'android.permission.POST_NOTIFICATIONS'); } catch {} }
  adb('shell', 'am', 'start', '-n', `${PKG}/dev.dioxus.main.MainActivity`);
  let pid = 0, webview;
  for (let i = 0; i < 60 * SLOW && !webview; i++) {
    await sleep(500);
    try { pid = +adb('shell', 'pidof', PKG); } catch {}
    webview = device.webViews().find(w => w.pkg() === PKG && w.pid() === pid);
  }
  if (!webview) throw new Error("the app's WebView never appeared");
  const page = await webview.page();
  if (SLOW > 1) page.setDefaultTimeout(30000 * SLOW);
  await page.waitForSelector('#main > *', { timeout: 45000 * SLOW });
  return { browser: { close: async () => {} }, page };
}

/** Opens the + menu in the message box (Attach files, Tools, Code) if it's closed. */
export async function openMenu(page) {
  if (!(await page.locator('.plus-menu.open').count())) await page.locator('.plus').click();
}

/** Flips one switch in the + menu, then closes the menu. */
export async function flip(page, sel) {
  await openMenu(page);
  await page.locator(sel).click();
  await page.locator('.menu-veil').click({ position: { x: 10, y: 10 } });
}

/** Tools and Code (Code shows when the server has separate switches) both on, or both off:
 *  off is plain chat. */
export async function agentSwitches(page, on) {
  for (const sel of ['.tools-switch', '.code-switch']) {
    const sw = page.locator(sel);
    if (await sw.count() && (await sw.getAttribute('aria-checked') === 'true') !== on) await flip(page, sel);
  }
}

// The account code (or number) shown in a box (sign-up, Account).
export async function wordsOn(page, sel = '.number', timeout = 30000) {
  await page.locator(sel).first().waitFor({ timeout });
  return (await page.locator(sel).first().textContent()).trim();
}

// A valid account code (typo check and all) that belongs to no account: the library's format.
export function newCode() {
  const random = randomBytes(12);
  const check = createHash('sha256').update(random).digest()[0] >> 4;
  let bits = (BigInt('0x' + random.toString('hex')) << 4n) | BigInt(check);
  const A = '0123456789ABCDEFGHJKMNPQRSTVWXYZ';
  let out = '';
  for (let k = 19; k >= 0; k--) out += A[Number((bits >> BigInt(5 * k)) & 31n)];
  return out.match(/.{5}/g).join('-');
}
export const CODE = /^[0-9A-HJKMNP-TV-Z]{5}(-[0-9A-HJKMNP-TV-Z]{5}){3}$/;
