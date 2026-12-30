//! Obscurify for Android: a thin client of the Obscurify API. Sign in with the account number, chat
//! with any model (streaming, web search, images), keep chats on the phone, manage the plan and
//! API key, and add funds (top-ups to the account, or blind vouchers). No local models. The Android
//! glue (Back, opening links and wallets, copying) is the MainActivity that build.sh writes in; the
//! iPhone app's (the store build) is ios.rs.

mod api;
mod chat;
mod code;
mod compact;
mod i18n;
mod private;
mod sealed;
mod files;
#[cfg(target_os = "ios")]
mod ios;
mod search;
mod store;
mod sync;
mod tee;
#[cfg(feature = "tor")]
mod tor;
#[cfg(not(feature = "tor"))]
#[path = "tor_off.rs"]
mod tor;
mod wallet;

use chat::{Conv, Meta, Msg};
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use wallet::Wallet;

const CSS: &str = include_str!("../assets/style.css");
// KaTeX 0.19.1 for math in replies, bundled (fonts inlined in the CSS): the WebView never fetches it,
// so nothing leaves the phone outside the app's own connection (and Tor). Loaded on the first reply
// with math (BRIDGE asks).
const KATEX_JS: &str = include_str!("../assets/katex/katex.min.js");
const KATEX_CSS: &str = include_str!("../assets/katex/katex.css");

fn schedule_katex() {
    let task = tokio::task::spawn_blocking(|| {
        static PAYLOAD: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        PAYLOAD.get_or_init(|| {
            let text = |s: &str| serde_json::to_string(s).unwrap_or_default();
            format!(
                "window.__obsLoadKatexNow = () => {{ if (!window.katex) {{ const st = document.createElement('style'); st.textContent = {}; document.head.appendChild(st); const sc = document.createElement('script'); sc.textContent = {}; document.head.appendChild(sc); }} window.obsTypeset && obsTypeset(); }};",
                text(KATEX_CSS),
                text(KATEX_JS),
            )
        }).clone()
    });
    bg(async move {
        if let Ok(code) = task.await {
            js(&format!("if (!window.__obsLoadKatexNow) {{ {code} }} window.__obsLoadKatexNow && window.__obsLoadKatexNow();"));
        }
    });
}
/// The model guests chat with: the server's guest model (`DEFAULT_FREE_MODEL`). The server still answers
/// guests who ask for an older one with this one, so an older app works but names the wrong model.
pub const FREE_MODEL: &str = "deepseek/deepseek-v4-flash";
/// The Google Play build (`--features play`). Play's rules mean no payments in the app (funds and
/// plans are handled on the website), no uncensored or roleplay models (`chat::offered`), and a
/// content guard on every completion (`api::play_guard`). Gated where it can't be got around: the
/// Funds screen never renders and the model list is filtered where it loads.
pub const PLAY: bool = cfg!(feature = "play");
/// The iPhone app: the store build (`PLAY`), with the native glue in ios.rs instead of MainActivity.kt.
pub const IOS: bool = cfg!(target_os = "ios");

/// Whether this store build may link out to obscurify.ai to add funds or change plans.
/// Apple Guidelines 3.1.1(a) and 3.1.3(a) permit external purchase links on the US App Store
/// storefront with no entitlement or IAP; non-US storefronts and Google Play still forbid them.
pub(crate) fn web_upgrade_allowed() -> bool {
    #[cfg(target_os = "ios")]
    { ios::us_storefront() }
    #[cfg(not(target_os = "ios"))]
    { false }
}

// ---- JS bridge: links, Back, visibility, picked images, the chat pinned to the bottom ----

/// iOS has no MainActivity to say the network is back: the WebView's own event does. And no
/// adjustResize: when the keyboard opens, WKWebView keeps the page full height and scrolls it up to
/// show the field, so the top bar goes under the status bar. The page is made as tall as what's left
/// above the keyboard instead, and put back at the top.
const BRIDGE_IOS: &str = if IOS { r#"window.addEventListener('online', () => dioxus.send({online: true}));
if (window.visualViewport) {
  const vv = window.visualViewport;
  const fit = () => {
    document.documentElement.style.height = vv.height + 'px';
    if (window.scrollY || vv.offsetTop) window.scrollTo(0, 0);
  };
  vv.addEventListener('resize', fit); vv.addEventListener('scroll', fit, {passive: true}); window.addEventListener('scroll', fit, {passive: true});
}
"# } else { "" };

const BRIDGE: &str = r#"
document.addEventListener('click', e => {
  const a = e.target.closest('a[href]');
  if (!a) return;
  e.preventDefault();
  if (/^https?:/.test(a.href) && !a.href.startsWith(location.origin)) dioxus.send({link: a.href});
}, true);
const closePlusMenu = () => {
  document.querySelectorAll('.plus.open, .plus-menu.open, .menu-veil.open').forEach(el => {
    el.classList.remove('open');
    if (el.classList.contains('plus')) el.setAttribute('aria-expanded', 'false');
  });
};
const goBack = () => {
  const open = document.querySelector('[data-back]');
  if (!open) return false;
  if (open.dataset.back === 'overlay') {
    document.querySelectorAll('[data-back="overlay"], .drawer').forEach(el => { el.style.display = 'none'; });
  }
  dioxus.send({back: true});
  return true;
};
window.obsBack = goBack;
window.obsOnline = () => dioxus.send({online: true});
// Code Mode: messages from the sandbox WebView, relayed by MainActivity.
window.obsSandbox = (s) => dioxus.send({sandbox: s});
// Dioxus cancels this event in release builds, which on Android also takes away the Copy toolbar
// when text is selected. Rows with data-ctx (e.g. long-pressing a chat to rename it) still reach Dioxus.
window.addEventListener('contextmenu', e => { if (!e.target.closest('[data-ctx]')) e.stopImmediatePropagation(); }, true);
// The message box grows with what's typed or dictated, up to half the screen, then scrolls.
document.addEventListener('input', e => {
  const t = e.target;
  if (t.id !== 'composer') return;
  if (!t.value.includes('\n') && !t.style.height && (t.value.length < 28 || t.scrollHeight <= t.clientHeight)) return;
  t.style.height = 'auto'; t.style.height = t.scrollHeight + 'px';
});
document.addEventListener('visibilitychange', () => dioxus.send({visible: !document.hidden}));
// MainActivity calls this on resume and pause, since the WebView doesn't fire visibilitychange.
window.obsVisible = (v) => dioxus.send({visible: v});
// Photos are shrunk to 1600 px JPEGs before they're attached: phone photos are far over the API's limit.
async function shrink(f) {
  const url = URL.createObjectURL(f), img = new Image();
  img.src = url; await img.decode();
  const k = Math.min(1, 1600 / Math.max(img.width, img.height)), c = document.createElement('canvas');
  c.width = Math.round(img.width * k); c.height = Math.round(img.height * k);
  c.getContext('2d').drawImage(img, 0, 0, c.width, c.height);
  URL.revokeObjectURL(url);
  return c.toDataURL('image/jpeg', 0.85);
}
// The file input lives outside the Dioxus tree: Dioxus intercepts clicks on file inputs it renders
// to open a desktop file dialog, which doesn't exist on Android, so the picker never opened.
const pick = Object.assign(document.createElement('input'), {type: 'file', accept: '*/*', multiple: true, id: 'pick'});
pick.style.display = 'none';
document.body.appendChild(pick);
document.addEventListener('click', e => { if (e.target.closest('.attach')) pick.click(); }, true);
// One button for everything: photos go to vision models; other files go to the app whole
// (base64), one at a time, and it reads them (files.rs).
document.addEventListener('change', async e => {
  if (e.target.id !== 'pick') return;
  const files = [...e.target.files].slice(0, 4); e.target.value = '';
  const images = [];
  for (const f of files) {
    if (f.type.startsWith('image/')) {
      try { images.push(await shrink(f)); } catch (_) { dioxus.send({doc_error: "Couldn't read " + f.name + '.'}); }
      continue;
    }
    if (f.size > 25 * 1024 * 1024) { dioxus.send({doc_error: f.name + ' is over 25 MB.'}); continue; }
    const url = await new Promise((ok, no) => { const r = new FileReader(); r.onload = () => ok(r.result); r.onerror = no; r.readAsDataURL(f); }).catch(() => '');
    dioxus.send({doc: {name: f.name, data: String(url).split(',')[1] || ''}});
  }
  if (images.length) dioxus.send({images});
});
// Favorites in the model picker are dragged into order by their handles. Rows only move by transform
// while dragged (Dioxus owns the DOM); on release the new order goes to the app, and the transforms
// go when its rows have moved.
document.addEventListener('pointerdown', e => {
  const handle = e.target.closest('.pick .handle');
  if (!handle || e.button || window.obsDragging) return;
  e.preventDefault();
  const row = handle.closest('.pick'), list = row.parentElement;
  const rows = [...list.querySelectorAll('.pick[data-fav]')], from = rows.indexOf(row), last = rows.length - 1;
  const tops = rows.map(r => r.offsetTop), heights = rows.map(r => r.offsetHeight);
  const startY = e.clientY, startScroll = list.scrollTop;
  let y = startY, to = from, frame = 0;
  window.obsDragging = true;
  handle.setPointerCapture(e.pointerId);
  row.dataset.dragging = 1; list.dataset.sorting = 1;
  const place = () => {
    const by = Math.max(tops[0] - tops[from], Math.min(y - startY + list.scrollTop - startScroll, tops[last] + heights[last] - tops[from] - heights[from]));
    const top = tops[from] + by, bottom = top + heights[from];
    to = from;
    rows.forEach((_, i) => {
      const middle = tops[i] + heights[i] / 2;
      if (i < from && top < middle) to = Math.min(to, i);
      if (i > from && bottom > middle) to = Math.max(to, i);
    });
    rows.forEach((r, i) => {
      const shift = i === from ? by : i > from && i <= to ? -heights[from] : i < from && i >= to ? heights[from] : 0;
      r.style.transform = shift ? `translateY(${shift}px)` : '';
    });
  };
  // Near its top or bottom edge, the list scrolls.
  const tick = () => {
    const box = list.getBoundingClientRect(), edge = 48;
    const near = y < box.top + edge ? y - box.top - edge : y > box.bottom - edge ? y - box.bottom + edge : 0;
    if (near) { list.scrollTop += Math.max(-12, Math.min(12, near / 3)); place(); }
    frame = requestAnimationFrame(tick);
  };
  const move = ev => { y = ev.clientY; place(); };
  const ends = ['pointerup', 'pointercancel', 'lostpointercapture'];
  const clear = () => { delete list.dataset.sorting; delete row.dataset.dragging; rows.forEach(r => { r.style.transform = ''; }); window.obsDragging = false; };
  const finish = ev => {
    handle.removeEventListener('pointermove', move);
    ends.forEach(t => handle.removeEventListener(t, finish));
    cancelAnimationFrame(frame);
    if (ev.type !== 'pointerup' || to === from) return clear();
    const ids = rows.map(r => r.dataset.fav);
    ids.splice(to, 0, ids.splice(from, 1)[0]);
    let done = false;
    const settled = () => { if (!done) { done = true; seen.disconnect(); clear(); } };
    const seen = new MutationObserver(settled);
    seen.observe(list, {childList: true});
    setTimeout(settled, 600);
    dioxus.send({favorites: ids});
  };
  handle.addEventListener('pointermove', move);
  ends.forEach(t => handle.addEventListener(t, finish));
  frame = requestAnimationFrame(tick);
});
// The handle takes arrow keys too.
document.addEventListener('keydown', e => {
  const handle = e.target.closest && e.target.closest('.pick .handle');
  const step = e.key === 'ArrowUp' ? -1 : e.key === 'ArrowDown' ? 1 : 0;
  if (!handle || !step) return;
  e.preventDefault();
  const row = handle.closest('.pick'), ids = [...row.parentElement.querySelectorAll('.pick[data-fav]')].map(r => r.dataset.fav);
  const from = ids.indexOf(row.dataset.fav), to = from + step;
  if (to < 0 || to >= ids.length) return;
  ids.splice(to, 0, ids.splice(from, 1)[0]);
  dioxus.send({favorites: ids});
});
const wireMsgs = () => {
  const el = document.getElementById('msgs');
  if (!el || el.dataset.watch) return;
  el.dataset.watch = 1; el.dataset.pin = 1;
  // Follow the answer while it streams; scrolled up, it stays put and "New messages below"
  // (bottom right, above the composer) jumps back and follows again, as on the web.
  let jump = document.getElementById('follow');
  if (!jump) {
    jump = document.createElement('button');
    jump.id = 'follow'; jump.className = 'follow'; jump.hidden = true;
    jump.textContent = 'New messages below \u2193';
    document.body.appendChild(jump);
  }
  jump.onclick = () => { el.dataset.pin = 1; el.scrollTop = el.scrollHeight; jump.hidden = true; };
  const place = () => { const c = document.querySelector('.composer'); jump.style.bottom = ((c ? c.offsetHeight : 64) + 12) + 'px'; };
  el.addEventListener('scroll', () => {
    const pin = el.scrollHeight - el.scrollTop - el.clientHeight < 80 ? 1 : 0;
    el.dataset.pin = pin;
    if (pin) jump.hidden = true;
  }, {passive: true});
  let scrollRaf = 0;
  new MutationObserver(() => {
    if (scrollRaf) return;
    scrollRaf = requestAnimationFrame(() => {
      scrollRaf = 0;
      if (el.dataset.pin == 1) { el.scrollTop = el.scrollHeight; jump.hidden = true; }
      else if (document.body.dataset.working == 1 && el.scrollHeight - el.scrollTop - el.clientHeight > 80) { place(); jump.hidden = false; }
    });
  }).observe(el, {childList: true, subtree: true, characterData: true});
  el.scrollTop = el.scrollHeight;
};
// Math: a reply's TeX comes as span.math-tex (chat.rs md) and KaTeX typesets it, as on the web. The
// app sends KaTeX (load_katex) the first time a reply has math.
const katexCache = new Map();
window.obsTypeset = () => {
  if (!window.katex) return;
  document.querySelectorAll('span.math-tex:not([data-typeset])').forEach(el => {
    el.setAttribute('data-typeset', '');
    const display = el.classList.contains('math-display');
    // A wide formula scrolls on its own instead of widening the reply.
    if (display) Object.assign(el.style, {display: 'block', overflowX: 'auto', overflowY: 'hidden'});
    const tex = el.textContent;
    const key = (display ? '1:' : '0:') + tex;
    let html = katexCache.get(key);
    if (html === undefined) {
      try { html = katex.renderToString(tex, {displayMode: display, throwOnError: false, trust: false, strict: 'ignore', maxExpand: 1000, maxSize: 50}); } catch (_) { return; }
      if (katexCache.size >= 500) katexCache.delete(katexCache.keys().next().value);
      katexCache.set(key, html);
    }
    el.innerHTML = html;
  });
};
let cipherTimer = null;
const tickCipher = () => {
  const el = document.querySelector('.cipher-tail');
  if (!el || document.hidden) {
    if (!el && cipherTimer) { clearInterval(cipherTimer); cipherTimer = null; }
    return;
  }
  const g = () => Math.floor(Math.random() * 0x10000).toString(16).padStart(4, '0');
  el.textContent = `${g()} ${g()} ${g()} `;
};
const syncCipherTail = () => {
  const el = document.querySelector('.cipher-tail');
  if (!el) {
    if (cipherTimer) { clearInterval(cipherTimer); cipherTimer = null; }
    return;
  }
  if (!el.textContent) tickCipher();
  if (!cipherTimer) cipherTimer = setInterval(tickCipher, 110);
};
document.addEventListener('visibilitychange', syncCipherTail);
window.obsJump = (idx, find) => {
  let tries = 0;
  const step = () => {
    const el = document.getElementById('msgs');
    if (!el) { if (++tries < 20) setTimeout(step, 40); return; }
    let b = idx >= 0 ? el.querySelector(`.msg[data-idx="${idx}"]`) : null;
    if (!b && find) {
      const ws = String(find).toLowerCase().split(/\s+/).filter(Boolean);
      if (ws.length) b = [...el.querySelectorAll('.msg')].reverse().find(m => { const t = m.textContent.toLowerCase(); return ws.every(w => t.includes(w)); });
    }
    if (!b) { if (++tries < 15) setTimeout(step, 40); return; }
    el.dataset.pin = 0;
    el.scrollTop += b.getBoundingClientRect().top - el.getBoundingClientRect().top - 48;
    b.classList.add('flash');
    setTimeout(() => b.classList.remove('flash'), 2500);
  };
  setTimeout(step, 30);
};
window.__obsCatalog = [];
const obsNeedsPlan = (m, access) => {
  if (!access) return null;
  if (!access.uncensored && m.is_uncensored) return 'Pro';
  if (!access.frontier && m.is_frontier) return 'Casual or Pro';
  return null;
};
const obsInCat = (m, k, fset) => {
  if (k === 'Favorites') return fset.has(m.id);
  if (k === 'Free') return !!m.free;
  if (k === 'Cheap') return !!m.is_cheap;
  if (k === 'Reasoning') return !!m.is_reasoning;
  if (k === 'Uncensored') return !!m.is_uncensored;
  if (k === 'Frontier') return !!m.is_frontier;
  if (k === 'All') return true;
  return Array.isArray(m.categories) && m.categories.includes(k);
};
const obsHasProvider = (m, p) => (Array.isArray(m.providers) && m.providers.length ? m.providers.includes(p) : m.provider_str === p);
const obsLockText = (plan, state) => (plan === 'Pro' ? state.lock_pro : state.lock_frontier) || ('Needs ' + plan);
const obsFavOk = (state, catalog) => {
  const favs = state.favorites || [];
  if (!state.encrypted) return favs.length > 0;
  return favs.some(f => catalog.some(m => m.id === f && m.e2ee));
};
const obsRenderCats = (drawer, state, catalog, query) => {
  const catsEl = drawer.querySelector('#models-cats');
  if (!catsEl) return;
  const fset = new Set(state.favorites || []);
  const enc = !!state.encrypted;
  const c = drawer._cat || 'All';
  const chips = (state.categories || []).map(([k, label]) => {
    let any = false, allLocked = true;
    for (let i = 0; i < catalog.length; i++) {
      const m = catalog[i];
      if ((enc && !m.e2ee) || !obsInCat(m, k, fset)) continue;
      any = true;
      if (!obsNeedsPlan(m, state.access)) { allLocked = false; break; }
    }
    if (!any) return (k === 'Favorites' || k === 'All') ? [k, label, false] : null;
    return [k, label, allLocked];
  }).filter(Boolean);
  chips.sort((a, b) => Number(a[2]) - Number(b[2]));
  const frag = document.createDocumentFragment();
  for (const [k, label, locked] of chips) {
    const btn = document.createElement('button');
    btn.className = 'chip' + (c === k && !query ? ' on' : '') + (locked ? ' locked' : '');
    btn.textContent = label;
    btn.dataset.cat = k;
    frag.appendChild(btn);
  }
  catsEl.replaceChildren(frag);
};
const obsRowCache = new Map();
let obsRowCacheRev = -1;
let obsWarmGen = 0;
const obsApplyModelRowState = (row, m, opts) => {
  const { selected, fav, needs, lockText, gone, newChats, strings } = opts;
  const cls = 'pick row' + (selected ? ' on' : '') + ((needs || gone || !m.available) ? ' locked' : '');
  if (row.className !== cls) row.className = cls;
  if (gone || !m.available) {
    if (row.getAttribute('aria-disabled') !== 'true') row.setAttribute('aria-disabled', 'true');
  } else if (row.hasAttribute('aria-disabled')) {
    row.removeAttribute('aria-disabled');
  }
  const titleText = m.name + (!gone && !m.available ? strings.unavailable : '');
  if (row._titleText !== titleText || row._newChats !== Boolean(newChats)) {
    row._titleText = titleText;
    row._newChats = Boolean(newChats);
    row._title.textContent = titleText;
    if (newChats) {
      const badge = document.createElement('span');
      badge.className = 'new-chats';
      badge.textContent = strings.new_chats;
      row._title.appendChild(badge);
    }
  }
  const priceText = (needs ? lockText + ' · ' : '') + (gone ? strings.gone : (m.price_label || ''));
  if (row._price.textContent !== priceText) row._price.textContent = priceText;
  const starGlyph = fav ? '★' : '☆';
  if (row._star.textContent !== starGlyph) row._star.textContent = starGlyph;
  const starColor = fav ? 'var(--g)' : '';
  if (row._star.style.color !== starColor) row._star.style.color = starColor;
};
const obsBuildModelRow = (m, opts) => {
  const { sortable, strings } = opts;
  const row = document.createElement('div');
  row.style.padding = '10px 16px';
  row.dataset.modelId = m.id;
  if (sortable) row.dataset.fav = m.id;
  const grow = document.createElement('div');
  grow.className = 'grow';
  const title = document.createElement('div');
  grow.appendChild(title);
  if (m.provider_label || m.zdr || m.tee) {
    const provDiv = document.createElement('div');
    provDiv.className = m.provider_label ? 'provider' : 'provider bare';
    if (m.provider_label) provDiv.appendChild(document.createTextNode(m.provider_label));
    if (m.zdr) { const b = document.createElement('span'); b.className = 'badge'; b.textContent = 'ZDR'; provDiv.appendChild(b); }
    if (m.tee) { const b = document.createElement('span'); b.className = 'badge'; b.textContent = 'TEE'; provDiv.appendChild(b); }
    grow.appendChild(provDiv);
  }
  const priceDiv = document.createElement('div');
  priceDiv.className = 'price';
  grow.appendChild(priceDiv);
  row.appendChild(grow);
  const star = document.createElement('button');
  star.className = 'bare star';
  row.appendChild(star);
  if (sortable) {
    const h = document.createElement('button');
    h.className = 'bare handle';
    h.setAttribute('aria-label', 'Move ' + m.name);
    const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
    svg.setAttribute('viewBox', '0 0 24 24');
    svg.setAttribute('width', '20');
    svg.setAttribute('height', '20');
    const path = document.createElementNS('http://www.w3.org/2000/svg', 'path');
    path.setAttribute('d', 'M4 9h16M4 15h16');
    path.setAttribute('fill', 'none');
    path.setAttribute('stroke', 'currentColor');
    path.setAttribute('stroke-width', '2');
    path.setAttribute('stroke-linecap', 'round');
    svg.appendChild(path);
    h.appendChild(svg);
    row.appendChild(h);
  }
  row._title = title;
  row._titleText = null;
  row._newChats = null;
  row._price = priceDiv;
  row._star = star;
  obsApplyModelRowState(row, m, { ...opts, strings });
  return row;
};
const obsGetModelRow = (m, opts) => {
  if (opts.sortable || opts.gone) return obsBuildModelRow(m, opts);
  const rev = window.__obsCatalogRev || 0;
  if (obsRowCacheRev !== rev) {
    obsRowCache.clear();
    obsRowCacheRev = rev;
  }
  let row = obsRowCache.get(m.id);
  if (!row) {
    row = obsBuildModelRow(m, opts);
    obsRowCache.set(m.id, row);
  } else {
    obsApplyModelRowState(row, m, opts);
  }
  return row;
};
const obsScheduleRowWarm = (rev) => {
  const gen = ++obsWarmGen;
  const catalog = window.__obsCatalog || [];
  let idx = 0;
  const defaults = { selected: false, fav: false, needs: null, lockText: '', gone: false, sortable: false, newChats: false, strings: { unavailable: ' (Unavailable)', new_chats: 'New chats', gone: 'No longer offered' } };
  const step = () => {
    if (gen !== obsWarmGen || (window.__obsCatalogRev || 0) !== rev) return;
    if (obsRowCacheRev !== rev) { obsRowCache.clear(); obsRowCacheRev = rev; }
    const end = Math.min(idx + 80, catalog.length);
    for (; idx < end; idx++) {
      const m = catalog[idx];
      if (m && m.id && !obsRowCache.has(m.id)) {
        obsRowCache.set(m.id, obsBuildModelRow(m, defaults));
      }
    }
    if (idx < catalog.length) {
      if (typeof requestIdleCallback === 'function') requestIdleCallback(step, { timeout: 200 });
      else setTimeout(step, 16);
    }
  };
  if (typeof requestIdleCallback === 'function') requestIdleCallback(step, { timeout: 200 });
  else setTimeout(step, 16);
};
const obsRenderModels = (drawer, force) => {
  if (!drawer || !drawer._state) return;
  const state = drawer._state;
  const catalog = window.__obsCatalog || [];
  const searchEl = drawer.querySelector('#models-search');
  const query = (searchEl ? searchEl.value : '').trim().toLowerCase();
  const c = drawer._cat || 'All';
  const key = JSON.stringify([c, drawer._prov || '', query, state.current, state.favorites, state.encrypted, state.access, state.lock_pro, state.lock_frontier, state.first_fav, state.loading, state.upgrade_heading, window.__obsCatalogRev || 0]);
  if (!force && drawer._renderKey === key) return;
  drawer._renderKey = key;

  const favs = state.favorites || [];
  const fset = new Set(favs);
  const enc = !!state.encrypted;
  const words = query ? query.split(/\s+/) : [];
  const strings = state.strings || { unavailable: ' (Unavailable)', new_chats: 'New chats', gone: 'No longer offered', empty_favs: 'Star models to keep them here.', empty_models: 'No models', loading_models: 'Loading…' };
  obsRenderCats(drawer, state, catalog, query);

  const shown = catalog.filter(m => {
    if (enc && !m.e2ee) return false;
    if (!query && !obsInCat(m, c, fset)) return false;
    if (query) {
      const hay = m.search_lower || ((m.name + ' ' + m.id).toLowerCase());
      for (let i = 0; i < words.length; i++) if (!hay.includes(words[i])) return false;
    }
    return true;
  });
  const provSet = new Set();
  for (const m of shown) {
    if (Array.isArray(m.providers) && m.providers.length) {
      for (const p of m.providers) if (p) provSet.add(p);
    } else if (m.provider_str) provSet.add(m.provider_str);
  }
  const providers = [...provSet].sort((a, b) => a.toLowerCase().localeCompare(b.toLowerCase()));
  const chosen = drawer._prov && providers.includes(drawer._prov) ? drawer._prov : null;
  const provsEl = drawer.querySelector('#models-provs');
  if (provsEl) {
    const pfrag = document.createDocumentFragment();
    for (const p of providers) {
      const btn = document.createElement('button');
      btn.className = chosen === p ? 'chip on' : 'chip';
      btn.textContent = p;
      btn.dataset.prov = p;
      pfrag.appendChild(btn);
    }
    provsEl.replaceChildren(pfrag);
  }

  const listEl = drawer.querySelector('#models-list');
  if (!listEl) return;
  const frag = document.createDocumentFragment();
  const ordering = c === 'Favorites' && !query;
  if (ordering) {
    const byId = new Map(catalog.map(m => [m.id, m]));
    const listed = [];
    for (const f of favs) {
      const m = byId.get(f);
      if (m) {
        if ((!enc || m.e2ee) && (!chosen || obsHasProvider(m, chosen))) {
          listed.push({ m, needs: obsNeedsPlan(m, state.access), gone: false });
        }
      } else if (!state.play && !enc && !chosen && catalog.length > 0) {
        listed.push({ m: { id: f, name: f, available: true, provider_label: '', zdr: false, tee: false, price_label: '' }, needs: null, gone: true });
      }
    }
    const sortable = listed.length > 1;
    if (!listed.length) {
      const p = document.createElement('p');
      p.className = 'muted';
      p.style.padding = '16px';
      p.textContent = strings.empty_favs;
      frag.appendChild(p);
    } else {
      for (const item of listed) {
        frag.appendChild(obsBuildModelRow(item.m, {
          selected: item.m.id === state.current,
          fav: fset.has(item.m.id),
          needs: item.needs,
          lockText: item.needs ? obsLockText(item.needs, state) : '',
          gone: item.gone,
          sortable,
          newChats: state.first_fav === item.m.id,
          strings,
        }));
      }
    }
  } else {
    const usable = [], locked = [];
    for (const m of shown) {
      if (chosen && !obsHasProvider(m, chosen)) continue;
      const needs = obsNeedsPlan(m, state.access);
      if (needs) locked.push([m, needs]);
      else usable.push(m);
    }
    if (!usable.length && !locked.length) {
      const p = document.createElement('p');
      p.className = 'muted';
      p.style.padding = '16px';
      p.textContent = c === 'Favorites' ? strings.empty_favs : (state.loading && !catalog.length ? strings.loading_models : strings.empty_models);
      frag.appendChild(p);
    } else {
      for (const m of usable) {
        frag.appendChild(obsGetModelRow(m, { selected: m.id === state.current, fav: fset.has(m.id), needs: null, lockText: '', gone: false, sortable: false, newChats: false, strings }));
      }
      if (locked.length) {
        const h2 = document.createElement('h2');
        h2.className = 'group';
        h2.textContent = state.upgrade_heading || 'Upgrade to use';
        frag.appendChild(h2);
        for (const [m, needs] of locked) {
          frag.appendChild(obsGetModelRow(m, { selected: m.id === state.current, fav: fset.has(m.id), needs, lockText: obsLockText(needs, state), gone: false, sortable: false, newChats: false, strings }));
        }
      }
    }
  }
  listEl.replaceChildren(frag);
};
const obsSyncModelsDrawer = () => {
  const drawer = document.getElementById('models-drawer');
  if (!drawer || drawer._wired) return;
  drawer._wired = true;
  drawer._prov = null;
  drawer._userPickedCat = false;
  const raw = drawer.dataset.initialState || '{}';
  try { drawer._state = JSON.parse(raw); } catch (_) { drawer._state = {}; }
  drawer._stateJson = raw;
  drawer._cat = obsFavOk(drawer._state, window.__obsCatalog || []) ? 'Favorites' : 'All';
  const searchEl = drawer.querySelector('#models-search');
  if (searchEl) searchEl.addEventListener('input', () => obsRenderModels(drawer, false));
  obsRenderModels(drawer, true);
};
window.obsSetCatalog = (list) => {
  window.__obsCatalog = Array.isArray(list) ? list : [];
  window.__obsCatalogRev = (window.__obsCatalogRev || 0) + 1;
  obsRowCache.clear();
  obsRowCacheRev = window.__obsCatalogRev;
  obsScheduleRowWarm(window.__obsCatalogRev);
  const drawer = document.getElementById('models-drawer');
  if (drawer) {
    obsSyncModelsDrawer();
    obsRenderModels(drawer, false);
  }
};
window.obsUpdateModelsState = (state) => {
  const drawer = document.getElementById('models-drawer');
  if (!drawer) return;
  obsSyncModelsDrawer();
  const s = JSON.stringify(state);
  if (drawer._stateJson === s) return;
  const wasLoading = drawer._state ? !!drawer._state.loading : true;
  drawer._state = state;
  drawer._stateJson = s;
  if (wasLoading && !state.loading && !drawer._userPickedCat) {
    drawer._cat = obsFavOk(state, window.__obsCatalog || []) ? 'Favorites' : 'All';
  }
  obsRenderModels(drawer, false);
};
let mathAsked = false;
let syncRaf = 0;
const syncDom = () => {
  wireMsgs();
  syncCipherTail();
  obsSyncModelsDrawer();
  const root = document.getElementById('msgs') || document;
  if (!root.querySelector('span.math-tex:not([data-typeset])')) return;
  if (window.katex) obsTypeset();
  else if (window.__obsLoadKatexNow) window.__obsLoadKatexNow();
  else if (!mathAsked) { mathAsked = true; dioxus.send({katex: true}); }
};
// Delegated click handler for + menu, primary nav, back buttons, and model picker rows (0 sync XHRs).
document.addEventListener('click', e => {
  const plus = e.target.closest('button.plus');
  if (plus) {
    const open = !plus.classList.contains('open');
    document.querySelectorAll('.plus, .plus-menu, .menu-veil').forEach(el => {
      el.classList.toggle('open', open);
      if (el.classList.contains('plus')) el.setAttribute('aria-expanded', String(open));
    });
    return;
  }
  if (e.target.closest('.menu-veil') || e.target.closest('.plus-menu .item.attach')) {
    closePlusMenu();
    return;
  }
  const navEl = e.target.closest('[data-nav]');
  if (navEl) {
    const nav = navEl.dataset.nav;
    if (nav === 'back') { goBack(); return; }
    if (nav === 'account') {
      document.querySelectorAll('[data-back="overlay"], .drawer').forEach(d => { d.style.display = 'none'; });
      dioxus.send({nav: 'account'});
      return;
    }
    closePlusMenu();
    dioxus.send({nav});
    return;
  }
  const catBtn = e.target.closest('#models-cats button.chip');
  if (catBtn && catBtn.dataset.cat) {
    const drawer = document.getElementById('models-drawer');
    if (drawer) {
      drawer._userPickedCat = true;
      drawer._cat = catBtn.dataset.cat;
      obsRenderModels(drawer, false);
    }
    return;
  }
  const provBtn = e.target.closest('#models-provs button.chip');
  if (provBtn && provBtn.dataset.prov) {
    const drawer = document.getElementById('models-drawer');
    if (drawer) {
      drawer._prov = drawer._prov === provBtn.dataset.prov ? null : provBtn.dataset.prov;
      obsRenderModels(drawer, false);
    }
    return;
  }
  const star = e.target.closest('.pick button.star');
  if (star) {
    const row = star.closest('.pick');
    const id = row?.dataset.modelId;
    if (!id) return;
    const drawer = document.getElementById('models-drawer');
    if (drawer && drawer._state) {
      const favs = Array.isArray(drawer._state.favorites) ? [...drawer._state.favorites] : [];
      const idx = favs.indexOf(id);
      const isFav = idx === -1;
      if (isFav) favs.push(id); else favs.splice(idx, 1);
      drawer._state = { ...drawer._state, favorites: favs };
      drawer._stateJson = JSON.stringify(drawer._state);
      star.textContent = isFav ? '★' : '☆';
      star.style.color = isFav ? 'var(--g)' : '';
      if (drawer._cat === 'Favorites') {
        obsRenderModels(drawer, false);
      } else {
        const searchEl = drawer.querySelector('#models-search');
        obsRenderCats(drawer, drawer._state, window.__obsCatalog || [], (searchEl ? searchEl.value : '').trim().toLowerCase());
        drawer._renderKey = JSON.stringify([drawer._cat || 'All', drawer._prov || '', (searchEl ? searchEl.value : '').trim().toLowerCase(), drawer._state.current, drawer._state.favorites, drawer._state.encrypted, drawer._state.access, drawer._state.lock_pro, drawer._state.lock_frontier, drawer._state.first_fav, drawer._state.loading, drawer._state.upgrade_heading, window.__obsCatalogRev || 0]);
      }
    }
    dioxus.send({model_star: id});
    return;
  }
  const chatGrow = e.target.closest('.drawer .item .grow[data-chat-id]');
  if (chatGrow) {
    document.querySelectorAll('[data-back="overlay"], .drawer').forEach(d => { d.style.display = 'none'; });
    const idx = Number(chatGrow.dataset.jumpIdx);
    dioxus.send({
      open_chat: {
        id: chatGrow.dataset.chatId,
        idx: Number.isFinite(idx) && idx >= 0 ? idx : null,
        find: chatGrow.dataset.jumpFind || '',
      },
    });
    return;
  }
  if (e.target.closest('[data-close-overlay]')) {
    document.querySelectorAll('[data-back="overlay"], .drawer').forEach(d => { d.style.display = 'none'; });
  }
  const grow = e.target.closest('.pick .grow');
  if (grow) {
    const row = grow.closest('.pick');
    if (!row?.dataset.modelId) return;
    if (!row.classList.contains('locked')) {
      const drawer = document.getElementById('models-drawer');
      if (drawer) drawer.style.display = 'none';
    }
    dioxus.send({model_pick: row.dataset.modelId});
  }
});
document.addEventListener('contextmenu', e => {
  const chatGrow = e.target.closest('.drawer .item .grow[data-chat-id]');
  if (!chatGrow) return;
  e.preventDefault();
  dioxus.send({rename_prompt: chatGrow.dataset.chatId});
});
const scheduleSyncDom = () => {
  if (syncRaf) return;
  syncRaf = requestAnimationFrame(() => { syncRaf = 0; syncDom(); });
};
window.obsSetLang = (lang, followText) => {
  if (lang) document.documentElement.lang = lang;
  const f = document.getElementById('follow');
  if (f && followText) f.textContent = followText;
};
dioxus.send({lang: navigator.language || ''});
new MutationObserver(scheduleSyncDom).observe(document.body, {childList: true, subtree: true});
syncDom();
await new Promise(() => {});
"#;

fn js(code: &str) { document::eval(code); }
/// Work that must finish even if the screen that started it goes away (Dioxus' `spawn` would cancel it).
fn bg(f: impl std::future::Future<Output = ()> + 'static) { dioxus::core::spawn_forever(f); }
// Native, not a WebView timer: those stall when the app is in the background.
async fn sleep(ms: u32) { tokio::time::sleep(std::time::Duration::from_millis(ms as u64)).await }
pub(crate) fn open_url(url: &str) {
    #[cfg(target_os = "ios")]
    ios::open(url);
    #[cfg(not(target_os = "ios"))]
    js(&format!("window.android ? android.open({url:?}) : window.open({url:?})"));
}
/// An answer started or ended. The native app handles background execution and notifications.
pub(crate) fn working(app: App, on: bool) {
    let notify_ready = app.settings.peek().notify_ready;
    #[cfg(not(target_os = "ios"))]
    js(&format!("window.android && android.working({on}, {notify_ready})"));
    #[cfg(target_os = "ios")]
    {
        if on && !ios::answering() {
            // Says, while the app is in the background, that its tasks are still polled.
            bg(async { loop { sleep(2000).await; if !ios::answering() { break } ios::beat("dioxus") } });
        }
        ios::working(on, notify_ready)
    }
}

fn notification_settings() {
    #[cfg(target_os = "ios")]
    ios::notification_settings();
    #[cfg(not(target_os = "ios"))]
    js("window.android && android.notificationSettings()");
}
/// The app isn't on screen (iOS), so nothing should be drawn: anything on a timer checks this
/// (`backgrounded` is for an answer's own loop, and says the answer is still coming in).
pub(crate) fn away() -> bool {
    #[cfg(target_os = "ios")]
    return ios::backgrounded();
    #[cfg(not(target_os = "ios"))]
    false
}
/// The app isn't on screen (iOS). Its WebView is suspended there, and Dioxus polls no task while a
/// render waits for the WebView, so an answer in the background stops drawing until it's back.
pub(crate) fn backgrounded() -> bool {
    #[cfg(target_os = "ios")]
    if ios::backgrounded() {
        ios::answer_in_background();
        return true;
    }
    false
}
fn usd(d: f64) -> String { if d.abs() < 0.01 && d != 0.0 { format!("${d:.4}") } else { format!("${d:.2}") } }
fn cents(c: i64) -> String { format!("${}.{:02}", c / 100, c % 100) }

// ---- state ----

#[derive(Clone, Copy, PartialEq)]
enum Screen { Login, Signup, Chat, Account, Funds }

#[derive(Clone, Copy, PartialEq)]
enum Overlay { None, Drawer, Models }

#[derive(Serialize, Deserialize, Clone, PartialEq)]
struct Settings {
    model: String,
    favorites: Vec<String>,
    /// Code Mode's tools, on unless switched off (settings saved before this have no such field).
    /// With a server that has separate switches, the tools the model calls directly.
    #[serde(default = "yes")]
    tools: bool,
    /// Code Mode's code: the model can run code. On unless switched off.
    #[serde(default = "yes")]
    code: bool,
    /// Encrypted mode: end-to-end encrypted chat with TEE models, each answer checked on the
    /// phone (tee.rs). Settings saved by older versions call it `verify`; it carries over.
    #[serde(default, alias = "verify")]
    encrypted: bool,
    #[serde(default = "yes")]
    notify_ready: bool,
    /// App UI language: "" / "auto" (follow system language) or a code in `i18n::LANGUAGES`.
    #[serde(default)]
    language: String,
    /// App theme: "" / "dark" (default OLED black) or "light".
    #[serde(default)]
    theme: String,
}

fn yes() -> bool { true }

impl Default for Settings {
    fn default() -> Self { Settings { model: FREE_MODEL.into(), favorites: vec![], tools: true, code: true, encrypted: false, notify_ready: true, language: String::new(), theme: String::new() } }
}

#[derive(Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
struct Model {
    id: String,
    name: String,
    prompt: f64,
    completion: f64,
    request: f64,
    free: bool,
    tools: bool,
    context: u64,
    categories: Vec<String>,
    e2ee: bool,
    created: i64,
    images: bool,
    available: bool,
    search_lower: String,
    provider_name: String,
    providers: Vec<String>,
    provider_label: String,
    is_cheap: bool,
    is_reasoning: bool,
    is_frontier: bool,
    is_uncensored: bool,
    zdr: bool,
    tee: bool,
    price_label: String,
}

const MODELS_CACHE_FILE: &str = "models-cache.json";

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct CachedCatalog {
    models: Vec<Model>,
    frontier: Vec<String>,
    uncensored: Vec<String>,
}

/// What the account's plan lets it chat with, from `/account_tier`.
#[derive(Clone, Copy, PartialEq)]
struct Access { frontier: bool, uncensored: bool }

/// A chat reply currently running (plain or Code Mode), keyed by chat id in `App::runs`.
#[derive(Clone)]
pub struct LiveRun {
    pub msg: Msg,
    pub stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub code: bool,
}

#[derive(Clone, Copy)]
struct App {
    screen: Signal<Screen>,
    overlay: Signal<Overlay>,
    settings: Signal<Settings>,
    models: Signal<Vec<Model>>,
    frontier: Signal<Vec<String>>,
    uncensored: Signal<Vec<String>>,
    access: Signal<Option<Access>>,
    /// The models the plan opens chats on, best first (`default_models` from `/account_tier`).
    plan_defaults: Signal<Vec<String>>,
    convs: Signal<Vec<Meta>>,
    conv: Signal<Conv>,
    /// Active replies keyed by chat id so switching chats keeps every reply running.
    runs: Signal<std::collections::HashMap<String, LiveRun>>,
    /// Chat ids currently waiting on a dropped connection or server retry.
    waiting: Signal<std::collections::HashSet<String>>,
    /// Temporary chats kept in memory while another chat is open (never persisted).
    temp_convs: Signal<std::collections::HashMap<String, Conv>>,
    attach: Signal<Vec<String>>,
    /// Files read for the next message (see files.rs).
    docs: Signal<Vec<files::Doc>>,
    wallet: Signal<Wallet>,
    /// The account's recent top-ups (`GET /top_ups`), and what each had credited when last seen.
    top_ups: Signal<Vec<wallet::TopUp>>,
    top_up_seen: Signal<Option<std::collections::BTreeMap<String, i64>>>,
    /// The plan payments already seen to have switched their plan on.
    plans_seen: Signal<Option<Vec<String>>>,
    balance: Signal<Option<f64>>,
    /// The plan's included usage left: not part of the balance shown, but a chat spends it,
    /// so the low-balance warning counts it.
    plan_left: Signal<f64>,
    low_balance: Signal<Option<f64>>,
    low_dismissed: Signal<bool>,
    /// `/account_tier`, as last read (usage bars in the menu).
    plan: Signal<Value>,
    /// Preloaded Account screen data so opening Account renders immediately with no Loading flash.
    available_tiers: Signal<Value>,
    referral: Signal<Value>,
    wallet_spending: Signal<Value>,
    auto_refill: Signal<Value>,
    api_keys: Signal<(bool, Vec<Value>)>,
    tx_summary_day: Signal<Option<Result<Value, String>>>,
    toast: Signal<Option<String>>,
    visible: Signal<bool>,
    /// Code Mode settings from the server (`GET /code_mode`).
    code: Signal<code::Config>,
    /// Drawer search query, Recent order switch, and revision bumped when semantic hits arrive.
    find: Signal<String>,
    find_recent: Signal<bool>,
    find_rev: Signal<u64>,
}

impl App {
    fn say(mut self, s: impl Into<String>) {
        let s = s.into();
        self.toast.set(Some(s.clone()));
        bg(async move {
            sleep(3500).await;
            // Cleared once the app is on screen again (`away`).
            while away() { sleep(1000).await }
            if self.toast.peek().as_deref() == Some(&s) {
                self.toast.set(None)
            }
        });
    }
    fn copy(self, text: &str, what: &str) {
        #[cfg(target_os = "ios")]
        ios::copy(text);
        #[cfg(not(target_os = "ios"))]
        js(&format!("window.android ? android.copy({text:?}) : navigator.clipboard.writeText({text:?})"));
        self.say(format!("{what} copied"));
    }
    fn save_settings(&self) {
        let s = self.settings.peek().clone();
        drop(tokio::task::spawn_blocking(move || store::save("settings.json", &s)));
    }
    /// Does the selected model take images? Models the list doesn't name decide for themselves.
    fn takes_images(&self) -> bool {
        let model = self.settings.peek().model.clone();
        self.models.peek().iter().find(|m| m.id == model).is_none_or(|m| m.images)
    }
    /// Read, not peeked: what shows a name is drawn again when the model list arrives (a guest's title
    /// and a chat opened before it showed the id).
    fn model_name(&self, id: &str) -> String {
        self.models.read().iter().find(|m| m.id == id).map(|m| m.name.clone()).unwrap_or_else(|| id.rsplit('/').next().unwrap_or(id).to_string())
    }
    /// Updates `waiting` for `chat_id` only when changed (and on screen on iOS).
    fn set_waiting(mut self, chat_id: &str, on: bool) {
        if self.waiting.peek().contains(chat_id) == on || away() {
            return;
        }
        let mut w = self.waiting.write();
        if on { w.insert(chat_id.to_string()); } else { w.remove(chat_id); }
    }
    /// Keeps native background service, wake lock, and DOM working marker aligned with `runs`.
    fn sync_working(self) {
        use std::sync::atomic::{AtomicBool, Ordering};
        static WAS_WORKING: AtomicBool = AtomicBool::new(false);
        static WAS_AWAKE: AtomicBool = AtomicBool::new(false);
        let (any, any_code, cur_running) = {
            let runs = self.runs.peek();
            let cur_id = self.conv.peek().id.clone();
            (!runs.is_empty(), runs.values().any(|r| r.code), runs.contains_key(&cur_id))
        };
        if WAS_WORKING.swap(any, Ordering::SeqCst) != any {
            working(self, any);
        }
        let awake_changed = WAS_AWAKE.swap(any_code, Ordering::SeqCst) != any_code;
        let wflag = if cur_running { 1 } else { 0 };
        let mut script = format!("document.body.dataset.working = {wflag};");
        if !cur_running {
            script.push_str(" const f = document.getElementById('follow'); if (f) f.hidden = true;");
        }
        if awake_changed {
            script.push_str(&format!(" window.android && android.keepAwake && android.keepAwake({any_code});"));
        }
        js(&script);
    }
    /// After a reply in `chat_id`: its cost comes off the balance shown. A private reply asks the
    /// server nothing: the account's own requests right after each reply would tie the two together
    /// by timing and address. A reply paid by the account itself refreshes as before.
    fn after_reply_for(mut self, chat_id: &str, cost: f64, by_account: bool) {
        self.out_of_credit_for(chat_id);
        if by_account || !private::on() {
            return self.refresh_balance();
        }
        if cost <= 0.0 { return }
        let now = *self.balance.peek();
        let next = now.map(|b| (b - cost).max(0.0));
        self.balance.set(next);
        if let Some(rem) = next.map(|b| b + *self.plan_left.peek())
            && rem < 0.25
        {
            self.low_balance.set(Some(rem));
        }
        let chat_id = chat_id.to_string();
        bg(async move { private::note_cost_for(&chat_id, cost).await });
    }
    /// A reply in `chat_id` that failed (or was cut short) for want of credit opens the screen that
    /// ends it when that chat is the one open on screen.
    fn out_of_credit_for(mut self, chat_id: &str) {
        let Some(refusal) = api::take_refusal_for(chat_id) else { return };
        if self.conv.peek().id != chat_id { return }
        let failed = self.conv.peek().messages.last().is_some_and(|m| m.error || m.content.contains("cut short because your balance ran out"));
        if !failed { return }
        self.screen.set(match (api::has_session(), refusal) {
            (false, _) => Screen::Signup,
            (true, api::Refusal::Upgrade) => Screen::Account,
            (true, api::Refusal::TopUp) => Screen::Funds,
        });
    }
    /// Balance, and what the plan unlocks (the model picker lists the rest last).
    fn refresh_balance(mut self) {
        if !api::has_session() { return }
        bg(async move {
            let ((), mut balance, tier_res) = tokio::join!(
                code::load(self),
                api::get("/get_user_balance"),
                api::get("/account_tier"),
            );
            // An account whose API keys are in use gets this phone's wallet money back first,
            // when its balance is under $1 (private::give_back_if_needed).
            if let Ok(v) = &balance && private::give_back_if_needed(v).await {
                balance = api::get("/get_user_balance").await;
            }
            if let Ok(v) = balance {
                // Plus what this phone's wallet holds: still the customer's money.
                let held = private::spending().await["prepaid_millicents"].as_i64().unwrap_or(0) as f64 / 100_000.0;
                // Show unused included usage separately under Plan, as on the website.
                self.balance.set(v["balance"].as_f64().map(|b| b + held));
                // The low-balance warning still counts it: it is money a chat can spend.
                let spendable = v["spendable_balance"]
                    .as_f64()
                    .or_else(|| v["balance"].as_f64())
                    .map(|b| b + held);
                self.plan_left.set((v["spendable_balance"].as_f64().unwrap_or(0.0) - v["balance"].as_f64().unwrap_or(0.0)).max(0.0));
                let threshold = v["low_balance_threshold"].as_f64().unwrap_or(0.25);
                let server_low = v["low_balance"].as_bool().unwrap_or(false)
                    || api::take_low_balance_header().is_some();
                if server_low && spendable.is_some_and(|s| s < threshold) {
                    self.low_balance.set(spendable);
                } else {
                    self.low_balance.set(None);
                    self.low_dismissed.set(false);
                }
            }
            if let Ok(v) = tier_res {
                sync::note_plan(&v);
                self.plan.set(v.clone());
                let tier = v["tier"].as_str().unwrap_or("");
                self.access.set(Some(Access {
                    frontier: v["can_access_frontier"].as_bool().unwrap_or(tier != "pay_as_you_go"),
                    uncensored: v["can_access_uncensored"].as_bool().unwrap_or(tier == "pro"),
                }));
                chat::set_locks(v["frontier_lock"].as_str(), v["uncensored_lock"].as_str());
                self.plan_defaults.set(v["default_models"].as_array().into_iter().flatten().filter_map(|m| m.as_str().map(String::from)).collect());
                chat::open_on_plan_default(self);
            }
        })
    }
    /// Preloads Account screen state once at Drawer open / sign-in (or when opening Account),
    /// never after a private chat reply. Pass `include_tx = false` when `History` is already mounted
    /// and fetching its own summary, so `/transactions/summary` is not requested twice.
    pub(crate) fn preload_account_once(self) {
        if !api::has_session() || ACCOUNT_PRELOADED.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        self.preload_account(true);
    }
    fn preload_account(self, include_tx: bool) {
        if !api::has_session() { return }
        ACCOUNT_PRELOADED.store(true, std::sync::atomic::Ordering::SeqCst);
        bg(async move {
            let mut app = self;
            if !PLAY {
                let (tiers, referral) = tokio::join!(
                    api::get("/available_tiers"),
                    api::get("/referral_info"),
                );
                if let Ok(v) = tiers { app.available_tiers.set(v); }
                if let Ok(v) = referral { app.referral.set(v); }
            }
        });
        bg(async move {
            let mut app = self;
            let tz = iana_time_zone::get_timezone().unwrap_or_else(|_| "UTC".into()).replace('+', "%2B");
            let summary_url = format!("/transactions/summary?all=true&period=day&tz={tz}&limit=31&offset=0");
            let (refill, keys, spending, summary) = tokio::join!(
                api::get("/auto_refill_status"),
                api::get("/web/api_keys"),
                private::spending(),
                async { if include_tx { Some(api::get(&summary_url).await) } else { None } },
            );
            if let Ok(v) = refill { app.auto_refill.set(v); }
            if let Ok(v) = keys {
                let limits = v["key_limits"].as_bool().unwrap_or(false);
                let all = v["api_keys"].as_array().cloned().unwrap_or_default();
                app.api_keys.set((limits, all));
            }
            app.wallet_spending.set(spending);
            if let Some(summary) = summary {
                app.tx_summary_day.set(Some(summary));
            }
        });
    }
    fn signed_in(mut self) {
        *PRIVATE_SETUP_ASKS.write() = None;
        ACCOUNT_PRELOADED.store(false, std::sync::atomic::Ordering::SeqCst);
        self.screen.set(Screen::Chat);
        bg(sync::tick(self)); // the account's chats, without waiting for the next round (30 s)
        self.refresh_balance();
        self.refresh_top_ups();
        self.preload_account(true);
    }
    fn sign_out(mut self) {
        *PRIVATE_SETUP_ASKS.write() = None;
        ACCOUNT_PRELOADED.store(false, std::sync::atomic::Ordering::SeqCst);
        chat::stop_all(self);
        self.temp_convs.write().clear();
        bg(async move { let _ = api::call("POST", "/logout", Some(json!({}))).await; api::forget(); });
        private::forget();
        sync::forget();
        *sync::LOOKED.write() = false;
        for m in self.convs.peek().iter() {
            store::remove(&format!("chat-{}.json", m.id));
        }
        store::remove("chats.json");
        self.convs.set(vec![]);
        self.conv.set(Conv::new());
        self.balance.set(None);
        self.plan_left.set(0.0);
        self.low_balance.set(None);
        self.low_dismissed.set(false);
        self.plan.set(Value::Null);
        self.available_tiers.set(Value::Null);
        self.referral.set(Value::Null);
        self.wallet_spending.set(Value::Null);
        self.auto_refill.set(Value::Null);
        self.api_keys.set((false, vec![]));
        self.tx_summary_day.set(None);
        self.access.set(None);
        self.plan_defaults.set(vec![]);
        chat::PLAN_DEFAULT_DONE.store(false, std::sync::atomic::Ordering::SeqCst);
        self.top_ups.set(vec![]);
        self.top_up_seen.set(None);
        self.plans_seen.set(None);
        self.screen.set(Screen::Login);
    }

    /// Reloads the account's top-ups. The server credits them by itself; this says "$X added"
    /// when one has gone up since the last look, and refreshes the balance.
    fn refresh_top_ups(mut self) {
        static BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if PLAY || !api::has_session() || BUSY.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        bg(async move {
            if let Ok(list) = wallet::top_ups().await && api::has_session() {
                let now: std::collections::BTreeMap<String, i64> = list.iter().map(|t| (t.order_id.clone(), t.credited_cents)).collect();
                let seen = self.top_up_seen.peek().clone();
                let added: i64 = seen.as_ref().map_or(0, |s| list.iter().map(|t| (t.credited_cents - s.get(&t.order_id).copied().unwrap_or(0)).max(0)).sum());
                let changed = seen.as_ref().map_or(!now.is_empty(), |s| s != &now);
                self.top_up_seen.set(Some(now));
                // A plan paid for just switched on.
                let applied: Vec<String> = list.iter().filter(|t| t.applied()).map(|t| t.order_id.clone()).collect();
                let on = self.plans_seen.peek().as_ref().and_then(|seen| list.iter().find(|t| t.applied() && !seen.contains(&t.order_id)).cloned());
                let plan_on = on.is_some();
                self.plans_seen.set(Some(applied));
                // Its money isn't called credit while its plan is about to switch on.
                let for_plan = list.iter().any(|t| t.pending_plan().is_some() && t.amount_cents.is_some_and(|a| t.credited_cents + 2 >= a));
                self.top_ups.set(list);
                if let Some(t) = on {
                    self.say(format!("{} is on", tier_name(t.plan.as_deref().unwrap_or(""))));
                    if *self.screen.peek() == Screen::Funds && *BUYING.peek() {
                        self.screen.set(Screen::Account)
                    }
                } else if added > 0 && !for_plan {
                    self.say(format!("{} added to your balance", cents(added)))
                }
                if added > 0 || plan_on {
                    // A payment seen is a moment of the account's own: the wallet may ask it now.
                    private::money_added().await;
                }
                if changed || plan_on {
                    self.refresh_balance()
                }
            }
            BUSY.store(false, std::sync::atomic::Ordering::SeqCst);
        });
    }

    /// Polls open blind voucher orders, collects vouchers, and adds the ones that are due.
    fn work_wallet(mut self, force: bool) {
        static BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if BUSY.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        bg(async move {
            let mut w = Wallet::load();
            let r = wallet::tick(&mut w, force).await;
            self.wallet.set(w.clone());
            if let Err(e) = r && force {
                self.say(e)
            }
            if *self.screen.peek() != Screen::Login && *self.screen.peek() != Screen::Signup && w.vouchers.iter().any(|v| !v.invalid && v.due <= store::now()) {
                match wallet::redeem(&mut w, false).await {
                    Ok(c) if c > 0.0 => {
                        self.say(format!("{} added to your balance", usd(c)));
                        bg(private::money_added());
                        self.refresh_balance();
                    }
                    Err(e) if force => self.say(e),
                    _ => {}
                }
                self.wallet.set(w);
            }
            BUSY.store(false, std::sync::atomic::Ordering::SeqCst);
        });
    }
}

fn main() {
    std::thread::spawn(store::exclude_secrets_from_backup);
    // "Always connect through Tor": Tor starts before anything can make a request.
    if tor::always() {
        tor::start()
    }
    dioxus::launch(Root)
}

/// Reads a picked file off the UI thread (a long PDF takes a while) and adds it to the next message.
fn read_doc(app: App, name: String, b64: String) {
    use base64::Engine;
    app.say(format!("Reading {name}…"));
    let (tx, rx) = futures_channel::oneshot::channel();
    std::thread::spawn(move || {
        let r = match base64::engine::general_purpose::STANDARD.decode(b64) {
            Ok(bytes) => files::read(&name, &bytes),
            Err(_) => Err(format!("Couldn't read {name}.")),
        };
        let _ = tx.send(r);
    });
    bg(async move {
        let mut app = app;
        match rx.await {
            Ok(Ok(d)) => {
                app.say(format!("{} added ({})", d.name, files::size(&d)));
                let mut docs = app.docs.write();
                if docs.len() < 4 { docs.push(d) }
            }
            Ok(Err(e)) => app.say(e),
            Err(_) => app.say("Couldn't read the file."),
        }
    });
}

#[component]
fn Root() -> Element {
    // Private sessions: close idle ones and keep the wallet topped up while the app runs.
    use_hook(|| {
        store::remove("account.json"); // 0.2.0 kept the number; the app only keeps the session now
        bg(async {
            // Leave the startup first-tap window clear; sending a message starts private sessions on demand.
            sleep(5000).await;
            loop {
                private::tick().await;
                tokio::time::sleep(std::time::Duration::from_secs(30)).await;
            }
        });
    });
    let app = use_context_provider(|| {
        let convs: Vec<Meta> = store::load("chats.json");
        let mut settings: Settings = store::load("settings.json");
        let conv = convs.first().map_or_else(Conv::new, |m| Conv::load(&m.id));
        let signed_in = api::restore();
        if signed_in && !settings.encrypted && let Some(m) = chat::conv_model(&conv) {
            settings.model = m;
        }
        App {
            screen: Signal::new(if signed_in { Screen::Chat } else { Screen::Login }),
            overlay: Signal::new(Overlay::None),
            settings: Signal::new(settings),
            models: Signal::new(vec![]),
            frontier: Signal::new(vec![]),
            uncensored: Signal::new(vec![]),
            access: Signal::new(None),
            plan_defaults: Signal::new(vec![]),
            convs: Signal::new(convs),
            conv: Signal::new(conv),
            runs: Signal::new(std::collections::HashMap::new()),
            waiting: Signal::new(std::collections::HashSet::new()),
            temp_convs: Signal::new(std::collections::HashMap::new()),
            attach: Signal::new(vec![]),
            docs: Signal::new(vec![]),
            wallet: Signal::new(Wallet::load()),
            top_ups: Signal::new(vec![]),
            plans_seen: Signal::new(None),
            top_up_seen: Signal::new(None),
            balance: Signal::new(None),
            plan_left: Signal::new(0.0),
            low_balance: Signal::new(None),
            low_dismissed: Signal::new(false),
            plan: Signal::new(Value::Null),
            available_tiers: Signal::new(Value::Null),
            referral: Signal::new(Value::Null),
            wallet_spending: Signal::new(Value::Null),
            auto_refill: Signal::new(Value::Null),
            api_keys: Signal::new((false, vec![])),
            tx_summary_day: Signal::new(None),
            toast: Signal::new(None),
            visible: Signal::new(true),
            code: Signal::new(code::Config::default()),
            find: Signal::new(String::new()),
            find_recent: Signal::new(false),
            find_rev: Signal::new(0),
        }
    });

    use_hook(move || {
        if tor::wanted() { chat::watch_tor(app) }
        if IOS { let _ = web_upgrade_allowed(); }
    });
    use_effect(move || {
        let light = app.settings.read().theme == "light";
        if light {
            js("document.documentElement.dataset.theme = 'light'; window.android && android.setTheme && android.setTheme(true);");
        } else {
            js("delete document.documentElement.dataset.theme; window.android && android.setTheme && android.setTheme(false);");
        }
        #[cfg(target_os = "ios")]
        ios::set_theme(light);
    });
    use_future(move || async move {
        let mut app = app;
        if let Ok(cached) = tokio::task::spawn_blocking(|| store::load::<CachedCatalog>(MODELS_CACHE_FILE)).await
            && !cached.models.is_empty()
            && app.models.peek().is_empty()
        {
            if app.frontier.peek().is_empty() && !cached.frontier.is_empty() {
                app.frontier.set(cached.frontier);
            }
            if app.uncensored.peek().is_empty() && !cached.uncensored.is_empty() {
                app.uncensored.set(cached.uncensored);
            }
            app.models.set(cached.models);
            chat::open_on_plan_default(app);
        }
        if *app.screen.peek() == Screen::Chat {
            app.refresh_balance();
        }
        let list = |v: &Value, k: &str| v[k].as_array().into_iter().flatten().filter_map(|p| p.as_str().map(String::from)).collect::<Vec<_>>();
        chat::note_models_checked();
        let (models_res, prefetched_un) = if PLAY && app.uncensored.peek().is_empty() {
            let (m_res, u_res) = tokio::join!(
                api::public("GET", "/models", None),
                api::public("GET", "/uncensored_models", None),
            );
            (m_res, Some(u_res))
        } else {
            (api::public("GET", "/models", None).await, None)
        };
        let init_fr = app.frontier.peek().clone();
        let init_un = match &prefetched_un {
            Some(Ok(u)) => {
                let u_list = list(u, "uncensored_models");
                if !u_list.is_empty() {
                    app.uncensored.set(u_list.clone());
                }
                u_list
            }
            _ => app.uncensored.peek().clone(),
        };
        let raw_models = match models_res {
            Ok(v) => {
                let v_bg = v.clone();
                let fr_bg = init_fr.clone();
                let un_bg = init_un.clone();
                if let Ok(models) = tokio::task::spawn_blocking(move || parse_catalog_models(&v_bg, &fr_bg, &un_bg)).await {
                    chat::note_models_checked();
                    app.models.set(models);
                    chat::open_on_plan_default(app);
                }
                Some(v)
            }
            Err(_) => {
                chat::reset_models_checked();
                None
            }
        };
        let (frontier_res, uncensored_res, ()) = tokio::join!(
            api::public("GET", "/frontier_models", None),
            async {
                match prefetched_un {
                    Some(res) => res,
                    None => api::public("GET", "/uncensored_models", None).await,
                }
            },
            code::load(app),
        );
        let frontier = frontier_res.ok().map(|v| list(&v, "frontier_models")).unwrap_or_default();
        let uncensored = uncensored_res.ok().map(|v| list(&v, "uncensored_models")).unwrap_or_default();
        if !frontier.is_empty() { app.frontier.set(frontier.clone()); }
        if !uncensored.is_empty() { app.uncensored.set(uncensored.clone()); }
        if let Some(v) = raw_models {
            let fr_bg = if frontier.is_empty() { init_fr.clone() } else { frontier };
            let un_bg = if uncensored.is_empty() { init_un.clone() } else { uncensored };
            let changed_lists = fr_bg != init_fr || un_bg != init_un;
            if changed_lists {
                if let Ok(models) = tokio::task::spawn_blocking(move || {
                    let models = parse_catalog_models(&v, &fr_bg, &un_bg);
                    store::save(MODELS_CACHE_FILE, &CachedCatalog {
                        models: models.clone(),
                        frontier: fr_bg,
                        uncensored: un_bg,
                    });
                    models
                }).await
                    && *app.models.peek() != models
                {
                    app.models.set(models);
                    chat::open_on_plan_default(app);
                }
            } else {
                let models_bg = app.models.peek().clone();
                let _ = tokio::task::spawn_blocking(move || {
                    store::save(MODELS_CACHE_FILE, &CachedCatalog {
                        models: models_bg,
                        frontier: fr_bg,
                        uncensored: un_bg,
                    });
                }).await;
            }
        }
        // An answer the app was writing when it closed: the server finished it; show it.
        if *app.screen.peek() == Screen::Chat {
            app.refresh_top_ups();
            chat::finish_pending(app);
        }
    });

    // A session the server has ended sends you back to sign in, as on the web.
    use_future(move || async move {
        let mut app = app;
        loop {
            if api::EXPIRED.swap(false, std::sync::atomic::Ordering::SeqCst) && !matches!(*app.screen.peek(), Screen::Login | Screen::Signup) {
                app.overlay.set(Overlay::None);
                app.balance.set(None);
                app.screen.set(Screen::Login);
                app.say("Your session ended. Sign in again.");
            }
            sleep(1000).await;
        }
    });

    // Chat sync: a round now (briefly deferred past first taps), then every 30 s while on screen.
    use_future(move || async move {
        sleep(if app.convs.peek().is_empty() { 400 } else { 2000 }).await;
        loop {
            // `visible` comes from the page, which is frozen while the app is away: `away` too.
            if *app.visible.peek() && !away() && !matches!(*app.screen.peek(), Screen::Login | Screen::Signup) {
                sync::tick(app).await;
            }
            sleep(30_000).await;
        }
    });

    // Blind vouchers: poll every 10 s while the app is on screen and there's something to do.
    // Top-ups: every 10 s on Add funds, once a minute elsewhere while one is still open.
    use_future(move || async move {
        let mut last_top_ups = store::now();
        loop {
            let w = app.wallet.peek().clone();
            let shown = *app.visible.peek() && !away();
            if shown && (w.active() || w.vouchers.iter().any(|v| !v.invalid && v.due <= store::now())) {
                app.work_wallet(false);
            }
            let screen = *app.screen.peek();
            let every = if screen == Screen::Funds { 10_000 } else if app.top_ups.peek().iter().any(|t| t.open) { 60_000 } else { i64::MAX };
            if shown && !matches!(screen, Screen::Login | Screen::Signup) && store::now() - last_top_ups >= every {
                last_top_ups = store::now();
                app.refresh_top_ups();
            }
            sleep(10_000).await;
        }
    });

    use_effect(move || {
        let lang = i18n::active(&app);
        let html_lang = lang.html_lang();
        let follow = i18n::tr(lang, "New messages below ↓");
        js(&format!("window.obsSetLang && window.obsSetLang({html_lang:?}, {follow:?})"));
    });

    use_effect(move || {
        use std::hash::{Hash, Hasher};
        static LAST_CATALOG_SIG: std::sync::Mutex<Option<(usize, u64)>> = std::sync::Mutex::new(None);
        let models = app.models.read().clone();
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        for m in &models {
            m.id.hash(&mut hasher);
            m.name.hash(&mut hasher);
            m.provider_label.hash(&mut hasher);
            m.available.hash(&mut hasher);
            m.zdr.hash(&mut hasher);
            m.tee.hash(&mut hasher);
            m.e2ee.hash(&mut hasher);
            m.free.hash(&mut hasher);
            m.is_cheap.hash(&mut hasher);
            m.is_reasoning.hash(&mut hasher);
            m.is_frontier.hash(&mut hasher);
            m.is_uncensored.hash(&mut hasher);
            m.price_label.hash(&mut hasher);
        }
        let sig = (models.len(), hasher.finish());
        if let Ok(mut last) = LAST_CATALOG_SIG.lock() {
            if *last == Some(sig) {
                return;
            }
            *last = Some(sig);
        }
        if models.len() > 32 {
            bg(async move {
                if let Ok(payload) = tokio::task::spawn_blocking(move || chat::serialize_catalog_json(&models)).await {
                    js(&format!("window.obsSetCatalog && window.obsSetCatalog({payload})"));
                }
            });
        } else {
            let payload = chat::serialize_catalog_json(&models);
            js(&format!("window.obsSetCatalog && window.obsSetCatalog({payload})"));
        }
    });

    use_future(move || async move {
        let mut app = app;
        let mut e = document::eval(&format!("{BRIDGE_IOS}{BRIDGE}"));
        while let Ok(v) = e.recv::<Value>().await {
            if let Some(tag) = v["lang"].as_str() {
                i18n::set_system_locale(tag)
            } else if let Some(s) = v["sandbox"].as_str() {
                code::on_sandbox(s)
            } else if v["katex"] == true {
                schedule_katex()
            } else if let Some(nav) = v["nav"].as_str() {
                match nav {
                    "drawer" => app.overlay.set(Overlay::Drawer),
                    "models" => {
                        if api::has_session() { app.overlay.set(Overlay::Models) }
                        else { app.say("Create an account to choose from every model"); app.screen.set(Screen::Signup) }
                    }
                    "new_chat" => chat::new_chat(app),
                    "account" => {
                        app.overlay.set(Overlay::None);
                        app.screen.set(Screen::Account);
                    }
                    _ => {}
                }
            } else if let Some(id) = v["model_star"].as_str() {
                chat::toggle_favorite_model(app, id)
            } else if let Some(id) = v["model_pick"].as_str() {
                chat::pick_model_row(app, id)
            } else if let Some(id) = v["open_chat"]["id"].as_str() {
                let idx = v["open_chat"]["idx"].as_u64().map(|n| n as usize);
                let find = v["open_chat"]["find"].as_str().unwrap_or("");
                chat::open_chat_from_bridge(app, id, idx, find)
            } else if let Some(id) = v["rename_prompt"].as_str() {
                *chat::RENAME_PROMPT.write() = Some(id.to_string())
            } else if let Some(url) = v["link"].as_str() {
                open_url(url)
            } else if v["back"] == true {
                if *app.overlay.peek() != Overlay::None {
                    app.overlay.set(Overlay::None)
                } else {
                    let s = *app.screen.peek();
                    app.screen.set(match s { Screen::Funds => Screen::Account, Screen::Signup => Screen::Login, _ => Screen::Chat })
                }
            } else if v["online"] == true {
                api::kick();
                app.work_wallet(false)
            } else if let Some(vis) = v["visible"].as_bool() {
                #[cfg(feature = "e2e")]
                eprintln!("E2E page visible: {vis}");
                let was_vis = *app.visible.peek();
                app.visible.set(vis);
                if vis && !was_vis {
                    api::kick();
                    app.work_wallet(false);
                    bg(sync::tick(app));
                    if !matches!(*app.screen.peek(), Screen::Login | Screen::Signup) { app.refresh_top_ups() }
                }
            } else if let Some(ids) = v["favorites"].as_array() {
                let ids: Vec<String> = ids.iter().filter_map(|i| i.as_str().map(String::from)).collect();
                chat::reorder_favorites(app, ids)
            } else if let Some(e) = v["doc_error"].as_str() {
                app.say(e)
            } else if let Some(name) = v["doc"]["name"].as_str() {
                read_doc(app, name.to_string(), v["doc"]["data"].as_str().unwrap_or("").to_string())
            } else if let Some(imgs) = v["images"].as_array() {
                if !app.takes_images() {
                    app.say(chat::IMAGES_NOT_SUPPORTED);
                    continue;
                }
                let mut a = app.attach.write();
                a.extend(imgs.iter().filter_map(|i| i.as_str().map(String::from)));
                a.truncate(4);
            }
        }
    });

    // The iPhone e2e build: e2e/ios/driver.js drives the app; e2e/ios/host.py reads this stderr.
    #[cfg(feature = "e2e")]
    use_future(move || async move {
        const DRIVER: &str = include_str!("../e2e/ios/driver.js");
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        let custom = std::env::var("OBSCURIFY_E2E_JS").ok().and_then(|p| std::fs::read_to_string(p).ok());
        #[cfg(any(target_os = "ios", target_os = "android"))]
        let custom: Option<String> = None;
        let driver = custom.as_deref().unwrap_or(DRIVER);
        let signup = option_env!("E2E_SIGNUP") == Some("1");
        let proxy = api::BASE.starts_with("http://127.0.0.1");
        let mut e = document::eval(&format!("const SIGNUP = {signup};\nconst PROXY = {proxy};\n{driver}"));
        while let Ok(v) = e.recv::<Value>().await {
            if let Some(s) = v["log"].as_str() { eprintln!("E2E {s}") }
            else if let Some(s) = v["shot"].as_str() {
                // The host takes it (several seconds in CI) and writes e2e-shot-done: then the driver goes on.
                eprintln!("E2E-SHOT {s}");
                let done = store::dir().join("e2e-shot-done");
                for _ in 0..720 {
                    if std::fs::read_to_string(&done).is_ok_and(|n| n.trim() == s) { break }
                    sleep(250).await;
                }
                let _ = std::fs::remove_file(&done);
                let _ = e.send(json!("shot-done"));
            }
            else if let Some(s) = v["host"].as_str() {
                // Also acknowledged through e2e-shot-done ("host"), once the host has done it.
                eprintln!("E2E-HOST {s}");
                let done = store::dir().join("e2e-shot-done");
                for _ in 0..1200 {
                    if std::fs::read_to_string(&done).is_ok_and(|n| n.trim() == "host") { break }
                    sleep(250).await;
                }
                let _ = std::fs::remove_file(&done);
                let _ = e.send(json!("host-done"));
            }
            else if v["close_page"] == true {
                #[cfg(target_os = "ios")]
                ios::close_page();
            }
            else if let Some(val) = v.get("us_storefront") {
                #[cfg(target_os = "ios")]
                ios::set_e2e_us_storefront(val.as_bool());
                #[cfg(not(target_os = "ios"))]
                let _ = val;
            }
            else if let Some(ok) = v["done"].as_bool() {
                eprintln!("E2E-DONE {}", if ok { "ok" } else { "failed" });
                #[cfg(not(any(target_os = "ios", target_os = "android")))]
                std::process::exit(if ok { 0 } else { 1 });
            }
        }
    });

    let screen = *app.screen.read();
    rsx! {
        document::Style { {CSS} }
        match screen {
            Screen::Login => rsx! { Login {} },
            Screen::Signup => rsx! { Signup {} },
            Screen::Chat => rsx! { chat::ChatView {} },
            Screen::Account if api::has_session() => rsx! { Account {} },
            Screen::Account => rsx! { GuestAccount {} },
            // The Play build never shows a way to pay (Play Billing rules): Funds is Account there.
            Screen::Funds if !PLAY => rsx! { Funds {} },
            Screen::Funds => rsx! { Account {} },
        }
        if api::has_session() { sync::JoinAsk {} }
        if matches!(screen, Screen::Chat) { CodeUpgrade {} }
        EnterCode {}
        if let Some(t) = app.toast.read().clone() { div { class: "toast", "{t}" } }
    }
}

// ---- sign in and sign up: the web's flow ----

/// Signed in without an account code (an old 16-digit number): ask once whether to upgrade
/// ([`CodeUpgrade`]), whether the number was just typed or the phone was already signed in. Once
/// shown, never again on this phone; the Account screen keeps the upgrade.
pub static OFFER_CODE: GlobalSignal<bool> = Signal::global(|| !store::load::<bool>(CODE_OFFER_SEEN));
const CODE_OFFER_SEEN: &str = "code-offer-seen.json";
static ACCOUNT_PRELOADED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn parse_catalog_models(v: &Value, fr: &[String], un: &[String]) -> Vec<Model> {
    // Decision models answer typed questions through the API; they can't chat.
    let mut models: Vec<Model> = v["data"].as_array().into_iter().flatten().filter(|m| m["decisions"] != true).map(|m| {
        let id: String = m["id"].as_str().unwrap_or("").into();
        let raw_name: String = m["name"].as_str().or(m["id"].as_str()).unwrap_or("").into();
        let providers: Vec<String> = m["providers"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|p| p.as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        let name = chat::strip_host_label(&raw_name, &providers);
        let provider_name = providers
            .first()
            .cloned()
            .unwrap_or_else(|| chat::provider_of(&raw_name, &id));
        let provider_label = chat::format_providers_label(&providers);
        let search_lower = format!("{name}\n{id}\n{}", providers.join(" ")).to_lowercase();
        Model {
            id,
            name,
            request: m["pricing"]["request"].as_f64().unwrap_or_default(),
            free: m["is_free"].as_bool().unwrap_or_else(|| {
                ["prompt", "completion", "request", "image"].iter()
                    .all(|key| m["pricing"][*key].as_f64().unwrap_or_default() == 0.0)
            }),
            prompt: m["pricing"]["prompt"].as_f64().unwrap_or(0.0),
            completion: m["pricing"]["completion"].as_f64().unwrap_or(0.0),
            tools: m["tools"].as_bool().unwrap_or(true),
            // Takes images; a server from before the field says nothing: assume it does.
            images: m["images"].as_bool().unwrap_or(true),
            // Can answer right now; the picker greys out one that can't.
            available: m["available"].as_bool().unwrap_or(true),
            context: m["context_length"].as_u64().unwrap_or(0),
            // Specialist use cases (Writing, Security, ...) the server tags models with.
            categories: m["categories"].as_array().into_iter().flatten().filter_map(|c| c.as_str().map(String::from)).collect(),
            // Takes end-to-end encrypted requests (Encrypted).
            e2ee: m["e2ee"] == true,
            // When it was first listed; the picker shows the newest first.
            created: m["created"].as_i64().unwrap_or(0),
            search_lower,
            provider_name,
            providers,
            provider_label,
            ..Default::default()
        }
    }).collect();
    models.sort_by_key(|m| (std::cmp::Reverse(m.created), m.name.to_lowercase()));
    models.retain(|m| chat::offered(m, un));
    chat::refresh_model_flags(&mut models, fr, un);
    models
}

/// Whether the private-sessions setup ([`chat::PrivateSetup`]) asks on this launch: `None` until it
/// knows. The upgrade waits for a `Some(false)`, so the two sheets never stack.
pub static PRIVATE_SETUP_ASKS: GlobalSignal<Option<bool>> = Signal::global(|| None);
/// The account got its account code on another device since this phone signed in (GET
/// /private_setup `new_code`): ask for it here ([`EnterCode`]), never offer to make another.
pub static NEW_CODE_ELSEWHERE: GlobalSignal<bool> = Signal::global(|| false);
/// The "enter your account code" sheet is open.
pub static ENTER_CODE: GlobalSignal<bool> = Signal::global(|| false);
pub const ENTER_CODE_LATER: &str = "enter-code-later.json";
/// Signing in with a number offers the upgrade, unless this phone already showed it.
pub fn offer_code() { *OFFER_CODE.write() = !store::load::<bool>(CODE_OFFER_SEEN) }
/// "Generate New Account Code" was chosen: Account opens with a new code to save and convert.
pub static START_CONVERT: GlobalSignal<bool> = Signal::global(|| false);

/// A plan the balance doesn't cover: Add funds opens paying for it.
#[derive(Clone, PartialEq)]
struct PlanBuy {
    tier: String,
    name: String,
    month: f64,
    /// Twelve months prepaid; 0 when the plan isn't sold by the year.
    year: f64,
    /// Already on a paid plan: what it paid this month comes off the price.
    paid: bool,
}
static BUY_PLAN: GlobalSignal<Option<PlanBuy>> = Signal::global(|| None);
/// Add funds is showing a plan's payment (leaves for Account once the plan is on).
static BUYING: GlobalSignal<bool> = Signal::global(|| false);

/// "Enable encrypted sync?" for a phone signed in with a 16-digit number. The whole switch happens
/// in this sheet: Generate New Account Code makes the code here (never sent), shows it to write down,
/// and Convert sends only its account key, moves synced chats to it and turns sync on.
#[component]
fn CodeUpgrade() -> Element {
    let app = use_context::<App>();
    let mut code = use_signal(|| None::<String>);
    let mut saved = use_signal(|| false);
    let mut busy = use_signal(|| false);
    let mut done = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let showing = *OFFER_CODE.read() && api::has_session() && *PRIVATE_SETUP_ASKS.read() == Some(false) && !*NEW_CODE_ELSEWHERE.read()
        && (!crate::private::has_code() || *done.read());
    if !showing {
        return rsx! {};
    }
    if !store::load::<bool>(CODE_OFFER_SEEN) {
        store::save(CODE_OFFER_SEEN, &true);
    }
    let close = move |_| {
        *OFFER_CODE.write() = false;
        code.set(None);
        done.set(false);
    };
    let convert = move |_| {
        let Some(c) = code.peek().clone() else { return };
        busy.set(true);
        error.set(None);
        bg(async move {
            match api::switch_to_code(&c).await {
                Ok(seed) => {
                    // Synced chats move to the new code; the account can sync from now on (sync.rs).
                    sync::move_to(app, seed).await;
                    crate::private::set_kind("code");
                    *sync::REFRESH.write() += 1;
                    if sync::on() { sync::tick(app).await }
                    done.set(true);
                }
                Err(e) => error.set(Some(e)),
            }
            busy.set(false);
        });
    };
    let current = code.read().clone();
    rsx! {
        div { class: "veil" }
        div { class: "sheet", id: "code-upgrade",
            match (current, *done.read()) {
                (None, _) => rsx! {
                    h2 { "Enable encrypted sync?" }
                    p { class: "muted",
                        "Upgrading to account code enables encrypted sync. "
                        a { onclick: move |_| crate::open_url(&format!("{}/blog/account_codes", api::BASE)), "How this works" }
                    }
                    div { class: "row end",
                        button { class: "bare", id: "code-upgrade-later", onclick: close, "Not now" }
                        button { class: "go", id: "code-upgrade-go", onclick: move |_| { saved.set(false); code.set(Some(crate::private::new_code())) }, "Generate New Account Code" }
                    }
                },
                (Some(c), false) => rsx! {
                    h2 { "Your new account code" }
                    p { class: "muted", "Write it down. It replaces your account number when you press Convert, and we can't show it to you again." }
                    Words { text: c.clone() }
                    label { class: "check", id: "code-upgrade-saved",
                        input { r#type: "checkbox", checked: *saved.read(), disabled: *busy.read(), onchange: move |e| saved.set(e.checked()) }
                        "I've written down my account code"
                    }
                    if let Some(e) = error.read().clone() { p { class: "err", "{e}" } }
                    div { class: "row end", style: "border: 0",
                        button { class: "bare", id: "code-upgrade-cancel", disabled: *busy.read(), onclick: close, "Cancel" }
                        button { class: "go", id: "code-upgrade-convert", disabled: !*saved.read() || *busy.read(), onclick: convert,
                            if *busy.read() { "Converting…" } else { "Convert" } }
                    }
                },
                (Some(c), true) => rsx! {
                    h2 { "Encrypted sync is on" }
                    p { class: "muted", "Sign in with this account code from now on; your old number no longer works. Devices already signed in stay signed in: enter the code there once to sync them. Your API keys keep working." }
                    Words { text: c.clone() }
                    div { class: "row end", style: "border: 0",
                        button { class: "go", id: "code-upgrade-done", onclick: close, "Done" }
                    }
                },
            }
        }
    }
}

/// The account got its code on another device: enter it once here (a sign-in with it) to sync on
/// this phone. Opened once on its own, and from Account's "Enter My Account Code".
#[component]
fn EnterCode() -> Element {
    let app = use_context::<App>();
    let mut typed = use_signal(String::new);
    let mut error = use_signal(|| None::<String>);
    let mut busy = use_signal(|| false);
    if !*ENTER_CODE.read() || !api::has_session() || crate::private::has_code() {
        return rsx! {};
    }
    let close = move |_| { store::save(ENTER_CODE_LATER, &true); *ENTER_CODE.write() = false };
    let sign_in = move |_| {
        let code = typed.peek().trim().to_string();
        if crate::private::kind_of(&code) != Some("code") {
            error.set(Some("That isn't a valid account code: check each character.".into()));
            return
        }
        busy.set(true);
        error.set(None);
        bg(async move {
            match api::login(&code).await {
                Ok(()) => {
                    *ENTER_CODE.write() = false;
                    *NEW_CODE_ELSEWHERE.write() = false;
                    *sync::REFRESH.write() += 1;
                    app.refresh_balance();
                    app.say("Signed in with your account code".to_string());
                }
                Err(e) => { crate::private::forget(); error.set(Some(e)) }
            }
            busy.set(false);
        });
    };
    rsx! {
        div { class: "veil" }
        div { class: "sheet", id: "enter-code",
            h2 { "This account has an account code" }
            p { class: "muted", "It was made on another device. Enter it once on this phone to sync your chats here too. You stay signed in either way." }
            label { class: "field-label", r#for: "enter-code-input", "Account code" }
            input { class: "field mono", id: "enter-code-input", autocapitalize: "characters", spellcheck: "false", autocomplete: "off",
                value: "{typed}", oninput: move |e| typed.set(e.value()) }
            if let Some(e) = error() { p { class: "err", "{e}" } }
            div { class: "row end",
                button { class: "bare", id: "enter-code-later", onclick: close, "Not now" }
                button { class: "go", id: "enter-code-go", disabled: busy(), onclick: sign_in, if busy() { "Signing in…" } else { "Sign in" } }
            }
        }
    }
}

/// An account code (or number) in a box, big enough to copy down.
#[component]
fn Words(text: String) -> Element {
    let app = use_context::<App>();
    rsx! {
        div { class: "number mono", title: "Tap to copy", onclick: { let t = text.clone(); move |_| app.copy(&t, "Account code") }, "{text}" }
        p { class: "muted tap-hint", "Tap the code to copy it." }
    }
}

#[component]
fn Login() -> Element {
    let mut app = use_context::<App>();
    let mut number = use_signal(String::new);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);

    let mut sign_in = move |_: ()| {
        let n = number.peek().trim().to_string();
        if crate::private::kind_of(&n).is_none() {
            error.set(Some(if n.chars().any(|c| c.is_ascii_alphabetic()) {
                "That isn't a valid account code. Check each character: one is mistyped or missing."
            } else {
                "Enter your account code, or your 16-digit account number."
            }.into()));
            return;
        }
        busy.set(true);
        error.set(None);
        bg(async move {
            match api::login(&n).await {
                Ok(()) => {
                    js("document.querySelector('.login input').value = ''");
                    // An old 16-digit number: offer the upgrade to an account code (encrypted sync needs one).
                    if crate::private::kind_of(&n) == Some("number") { offer_code() }
                    app.signed_in()
                }
                Err(e) => error.set(Some(e)),
            }
            busy.set(false);
        });
    };
    let lang = i18n::active(&app);
    let t = |s: &'static str| i18n::tr(lang, s);
    let current_lang = i18n::normalize_setting(&app.settings.read().language);
    rsx! {
        div { class: "login",
            h1 { {t("Sign In")} }
            label { class: "field-label", r#for: "login-words", {t("Account code")} }
            input { r#type: "text", id: "login-words", autocomplete: "off", autocapitalize: "none", spellcheck: "false", class: "mono",
                oninput: move |e| number.set(e.value()),
                onkeydown: move |e| if e.key() == Key::Enter { sign_in(()) } }
            button { class: "go", disabled: *busy.read(), onclick: move |_| sign_in(()), if *busy.read() { {t("Signing in…")} } else { {t("Sign In")} } }
            if let Some(e) = error.read().clone() { p { class: "err", "{e}" } }
            p { class: "muted center", style: "margin-top: 16px",
                {t("Don't have an account? ")}
                a { onclick: move |_| app.screen.set(Screen::Signup), {t("Create one")} }
            }
            button { class: "bare guest", onclick: move |_| { app.screen.set(Screen::Chat); bg(code::load(app)) }, {t("Chat as a guest")} }
            p { class: "muted center", {t("No account, a free model, up to 30 messages an hour.")} }
            div { class: "lang-login",
                select {
                    id: "login-language-select",
                    class: "lang-select",
                    aria_label: t("Language"),
                    value: "{current_lang}",
                    onchange: move |e| {
                        let v = e.value();
                        app.settings.write().language = if v == "auto" { String::new() } else { v };
                        app.save_settings();
                    },
                    option { value: "auto", selected: current_lang == "auto", {t("Auto (System)")} }
                    for (code, label) in i18n::LANGUAGES {
                        option { key: "{code}", value: "{code}", selected: current_lang == *code, "{label}" }
                    }
                }
            }
        }
    }
}

#[component]
fn Signup() -> Element {
    let mut app = use_context::<App>();
    let mut tos = use_signal(|| false);
    let mut saved = use_signal(|| false);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let mut created = use_signal(|| None::<String>);
    let mut credit = use_signal(|| None::<f64>);
    let mut referral = use_signal(String::new);

    let lang = i18n::active(&app);
    let t = |s: &'static str| i18n::tr(lang, s);
    // The words are shown once. We only keep a scrambled copy and can't show them again.
    if let Some(n) = created.read().clone() {
        return rsx! {
            div { class: "login center",
                h1 { {t("Your account code")} }
                p { class: "muted", {t("Write it down. Lose it and the account is gone.")} }
                if let Some(c) = *credit.read() { p { class: "ok", "{usd(c)} of starter credit is on your balance." } }
                Words { text: n.clone() }
                label { class: "check",
                    input { r#type: "checkbox", onchange: move |e| saved.set(e.checked()) }
                    {t("I have saved my account code")}
                }
                button { class: "go", disabled: !*saved.read(), onclick: move |_| { created.set(None); app.signed_in() }, {t("Start Chatting")} }
            }
        };
    }

    let create = move |_| {
        if !*tos.peek() {
            error.set(Some("You must accept the Terms of Service to create an account.".into()));
            return;
        }
        busy.set(true);
        error.set(None);
        bg(async move {
            let code = referral.peek().clone();
            match api::create_account(&code).await {
                Ok((n, c)) => { credit.set(c); created.set(Some(n)) }
                Err(e) => error.set(Some(e)),
            }
            busy.set(false);
        });
    };
    rsx! {
        div { class: "login", "data-back": "1",
            h1 { {t("Create Account")} }
            p { class: "muted", {t("No email, no username, no password")} }
            div { class: "info",
                h4 { {t("How it works")} }
                p { {t("You get an account code, made on this phone. It's your only way to sign in, and we never see it.")} }
            }
            label { class: "check",
                input { r#type: "checkbox", onchange: move |e| tos.set(e.checked()) }
                "I'm 18 or older and agree to the "
                a { href: "{api::BASE}/terms", "Terms of Service" }
            }
            if !PLAY { input { class: "field", autocomplete: "off", placeholder: t("Referral code (optional)"), oninput: move |e| referral.set(e.value()) } }
            button { class: "go", disabled: *busy.read(), onclick: create, if *busy.read() { {t("Creating…")} } else { {t("Create Account")} } }
            if let Some(e) = error.read().clone() { p { class: "err", "{e}" } }
            p { class: "muted center", style: "margin-top: 16px",
                "Already have an account? "
                a { onclick: move |_| app.screen.set(Screen::Login), "Sign in" }
            }
        }
    }
}

// ---- account ----

/// "Created 2026-11-19 · $5.12 used" for a key from `/web/api_keys`.
/// `held`: what this phone's wallet took with the key and still holds.
fn key_facts(k: &Value, held: f64) -> String {
    let mut facts = vec![format!("Created {}", k["created_at"].as_str().unwrap_or_default().get(..10).unwrap_or_default())];
    let used = k["spent_usd"].as_f64().unwrap_or(0.0) + k["private_usd"].as_f64().unwrap_or(0.0) - held;
    if used > 0.0 {
        facts.push(format!("{} used", usd(used)));
    }
    if let Some(limit) = k["monthly_limit_usd"].as_f64() {
        facts.push(format!("{} of its {} limit this month", usd(k["month_usd"].as_f64().unwrap_or(0.0)), usd(limit)));
    }
    facts.join(" · ")
}

/// "Sun 7:30 AM", in the phone's time (`iso` is the server's UTC time).
pub fn local_time(iso: &str) -> String {
    match chrono::DateTime::parse_from_rfc3339(iso) {
        Ok(t) => t.with_timezone(&chrono::Local).format("%a %-I:%M %p").to_string(),
        Err(_) => iso.get(..16).unwrap_or(iso).replace('T', " "),
    }
}

/// Usage bars for plans with weekly or 5-hour limits: percent used and when it starts over. The 5
/// hours show on plans for agents (key limits), or once they're used up.
#[component]
pub fn UsageBars() -> Element {
    let app = use_context::<App>();
    // Only refresh when plan is missing or a reply is actively running.
    use_hook(|| bg(async move {
        let need = app.plan.peek().is_null()
            || (app.plan.peek()["usage_week"].is_object() && !app.runs.peek().is_empty());
        if need && let Ok(v) = api::get("/account_tier").await {
            let mut plan = app.plan;
            plan.set(v);
        }
    }));
    let t = app.plan.read().clone();
    let bars: Vec<(&str, f64, String)> = [("This week", "usage_week"), ("5 hours", "usage_5h")].into_iter().filter_map(|(label, key)| {
        let w = &t[key];
        let (used, limit) = (w["used"].as_f64()?, w["limit"].as_f64().filter(|l| *l > 0.0)?);
        if key == "usage_5h" && t["tier"].as_str() != Some("pro") && used < limit { return None }
        let at = w["frees_at"].as_str().map(local_time).unwrap_or_default();
        let at = match (key, at.split_once(' ')) {
            (_, None) => String::new(),
            ("usage_week", Some((day, _))) => format!(" · Resets {day}"),
            (_, Some((_, time))) => format!(" · Resets {time}"),
        };
        Some((label, (100.0 * used / limit).min(100.0).round(), at))
    }).collect();
    rsx! {
        for (label, pct, at) in bars {
            div { class: "usage", key: "{label}",
                div { class: "muted", "{label}: {pct}%{at}" }
                div { class: "track", div { class: if pct >= 100.0 { "fill full" } else { "fill" }, style: "width: {pct}%" } }
            }
        }
    }
}

/// Named API keys under the Default one: one per tool, each revocable on its
/// own. The key is shown once, when it's made (`/web/api_keys`).
#[component]
fn NamedKeys() -> Element {
    let app = use_context::<App>();
    let mut name = use_signal(String::new);
    let mut made = use_signal(|| None::<(String, String)>);
    let mut revoking = use_signal(|| None::<String>);
    let mut limiting = use_signal(|| None::<(String, String)>);
    let mut busy = use_signal(|| false);
    let load = move || bg(async move {
        if let Ok(v) = api::get("/web/api_keys").await {
            let limits = v["key_limits"].as_bool().unwrap_or(false);
            let all = v["api_keys"].as_array().cloned().unwrap_or_default();
            // This phone's wallet takes its money with the Default key; what it holds isn't used yet.
            let spending = private::spending().await;
            let mut api_keys = app.api_keys;
            api_keys.set((limits, all));
            let mut wallet_spending = app.wallet_spending;
            wallet_spending.set(spending);
        }
    });
    let limits = app.api_keys.read().0;
    let held = held_in(&app.wallet_spending.read());
    let mut create = move || {
        let n = name.peek().trim().to_string();
        if n.is_empty() || *busy.peek() { return }
        busy.set(true);
        bg(async move {
            match api::post("/web/api_keys", json!({"name": n})).await {
                Ok(v) => {
                    made.set(Some((v["name"].as_str().unwrap_or_default().to_string(), v["key"].as_str().unwrap_or_default().to_string())));
                    name.set(String::new());
                    load();
                }
                Err(e) => app.say(e),
            }
            busy.set(false);
        });
    };
    let mut revoke = move |id: String| {
        revoking.set(None);
        bg(async move {
            match api::post(&format!("/web/api_keys/{id}/revoke"), json!({})).await {
                Ok(_) => {
                    app.say("Key revoked; your other keys keep working");
                    load();
                }
                Err(e) => app.say(e),
            }
        })
    };
    let set_limit = move || {
        let Some((id, amount)) = limiting.peek().clone() else { return };
        let amount = amount.trim().trim_start_matches('$').to_string();
        bg(async move {
            match api::post(&format!("/web/api_keys/{id}/limit"), json!({"monthly_limit_usd": if amount.is_empty() { Value::Null } else { json!(amount) }})).await {
                Ok(_) => { limiting.set(None); load() }
                Err(e) => app.say(e),
            }
        })
    };
    // The Default key first, as the server lists it: this phone's wallet holds some of its "used".
    let list: Vec<(String, String, String, String, bool)> = app.api_keys.read().1.iter().map(|k| {
        let default = k["kind"] == "default";
        (
            k["id"].as_str().unwrap_or_default().to_string(),
            k["name"].as_str().unwrap_or_default().to_string(),
            k["masked_key"].as_str().unwrap_or_default().to_string(),
            key_facts(k, if default { held } else { 0.0 }),
            default,
        )
    }).collect();
    rsx! {
        for (id, key_name, masked, facts, default) in list {
            div { class: "api-key", key: "{id}",
                div { class: "row",
                    div { class: "grow",
                        div { class: "api-key-name", "{key_name}" }
                        div { class: "mono muted", style: "font-size: 12px", "{masked}" }
                        div { class: "muted api-key-facts", style: "font-size: 12px", "{facts}" }
                    }
                    if !default && revoking.read().as_deref() != Some(id.as_str()) {
                        button { class: "bare", onclick: { let id = id.clone(); move |_| revoking.set(Some(id.clone())) }, "Revoke…" }
                    }
                }
                if limiting.read().as_ref().is_some_and(|(l, _)| *l == id) {
                    div { class: "row",
                        input { r#type: "text", inputmode: "decimal", id: "key-limit", class: "grow", placeholder: "Dollars a month, empty for no limit",
                            value: "{limiting.read().as_ref().map(|l| l.1.clone()).unwrap_or_default()}",
                            oninput: { let id = id.clone(); move |e| limiting.set(Some((id.clone(), e.value()))) } }
                        button { class: "go", id: "key-limit-save", onclick: move |_| set_limit(), "Save" }
                    }
                } else if !default && (limits || facts.contains(" limit this month")) {
                    button { class: "bare key-limit", style: "padding-left: 0", onclick: { let id = id.clone(); move |_| limiting.set(Some((id.clone(), String::new()))) }, "Monthly limit…" }
                }
                if revoking.read().as_deref() == Some(id.as_str()) {
                    div { class: "row",
                        button { class: "danger", onclick: { let id = id.clone(); move |_| revoke(id.clone()) }, "Revoke key" }
                        button { class: "bare", onclick: move |_| revoking.set(None), "Cancel" }
                    }
                }
            }
        }
        if let Some((n, k)) = made.read().clone() {
            div { class: "callout", id: "new-api-key",
                p { "\u{201c}{n}\u{201d}: copy it now, it isn't shown again." }
                div { class: "grow mono", style: "font-size: 13px; word-break: break-all", title: "Tap to copy",
                    onclick: { let k = k.clone(); move |_| app.copy(&k, "API key") }, "{k}" }
                p { class: "muted tap-hint", "Tap the key to copy it." }
                button { class: "bare", style: "padding-left: 0", onclick: move |_| made.set(None), "Done" }
            }
        }
        div { class: "row new-key", style: "margin-top: 8px",
            input { r#type: "text", id: "new-key-name", class: "grow", maxlength: "60", placeholder: "Name, such as Claude Code",
                autocomplete: "off", value: "{name}",
                oninput: move |e| name.set(e.value()),
                onkeydown: move |e| if e.key() == Key::Enter { create() } }
            button { id: "new-key", disabled: *busy.read() || name.read().trim().is_empty(), onclick: move |_| create(), "New API key" }
        }
    }
}


#[component]
fn AccountHeader() -> Element {
    let app = use_context::<App>();
    let lang = i18n::active(&app);
    let t = |s: &'static str| i18n::tr(lang, s);
    rsx! {
        div { class: "bar",
            button { class: "icon", aria_label: t("Back to chat"), "data-nav": "back", "←" }
            div { class: "title", {t("Account")} }
            div { style: "width: 46px" }
        }
    }
}

#[component]
fn NotificationPreferences() -> Element {
    let mut app = use_context::<App>();
    let lang = i18n::active(&app);
    let t = |s: &'static str| i18n::tr(lang, s);
    rsx! {
        div { class: "section",
            h2 { {t("Notifications")} }
            div { class: "row",
                label { class: "check grow", style: "justify-content: flex-start",
                    input { r#type: "checkbox", checked: app.settings.read().notify_ready,
                        onchange: move |e| {
                            app.settings.write().notify_ready = e.checked();
                            app.save_settings();
                        }
                    }
                    {t("Answer ready in background")}
                }
            }
            div { class: "row end",
                button { class: "bare", onclick: move |_| notification_settings(), {t("System notification settings")} }
            }
        }
    }
}

#[component]
fn LanguagePreferences() -> Element {
    let mut app = use_context::<App>();
    let lang = i18n::active(&app);
    let t = |s: &'static str| i18n::tr(lang, s);
    let current = i18n::normalize_setting(&app.settings.read().language);
    rsx! {
        div { class: "section", id: "language-section",
            h2 { {t("Language")} }
            select {
                id: "language-select",
                class: "field",
                aria_label: t("Language"),
                value: "{current}",
                onchange: move |e| {
                    let v = e.value();
                    app.settings.write().language = if v == "auto" { String::new() } else { v };
                    app.save_settings();
                },
                option { value: "auto", selected: current == "auto", {t("Auto (System)")} }
                for (code, label) in i18n::LANGUAGES {
                    option { key: "{code}", value: "{code}", selected: current == *code, "{label}" }
                }
            }
        }
    }
}

#[component]
fn GuestAccount() -> Element {
    let mut app = use_context::<App>();
    let lang = i18n::active(&app);
    let t = |s: &'static str| i18n::tr(lang, s);
    rsx! {
        div { class: "screen", "data-back": "1",
            AccountHeader {}
            div { class: "scroll",
                NotificationPreferences {}
                LanguagePreferences {}
                div { class: "row end",
                    button { class: "go", onclick: move |_| app.screen.set(Screen::Login), {t("Sign in")} }
                }
            }
        }
    }
}

#[component]
fn Account() -> Element {
    let app = use_context::<App>();
    let tier = app.plan;
    let tiers = app.available_tiers;
    let referral = app.referral;
    let mut tx_rev = use_signal(|| 0u32);
    // What this phone's wallet holds: counted as used by the server, not used yet.
    let mine = app.wallet_spending;
    let mut refill = app.auto_refill;
    let mut new_number = use_signal(|| None::<String>);
    let mut words_saved = use_signal(|| false);
    // From "Enable encrypted sync?": open with a new code to save and convert.
    use_hook(move || if *START_CONVERT.peek() {
        *START_CONVERT.write() = false;
        if !crate::private::has_code() {
            new_number.set(Some(crate::private::new_code()));
            bg(async { sleep(400).await; js("document.getElementById('new-words')?.scrollIntoView({block: 'center'})") });
        }
    });
    let mut switched = use_signal(|| false);
    let mut switching = use_signal(|| false);
    let mut confirm = use_signal(|| None::<&'static str>);
    let mut plan_ask = use_signal(|| None::<String>);
    let mut deleting = use_signal(|| false);

    // Outlives the screen (the answers come after it may have closed): nothing is set on a
    // screen that's gone.
    let mut load = move || {
        app.refresh_balance();
        app.preload_account(false);
        if let Ok(mut r) = tx_rev.try_write() { *r += 1 }
    };
    use_hook(load);

    // The plan list's entry: the version shown (the server refuses, charging nothing, if that's no
    // longer the price) and what it costs.
    let listed = move |t: &str| tiers.peek()["tiers"].as_array().into_iter().flatten().find(|x| x["tier"].as_str() == Some(t)).cloned().unwrap_or(Value::Null);
    // Too little on the balance: straight to paying for the plan.
    let buy_plan = move |t: &str| {
        let x = listed(t);
        *BUY_PLAN.write() = Some(PlanBuy {
            tier: t.to_string(),
            name: x["name"].as_str().unwrap_or(tier_name(t)).to_string(),
            month: x["monthly_fee"].as_f64().unwrap_or(0.0),
            year: x["annual_fee"].as_f64().unwrap_or(0.0),
            paid: !matches!(tier.peek()["tier"].as_str(), None | Some("pay_as_you_go")),
        });
        let mut s = app.screen;
        s.set(Screen::Funds)
    };
    let change_tier = move |t: String| {
        let plan_id = listed(&t)["plan_id"].clone();
        bg(async move {
            match api::call("POST", "/change_tier", Some(json!({"tier": t, "payment_method": "balance", "plan_id": plan_id}))).await {
                Ok(v) => {
                    app.say(v["message"].as_str().unwrap_or("Plan changed").to_string());
                    load();
                    // A plan bought here is a moment of the account's own: the wallet asks for
                    // what the new plan gives now, so its models open in the next chat. On its own
                    // task: it outlives this screen.
                    bg(private::money_added())
                }
                Err(e) if api::status_of(&e).0 == 402 => buy_plan(&t),
                Err(e) => app.say(api::msg(e)),
            }
        })
    };
    // The server works out what the change charges now, or that the balance doesn't cover it.
    let mut charged = use_signal(|| 0.0);
    // A move down waits for the month paid for: when it would take over (RFC3339).
    let mut plan_waits = use_signal(|| None::<String>);
    let ask = move |t: String| {
        let plan_id = listed(&t)["plan_id"].clone();
        bg(async move {
            match api::call("POST", "/change_tier", Some(json!({"tier": t, "payment_method": "balance", "plan_id": plan_id, "preview": true}))).await {
                Ok(v) => {
                    charged.set(v["charged"].as_f64().unwrap_or(0.0));
                    plan_waits.set(v["switches_at"].as_str().map(str::to_string));
                    plan_ask.set(Some(t))
                }
                Err(e) if api::status_of(&e).0 == 402 => buy_plan(&t),
                Err(e) => app.say(api::msg(e)),
            }
        })
    };

    let t = tier.read().clone();
    let current = t["tier"].as_str().unwrap_or("").to_string();
    let w = app.wallet.read().clone();
    let web_upgrade = PLAY && web_upgrade_allowed();

    let lang = i18n::active(&app);
    let t_str = |s: &'static str| i18n::tr(lang, s);
    rsx! {
        div { class: "screen", "data-back": "1",
            AccountHeader {}
            div { class: "scroll",
                NotificationPreferences {}
                LanguagePreferences {}
                div { class: "section",
                    h2 { {t_str("Balance")} }
                    div { class: "row",
                        div { class: "grow big", {(*app.balance.read()).map(usd).unwrap_or("…".into())} }
                        if !PLAY {
                            button { class: "go", onclick: move |_| { let mut s = app.screen; s.set(Screen::Funds) }, {t_str("Add funds")} }
                        } else if web_upgrade {
                            button { class: "go", onclick: move |_| open_url(&format!("{}/account", api::BASE)), {t_str("Add funds")} }
                        }
                    }
                    // Where it is, when this phone's private wallet holds some: the API key spends
                    // only what is on the account.
                    if let (Some(all), held) = (*app.balance.read(), held_in(&mine.read())) {
                        if held >= 0.005 {
                            dl { class: "balance-split",
                                dt { {t_str("On your account (API key)")} }
                                dd { class: "on-account", {usd((all - held).max(0.0))} }
                                dt { {t_str("In this phone's private wallet")} }
                                dd { class: "in-wallet", {usd(held)} }
                            }
                            a { class: "balance-how", onclick: move |_| open_url(&format!("{}/blog/unlinkable_inference#your-balance-and-your-api-key", api::BASE)), {t_str("How this works")} }
                        }
                    }
                    if w.held_cents() > 0 && !PLAY {
                        p { class: "muted", "{cents(w.held_cents())} received and waiting to be added to your balance." }
                    }
                    // Play allows saying where to pay, as plain text: no link, no button.
                    // Outside the US storefront, the App Store doesn't allow even this much (guideline 3.1.3(f)).
                    if PLAY && !IOS { p { class: "muted", {t_str("Add funds and change plans on the website, obscurify.ai.")} } }
                }
                div { class: "section",
                    h2 { {t_str("Plan")} }
                    if !t.is_null() {
                        // The plan list below marks the current plan; the Play
                        // build has no list, so it names the plan here.
                        if PLAY { p { "{t[\"plan_name\"].as_str().unwrap_or(tier_name(&current))}" } }
                        if t["included_credit"].as_f64().unwrap_or(0.0) > 0.0 {
                            p { class: "muted", "{usd(t[\"credit_used\"].as_f64().unwrap_or(0.0))} of {usd(t[\"included_credit\"].as_f64().unwrap_or(0.0))} included usage used" }
                        }
                        // Plans that pace their included usage: this week and these 5 hours.
                        for (label, key) in [("This week", "usage_week"), ("These 5 hours", "usage_5h")] {
                            if t[key].is_object() {
                                p { class: "muted", "{label}: {usd(t[key][\"used\"].as_f64().unwrap_or(0.0))} of {usd(t[key][\"limit\"].as_f64().unwrap_or(0.0))} of it" }
                            }
                        }
                        if let Some(at) = t["switches_at"].as_str() {
                            // A cheaper plan chosen this month takes over when the month paid for ends.
                            div { class: "row", style: "border: 0",
                                p { class: "muted grow", "Changes to {t[\"switches_to_name\"].as_str().unwrap_or(\"Pay As You Go\")} on {at.get(..10).unwrap_or(at)}" }
                                if !PLAY {
                                    button { onclick: { let keep = current.clone(); move |_| change_tier(keep.clone()) }, "Keep {t[\"plan_name\"].as_str().unwrap_or(\"plan\")}" }
                                }
                            }
                        } else if let Some(d) = t["next_charge_date"].as_str() { p { class: "muted", "Renews {d.get(..10).unwrap_or(d)} from your balance" } }
                        p { class: "muted", "Tokens this period: {t[\"input_tokens_used\"]} in, {t[\"output_tokens_used\"]} out" }
                    }
                    if web_upgrade {
                        div { class: "row", style: "border: 0; padding: 8px 0 0",
                            button {
                                class: "go",
                                onclick: move |_| open_url(&format!("{}/account#tierSection", api::BASE)),
                                if matches!(current.as_str(), "" | "pay_as_you_go") { "Upgrade plan" } else { "Change plan" }
                            }
                        }
                    }
                    for x in if PLAY { vec![] } else { tiers.read()["tiers"].as_array().cloned().unwrap_or_default() } {
                        {
                            let id = x["tier"].as_str().unwrap_or("").to_string();
                            let on = id == current;
                            let fee = x["monthly_fee"].as_f64().unwrap_or(0.0);
                            let now_fee = tiers.read()["tiers"].as_array().into_iter().flatten().find(|y| y["tier"].as_str() == Some(current.as_str())).and_then(|y| y["monthly_fee"].as_f64()).unwrap_or(0.0);
                            let up = fee > now_fee;
                            let bal = app.balance.read().unwrap_or(0.0);
                            let cost = *charged.read();
                            let asking = plan_ask.read().as_deref() == Some(id.as_str());
                            let name = x["name"].as_str().unwrap_or(tier_name(&id)).to_string();
                            let pay = id.clone();
                            let credit = x["included_credit"].as_f64().unwrap_or(0.0);
                            let group = match id.as_str() {
                                "casual" => Some("For chat"),
                                "dev" => Some("For agents and coding tools"),
                                _ => None,
                            };
                            // A plan worded by the server in parts: one point to a line, the terms under them, as on the web.
                            let server_points: Vec<String> = if x["own_words"].as_bool() == Some(true) {
                                x["points"].as_array().into_iter().flatten().filter_map(|p| p.as_str().map(str::to_string)).collect()
                            } else { vec![] };
                            let points: Vec<String> = if !server_points.is_empty() {
                                server_points
                            } else {
                                match id.as_str() {
                                    "casual" => vec!["Frontier models".into(), format!("{} of usage included", usd(credit))],
                                    "pro" | "dev" | "max" => vec!["API access".into(), "Frontier and uncensored models".into(), format!("{} of usage included", usd(credit))],
                                    _ => vec!["Pay only for what you use".into()],
                                }
                            };
                            let terms = x["terms"].as_str().unwrap_or("").to_string();
                            rsx! {
                                if let Some(heading) = group {
                                    div { class: "muted", style: "margin-top: 10px; font-size: 0.78rem; text-transform: uppercase; letter-spacing: 0.06em", "{heading}" }
                                }
                                div { class: "row",
                                    div { class: "grow",
                                        div { class: if on { "ok" } else { "" }, "{name} · {usd(fee)}/mo" }
                                        for p in points.iter() { div { class: "muted point", "{p}" } }
                                        if !terms.is_empty() { div { class: "muted terms", "{terms}" } }
                                    }
                                    if on { span { class: "ok", "Current" } }
                                    else { button { onclick: { let i = id.clone(); move |_| ask(i.clone()) }, if up { "Upgrade" } else { "Switch" } } }
                                }
                                if asking {
                                    p { class: "muted",
                                        if let Some(at) = plan_waits.read().as_deref() { "Switch to {name} on {at.get(..10).unwrap_or(at)}? You keep your plan until then. Nothing is charged or refunded." }
                                        else if cost > 0.0 { "Pay {usd(cost)} from your balance ({usd(bal)}) for {name}? It renews monthly while your balance covers it." }
                                        else { "Switch to {name}? Your current plan ends now." }
                                    }
                                    div { class: "row", style: "border: 0",
                                        button { class: "go", onclick: move |_| { plan_ask.set(None); change_tier(pay.clone()) }, if cost > 0.0 { "Pay {usd(cost)}" } else { "Switch" } }
                                        button { class: "bare", onclick: move |_| plan_ask.set(None), "Cancel" }
                                    }
                                }
                            }
                        }
                    }
                    if !PLAY { p { class: "muted", style: "margin-top: 8px", "Plans are paid from your balance and renew monthly while it covers them." } }
                }
                // The account code (or, for older accounts, a 16-digit number). A new code is made on
                // the phone and shown first; only once it's saved does the account switch to it
                // (the server gets only its account key).
                div { class: "section",
                    h2 { if crate::private::has_code() { {t_str("Account code")} } else { {t_str("Account number")} } }
                    if let Some(n) = new_number.read().clone() {
                        div { class: "info center", id: "new-words",
                            if *switched.read() {
                                p { style: "color: #fff; font-weight: 600", "Your account code" }
                                p { class: "muted", "Done. Sign in with this account code from now on; the old one no longer works. Devices already signed in stay signed in (enter the code there once to sync them), and your API keys keep working." }
                            } else {
                                p { style: "color: #fff; font-weight: 600", "Your new account code" }
                                p { class: "muted", if crate::private::has_code() { "Write it down. It replaces your current account code when you press Switch." } else { "Write it down. It replaces your account number when you press Convert." } }
                            }
                            Words { text: n.clone() }
                            if *switched.read() {
                                div { class: "row", style: "justify-content: center; border: 0",
                                    button { class: "go", onclick: move |_| { new_number.set(None); switched.set(false) }, "I've Saved It" }
                                }
                            } else {
                                label { class: "check", id: "words-saved",
                                    input { r#type: "checkbox", checked: *words_saved.read(), onchange: move |e| words_saved.set(e.checked()) }
                                    "I've written down my account code"
                                }
                                div { class: "row end", style: "border: 0",
                                    button { class: "bare", onclick: move |_| new_number.set(None), "Cancel" }
                                    button { class: "go", id: "switch-words", disabled: !*words_saved.read() || *switching.read(), onclick: {
                                        let n = n.clone();
                                        move |_| {
                                            let n = n.clone();
                                            switching.set(true);
                                            bg(async move {
                                                match api::switch_to_code(&n).await {
                                                    Ok(seed) => {
                                                        // Synced chats move to the new words; an account that had a
                                                        // number can sync from now on (sync.rs).
                                                        sync::move_to(app, seed).await;
                                                        crate::private::set_kind("code");
                                                        *sync::REFRESH.write() += 1;
                                                        if sync::on() { sync::tick(app).await }
                                                        switched.set(true);
                                                    }
                                                    Err(e) => app.say(e),
                                                }
                                                switching.set(false);
                                            })
                                        }
                                    }, match (*switching.read(), crate::private::has_code()) { (true, true) => "Switching…", (true, false) => "Converting…", (false, true) => "Switch", (false, false) => "Convert" } }
                                }
                            }
                        }
                    }
                    if crate::private::has_code() {
                        div { class: "row",
                            div { class: "grow muted", "Hidden. We only store a scrambled copy, so we can't show it again." }
                            if new_number.read().is_none() {
                                button { id: "rotate-words", onclick: move |_| {
                                    words_saved.set(false);
                                    switched.set(false);
                                    new_number.set(Some(crate::private::new_code()));
                                }, "New Account Code" }
                            }
                        }
                    } else if new_number.read().is_none() {
                        // A 16-digit number: the reason to convert, up front.
                        if *NEW_CODE_ELSEWHERE.read() {
                            // The account got its code on another device: enter it, never make another.
                            div { class: "callout", id: "sync-upgrade",
                                h3 { "Sync on this phone" }
                                p { "This account has an account code, made on another device. Enter it once here to sync your chats on this phone too." }
                                button { class: "go", id: "enter-code-open", onclick: move |_| *ENTER_CODE.write() = true, "Enter My Account Code" }
                            }
                        } else {
                            div { class: "callout", id: "sync-upgrade",
                                h3 { "Enable encrypted chat sync" }
                                p { "Your chats on every device you sign in on, encrypted so only you can read them. Convert your account number to an account code to turn it on. "
                                    a { onclick: move |_| crate::open_url(&format!("{}/blog/account_codes", api::BASE)), "How this works" }
                                }
                                button { class: "go", id: "rotate-words", onclick: move |_| {
                                    words_saved.set(false);
                                    switched.set(false);
                                    new_number.set(Some(crate::private::new_code()));
                                }, "Generate My Account Code" }
                            }
                        }
                    }
                }
                sync::SyncSection {}
                div { class: "section", id: "api-keys",
                    h2 { {t_str("API keys")} }
                    NamedKeys {}
                    p { class: "muted", style: "margin-top: 8px",
                        "Requests with these keys are tied to your account. To make API and agent requests unlinkable, like the chat, run the private-sessions proxy and point your tools at it. "
                        a { onclick: move |_| open_url(&format!("{}/tutorials/private_sessions", api::BASE)), {t_str("Set it up")} }
                    }
                }
                if let Some(link) = referral.read()["referral_link"].as_str().filter(|_| !PLAY).map(String::from) {
                    div { class: "section",
                        h2 { {t_str("Referrals")} }
                        div { class: "row",
                            div { class: "grow mono", style: "font-size: 13px", "{link}" }
                            button { class: "bare", onclick: { let l = link.clone(); move |_| app.copy(&l, "Link") }, {t_str("Copy")} }
                        }
                        if referral.read()["has_pending_bonus"] == true { p { class: "ok", "Your referral bonus is waiting: it's added once you've deposited ${referral.read()[\"deposit_threshold\"].as_str().unwrap_or(\"\")}." } }
                        p { class: "muted", "{referral.read()[\"referral_count\"]} joined · {referral.read()[\"pending_referrals\"]} pending. You both get ${referral.read()[\"bonus_amount\"].as_str().unwrap_or(\"\")} once they add ${referral.read()[\"deposit_threshold\"].as_str().unwrap_or(\"\")}." }
                    }
                }
                if refill.read()["active"] == true {
                    div { class: "section",
                        h2 { {t_str("Auto-refill")} }
                        div { class: "row",
                            div { class: "grow muted", "Your old card refill is on." }
                            button { onclick: move |_| bg(async move {
                                match api::post("/disable_auto_refill", json!({})).await { Ok(_) => { refill.set(json!({"active": false})); app.say("Auto-refill turned off") } Err(e) => app.say(e) }
                            }), {t_str("Turn off")} }
                        }
                    }
                }
                History { rev: tx_rev, mine, tier }
                div { class: "section",
                    if *confirm.read() == Some("out") {
                        p { class: "muted", {t_str("Chats on this phone are deleted. Make sure you have your account code (or number).")} }
                        if w.held_cents() > 0 { p { class: "muted", "{cents(w.held_cents())} in blind vouchers stays on this phone and goes to the next account that signs in." } }
                        div { class: "row",
                            button { class: "danger", onclick: move |_| app.sign_out(), {t_str("Sign out")} }
                            button { class: "bare", onclick: move |_| confirm.set(None), {t_str("Cancel")} }
                        }
                    } else {
                        button { class: "danger", onclick: move |_| confirm.set(Some("out")), {t_str("Sign out")} }
                    }
                }
                div { class: "section",
                    h2 { {t_str("Delete account")} }
                    if *confirm.read() == Some("delete") {
                        p { class: "muted", "Your account code or number, API key and sign-ins are erased for good, and the balance and plan are lost. Payment records stay, with nothing that links them to you. Chats on this phone and their synced copy are deleted." }
                        div { class: "row",
                            button { class: "danger", disabled: *deleting.read(), onclick: move |_| {
                                deleting.set(true);
                                bg(async move {
                                    match api::post("/account/delete", json!({"confirm": true})).await {
                                        Ok(_) => {
                                            // The synced chats aren't linked to the account on the server, so the phone deletes them.
                                            if sync::on() { sync::set_on(app, false, true).await; }
                                            sync::reset_switch();
                                            app.sign_out();
                                            app.say("Your account is deleted")
                                        }
                                        Err(e) => app.say(e),
                                    }
                                    deleting.set(false);
                                })
                            }, if *deleting.read() { {t_str("Deleting…")} } else { {t_str("Delete for good")} } }
                            button { class: "bare", onclick: move |_| confirm.set(None), {t_str("Cancel")} }
                        }
                    } else {
                        button { class: "danger", onclick: move |_| confirm.set(Some("delete")), {t_str("Delete account…")} }
                    }
                }
            }
        }
    }
}

/// Transaction history, like the web account page: spending per day, week or month (tap one for its
/// charges), or every charge. Paged on the server: heavy accounts have tens of thousands of charges.
#[component]
fn History(rev: ReadSignal<u32>, mine: ReadSignal<Value>, tier: ReadSignal<Value>) -> Element {
    const PAGE: i64 = 50;
    const PERIODS: i64 = 31;
    let app = use_context::<App>();
    let mut view = use_signal(|| "day");
    let mut offset = use_signal(|| 0i64);
    let mut period = use_signal(|| None::<Value>);
    let mut p_offset = use_signal(|| 0i64);
    let mut opened = use_signal(String::new); // the charge whose details show
    let data = use_resource(move || {
        let (v, off, per, poff, _) = (view(), offset(), period(), p_offset(), rev());
        let (mine_val, tier_val) = (mine.peek().clone(), tier.peek().clone());
        async move {
            let q = |s: &str| s.replace('+', "%2B");
            // While the plan's included credit lasts, it paid for the newest money moved into the
            // wallet (credit goes first), so nothing comes off the account's charges.
            let credit_left = tier_val["included_credit"].as_f64().unwrap_or(0.0) - tier_val["credit_used"].as_f64().unwrap_or(0.0);
            let held = if credit_left < 0.005 { held_in(&mine_val) } else { 0.0 };
            if per.is_some() || v == "all" {
                let o = if per.is_some() { poff } else { off };
                let mut url = format!("/transactions?all=true&limit={PAGE}&offset={o}");
                if let Some(p) = &per {
                    url += &format!("&from={}&to={}", q(p["from"].as_str().unwrap_or("")), q(p["to"].as_str().unwrap_or("")));
                }
                let mut d = api::get(&url).await?;
                if o == 0 { cut_charges(&mut d, per.as_ref().map_or(held, |p| p["cut"].as_f64().unwrap_or(0.0))) }
                Ok::<Value, String>(d)
            } else {
                let tz = iana_time_zone::get_timezone().unwrap_or_else(|_| "UTC".into());
                let mut d = api::get(&format!("/transactions/summary?all=true&period={v}&tz={}&limit={PERIODS}&offset={off}", q(&tz))).await?;
                if v == "day" && off == 0 {
                    let mut cached = app.tx_summary_day;
                    cached.set(Some(Ok(d.clone())));
                }
                if off == 0 { cut_periods(&mut d, held) }
                Ok(d)
            }
        }
    });
    let default_day = period().is_none() && view() == "day" && offset() == 0;
    let fallback_day = if default_day {
        let mine_val = mine.read();
        let tier_val = tier.read();
        let credit_left = tier_val["included_credit"].as_f64().unwrap_or(0.0) - tier_val["credit_used"].as_f64().unwrap_or(0.0);
        let held = if credit_left < 0.005 { held_in(&mine_val) } else { 0.0 };
        app.tx_summary_day.read().clone().map(|res| res.map(|mut d| {
            if held > 0.0 { cut_periods(&mut d, held); }
            d
        }))
    } else {
        None
    };
    let n = |v: &Value| -> f64 { v.as_str().and_then(|s| s.parse().ok()).unwrap_or(0.0) };
    let label = move |ymd: &str| -> String {
        let Ok(d) = chrono::NaiveDate::parse_from_str(ymd, "%Y-%m-%d") else { return ymd.to_string() };
        let this_year = d.format("%Y").to_string() == chrono::Local::now().format("%Y").to_string();
        match view() {
            "month" => d.format("%B %Y").to_string(),
            "week" => format!("Week of {}", d.format(if this_year { "%b %-d" } else { "%b %-d, %Y" })),
            _ => d.format(if this_year { "%a, %b %-d" } else { "%a, %b %-d, %Y" }).to_string(),
        }
    };
    // `day_only`: money moved into a wallet keeps only its day (noon UTC on the server), so it has
    // no time to show.
    let when = move |at: &str, day_only: bool| -> String {
        let Ok(t) = chrono::DateTime::parse_from_rfc3339(at) else { return at.to_string() };
        let t = t.with_timezone(&chrono::Local);
        let in_a_day = period().is_some() && view() == "day";
        let this_year = t.format("%Y").to_string() == chrono::Local::now().format("%Y").to_string();
        match (day_only, in_a_day) {
            (true, true) => String::new(),
            (true, false) => t.format(if this_year { "%b %-d" } else { "%b %-d %Y" }).to_string(),
            (false, true) => t.format("%-I:%M %p").to_string(),
            (false, false) => t.format(if this_year { "%b %-d, %-I:%M %p" } else { "%b %-d %Y, %-I:%M %p" }).to_string(),
        }
    };
    let lang = i18n::active(&app);
    let t_str = |s: &'static str| i18n::tr(lang, s);
    let unit = match view() { "week" => "week", "month" => "month", _ => "day" };
    let result = data.read().clone().or(fallback_day);
    rsx! {
        div { class: "section history",
            h2 { {t_str("Transactions")} }
            div { class: "seg",
                for (v, name) in [("day", "Daily"), ("week", "Weekly"), ("month", "Monthly"), ("all", "All")] {
                    button { class: if view() == v { "on" } else { "" },
                        onclick: move |_| { view.set(v); offset.set(0); period.set(None); p_offset.set(0) }, {t_str(name)} }
                }
            }
            if let Some(p) = period() {
                {
                    let mut parts = vec![];
                    if spent_in(&p) != 0.0 { parts.push(format!("{} spent", usd(spent_in(&p)))) }
                    parts.extend(period_detail(&p));
                    if n(&p["added"]) != 0.0 { parts.push(format!("+{} added", usd(n(&p["added"])))) }
                    rsx! { div { class: "history-head",
                        div { class: "grow", b { {label(p["date"].as_str().unwrap_or(""))} } div { class: "muted", {parts.join(" · ")} } }
                    } }
                }
            }
            match result {
                None => rsx! { p { class: "muted", "Loading…" } },
                Some(Err(e)) => rsx! { p { class: "err", "{e}" } },
                Some(Ok(d)) if period().is_none() && view() != "all" => {
                    let periods = d["periods"].as_array().cloned().unwrap_or_default();
                    let has_more = d["has_more"].as_bool().unwrap_or(false);
                    let max = periods.iter().map(spent_in).fold(0.0, f64::max);
                    rsx! {
                        if periods.is_empty() { p { class: "muted", if offset() > 0 { "No older activity" } else { "None yet" } } }
                        for p in periods {
                            {
                                let (spent, added) = (spent_in(&p), n(&p["added"]));
                                let detail = period_detail(&p);
                                let width = if spent > 0.0 && max > 0.0 { (spent / max * 100.0).round().max(1.0) } else { 0.0 };
                                let pick = p.clone();
                                rsx! {
                                    div { class: "row tap", onclick: move |_| { period.set(Some(pick.clone())); p_offset.set(0) },
                                        div { class: "grow",
                                            div { {label(p["date"].as_str().unwrap_or(""))} }
                                            if !detail.is_empty() { div { class: "muted", {detail.join(" · ")} } }
                                            if width > 0.0 { div { class: "meter", div { style: "width:{width}%" } } }
                                        }
                                        div { class: "amounts",
                                            div { if spent != 0.0 { "{usd(spent)}" } else { span { class: "muted", "—" } } }
                                            if added != 0.0 { div { class: "ok", "+{usd(added)}" } }
                                        }
                                    }
                                }
                            }
                        }
                        div { class: "pager",
                            span { class: "muted grow", "Tap a {unit} to see its charges" }
                            button { disabled: offset() == 0, onclick: move |_| offset.set((offset() - PERIODS).max(0)), "Newer" }
                            button { disabled: !has_more, onclick: move |_| offset.set(offset() + PERIODS), "Older" }
                        }
                    }
                }
                Some(Ok(d)) => {
                    let rows = d["transactions"].as_array().cloned().unwrap_or_default();
                    let total = d["total"].as_i64().unwrap_or(0);
                    let server_rows = d["server_rows"].as_i64().unwrap_or(rows.len() as i64);
                    let off = if period().is_some() { p_offset() } else { offset() };
                    let mut page = move |o: i64| if period().is_some() { p_offset.set(o) } else { offset.set(o) };
                    rsx! {
                        if rows.is_empty() { p { class: "muted", "None yet" } }
                        for x in rows.iter() {
                            {
                                let a = n(&x["amount"]);
                                let name = x["label"].as_str().map(str::to_string)
                                    .unwrap_or_else(|| capitalize(&x["transaction_type"].as_str().unwrap_or("").replace('_', " ")));
                                // A deposit's payment method shows when it's tapped.
                                let paid = x["detail"].as_str().map(|d| format!("Paid with {}", match d { "Card" => "card", "Blind voucher" => "a blind voucher", o => o }));
                                let id = x["id"].as_str().unwrap_or("").to_string();
                                let open_this = paid.is_some() && opened() == id;
                                rsx! {
                                    div { class: if paid.is_some() { "row tap" } else { "row" },
                                        onclick: move |_| if paid.is_some() { opened.set(if opened() == id { String::new() } else { id.clone() }) },
                                        div { class: "grow", div { "{name}" } div { class: "muted", {when(x["created_at"].as_str().unwrap_or(""), matches!(x["transaction_type"].as_str(), Some("voucher_withdrawal" | "free_to_wallet")))} }
                                            if open_this { div { class: "muted detail", {x["detail"].as_str().map(|d| format!("Paid with {}", match d { "Card" => "card", "Blind voucher" => "a blind voucher", o => o })).unwrap_or_default()} } }
                                        }
                                        span { class: if a > 0.0 { "ok" } else if a < 0.0 { "debit" } else { "" },
                                            {format!("{}{}", if a < 0.0 { "−" } else if a > 0.0 { "+" } else { "" }, usd(a.abs()))} }
                                    }
                                }
                            }
                        }
                        div { class: "pager",
                            span { class: "muted grow",
                                if total > 0 { "{off + 1}–{off + rows.len() as i64} of {total}" }
                            }
                            if period().is_some() { button { onclick: move |_| period.set(None), "Back" } }
                            button { disabled: off == 0, onclick: move |_| page((off - PAGE).max(0)), "Newer" }
                            button { disabled: off + server_rows >= total, onclick: move |_| page(off + PAGE), "Older" }
                        }
                    }
                }
            }
        }
    }
}

// ---- money the wallet here still holds ----
// The server counts money moved into the wallet as used (all=true); what this phone still holds
// isn't yet, so it comes off the newest usage.

/// Dollars this phone's wallet holds.
fn held_in(mine: &Value) -> f64 { mine["prepaid_millicents"].as_i64().unwrap_or(0) as f64 / 100_000.0 }

fn num(v: &Value) -> f64 { v.as_str().and_then(|s| s.parse().ok()).or(v.as_f64()).unwrap_or(0.0) }

/// What a period cost, without what isn't used yet.
fn spent_in(p: &Value) -> f64 { (num(&p["spent"]) - p["cut"].as_f64().unwrap_or(0.0)).max(0.0) }

fn period_detail(p: &Value) -> Vec<String> {
    let plural = |k: i64, w: &str| format!("{k} {w}{}", if k == 1 { "" } else { "s" });
    let mut d = vec![];
    let reqs = p["requests"].as_i64().unwrap_or(0);
    // Wallet money pays for requests nobody can count.
    if reqs > 0 && num(&p["wallet"]) == 0.0 { d.push(plural(reqs, "request")) }
    if num(&p["plan"]) != 0.0 { d.push(format!("plan {}", usd(num(&p["plan"])))) }
    d
}

/// Takes up to `left` dollars off the newest periods' wallet money.
fn cut_periods(d: &mut Value, mut left: f64) {
    for p in d["periods"].as_array_mut().into_iter().flatten() {
        let cut = left.min(num(&p["wallet"]));
        if cut > 0.0 { p["cut"] = json!(cut); left -= cut }
    }
}

/// The same for a list of charges; one that isn't used at all yet isn't listed.
fn cut_charges(d: &mut Value, mut left: f64) {
    let Some(rows) = d["transactions"].as_array_mut() else { return };
    let total = rows.len();
    rows.retain_mut(|t| {
        if !matches!(t["transaction_type"].as_str(), Some("voucher_withdrawal" | "free_to_wallet")) { return true }
        let used = -num(&t["amount"]);
        let cut = left.min(used);
        if cut > 0.0 { left -= cut; t["amount"] = json!((cut - used).to_string()) }
        used - cut > 0.000005
    });
    d["server_rows"] = json!(total);
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

fn tier_name(t: &str) -> &'static str {
    match t {
        "casual" => "Basic",
        "pro" => "Pro",
        "dev" => "Dev",
        "max" => "Max",
        "pay_as_you_go" => "Pay as you go",
        _ => "…",
    }
}

// ---- add funds ----

// "EVM" opens the token and network choice below: ETH, USDC or USDT on one address
// (USDT on Tron gets a Tron address).
const METHODS: [(&str, &str); 5] = [("card", "Card"), ("BTC", "Bitcoin"), ("Lightning", "Lightning"), ("XMR", "Monero"), ("EVM", "USDT/ETH")];
const EVM_TOKENS: [&str; 3] = ["ETH", "USDC", "USDT"];
/// Mainnet networks and their tokens (no USDT on Base, no ETH on BNB Chain,
/// only USDT on Tron); the server has the final say.
const EVM_NETWORKS: [(&str, &str, &[&str]); 6] = [
    ("ethereum", "Ethereum", &["ETH", "USDC", "USDT"]),
    ("base", "Base", &["ETH", "USDC"]),
    ("arbitrum", "Arbitrum", &["ETH", "USDC", "USDT"]),
    ("optimism", "Optimism", &["ETH", "USDC", "USDT"]),
    ("bsc", "BNB Chain", &["USDC", "USDT"]),
    ("tron", "Tron", &["USDT"]),
];

/// The mark of a payment method or coin. The coin marks are from Simple Icons and cryptocurrency-icons
/// (both CC0); the bolt and the card are ours.
fn pay_icon(m: &str) -> &'static str {
    match m {
        "card" => r##"<svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="1" y="4" width="22" height="16" rx="2"/><path d="M1 10h22"/></svg>"##,
        "BTC" => r##"<svg width="18" height="18" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true"><path d="M23.638 14.904c-1.602 6.43-8.113 10.34-14.542 8.736C2.67 22.05-1.244 15.525.362 9.105 1.962 2.67 8.475-1.243 14.9.358c6.43 1.605 10.342 8.115 8.738 14.548v-.002zm-6.35-4.613c.24-1.59-.974-2.45-2.64-3.03l.54-2.153-1.315-.33-.525 2.107c-.345-.087-.705-.167-1.064-.25l.526-2.127-1.32-.33-.54 2.165c-.285-.067-.565-.132-.84-.2l-1.815-.45-.35 1.407s.975.225.955.236c.535.136.63.486.615.766l-1.477 5.92c-.075.166-.24.406-.614.314.015.02-.96-.24-.96-.24l-.66 1.51 1.71.426.93.242-.54 2.19 1.32.327.54-2.17c.36.1.705.19 1.05.273l-.51 2.154 1.32.33.545-2.19c2.24.427 3.93.257 4.64-1.774.57-1.637-.03-2.58-1.217-3.196.854-.193 1.5-.76 1.68-1.93h.01zm-3.01 4.22c-.404 1.64-3.157.75-4.05.53l.72-2.9c.896.23 3.757.67 3.33 2.37zm.41-4.24c-.37 1.49-2.662.735-3.405.55l.654-2.64c.744.18 3.137.524 2.75 2.084v.006z"/></svg>"##,
        "Lightning" => r##"<svg width="18" height="18" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true"><path d="M13.5 1 4 13.5h6.2L9 23l10.5-13.5h-6.6z"/></svg>"##,
        "XMR" => r##"<svg width="18" height="18" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true"><path d="M12 0C5.365 0 0 5.373 0 12.015c0 1.335.228 2.607.618 3.81h3.577V5.729L12 13.545l7.805-7.815v10.095h3.577c.389-1.203.618-2.475.618-3.81C24 5.375 18.635 0 12 0zm-1.788 15.307l-3.417-3.421v6.351H1.758C3.87 21.689 7.678 24 12 24s8.162-2.311 10.245-5.764h-5.04v-6.351l-3.386 3.421-1.788 1.79-1.814-1.79h-.005z"/></svg>"##,
        "ETH" => r##"<svg width="18" height="18" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true"><path d="M11.944 17.97L4.58 13.62 11.943 24l7.37-10.38-7.372 4.35h.003zM12.056 0L4.69 12.223l7.365 4.354 7.365-4.35L12.056 0z"/></svg>"##,
        "USDC" => r##"<svg width="18" height="18" viewBox="0 0 32 32" fill="currentColor" aria-hidden="true"><path d="M16 0c8.837 0 16 7.163 16 16s-7.163 16-16 16S0 24.837 0 16 7.163 0 16 0zm3.352 5.56c-.244-.12-.488 0-.548.243-.061.061-.061.122-.061.243v.85l.01.104a.86.86 0 00.355.503c4.754 1.7 7.192 6.98 5.424 11.653-.914 2.55-2.925 4.491-5.424 5.402-.244.121-.365.303-.365.607v.85l.005.088a.45.45 0 00.36.397c.061 0 .183 0 .244-.06a10.895 10.895 0 007.13-13.717c-1.096-3.46-3.778-6.07-7.13-7.162zm-6.46-.06c-.061 0-.183 0-.244.06a10.895 10.895 0 00-7.13 13.717c1.096 3.4 3.717 6.01 7.13 7.102.244.121.488 0 .548-.243.061-.06.061-.122.061-.243v-.85l-.01-.08c-.042-.169-.199-.362-.355-.466-4.754-1.7-7.192-6.98-5.424-11.653.914-2.55 2.925-4.491 5.424-5.402.244-.121.365-.303.365-.607v-.85l-.005-.088a.45.45 0 00-.36-.397zm3.535 3.156h-.915l-.088.008c-.2.04-.346.212-.4.478v1.396l-.207.032c-1.708.304-2.778 1.483-2.778 2.942 0 2.002 1.218 2.791 3.778 3.095 1.707.303 2.255.668 2.255 1.639 0 .97-.853 1.638-2.011 1.638-1.585 0-2.133-.667-2.316-1.578-.06-.242-.244-.364-.427-.364h-1.036l-.079.007a.413.413 0 00-.347.418v.06l.033.18c.29 1.424 1.266 2.443 3.197 2.734v1.457l.008.088c.04.198.213.344.48.397h.914l.088-.008c.2-.04.346-.212.4-.477V21.34l.207-.04c1.713-.362 2.84-1.601 2.84-3.177 0-2.124-1.28-2.852-3.84-3.156-1.829-.243-2.194-.728-2.194-1.578 0-.85.61-1.396 1.828-1.396 1.097 0 1.707.364 2.011 1.275a.458.458 0 00.427.303h.975l.079-.006a.413.413 0 00.348-.419v-.06l-.037-.173a3.04 3.04 0 00-2.706-2.316V9.142l-.008-.088c-.04-.199-.213-.345-.48-.398z"/></svg>"##,
        "USDT" => r##"<svg width="18" height="18" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true"><path d="M18.7538 10.5176c0 .6251-2.2379 1.1483-5.2381 1.2812l.0028.0007c-.0848.0064-.5233.0325-1.5012.0325-.7778 0-1.33-.0233-1.5237-.0325-3.0059-.1322-5.2495-.6555-5.2495-1.2819s2.2436-1.149 5.2495-1.2834v2.0442c.1965.0142.7594.0474 1.5372.0474.9334 0 1.4008-.0389 1.4849-.0466V9.2356c2.9994.1337 5.2381.657 5.2381 1.282zm5.19.5466L12.1248 22.389a.1803.1803 0 0 1-.2496 0L.0562 11.0635a.1781.1781 0 0 1-.0382-.2079l4.3762-9.1921a.1767.1767 0 0 1 .1626-.1026h14.8878a.1768.1768 0 0 1 .1612.1032l4.3762 9.1922a.1782.1782 0 0 1-.0382.2079zm-4.478-.4038c0-.8068-2.5515-1.4799-5.9473-1.6369V7.195h4.186V4.4055H6.3076V7.195h4.1852v1.8286c-3.4018.1562-5.9601.83-5.9601 1.6376 0 .8075 2.5583 1.4806 5.9601 1.6376v5.8618h3.025v-5.8639c3.394-.1563 5.948-.8295 5.948-1.6363z"/></svg>"##,
        _ => "",
    }
}

/// "Base, Arbitrum and Optimism"
fn join_names(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

fn method_name(m: &str) -> String {
    if wallet::is_evm(m) { return m.to_string() }
    METHODS.iter().find(|x| x.0 == m).map(|x| x.1).unwrap_or("").to_string()
}

const NO_CARD_FORM: &str = "The card form didn't load. Check your connection.";

/// Stripe's card form, in `#stripe`.
async fn card_form(pk: &str, cs: &str) -> bool {
    document::eval(&format!(r#"
        if (!window.Stripe) await new Promise((ok, no) => {{ const s = document.createElement('script'); s.src = 'https://js.stripe.com/v3/'; s.onload = ok; s.onerror = no; document.head.appendChild(s); }});
        // The place for it is drawn by now when Stripe had to load, not when it was already there.
        for (let i = 0; i < 100 && !document.getElementById('stripe'); i++) await new Promise(r => setTimeout(r, 50));
        const isLight = document.documentElement.dataset.theme === 'light';
        window.obsStripe = Stripe({pk:?});
        window.obsElements = obsStripe.elements({{ clientSecret: {cs:?}, appearance: isLight ? {{ theme: 'stripe', variables: {{ colorPrimary: '#047857', colorBackground: '#ffffff', colorText: '#111827', colorDanger: '#c81e1e', borderRadius: '8px' }} }} : {{ theme: 'night', variables: {{ colorPrimary: '#00d97e', colorBackground: '#000000', colorText: '#e6e6e6', colorDanger: '#ff5454', borderRadius: '8px' }} }} }});
        obsElements.create('payment', {{ wallets: {{ googlePay: 'never', applePay: 'never' }} }}).mount('#stripe');
        return 1;"#)).join::<u8>().await.is_ok()
}

#[component]
fn Funds() -> Element {
    let app = use_context::<App>();
    // Paying for a plan (opened by Upgrade) or, without one, adding credit.
    let plan = use_hook(|| BUY_PLAN.write().take());
    let buying = plan.is_some();
    use_hook(move || *BUYING.write() = buying);
    use_drop(|| *BUYING.write() = false);
    let mut method = use_signal(move || if buying { "XMR" } else { "card" });
    let mut billing = use_signal(|| "monthly");
    // Counts plan payments asked for: a slow reply for an earlier choice isn't shown.
    let mut seq = use_signal(|| 0u32);
    // Plan payments opened here: going back to a choice shows its payment again.
    let mut opened = use_signal(std::collections::HashMap::<String, wallet::Order>::new);
    let mut token = use_signal(|| "ETH");
    let mut network = use_signal(|| "ethereum");
    let mut amount = use_signal(|| "20".to_string());
    // Top-up unless this is on. Not remembered: every visit starts with a top-up.
    let mut blind = use_signal(|| false);
    // Continue was tapped with Blind voucher on; waiting for the second tap.
    let mut asking = use_signal(|| false);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let mut open = use_signal(|| None::<wallet::Order>); // order being paid
    let mut code = use_signal(String::new);
    let mut card_ready = use_signal(|| false);
    use_hook(move || app.refresh_top_ups());

    let pay = move |_| {
        let m = if *method.peek() == "EVM" { *token.peek() } else { *method.peek() };
        let net = wallet::is_evm(m).then(|| *network.peek());
        let dollars: Option<f64> = amount.peek().trim().trim_start_matches('$').parse().ok();
        let c = dollars.map(|d| (d * 100.0).round() as i64);
        // Card fees eat a tenth of small card payments; crypto costs nothing to take.
        let least = if m == "card" { 500 } else { 100 };
        if c.is_some_and(|c| c != 0 && !(least..=1_000_000).contains(&c)) || (c.unwrap_or(0) == 0 && (m == "card" || m == "Lightning")) {
            error.set(Some(if m == "card" { "Enter an amount from $5 to $10,000. Crypto takes $1 and up.".into() } else { "Enter an amount from $1 to $10,000.".into() }));
            return;
        }
        let is_blind = *blind.peek();
        if is_blind && !*asking.peek() {
            asking.set(true);
            return;
        }
        asking.set(false);
        busy.set(true);
        error.set(None);
        bg(async move {
            let c = c.filter(|c| *c > 0);
            let r = if is_blind { wallet::create_order(m, c, net).await } else { wallet::create_top_up(m, c, net).await };
            match r {
                Ok(o) => {
                    if o.to_account {
                        app.refresh_top_ups();
                    } else {
                        let mut w = Wallet::load();
                        w.orders.push(o.clone());
                        w.save();
                        let mut ws = app.wallet;
                        ws.set(w);
                    }
                    card_ready.set(false);
                    open.set(Some(o.clone()));
                    if let (Some(pk), Some(cs)) = (o.publishable_key, o.client_secret) {
                        if card_form(&pk, &cs).await { card_ready.set(true) } else { error.set(Some(NO_CARD_FORM.into())) }
                    }
                }
                Err(e) => error.set(Some(e)),
            }
            busy.set(false);
        });
    };

    // Paying for a plan: starts at once, and again with each choice of method, coin, network or term.
    let start = use_callback({
        let plan = plan.clone();
        move |_: ()| {
            let Some(p) = plan.clone() else { return };
            let m = if *method.peek() == "EVM" { *token.peek() } else { *method.peek() };
            let net = wallet::is_evm(m).then(|| *network.peek());
            let term = *billing.peek();
            let choice = format!("{m} {} {term}", net.unwrap_or(""));
            let mine = *seq.peek() + 1;
            seq.set(mine);
            open.set(None);
            card_ready.set(false);
            error.set(None);
            busy.set(true);
            bg(async move {
                // Lets the last payment leave the screen, so a new card form gets a new place.
                sleep(60).await;
                let fresh = opened.peek().get(&choice).filter(|o| store::now() - o.created < 45 * 60_000).cloned();
                let r = match fresh {
                    Some(o) => Ok(o),
                    None => wallet::create_plan_payment(m, net, &p.tier, term).await,
                };
                if let Ok(o) = &r {
                    opened.write().insert(choice, o.clone());
                }
                if *seq.peek() != mine {
                    return;
                }
                busy.set(false);
                match r {
                    Ok(o) => {
                        app.refresh_top_ups();
                        open.set(Some(o.clone()));
                        if let (Some(pk), Some(cs)) = (o.publishable_key, o.client_secret) {
                            let ok = card_form(&pk, &cs).await;
                            if *seq.peek() == mine {
                                if ok { card_ready.set(true) } else { error.set(Some(NO_CARD_FORM.into())) }
                            }
                        }
                    }
                    Err(e) => error.set(Some(e)),
                }
            });
        }
    });
    use_hook(move || if buying { start.call(()) });

    let confirm_card = move |_| {
        busy.set(true);
        bg(async move {
            let r = document::eval("const r = await obsStripe.confirmPayment({ elements: obsElements, confirmParams: { return_url: location.href }, redirect: 'if_required' }); return r.error ? (r.error.message || 'Payment failed') : '';").join::<String>().await;
            match r {
                Ok(e) if e.is_empty() => {
                    let paid = open.peek().clone();
                    open.set(None);
                    opened.write().clear();
                    if paid.as_ref().is_some_and(|o| o.plan.is_some()) {
                        app.say("Paid. Your plan switches on in a moment.");
                        app.refresh_top_ups()
                    } else if paid.is_some_and(|o| o.to_account) {
                        app.say("Paid. It goes on your balance in a moment.");
                        app.refresh_top_ups()
                    } else {
                        app.say("Paid. It goes on your balance within the hour.");
                        app.work_wallet(true)
                    }
                }
                Ok(e) => error.set(Some(e)),
                Err(_) => error.set(Some("Payment failed".into())),
            }
            busy.set(false);
        });
    };

    let w = app.wallet.read().clone();
    let top_ups = app.top_ups.read().clone();
    let order = open.read().clone();
    let m = *method.read();
    let is_blind = *blind.read();
    let restart = move || if buying { start.call(()) };

    let lang = i18n::active(&app);
    let t_str = |s: &'static str| i18n::tr(lang, s);
    rsx! {
        div { class: "screen", "data-back": "1",
            div { class: "bar",
                button { class: "icon", "data-nav": "back", "←" }
                div { class: "title", {plan.as_ref().map(|p| p.name.clone()).unwrap_or_else(|| t_str("Add funds").into())} }
                div { style: "width: 46px" }
            }
            div { class: "scroll",
                if order.is_none() || buying {
                    div { class: "section stack",
                        h2 { {t_str("Payment method")} }
                        div { class: "seg methods",
                            for (id, label) in METHODS {
                                button { class: if m == id { "on" } else { "" }, "aria-pressed": if m == id { "true" } else { "false" }, onclick: move |_| { method.set(id); restart() },
                                    for i in if id == "EVM" { &["USDT", "ETH"][..] } else { std::slice::from_ref(&id) } {
                                        span { class: "ico", dangerous_inner_html: pay_icon(i) }
                                    }
                                    {t_str(label)}
                                }
                            }
                        }
                        if m == "EVM" {
                            div { class: "toggles evm-tokens",
                                for t in EVM_TOKENS {
                                    button { class: if *token.read() == t { "chip on" } else { "chip" },
                                        onclick: move |_| {
                                            token.set(t);
                                            // USDT isn't on Base, ETH isn't on BNB Chain or Tron:
                                            // move to a network that has it.
                                            let has = |k: &str| EVM_NETWORKS.iter().any(|n| n.0 == k && n.2.contains(&t));
                                            if !has(*network.peek()) { network.set("ethereum") }
                                            restart();
                                        },
                                        span { class: "ico", dangerous_inner_html: pay_icon(t) }
                                        "{t}" }
                                }
                            }
                            div { class: "toggles evm-networks",
                                for (key, label, tokens) in EVM_NETWORKS {
                                    if tokens.contains(&*token.read()) {
                                        button { class: if *network.read() == key { "chip on" } else { "chip" }, onclick: move |_| { network.set(key); restart() }, "{label}" }
                                    }
                                }
                            }
                        }
                        if let Some(p) = plan.clone() {
                            h2 { "Length" }
                            div { class: "toggles plan-term",
                                for (key, label, price) in [("monthly", "1 month", p.month), ("annual", "12 months", p.year)] {
                                    if price > 0.0 {
                                        button { class: if *billing.read() == key { "chip on" } else { "chip" }, onclick: move |_| { billing.set(key); restart() }, "{label} · {usd(price)}" }
                                    }
                                }
                            }
                            if p.paid { p { class: "muted", "What your plan has already paid this month comes off the price." } }
                            p { class: "muted", "{p.name} switches on as soon as the payment confirms. Anything already on your balance stays there." }
                            if order.is_none() && *busy.read() { p { class: "muted", "Setting up the payment…" } }
                            if order.is_none() { if let Some(e) = error.read().clone() { p { class: "err", "{e}" } } }
                        } else {
                            h2 { "Amount" }
                            div { class: "toggles",
                                for v in ["5", "10", "20", "50", "100"] {
                                    button { class: if *amount.read() == v { "chip on" } else { "chip" }, onclick: move |_| amount.set(v.to_string()), "${v}" }
                                }
                            }
                            input { class: "field", inputmode: "decimal", value: "{amount}", placeholder: if m == "BTC" || m == "XMR" || m == "EVM" { "Any amount (USD, optional)" } else { "Amount (USD)" },
                                oninput: move |e| amount.set(e.value()) }
                            label { class: "check blind-toggle",
                                input { r#type: "checkbox", checked: is_blind, onchange: move |e| { blind.set(e.checked()); asking.set(false) } }
                                "Blind voucher"
                            }
                            if is_blind {
                                div { class: "warn", role: "alert",
                                    p { strong { "Open the app again after paying." } }
                                    p { "Uninstalling it before the credit is on your balance loses the money. "
                                        a { href: "#", onclick: move |e| { e.prevent_default(); open_url("https://obscurify.ai/articles/blind_payments") }, "How it works" } }
                                }
                            }
                            if *asking.read() {
                                p { class: "confirm", "Pay with a blind voucher? Open the app again after paying." }
                                div { class: "row", style: "border: 0; justify-content: flex-end; padding: 0",
                                    button { class: "bare", onclick: move |_| asking.set(false), "Cancel" }
                                    button { class: "go", disabled: *busy.read(), onclick: pay, "Yes, continue" }
                                }
                            } else {
                                button { class: "go", disabled: *busy.read(), onclick: pay, if *busy.read() { "…" } else { "Continue" } }
                            }
                            if let Some(e) = error.read().clone() { p { class: "err", "{e}" } }
                            if !is_blind {
                                p { class: "muted", "It goes on your balance when the payment confirms, even if you close the app." }
                            }
                        }
                    }
                }
                if let Some(o) = order.clone() {
                    div { class: "section",
                        if o.crypto() {
                            for (coin, addr) in o.addresses.clone() {
                                {
                                    // "0.00006075000" -> "0.00006075"
                                    let amt = o.amounts.get(&coin).map(|a| if a.contains('.') { a.trim_end_matches('0').trim_end_matches('.').to_string() } else { a.clone() });
                                    let evm = wallet::is_evm(&coin);
                                    let on = if evm { o.network_label().map(|l| format!(" on {l}")).unwrap_or_default() } else { String::new() };
                                    let also = if evm { o.also_on(&coin) } else { vec![] };
                                    // No common payment link for Tron: copy the address instead.
                                    let tron = o.network.as_deref() == Some("tron");
                                    let uri = match (coin.as_str(), &amt) {
                                        // The recipient only: a wallet picks the token, so no wallet can
                                        // mistake a token contract for where to send.
                                        _ if evm => match o.chain_id() { Some(id) => format!("ethereum:{addr}@{id}"), None => format!("ethereum:{addr}") },
                                        ("Lightning", _) => format!("lightning:{addr}"),
                                        ("XMR", Some(a)) => format!("monero:{addr}?tx_amount={a}"),
                                        ("XMR", None) => format!("monero:{addr}"),
                                        (_, Some(a)) => format!("bitcoin:{addr}?amount={a}"),
                                        _ => format!("bitcoin:{addr}"),
                                    };
                                    let unit = if coin == "Lightning" { "BTC" } else { coin.as_str() };
                                    let heading = match (o.amount_cents, &amt) {
                                        (Some(c), Some(a)) => format!("Send {a} {unit}{on} (about {})", cents(c)),
                                        (Some(c), None) => format!("Send {} in {coin}{on}", cents(c)),
                                        (None, _) => format!("Send any amount of {coin}{on}"),
                                    };
                                    let qr = qrcode::QrCode::new(if evm { addr.as_str() } else { uri.as_str() }).map(|q| q.render::<qrcode::render::svg::Color>().quiet_zone(false).build()).unwrap_or_default();
                                    rsx! {
                                        p { class: "lead", "{heading}" }
                                        div { class: "qr", dangerous_inner_html: "{qr}" }
                                        p { class: "mono", style: "font-size: 13px; margin: 12px 0", "{addr}" }
                                        if !also.is_empty() {
                                            p { class: "muted network-note", style: "margin: -4px 0 12px", {format!("Same address works on {}.", join_names(&also))} }
                                        }
                                        div { class: "row",
                                            if !tron {
                                                button { class: "go", onclick: { let u = uri.clone(); move |_| open_url(&u) }, "Open wallet" }
                                            }
                                            button { onclick: { let a = addr.clone(); move |_| app.copy(&a, "Address") }, "Copy" }
                                        }
                                    }
                                }
                            }
                            if o.to_account {
                                {
                                    let t = top_ups.iter().find(|t| t.order_id == o.id);
                                    let added = t.map_or(0, |t| t.credited_cents);
                                    let on = o.plan.as_deref().map(tier_name);
                                    rsx! {
                                        if added > 0 {
                                            div { class: "paid", "Added {cents(added)} to your balance" }
                                        } else if t.is_some_and(|t| t.confirming) {
                                            div { class: "paid",
                                                "Payment seen"
                                                p { class: "muted",
                                                    {match on {
                                                        Some(p) => format!("{p} switches on when it confirms. You can close the app."),
                                                        None => "It goes on your balance when it confirms. You can close the app.".to_string(),
                                                    }} }
                                            }
                                        } else {
                                            p { class: "muted", style: "margin-top: 12px",
                                                {match on {
                                                    Some(p) => format!("Pay within 1 hour. {p} switches on when the payment confirms. You can close the app."),
                                                    None => "Pay within 1 hour. It goes on your balance when the payment confirms. You can close the app.".to_string(),
                                                }} }
                                        }
                                    }
                                }
                            } else {
                                {
                                    let now = w.orders.iter().find(|x| x.id == o.id);
                                    let got = now.map_or(0, |x| x.funded_cents);
                                    rsx! {
                                        if got > 0 {
                                            div { class: "paid",
                                                "{cents(got)} received"
                                                p { class: "muted", "It goes on your balance within the hour while the app is open." }
                                            }
                                        } else if now.is_some_and(|x| x.confirming) {
                                            div { class: "paid",
                                                "Payment seen"
                                                p { class: "muted", "Open the app again once it confirms, so it goes on your balance." }
                                            }
                                        } else {
                                            p { class: "muted", style: "margin-top: 12px", "Pay within 1 hour. Then open the app again so it goes on your balance." }
                                        }
                                    }
                                }
                            }
                        } else {
                            div { id: "stripe", style: "min-height: 120px" }
                            button { class: "go", style: "width: 100%; margin-top: 16px", disabled: *busy.read() || !*card_ready.read(), onclick: confirm_card,
                                {format!("Pay {}", cents(o.amount_cents.unwrap_or(0)))} }
                        }
                        if let Some(e) = error.read().clone() { p { class: "err", "{e}" } }
                        if !buying { button { class: "bare", style: "padding-left: 0; margin-top: 8px", onclick: move |_| open.set(None), "Done" } }
                    }
                }
                {
                    // Only payments with money in them: one opened and left unpaid isn't listed (it's
                    // still watched), and finished ones are deposits in the Account screen's
                    // transactions (tap one for how it was paid).
                    let orders: Vec<_> = w.orders.iter().rev().filter(|o| o.in_progress()).cloned().collect();
                    let waiting: Vec<_> = top_ups.iter().filter(|t| t.in_progress()).cloned().collect();
                    let held = w.held_cents();
                    let refused = w.vouchers.iter().any(|v| v.invalid);
                    let showing = order.as_ref().map(|o| o.id.clone());
                    rsx! {
                        if !orders.is_empty() || !waiting.is_empty() || !w.vouchers.is_empty() {
                            div { class: "section payments",
                                h2 { "In progress" }
                                for t in waiting {
                                    div { class: "row",
                                        div { class: "grow",
                                            div { {t.pending_plan().map(|p| format!("{} · ", tier_name(p))).unwrap_or_default()} {method_name(&t.payment_method)} {t.order().network_label().map(|l| format!(" on {l}")).unwrap_or_default()} " · " {t.amount_cents.map(cents).unwrap_or("any amount".into())} }
                                            div { class: "ok",
                                                {match t.pending_plan() {
                                                    Some(p) if t.confirming => format!("Payment seen. {} switches on when it confirms.", tier_name(p)),
                                                    _ if t.confirming => "Payment seen. It goes on your balance when it confirms.".to_string(),
                                                    Some(p) if t.short() => format!("Added {} to your balance. {} switches on when the rest arrives.", cents(t.credited_cents), tier_name(p)),
                                                    Some(p) => format!("Paid. Switching {} on…", tier_name(p)),
                                                    None => format!("Added {} to your balance", cents(t.credited_cents)),
                                                }}
                                            }
                                        }
                                        if t.open && t.short() && !t.confirming && t.crypto() && !t.order().addresses.is_empty() && showing.as_deref() != Some(&t.order_id) {
                                            button { class: "bare", onclick: { let o = t.order(); move |_| open.set(Some(o.clone())) }, "Show address" }
                                        }
                                    }
                                }
                                for o in orders {
                                    div { class: "row",
                                        div { class: "grow",
                                            div { {method_name(&o.method)} {o.network_label().map(|l| format!(" on {l}")).unwrap_or_default()} " · " {o.amount_cents.map(cents).unwrap_or("any amount".into())} }
                                            div { class: "ok", {if o.available_cents > 0 { format!("{} received. Keep the app open.", cents(o.available_cents)) } else { "Payment seen. Open the app again once it confirms.".to_string() }} }
                                        }
                                    }
                                }
                                if held > 0 {
                                    div { class: "row held",
                                        div { class: "grow",
                                            div { "{cents(held)} received" }
                                            div { class: "ok", "Goes on your balance within the hour while the app is open." }
                                        }
                                        button { class: "go", onclick: move |_| bg(async move {
                                            let mut w = Wallet::load();
                                            match wallet::redeem(&mut w, true).await { Ok(c) => { app.say(format!("{} added", usd(c))); bg(private::money_added()); app.refresh_balance() } Err(e) => app.say(e) }
                                            let mut ws = app.wallet; ws.set(w);
                                        }), "Add now" }
                                    }
                                }
                                if refused { p { class: "err", "Some blind vouchers were refused. Copy them and contact support." } }
                                if !w.vouchers.is_empty() {
                                    button { class: "bare", style: "padding-left: 0", onclick: { let c = w.codes(); move |_| app.copy(&c, "Voucher codes") }, "Copy voucher codes" }
                                }
                            }
                        }
                    }
                }
                div { class: "section stack",
                    h2 { "Redeem a voucher" }
                    textarea { class: "field", rows: 2, placeholder: "obv1.…", oninput: move |e| code.set(e.value()) }
                    button { onclick: move |_| {
                        let codes: Vec<String> = code.peek().split_whitespace().map(String::from).collect();
                        if codes.is_empty() { return }
                        bg(async move {
                            match api::post("/vouchers/redeem", json!({"vouchers": codes})).await {
                                Ok(v) => { app.say(format!("{} added", usd(v["credited_usd"].as_f64().unwrap_or(0.0)))); bg(private::money_added()); app.refresh_balance(); code.set(String::new()); js("document.querySelector('textarea.field').value = ''") }
                                Err(e) => app.say(e),
                            }
                        })
                    }, "Redeem" }
                }
            }
        }
    }
}
