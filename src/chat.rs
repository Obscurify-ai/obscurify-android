//! Chat: the conversation, streaming answers, web search, images, the chats drawer and the model
//! picker. Chats live on the phone (`chats.json` lists them, `chat-<id>.json` holds each), and sync
//! encrypted with the website and other phones on the same account number (sync.rs).

use crate::{Access, App, Model, Overlay, PLAY, Screen, api, bg, code, js, store, usd};
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Serialize, Deserialize, Clone, Default, PartialEq)]
pub struct Search {
    pub query: String,
    pub status: String,
    #[serde(default)]
    pub results: String,
}

#[derive(Serialize, Deserialize, Clone, Default, PartialEq)]
pub struct Msg {
    pub role: String,
    pub content: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<String>,
    /// Files attached to a user message, as text (see files.rs).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<crate::files::Doc>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reasoning: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub details: Vec<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub searches: Vec<Search>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    #[serde(default)]
    pub error: bool,
    /// Why this answer stopped short. What it got done (text, runs, tool results) is kept, stays in
    /// the conversation, and Continue picks up from it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub interrupted: String,
    /// Code Mode: the code the model ran for this answer, and the tool turns to replay.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub runs: Vec<crate::code::Run>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trace: Vec<Value>,
    /// What this answer has cost so far: the model's steps and the paid tools.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub spent: f64,
    /// Model steps taken. Not the trace's length, which compaction shortens.
    #[serde(default, skip_serializing_if = "is_zero_steps")]
    pub steps: usize,
    /// Earlier work was summarized while this answer ran.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub compacted: bool,
    /// Encrypted mode: each model request's receipt and what its check found (tee.rs). Chats saved
    /// before Encrypted mode may hold checks of unencrypted answers (`encrypted` false).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tee: Vec<crate::tee::Step>,
    /// After a refusal, a model the server offers to ask instead. Never saved: it shows only under
    /// the reply it came with.
    #[serde(skip)]
    pub suggest: Option<Suggest>,
    /// Fields from the website this app doesn't use, kept for sync (sync.rs).
    #[serde(flatten)]
    pub extra: serde_json::Map<String, Value>,
}

/// The server's `suggest_model` chunk: from a user's second refusal of the day, an uncensored model
/// to ask instead. `locked`: the plan doesn't include it (it needs Pro).
#[derive(Deserialize, Clone, Default, PartialEq)]
pub struct Suggest {
    pub model: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub locked: bool,
    /// Asked on a private session, which doesn't tell the server the account's plan: go by
    /// the plan this app knows.
    #[serde(default)]
    pub private: bool,
}

/// What a reply that was refused with no text says, as on the web.
pub(crate) const DECLINED: &str = "*The model declined to answer this.*";

/// The model's own filter stopped it.
fn refusal(v: &Value) -> bool { matches!(v["choices"][0]["finish_reason"].as_str(), Some("content_filter" | "refusal")) }

/// A `suggest_model` in this chunk.
fn suggestion(v: &Value) -> Option<Suggest> {
    serde_json::from_value(v["choices"][0]["delta"]["suggest_model"].clone()).ok().filter(|s: &Suggest| !s.model.is_empty())
}

/// The answer being written when the app last ran, so a reopened app finishes it: the server
/// kept writing it (a background reply) and holds it for an hour.
#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Pending {
    pub reply: String,
    pub chat: String,
    pub model: String,
    /// A Code Mode step (the run carries on after it) rather than a plain answer.
    #[serde(default)]
    pub code: bool,
    /// An encrypted answer: its key and what checking it needs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sealed: Option<api::Sealed>,
}

const PENDING: &str = "pending.json";

fn load_pending() -> std::collections::HashMap<String, Pending> {
    let v: Value = store::load(PENDING);
    if v.get("reply").is_some_and(Value::is_string) && v.get("chat").is_some_and(Value::is_string) {
        if let Ok(p) = serde_json::from_value::<Pending>(v)
            && !p.reply.is_empty()
            && !p.chat.is_empty()
        {
            let mut m = std::collections::HashMap::new();
            m.insert(p.chat.clone(), p);
            return m;
        }
        return std::collections::HashMap::new();
    }
    serde_json::from_value(v).unwrap_or_default()
}

fn save_pending(map: &std::collections::HashMap<String, Pending>) {
    if map.is_empty() {
        store::remove(PENDING);
    } else {
        store::save(PENDING, map);
    }
}

/// Remembers the answer now being written for `chat_id` (not for temporary chats, which stay in RAM).
pub(crate) fn remember_sealed(chat_id: &str, temp: bool, reply: &Option<String>, model: &str, code: bool, sealed: Option<api::Sealed>) {
    if temp {
        return;
    }
    let mut map = load_pending();
    match reply {
        Some(r) => {
            map.insert(chat_id.to_string(), Pending { reply: r.clone(), chat: chat_id.to_string(), model: model.into(), code, sealed });
        }
        None => {
            map.remove(chat_id);
        }
    }
    save_pending(&map);
}

pub(crate) fn forget_pending(chat_id: &str) {
    let mut map = load_pending();
    if map.remove(chat_id).is_some() {
        save_pending(&map);
    }
}

pub(crate) fn forget_all_pending() { store::remove(PENDING) }

/// The key and checking material kept for held reply `id`, if it's an encrypted one.
pub(crate) fn pending_sealed(id: &str) -> Option<api::Sealed> {
    load_pending().into_values().find(|p| p.reply == id).and_then(|p| p.sealed)
}

/// Chat `chat_id`'s tool-call tag (Encrypted Code Mode), made and saved with the chat on first use.
pub(crate) fn tool_text(app: App, chat_id: &str) -> obscurify_tee_verify::tooltext::ToolText {
    use obscurify_tee_verify::tooltext::ToolText;
    if let Some(tag) = read_conv(app, chat_id).map(|c| c.tool_tag)
        && let Ok(t) = ToolText::with_tag(&tag)
    {
        return t;
    }
    let t = ToolText::new();
    let tag = t.tag().to_string();
    mutate_conv(app, chat_id, |c| c.tool_tag = tag);
    t
}

/// Stops just `chat_id`'s answer: here, and on the server, where it would otherwise carry on.
pub(crate) fn stop_chat(app: App, chat_id: &str) {
    if let Some(run) = app.runs.peek().get(chat_id) {
        run.stop.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    api::cancel_chat(chat_id);
    app.set_waiting(chat_id, false);
    forget_pending(chat_id);
}

/// Stops and clears every active run (wipe or sign-out). Tasks discard their result once removed.
pub(crate) fn stop_all(mut app: App) {
    let entries: Vec<(String, std::sync::Arc<std::sync::atomic::AtomicBool>)> =
        app.runs.write().drain().map(|(id, r)| (id, r.stop)).collect();
    for (id, stop) in entries {
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        api::cancel_chat(&id);
    }
    app.waiting.write().clear();
    api::forget_all_threads();
    forget_all_pending();
    app.sync_working();
}

/// On start: every answer the app was writing when it closed is picked up concurrently in its own chat.
pub fn finish_pending(app: App) {
    if !api::has_session() {
        return;
    }
    let entries = load_pending();
    for (chat_id, p) in entries {
        if p.reply.is_empty() || app.runs.peek().contains_key(&chat_id) {
            continue;
        }
        let c = Conv::load(&chat_id);
        if c.id != chat_id {
            forget_pending(&chat_id);
            continue;
        }
        let model = if !p.model.is_empty() { p.model.clone() } else { app.settings.peek().model.clone() };
        if p.code {
            let mut from = None;
            if c.messages.last().is_some_and(|m| m.role == "assistant")
                && let Some(updated) = mutate_conv(app, &chat_id, |cv| {
                    from = cv.messages.pop();
                })
                && updated.id == app.conv.peek().id
            {
                save_chat(app);
            }
            let from = from.map(|mut m| { m.interrupted.clear(); m.content.clear(); m.reasoning.clear(); m });
            crate::code::turn_following(app, Some(chat_id), Some(model), from, Some(p.reply));
        } else if c.messages.last().is_some_and(|m| m.role == "user") {
            run_for(app, chat_id, model, Some(p.reply));
        } else {
            forget_pending(&chat_id);
        }
    }
}

fn is_zero(v: &f64) -> bool { *v == 0.0 }
fn is_zero_steps(v: &usize) -> bool { *v == 0 }

/// What's sent in place of the older messages once a conversation has outgrown the context. All of
/// it stays on screen and on disk: this changes only what the model is sent.
#[derive(Serialize, Deserialize, Clone, Default, PartialEq)]
pub struct Compaction {
    pub summary: String,
    /// Messages before this index are covered by the summary.
    pub through: usize,
}

#[derive(Serialize, Deserialize, Clone, Default, PartialEq)]
pub struct Meta {
    pub id: String,
    pub title: String,
    pub updated: i64,
}

#[derive(Serialize, Deserialize, Clone, Default, PartialEq)]
pub struct Conv {
    /// A temporary chat: never written to the phone, gone when the app closes or another chat opens.
    #[serde(skip)]
    pub temp: bool,
    pub id: String,
    pub title: String,
    pub messages: Vec<Msg>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compaction: Option<Compaction>,
    /// Encrypted Code Mode: the tag this chat's tool calls are written with inside the encrypted
    /// text (tee-verify `tooltext`), the same as on the web. One per chat, kept with it, so a
    /// reopened chat (or a step picked up again) reads with the same one.
    #[serde(default, rename = "toolTag", skip_serializing_if = "String::is_empty")]
    pub tool_tag: String,
    /// Fields from the website this app doesn't use (folder, pin, chat settings...), kept for
    /// sync (sync.rs).
    #[serde(flatten)]
    pub extra: serde_json::Map<String, Value>,
}

impl Conv {
    pub fn new() -> Self { Conv { id: format!("c{}", store::now()), ..Default::default() } }
    pub fn load(id: &str) -> Self { let c: Conv = store::load(&format!("chat-{id}.json")); if c.id.is_empty() { Conv::new() } else { c } }
}

/// Reads a conversation by id from the open chat, RAM temp chats, or disk.
pub(crate) fn read_conv(app: App, chat_id: &str) -> Option<Conv> {
    if app.conv.peek().id == chat_id {
        return Some(app.conv.peek().clone());
    }
    if let Some(c) = app.temp_convs.peek().get(chat_id) {
        return Some(c.clone());
    }
    let c: Conv = store::load(&format!("chat-{chat_id}.json"));
    (c.id == chat_id).then_some(c)
}

/// Mutates a conversation by id (open chat, RAM temp map, or disk file) without touching other chats.
pub(crate) fn mutate_conv(mut app: App, chat_id: &str, f: impl FnOnce(&mut Conv)) -> Option<Conv> {
    if app.conv.peek().id == chat_id {
        let mut c = app.conv.write();
        f(&mut c);
        return Some(c.clone());
    }
    if app.temp_convs.peek().contains_key(chat_id) {
        let mut map = app.temp_convs.write();
        let c = map.get_mut(chat_id)?;
        f(c);
        return Some(c.clone());
    }
    let path = format!("chat-{chat_id}.json");
    let mut c: Conv = store::load(&path);
    if c.id != chat_id {
        return None;
    }
    f(&mut c);
    store::save(&path, &c);
    Some(c)
}

/// Updates the streaming message shown for `chat_id` if its run is still active.
pub(crate) fn update_live(mut app: App, chat_id: &str, msg: Msg) {
    if !app.runs.peek().contains_key(chat_id) {
        return;
    }
    if let Some(run) = app.runs.write().get_mut(chat_id) {
        run.msg = msg;
    }
}

/// Keeps a non-empty or running temporary chat in RAM before replacing the open chat view.
fn stash_current_temp(mut app: App) {
    let cur = app.conv.peek().clone();
    if cur.temp && (!cur.messages.is_empty() || app.runs.peek().contains_key(&cur.id)) {
        app.temp_convs.write().insert(cur.id.clone(), cur);
    }
}

/// Saves the open chat and moves it to the top of the list.
pub(crate) fn save_chat(app: App) { save(app) }

fn save(app: App) {
    let c = app.conv.peek().clone();
    let running = app.runs.peek().contains_key(&c.id);
    save_conv(app, &c, running);
}

pub(crate) fn save_conv(mut app: App, c: &Conv, is_running: bool) {
    if c.temp {
        if app.conv.peek().id != c.id && (!c.messages.is_empty() || is_running) {
            app.temp_convs.write().insert(c.id.clone(), c.clone());
        }
        return;
    }
    if c.messages.is_empty() {
        return;
    }
    let now = store::now();
    store::save(&format!("chat-{}.json", c.id), c);
    search_upsert(c, now, app);
    let mut list = app.convs.write();
    list.retain(|m| m.id != c.id);
    list.insert(0, Meta { id: c.id.clone(), title: c.title.clone(), updated: now });
    store::save("chats.json", &*list);
    drop(list);
    crate::sync::changed(app, &c.id);
    if !is_running && !app.runs.peek().contains_key(&c.id) {
        maybe_title(app, &c.id);
    }
}

// ---- Hybrid search (BM25 + local BAAI/bge-small-en-v1.5 embeddings) + model thread titles ------

const VECTORS_FILE: &str = "search-vectors.bin";
const MODEL_FILE: &str = "search-model-r1.bin";
const MODEL_URL: &str = "/static/vendor/search-model/bge-small-en-v1.5-q8-r1.bin";
const MAX_TITLE: usize = 70;

struct SearchCache {
    loaded: bool,
    docs: Vec<crate::search::Doc>,
    vecs: crate::search::VecStore,
    qcache: std::collections::HashMap<String, [f32; 384]>,
}

fn search_cache() -> &'static std::sync::Mutex<SearchCache> {
    static C: std::sync::OnceLock<std::sync::Mutex<SearchCache>> = std::sync::OnceLock::new();
    C.get_or_init(|| {
        std::sync::Mutex::new(SearchCache {
            loaded: false,
            docs: Vec::new(),
            vecs: crate::search::VecStore::new(),
            qcache: std::collections::HashMap::new(),
        })
    })
}

fn embedder_slot() -> &'static tokio::sync::Mutex<Option<std::sync::Arc<crate::search::Embedder>>> {
    static E: std::sync::OnceLock<tokio::sync::Mutex<Option<std::sync::Arc<crate::search::Embedder>>>> = std::sync::OnceLock::new();
    E.get_or_init(|| tokio::sync::Mutex::new(None))
}

fn msg_plain(m: &Msg) -> String {
    let mut t = if m.role == "assistant" { split_think(&m.content).1.trim().to_string() } else { m.content.trim().to_string() };
    if m.role == "user" && !m.files.is_empty() {
        let names = m.files.iter().map(|f| f.name.as_str()).collect::<Vec<_>>().join(" ");
        if !names.is_empty() {
            if !t.is_empty() {
                t.push('\n');
            }
            t.push_str(&names);
        }
    }
    t
}

fn conv_to_doc(c: &Conv, updated: i64) -> crate::search::Doc {
    let mut messages = Vec::new();
    for (idx, m) in c.messages.iter().enumerate() {
        if m.error || (m.role != "user" && m.role != "assistant") {
            continue;
        }
        let text = msg_plain(m);
        if text.is_empty() {
            continue;
        }
        messages.push(crate::search::DocMsg { idx, you: m.role == "user", text, at: updated, ..Default::default() });
    }
    let mut doc = crate::search::Doc { id: c.id.clone(), title: c.title.clone(), updated, messages, ..Default::default() };
    doc.prepare();
    doc
}

static SEARCH_WARMING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static BACKFILLING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn warm_search_async(app: App) {
    if search_cache().lock().unwrap().loaded
        || SEARCH_WARMING.swap(true, std::sync::atomic::Ordering::SeqCst)
    {
        return;
    }
    let convs = app.convs.peek().clone();
    bg(async move {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) { SEARCH_WARMING.store(false, std::sync::atomic::Ordering::SeqCst); }
        }
        let _reset = Reset;
        let Ok((mut vecs, docs)) = tokio::task::spawn_blocking(move || {
            let vecs = store::load_bytes(VECTORS_FILE)
                .map(|b| crate::search::VecStore::from_bytes(&b))
                .unwrap_or_default();
            let mut docs = Vec::with_capacity(convs.len());
            for m in &convs {
                let c: Conv = store::load(&format!("chat-{}.json", m.id));
                if !c.id.is_empty() {
                    docs.push(conv_to_doc(&c, m.updated));
                }
            }
            (vecs, docs)
        }).await else { return };
        let mut pruned = None;
        {
            let mut g = search_cache().lock().unwrap();
            let keep: std::collections::HashSet<String> = docs.iter().map(|d| d.id.clone()).collect();
            if vecs.retain_ids(&keep) {
                pruned = Some(vecs.to_bytes());
            }
            let have: std::collections::HashSet<String> = g.docs.iter().map(|d| d.id.clone()).collect();
            g.vecs = vecs;
            for d in docs {
                if !have.contains(&d.id) {
                    g.docs.push(d);
                }
            }
            g.loaded = true;
        }
        if let Some(bytes) = pruned {
            let _ = tokio::task::spawn_blocking(move || store::save_bytes(VECTORS_FILE, &bytes)).await;
        }
        if store::load_bytes(MODEL_FILE).is_some() {
            bg(async { let _ = load_embedder().await; });
        }
        if !app.find.peek().trim().is_empty() && !crate::away() {
            let mut app = app;
            let next = *app.find_rev.peek() + 1;
            app.find_rev.set(next);
        }
    });
}

pub(crate) fn search_upsert(c: &Conv, updated: i64, mut app: App) {
    let doc = conv_to_doc(c, updated);
    let mut g = search_cache().lock().unwrap();
    if !g.loaded {
        return;
    }
    if let Some(existing) = g.docs.iter_mut().find(|d| d.id == c.id) {
        *existing = doc;
    } else {
        g.docs.insert(0, doc);
    }
    drop(g);
    if !app.find.peek().trim().is_empty() && !crate::away() {
        let next = *app.find_rev.peek() + 1;
        app.find_rev.set(next);
    }
}

pub(crate) fn search_remove(id: &str, mut app: App) {
    let mut g = search_cache().lock().unwrap();
    g.docs.retain(|d| d.id != id);
    if g.vecs.remove_doc(id) {
        store::save_bytes(VECTORS_FILE, &g.vecs.to_bytes());
    }
    drop(g);
    if !app.find.peek().trim().is_empty() && !crate::away() {
        let next = *app.find_rev.peek() + 1;
        app.find_rev.set(next);
    }
}

fn search_wipe(mut app: App) {
    let mut g = search_cache().lock().unwrap();
    g.docs.clear();
    g.vecs.clear();
    g.qcache.clear();
    g.loaded = false;
    drop(g);
    store::remove(VECTORS_FILE);
    store::remove(MODEL_FILE);
    app.find.set(String::new());
    app.find_recent.set(false);
}

async fn load_embedder() -> Option<std::sync::Arc<crate::search::Embedder>> {
    let mut guard = embedder_slot().lock().await;
    if let Some(ref e) = *guard {
        return Some(e.clone());
    }
    let bytes = match store::load_bytes(MODEL_FILE) {
        Some(b) => b,
        None => {
            let fetched = api::static_bytes(MODEL_URL).await.ok()?;
            store::save_bytes(MODEL_FILE, &fetched);
            fetched
        }
    };
    let parsed = tokio::task::spawn_blocking(move || crate::search::Embedder::from_bytes(bytes)).await.ok()?.ok()?;
    let arc = std::sync::Arc::new(parsed);
    *guard = Some(arc.clone());
    Some(arc)
}

fn kick_semantic(mut app: App, q: String) {
    let q_trim = q.trim().to_string();
    if q_trim.is_empty() {
        return;
    }
    crate::bg(async move {
        crate::sleep(150).await;
        if app.find.peek().trim() != q_trim {
            return;
        }
        let Some(emb) = load_embedder().await else { return };

        // Embed the user's query first so existing vectors rank immediately.
        let need_q = !search_cache().lock().unwrap().qcache.contains_key(&q_trim);
        if need_q {
            let e2 = emb.clone();
            let qt = q_trim.clone();
            if let Ok(qv) = tokio::task::spawn_blocking(move || e2.embed_query(&qt)).await {
                let mut g = search_cache().lock().unwrap();
                if g.qcache.len() >= 200
                    && let Some(first) = g.qcache.keys().next().cloned()
                {
                    g.qcache.remove(&first);
                }
                g.qcache.insert(q_trim.clone(), qv);
            }
            if app.find.peek().trim() == q_trim && !crate::away() {
                let next = *app.find_rev.peek() + 1;
                app.find_rev.set(next);
            }
        }

        // Backfill missing conversation chunks in small batches so queries never stall.
        if BACKFILLING.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        struct BackfillReset;
        impl Drop for BackfillReset {
            fn drop(&mut self) { BACKFILLING.store(false, std::sync::atomic::Ordering::SeqCst); }
        }
        let _reset = BackfillReset;
        let mut unsaved = 0u32;
        loop {
            let batch: Vec<_> = {
                let g = search_cache().lock().unwrap();
                g.vecs.missing(&g.docs).into_iter().take(6).collect()
            };
            if batch.is_empty() {
                break;
            }
            let e2 = emb.clone();
            let Ok(done) = tokio::task::spawn_blocking(move || {
                batch.into_iter().map(|p| { let v = e2.embed(&p.text); (p, v) }).collect::<Vec<_>>()
            }).await else { break };
            {
                let mut g = search_cache().lock().unwrap();
                for (p, v) in done {
                    g.vecs.put(p.id, p.seq, p.part, p.hash, &v);
                }
            }
            unsaved += 1;
            if unsaved >= 5 {
                unsaved = 0;
                let _ = tokio::task::spawn_blocking(|| {
                    let bytes = search_cache().lock().unwrap().vecs.to_bytes();
                    store::save_bytes(VECTORS_FILE, &bytes);
                }).await;
            }
            if !app.find.peek().trim().is_empty() && !crate::away() {
                let next = *app.find_rev.peek() + 1;
                app.find_rev.set(next);
            }
        }
        if unsaved > 0 {
            let _ = tokio::task::spawn_blocking(|| {
                let bytes = search_cache().lock().unwrap().vecs.to_bytes();
                store::save_bytes(VECTORS_FILE, &bytes);
            }).await;
        }
    });
}

fn query_drawer(app: App, convs: &[Meta], q: &str, recent: bool) -> Vec<(Meta, crate::search::Hit)> {
    let q_trim = q.trim();
    let (hits, needs_sem, warmed) = {
        let g = search_cache().lock().unwrap();
        if !g.loaded {
            let title_docs: Vec<crate::search::Doc> = convs
                .iter()
                .map(|m| {
                    let mut d = crate::search::Doc { id: m.id.clone(), title: m.title.clone(), updated: m.updated, messages: Vec::new(), ..Default::default() };
                    d.prepare();
                    d
                })
                .collect();
            let h = crate::search::search(q_trim, &title_docs, None, None, 60, recent, store::now());
            (h, false, false)
        } else {
            let qv = g.qcache.get(q_trim);
            let missing = g.vecs.has_missing(&g.docs);
            let h = crate::search::search(
                q_trim,
                &g.docs,
                if qv.is_some() { Some(&g.vecs) } else { None },
                qv,
                60,
                recent,
                store::now(),
            );
            (h, qv.is_none() || missing, true)
        }
    };
    if !warmed {
        warm_search_async(app);
    } else if needs_sem {
        kick_semantic(app, q_trim.to_string());
    }
    let by_id: std::collections::HashMap<&str, &Meta> = convs.iter().map(|m| (m.id.as_str(), m)).collect();
    hits.into_iter().filter_map(|h| by_id.get(h.id.as_str()).map(|&m| (m.clone(), h))).collect()
}

fn title_seq() -> &'static std::sync::Mutex<std::collections::HashMap<String, u64>> {
    static S: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, u64>>> = std::sync::OnceLock::new();
    S.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn title_tried() -> &'static std::sync::Mutex<std::collections::HashSet<String>> {
    static T: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> = std::sync::OnceLock::new();
    T.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()))
}

fn cancel_title(id: &str) {
    let mut g = title_seq().lock().unwrap();
    let e = g.entry(id.to_string()).or_insert(0);
    *e += 1;
}

fn clean_title(raw: &str) -> Option<String> {
    let (_, without_think) = split_think(raw);
    let line = without_think.lines().map(str::trim).find(|l| !l.is_empty())?;
    let stripped = line
        .strip_prefix("Title:")
        .or_else(|| line.strip_prefix("title:"))
        .unwrap_or(line)
        .trim()
        .trim_matches(|c: char| matches!(c, '"' | '\'' | '“' | '”' | '‘' | '’' | '`' | '*' | '#' | '-') || c.is_whitespace())
        .trim_end_matches('.')
        .trim();
    let count = stripped.chars().count();
    (3..=MAX_TITLE).contains(&count).then(|| stripped.to_string())
}

fn initial_title_prompt(user_text: &str, assistant_text: &str) -> String {
    let u: String = user_text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(600).collect();
    let a: String = assistant_text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(800).collect();
    format!(
        "Write a short, specific title for this conversation based on the messages below. \
         Concrete nouns, 3 to 7 words, at most 60 characters, same language as the conversation, no quotes, no trailing period. \
         Reply with the title only.\n\nUser: {u}\nAssistant: {a}"
    )
}

fn compaction_title_prompt(c: &Conv) -> String {
    let summary: String = c.compaction.as_ref().map(|x| x.summary.chars().take(5000).collect()).unwrap_or_default();
    let users: Vec<String> = c
        .messages
        .iter()
        .filter(|m| m.role == "user")
        .rev()
        .take(5)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .map(|m| {
            let line: String = msg_plain(m).split_whitespace().collect::<Vec<_>>().join(" ").chars().take(300).collect();
            format!("- {line}")
        })
        .collect();
    let last_reply: String = c
        .messages
        .iter()
        .rev()
        .find(|m| m.role == "assistant")
        .map(|m| {
            let p = msg_plain(m);
            let n = p.chars().count();
            p.chars().skip(n.saturating_sub(1200)).collect()
        })
        .unwrap_or_default();
    format!(
        "Write an updated title for this chat. Its old title was written from the first message; the chat may have grown since. \
         Form: \"<overall subject>: <current focus>\" or just the subject when that says it all.\n\
         The overall subject is what the WHOLE chat is about; take it from the old title and the summary, not from the last few messages. \
         The current focus is what it is on now, in a few words. Concrete nouns, at most 60 characters, no quotes, no trailing period. \
         If the old title still describes the chat, return it unchanged. Reply with the title only.\n\n\
         Old title: {}\n{}\nLatest user messages:\n{}\n\nLatest assistant reply (end):\n{}",
        c.title,
        if summary.is_empty() { String::new() } else { format!("\nSummary of the conversation so far:\n{summary}\n") },
        users.join("\n"),
        last_reply
    )
}

fn maybe_title(mut app: App, chat_id: &str) {
    if needs_consent() {
        return;
    }
    let c: Conv = store::load(&format!("chat-{chat_id}.json"));
    if c.id.is_empty() || c.temp || c.messages.len() < 2 {
        return;
    }
    if c.extra.get("titleSet").and_then(Value::as_bool) == Some(true) {
        return;
    }
    let Some(last) = c.messages.last() else { return };
    if last.role != "assistant" || last.error || !last.interrupted.is_empty() {
        return;
    }
    let last_text = msg_plain(last);
    if last_text.is_empty() || last.content == DECLINED || last.content.contains("cut short because your balance ran out") {
        return;
    }
    let auto_title = c.extra.get("autoTitle").and_then(Value::as_str);
    let auto_compacted = c.extra.get("autoTitleCompacted").and_then(Value::as_u64).unwrap_or(0) as usize;
    let compacted_through = c.compaction.as_ref().filter(|x| !x.summary.is_empty()).map_or(0, |x| x.through);
    let user_msgs: Vec<&Msg> = c.messages.iter().filter(|m| m.role == "user").collect();

    let needs_initial = auto_title.is_none() && user_msgs.len() == 1;
    let needs_retitle = compacted_through > auto_compacted && auto_title.is_none_or(|a| a == c.title);
    if !needs_initial && !needs_retitle {
        return;
    }
    let try_key = format!("{chat_id}:{}", if needs_retitle { format!("c{compacted_through}") } else { "init".into() });
    if !title_tried().lock().unwrap().insert(try_key) {
        return;
    }

    let prompt = if needs_retitle {
        compaction_title_prompt(&c)
    } else {
        initial_title_prompt(&msg_plain(user_msgs[0]), &last_text)
    };

    let raw_model = if !api::has_session() {
        crate::FREE_MODEL.to_string()
    } else if !last.model.is_empty() {
        last.model.clone()
    } else {
        app.settings.peek().model.clone()
    };
    let encrypted = api::has_session() && app.settings.peek().encrypted;
    // Never send a chat that already has encrypted replies out in plaintext just because the
    // global Encrypted toggle was turned off while working in another chat.
    let had_encrypted = c.messages.iter().any(|m| m.tee.iter().any(|s| s.encrypted));
    if had_encrypted && !encrypted {
        return;
    }
    let (model, max_tokens) = if let Some(base) = raw_model.strip_suffix(":thinking") {
        if app.models.peek().iter().any(|m| m.id == base && (!encrypted || m.e2ee)) {
            (base.to_string(), 80u32)
        } else {
            (raw_model, 512u32)
        }
    } else {
        (raw_model, 80u32)
    };

    let seq = {
        let mut g = title_seq().lock().unwrap();
        let e = g.entry(chat_id.to_string()).or_insert(0);
        *e += 1;
        *e
    };
    let id = chat_id.to_string();

    crate::bg(async move {
        crate::sleep(150).await;
        if title_seq().lock().unwrap().get(&id).copied() != Some(seq) {
            return;
        }
        let mut body = json!({
            "model": model,
            "stream": false,
            "max_tokens": max_tokens,
            "messages": [{"role": "user", "content": prompt}],
        });
        if encrypted {
            encrypted_reasoning(&app, &model, &mut body);
        }
        let res = if encrypted {
            api::title_encrypted(&id, &body).await
        } else {
            api::title_post(&id, &body)
                .await
                .map(|v| v["choices"][0]["message"]["content"].as_str().unwrap_or("").to_string())
        };
        let Ok(raw) = res else { return };
        if title_seq().lock().unwrap().get(&id).copied() != Some(seq) {
            return;
        }
        let Some(new_title) = clean_title(&raw) else { return };

        let mut stored: Conv = store::load(&format!("chat-{id}.json"));
        if stored.id != id || stored.extra.get("titleSet").and_then(Value::as_bool) == Some(true) {
            return;
        }
        if let Some(prev_auto) = stored.extra.get("autoTitle").and_then(Value::as_str)
            && prev_auto != stored.title
        {
            return;
        }
        stored.title = new_title.clone();
        stored.extra.insert("autoTitle".into(), json!(new_title));
        if compacted_through > 0 {
            stored.extra.insert("autoTitleCompacted".into(), json!(compacted_through));
        }
        store::save(&format!("chat-{id}.json"), &stored);

        let updated = {
            let mut list = app.convs.peek().clone();
            let mut ts = store::now();
            if let Some(m) = list.iter_mut().find(|m| m.id == id) {
                m.title = new_title.clone();
                ts = m.updated;
            }
            store::save("chats.json", &list);
            if !crate::away() {
                app.convs.set(list);
            }
            ts
        };
        if app.conv.peek().id == id && !crate::away() {
            let mut open = app.conv.write();
            open.title = new_title;
            open.extra.insert("autoTitle".into(), stored.extra["autoTitle"].clone());
            if compacted_through > 0 {
                open.extra.insert("autoTitleCompacted".into(), json!(compacted_through));
            }
        }
        search_upsert(&stored, updated, app);
        crate::sync::changed(app, &id);
    });
}

fn rename_chat(mut app: App, id: &str, title: &str) {
    let clean: String = title.trim().chars().take(120).collect();
    if clean.is_empty() {
        return;
    }
    cancel_title(id);
    let mut stored: Conv = store::load(&format!("chat-{id}.json"));
    if stored.id != id {
        return;
    }
    stored.title = clean.clone();
    stored.extra.insert("titleSet".into(), json!(true));
    stored.extra.remove("autoTitle");
    store::save(&format!("chat-{id}.json"), &stored);
    let mut ts = store::now();
    {
        let mut list = app.convs.write();
        if let Some(m) = list.iter_mut().find(|m| m.id == id) {
            m.title = clean.clone();
            ts = m.updated;
        }
        store::save("chats.json", &*list);
    }
    if app.conv.peek().id == id {
        let mut open = app.conv.write();
        open.title = clean;
        open.extra.insert("titleSet".into(), json!(true));
        open.extra.remove("autoTitle");
    }
    search_upsert(&stored, ts, app);
    crate::sync::changed(app, id);
}

/// A fresh chat, leaving any running chats streaming in the background.
fn new_chat(app: App) {
    start_new_chat(app);
}

/// Set once the app has opened on its starting model, so later plan refreshes leave the pick alone.
pub static PLAN_DEFAULT_DONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The model a conversation last used: the latest assistant reply's model, else the synced web
/// conversation's `model` field, else any earlier message's model.
pub fn conv_model(c: &Conv) -> Option<String> {
    if let Some(m) = c.messages.iter().rev().find(|m| m.role == "assistant")
        && !m.model.is_empty()
    {
        return Some(m.model.clone());
    }
    if let Some(m) = c.extra.get("model").and_then(Value::as_str).filter(|s| !s.is_empty() && !s.starts_with("local:")) {
        return Some(m.to_string());
    }
    c.messages.iter().rev().find(|m| !m.model.is_empty()).map(|m| m.model.clone())
}

/// Restores the model a saved conversation was using, when this account can still use it.
pub fn restore_conv_model(mut app: App, conv: &Conv) {
    if !api::has_session() {
        return;
    }
    let Some(id) = conv_model(conv) else { return };
    if app.models.peek().is_empty() {
        if app.settings.peek().encrypted {
            return;
        }
    } else if !usable(&app, &id) {
        return;
    }
    if app.settings.peek().model != id {
        app.settings.write().model = id;
        app.save_settings();
    }
}

/// As the web chat does on each page load: when the app starts or someone signs in, keep the open
/// conversation's model if it is still usable; otherwise open on the first usable favorite, else
/// the plan's default (Pro: GLM 5.3 Uncensored, Casual: Claude Opus). Runs once both the catalogue
/// and the plan have loaded; pay-as-you-go keeps its model.
pub fn open_on_plan_default(mut app: App) {
    use std::sync::atomic::Ordering::SeqCst;
    if app.access.peek().is_none() || app.models.peek().is_empty() || PLAN_DEFAULT_DONE.swap(true, SeqCst) {
        return;
    }
    let pick = conv_model(&app.conv.peek())
        .filter(|id| usable(&app, id))
        .or_else(|| first_usable_favorite(&app))
        .or_else(|| {
            let defaults = app.plan_defaults.peek();
            defaults.iter().find(|id| usable(&app, id)).cloned()
        });
    if let Some(id) = pick
        && app.settings.peek().model != id
    {
        app.settings.write().model = id;
        app.save_settings();
    }
}

/// Listed, can answer right now, offered on this build, not locked for the plan, and takes
/// encrypted requests while Encrypted is on.
fn usable(app: &App, id: &str) -> bool {
    let settings = app.settings.peek();
    let frontier = app.frontier.peek();
    let uncensored = app.uncensored.peek();
    app.models.peek().iter().any(|m| m.id == id && m.available && offered(m, &uncensored) && (!settings.encrypted || m.e2ee))
        && needs_plan(id, *app.access.peek(), &frontier, &uncensored).is_none()
}

/// The model new chats start on: the first favorite that is listed, offered on this build, not
/// locked for the plan, and takes encrypted requests while Encrypted is on. A favorite that can't
/// be used is skipped for the next one down. Guests chat with the guest model, so none.
fn first_usable_favorite(app: &App) -> Option<String> {
    if !api::has_session() {
        return None;
    }
    let favorites = app.settings.peek().favorites.clone();
    favorites.into_iter().find(|id| usable(app, id))
}

fn start_new_chat(mut app: App) {
    stash_current_temp(app);
    if let Some(id) = first_usable_favorite(&app)
        && app.settings.peek().model != id
    {
        app.settings.write().model = id;
        app.save_settings();
    }
    // A new chat stays temporary while Temp is on, as on the web.
    let temp = app.conv.peek().temp;
    app.conv.set(Conv { temp, ..Conv::new() });
    app.sync_working();
}

fn open_chat(mut app: App, id: &str, jump: Option<crate::search::Hit>) {
    stash_current_temp(app);
    let conv = if let Some(t) = app.temp_convs.write().remove(id) {
        t
    } else {
        Conv::load(id)
    };
    if !conv.temp || !conv.messages.is_empty() {
        restore_conv_model(app, &conv);
    }
    app.conv.set(conv);
    app.sync_working();
    if let Some(h) = &jump {
        let idx = h.msg_idx.map_or(-1i64, |i| i as i64);
        let find_js = serde_json::to_string(&h.find).unwrap_or_else(|_| "\"\"".into());
        if idx >= 0 || !h.find.is_empty() {
            js(&format!("window.obsJump && obsJump({idx}, {find_js})"));
        }
    }
}

/// Temp on: a fresh chat that is never saved. Temp off: a fresh, ordinary chat.
/// Encrypted on: end-to-end encrypted chat with TEE models, each answer checked on the phone; the
/// picker lists only those models, the model switches to one if it has to, and server-run tools
/// are off (Code stays: it runs on the phone, its calls inside the encrypted text).
fn toggle_encrypted(mut app: App) {
    if !api::has_session() {
        return app.say("Sign in for encrypted chat");
    }
    let on = !app.settings.peek().encrypted;
    if on {
        let model = app.settings.peek().model.clone();
        let ok = app.models.peek().iter().any(|m| m.id == model && m.e2ee);
        if !ok {
            let Some(pick) = crate::tee::pick_model(&app) else { return app.say("No model takes encrypted chats right now") };
            app.settings.write().model = pick;
        }
    }
    app.settings.write().encrypted = on;
    app.save_settings();
    app.say(if on { "Encrypted on: end to end" } else { "Encrypted off" });
}

/// An encrypted request's `reasoning_effort`, as the server adds it to a plain one: the enclave gets
/// an encrypted request exactly as sent, so it goes in here.
fn encrypted_reasoning(app: &App, model: &str, body: &mut Value) {
    if model.ends_with(":thinking") {
        body["reasoning_effort"] = json!("medium");
    } else if app.models.peek().iter().any(|m| m.id == format!("{model}:thinking")) {
        body["reasoning_effort"] = json!("none");
    }
}

fn toggle_temp(mut app: App) {
    let temp = !app.conv.peek().temp;
    start_new_chat(app);
    app.conv.write().temp = temp;
}

/// Deletes every chat and the chat settings from the phone. The session and the wallet
/// (vouchers not yet added to the balance, which are money) stay.
fn wipe(mut app: App) {
    stop_all(app);
    app.temp_convs.write().clear();
    crate::sync::begin_wipe();
    if let Ok(dir) = std::fs::read_dir(store::dir()) {
        for e in dir.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with("chat-") && name.ends_with(".json") {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    store::remove("chats.json");
    store::remove("settings.json");
    title_seq().lock().unwrap().clear();
    title_tried().lock().unwrap().clear();
    search_wipe(app);
    // The synced copy goes too, or the chats would come straight back.
    bg(crate::sync::wipe());
    app.convs.set(vec![]);
    app.conv.set(Conv::new());
    app.settings.set(crate::Settings::default());
    app.overlay.set(Overlay::None);
    app.sync_working();
    app.say("Chats and settings deleted from this phone");
}

fn delete(mut app: App, id: &str) {
    if let Some(run) = app.runs.write().remove(id) {
        run.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        api::cancel_chat(id);
    }
    app.set_waiting(id, false);
    forget_pending(id);
    api::forget_thread(id);
    let was_temp = app.temp_convs.write().remove(id).is_some()
        || (app.conv.peek().id == id && app.conv.peek().temp);
    if !was_temp {
        cancel_title(id);
        store::remove(&format!("chat-{id}.json"));
        search_remove(id, app);
        let mut list = app.convs.write();
        list.retain(|m| m.id != id);
        store::save("chats.json", &*list);
        drop(list);
        crate::sync::deleted(app, id);
    }
    if app.conv.peek().id == id {
        app.conv.set(Conv::new());
    }
    app.sync_working();
}

/// `<think>…</think>` at the start of an answer is reasoning some models put inline.
fn split_think(s: &str) -> (&str, &str) {
    let t = s.trim_start();
    if let Some(rest) = t.strip_prefix("<think>") {
        return match rest.split_once("</think>") { Some((th, ans)) => (th, ans.trim_start()), None => (rest, "") };
    }
    ("", s)
}

/// An answer without any inline reasoning.
pub(crate) fn answer_text(s: &str) -> String { split_think(s).1.trim().to_string() }

/// Some providers stream whole snapshots instead of deltas, and some repeat a chunk.
pub(crate) fn merge(cur: &mut String, inc: &str) {
    if inc.is_empty() || cur.ends_with(inc) && !cur.is_empty() {
        return;
    }
    if !cur.is_empty() && inc.starts_with(cur.as_str()) {
        *cur = inc.to_string()
    } else {
        cur.push_str(inc)
    }
}

/// Fragments of one reasoning block share an `index`; their text is joined, late fields filled in.
pub(crate) fn merge_details(acc: &mut Vec<Value>, inc: &Value) {
    for item in inc.as_array().into_iter().flatten() {
        let Some(obj) = item.as_object() else { continue };
        let target = match item["index"].as_i64() {
            Some(i) => acc.iter_mut().position(|d| d["index"].as_i64() == Some(i)),
            None => acc.last().filter(|l| l["index"].is_null() && l["type"] == item["type"]).map(|_| acc.len() - 1),
        };
        let Some(t) = target else { acc.push(item.clone()); continue };
        for (k, v) in obj {
            if v.is_null() {
                continue;
            }
            match (k.as_str(), v.as_str()) {
                ("text" | "summary" | "data", Some(s)) => { let old = acc[t][k].as_str().unwrap_or("").to_string(); acc[t][k] = json!(old + s) }
                _ => acc[t][k] = v.clone(),
            }
        }
    }
}

/// The history as the API wants it: text plus image parts for user turns, the clean answer for
/// assistant turns, and reasoning_details only when it's the same model (signed reasoning isn't portable).
/// A Code Mode answer replays its tool turns when the request offers tools (`tools`), and is
/// otherwise flattened into text: its code, what the code printed, and the answer.
pub(crate) fn wire(msgs: &[Msg], model: &str, tools: bool) -> Vec<Value> {
    msgs.iter().filter(|m| !m.error).flat_map(|m| {
        if m.role == "user" {
            let text = crate::files::for_model(&m.content, &m.files);
            if m.images.is_empty() {
                return vec![json!({"role": "user", "content": text})];
            }
            let mut parts = vec![json!({"type": "text", "text": text})];
            parts.extend(m.images.iter().map(|u| json!({"type": "image_url", "image_url": {"url": u}})));
            return vec![json!({"role": "user", "content": parts})];
        }
        let answer = split_think(&m.content).1.trim().to_string();
        if !m.trace.is_empty() && tools {
            let mut out: Vec<Value> = sound_trace(&m.trace).into_iter().map(|mut t| {
                if m.model != model && let Some(o) = t.as_object_mut() { o.remove("reasoning_details"); }
                t
            }).collect();
            if !answer.is_empty() {
                out.push(json!({"role": "assistant", "content": answer}));
            }
            return out;
        }
        let mut text = String::new();
        for r in &m.runs {
            if r.direct {
                text.push_str(&r.tools.iter().map(|u| format!("- {} {}\n", u.name, u.detail)).collect::<String>());
                continue;
            }
            text.push_str(&format!("```{}\n{}\n```\n", r.language, r.code));
            let o = r.output.trim();
            if !o.is_empty() { text.push_str(&format!("Output:\n```\n{}\n```\n", o.chars().take(2000).collect::<String>())) }
        }
        text.push_str(&answer);
        let mut v = json!({"role": "assistant", "content": text.trim()});
        if m.model == model && !m.details.is_empty() && m.runs.is_empty() {
            v["reasoning_details"] = json!(m.details);
        }
        vec![v]
    }).collect()
}

/// A conversation as the model is sent it: the summary, if there is one, then what came after it.
/// A user message always follows the acknowledgment, since strict providers refuse two assistant
/// messages in a row.
pub(crate) fn api_history(c: &Conv, model: &str, tools: bool) -> Vec<Value> {
    let Some(k) = c.compaction.as_ref().filter(|k| k.through <= c.messages.len()) else {
        return wire(&c.messages, model, tools);
    };
    let rest = wire(&c.messages[k.through..], model, tools);
    let mut out = vec![
        json!({"role": "user", "content": format!("Summary of the conversation so far:\n\n{}", k.summary)}),
        json!({"role": "assistant", "content": "Understood. Continuing."}),
    ];
    if rest.first().is_none_or(|m| m["role"] != "user") {
        out.push(json!({"role": "user", "content": "Continue."}));
    }
    out.extend(rest);
    out
}

/// Every tool call in a trace with its result: a trace saved in the middle of a run has a call
/// with none, and the API refuses that.
pub(crate) fn sound_trace(trace: &[Value]) -> Vec<Value> {
    let mut out: Vec<Value> = vec![];
    let mut open: Vec<Value> = vec![];
    for t in trace {
        if t["role"] == "tool" {
            let id = t["tool_call_id"].clone();
            open.retain(|o| *o != id);
        } else {
            out.extend(open.drain(..).map(|id| json!({"role": "tool", "tool_call_id": id, "content": "This run was cut off before it finished. Its result is unknown."})));
            open = t["tool_calls"].as_array().into_iter().flatten().map(|c| c["id"].clone()).collect();
        }
        out.push(t.clone());
    }
    out.extend(open.drain(..).map(|id| json!({"role": "tool", "tool_call_id": id, "content": "This run was cut off before it finished. Its result is unknown."})));
    out
}

/// A reply cut to what its private session had left says so.
fn balance_ended(chat_id: &str, msg: &mut Msg) {
    api::note_for(chat_id, api::Refusal::TopUp);
    if !msg.content.is_empty() { msg.content.push_str("\n\n") }
    msg.content.push_str("*This reply was cut short because your balance ran out. Add funds to keep chatting.*");
}

/// What one streamed completion asked for besides its text.
pub(crate) struct Step {
    pub tool_calls: Vec<Value>,
    pub details: Vec<Value>,
    /// The stream ended without finishing: the text is partial and any tool calls are dropped.
    pub cut: bool,
    /// Tokens this step used (prompt + completion), if the server said.
    pub tokens: Option<u64>,
    pub cost: f64,
    /// The model refused (finish_reason content_filter or refusal).
    pub refused: bool,
    /// An encrypted step that ended whole: what checking its receipt needs.
    pub checked: Option<Checked>,
}

/// A Code Mode step in an encrypted chat: sealed with the chat's tool-call tag, from chat `chat`.
pub(crate) struct Enc<'a> {
    pub tools: &'a obscurify_tee_verify::tooltext::ToolText,
    pub chat: &'a str,
}

/// Streams one completion into `msg` (content and reasoning), calling `show` as it grows. Returns
/// the tool calls it made (OpenAI shape) and its reasoning_details. `follow` reads a background
/// reply the server is holding instead of asking.
pub(crate) async fn stream(chat_id: &str, body: &Value, msg: &mut Msg, stop: &(dyn Fn() -> bool + Sync), show: &mut impl FnMut(&Msg), follow: Option<String>) -> Result<Step, String> {
    stream_noting(chat_id, body, msg, stop, show, follow, &mut |_: &Option<String>, _: Option<&api::Sealed>| {}, None).await
}

/// `stream`, telling `note` the background reply's id (and an encrypted one's key) as soon as it's
/// known. `enc`: sealed for the enclave, the tool calls read out of the decrypted text (ToolText).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn stream_noting(chat_id: &str, body: &Value, msg: &mut Msg, stop: &(dyn Fn() -> bool + Sync), show: &mut impl FnMut(&Msg), follow: Option<String>, note: &mut impl FnMut(&Option<String>, Option<&api::Sealed>), enc: Option<Enc<'_>>) -> Result<Step, String> {
    let mut resp = match (follow, &enc) {
        // A held reply is read with the key kept for it, if it was encrypted.
        (Some(id), _) => match pending_sealed(&id) {
            Some(sealed) => api::follow_encrypted(chat_id, &id, &sealed).await?,
            None => api::follow(chat_id, &id).await?,
        },
        (None, Some(e)) => api::chat_encrypted(body, Some(e.tools), e.chat, stop).await?,
        (None, None) => api::chat(chat_id, body, stop).await?,
    };
    note(&resp.id, resp.sealed.as_ref());
    // The text shown is what the parser passes on: never a tagged call.
    let mut parser = enc.as_ref().map(|e| e.tools.parser());
    let mut buf: Vec<u8> = vec![];
    let mut calls: Vec<Value> = vec![];
    let mut details: Vec<Value> = vec![];
    let mut got_any = false;
    let mut finished = false;
    let mut at_length = false;
    let mut tokens = None;
    let mut cost = 0.0;
    let mut refused = false;
    let mut suggest = None;
    let mut dirty = false;
    let mut drawn = 0i64;
    'read: while let Some(chunk) = resp.next(stop).await {
        if stop() { finished = true; break }
        let chunk = match chunk { Ok(c) => c, Err(e) => { if !got_any { return Err(e) } break } };
        buf.extend_from_slice(&chunk);
        while let Some(nl) = buf.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = buf.drain(..=nl).collect();
            let line = String::from_utf8_lossy(&line);
            let Some(data) = line.trim().strip_prefix("data:") else { continue };
            let data = data.trim();
            if data == "[DONE]" { finished = true; break 'read }
            let Ok(v) = serde_json::from_str::<Value>(data) else { continue };
            if v["choices"][0]["finish_reason"].is_string() { finished = true }
            at_length |= v["choices"][0]["finish_reason"] == "length";
            refused |= refusal(&v);
            if let Some(s) = suggestion(&v) { suggest = Some(s) }
            if v["usage"].is_object() {
                tokens = Some(v["usage"]["prompt_tokens"].as_u64().unwrap_or(0) + v["usage"]["completion_tokens"].as_u64().unwrap_or(0));
                cost = v["usage"]["cost"].as_f64().unwrap_or(0.0);
            }
            if !v["error"].is_null() {
                return Err(v["error"]["message"].as_str().or(v["error"].as_str()).unwrap_or("The model returned an error").to_string());
            }
            let d = &v["choices"][0]["delta"];
            if let Some(s) = d["content"].as_str() {
                match parser.as_mut() { Some(p) => msg.content.push_str(&p.push(s)), None => merge(&mut msg.content, s) }
                got_any = true
            }
            if let Some(s) = reasoning(d) { merge(&mut msg.reasoning, s); got_any = true }
            if d["reasoning_details"].is_array() { merge_details(&mut details, &d["reasoning_details"]) }
            for tc in d["tool_calls"].as_array().into_iter().flatten() {
                got_any = true;
                let i = tc["index"].as_u64().map(|i| i as usize).unwrap_or(calls.len());
                while calls.len() <= i { calls.push(json!({"id": "", "type": "function", "function": {"name": "", "arguments": ""}})) }
                let c = &mut calls[i];
                if let Some(id) = tc["id"].as_str() { c["id"] = json!(id) }
                if let Some(n) = tc["function"]["name"].as_str() { c["function"]["name"] = json!(n) }
                if let Some(a) = tc["function"]["arguments"].as_str() {
                    let old = c["function"]["arguments"].as_str().unwrap_or("").to_string();
                    c["function"]["arguments"] = json!(old + a);
                }
            }
            dirty = true;
        }
        if dirty && (drawn == 0 || store::now() - drawn > 60) {
            dirty = false;
            drawn = store::now();
            show(msg);
        }
    }
    if dirty {
        show(msg);
    }
    for (i, c) in calls.iter_mut().enumerate() {
        if c["id"].as_str().unwrap_or("").is_empty() { c["id"] = json!(format!("call_{}_{i}", store::now())) }
    }
    if let Some(p) = parser {
        let end = p.finish();
        msg.content.push_str(&end.text);
        let stamp = store::now();
        calls = end.calls.into_iter().enumerate().map(|(i, c)| json!({
            "id": format!("call_{stamp}_{i}"), "type": "function",
            "function": {"name": c.name, "arguments": c.arguments.to_string()},
        })).collect();
    }
    if !finished {
        calls.clear();
    }
    if at_length && calls.is_empty() && resp.rest { balance_ended(chat_id, msg) }
    msg.suggest = if refused { suggest } else { None };
    let checked = match (finished, resp.sealed.take(), resp.receipt.take()) {
        (true, Some(sealed), Some(receipt)) => Some((receipt, resp.route.take(), std::mem::take(&mut resp.raw), sealed)),
        _ => None,
    };
    Ok(Step { tool_calls: calls, details, cut: !finished, tokens, cost, refused, checked })
}

/// Reasoning text in a delta: `reasoning`, or `reasoning_content` as TEE gateways send it.
pub(crate) fn reasoning(d: &Value) -> Option<&str> { d["reasoning"].as_str().or(d["reasoning_content"].as_str()) }

/// A finished encrypted reply to check: its receipt, route, bytes, and what checking needs.
pub(crate) type Checked = (String, Option<String>, Vec<u8>, api::Sealed);

/// Asks for the next answer in the open chat and streams it into `runs[chat_id]`.
fn run(mut app: App) {
    if !api::has_session() {
        app.settings.write().model = crate::FREE_MODEL.into();
    }
    keep_offered(app);
    let chat_id = app.conv.peek().id.clone();
    let model = app.settings.peek().model.clone();
    run_for(app, chat_id, model, None);
}

/// Starts a background reply for `chat_id` (optionally resuming a server-held `follow` reply).
fn run_for(mut app: App, chat_id: String, model: String, follow: Option<String>) {
    if app.runs.peek().contains_key(&chat_id) {
        return;
    }
    api::take_refusal_for(&chat_id);
    if follow.is_none() && crate::code::active(&app, &model) {
        return crate::code::turn_following(app, Some(chat_id), Some(model), None, None);
    }
    let is_temp = read_conv(app, &chat_id).is_some_and(|c| c.temp);
    // Web search follows the Tools switch, as on the web: no switch of its own. None when encrypted.
    let encrypted = api::has_session() && app.settings.peek().encrypted;
    let web_search = api::has_session() && app.settings.peek().tools && !encrypted;
    let follow_sealed = follow.as_ref().and_then(|id| pending_sealed(id));
    let stop_flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let first = Msg { role: "assistant".into(), model: model.clone(), ..Default::default() };
    app.runs.write().insert(chat_id.clone(), crate::LiveRun { msg: first.clone(), stop: stop_flag.clone(), code: false });
    app.sync_working();
    bg(async move {
        let stop = move || stop_flag.load(std::sync::atomic::Ordering::SeqCst);
        let context = app.models.peek().iter().find(|m| m.id == model).map(|m| m.context).filter(|c| *c > 0).unwrap_or(crate::code::DEFAULT_CONTEXT);
        let mut resent = false;
        let mut compacted = false;
        let mut msg = first;
        let mut follow = follow;
        let mut checked: Option<Checked> = None;
        let mut cost = 0.0;
        loop {
            let force = resent;
            let mut shown = msg.clone();
            let summarized = if follow.is_some() || encrypted {
                Ok(false)
            } else {
                crate::compact::if_needed(app, &chat_id, &model, context, force, &stop, &mut |note: String| {
                    shown.content = note;
                    if !crate::backgrounded() { update_live(app, &chat_id, shown.clone()); }
                }).await
            };
            match summarized {
                Ok(done) => compacted |= done,
                Err(e) => {
                    msg.error = true;
                    msg.content = format!("Couldn’t summarize the earlier messages to fit the model’s context: {e}");
                    break;
                }
            }
            if compacted && let Some(c) = read_conv(app, &chat_id) {
                save_conv(app, &c, true);
            }
            let fresh = Msg { role: "assistant".into(), model: model.clone(), compacted, ..Default::default() };
            let started = fresh.clone();
            if !crate::backgrounded() { update_live(app, &chat_id, fresh.clone()); }
            let mut overflow = false;
            let Some(conv_now) = read_conv(app, &chat_id) else {
                break;
            };
            let mut body = json!({"model": model, "messages": api_history(&conv_now, &model, false), "stream": true});
            if crate::private::on() {
                body["stream_options"] = json!({"include_usage": true});
            }
            if web_search {
                body["web_search"] = json!(true);
            }
            if encrypted {
                encrypted_reasoning(&app, &model, &mut body);
            }
            msg = started;
            let mut delay = 1000;
            let mut waits = 0;
            let following = follow.take();
            let first = loop {
                let asked = match (&following, &follow_sealed) {
                    (Some(id), Some(sealed)) => api::follow_encrypted(&chat_id, id, sealed).await,
                    (Some(id), None) => api::follow(&chat_id, id).await,
                    (None, _) if encrypted => api::chat_encrypted(&body, None, &chat_id, &stop).await,
                    (None, _) => api::chat(&chat_id, &body, &stop).await,
                };
                match asked {
                    Err(e) if (e == api::OFFLINE || e == api::UNAVAILABLE) && !stop()
                        && crate::code::wait_again(app, &chat_id, &mut delay, &mut waits, e == api::OFFLINE, &stop).await => {}
                    other => { app.set_waiting(&chat_id, false); break other }
                }
            };
            match first {
                Err(e) => { msg.error = true; msg.content = e; }
                Ok(mut resp) => {
                    remember_sealed(&chat_id, is_temp, &resp.id, &model, false, resp.sealed.clone());
                    let mut buf: Vec<u8> = vec![];
                    let mut drawn = 0i64;
                    let mut ended = false;
                    let mut refused = false;
                    let mut at_length = false;
                    'read: while let Some(chunk) = resp.next(&stop).await {
                        if stop() { break }
                        let chunk = match chunk { Ok(c) => c, Err(e) => { if msg.content.is_empty() { msg.error = true; msg.content = e } break } };
                        buf.extend_from_slice(&chunk);
                        while let Some(nl) = buf.iter().position(|b| *b == b'\n') {
                            let line: Vec<u8> = buf.drain(..=nl).collect();
                            let line = String::from_utf8_lossy(&line);
                            let Some(data) = line.trim().strip_prefix("data:") else { continue };
                            let data = data.trim();
                            if data == "[DONE]" { ended = true; break 'read }
                            let Ok(v) = serde_json::from_str::<Value>(data) else { continue };
                            refused |= refusal(&v);
                            at_length |= v["choices"][0]["finish_reason"] == "length";
                            cost += v["usage"]["cost"].as_f64().unwrap_or(0.0);
                            if let Some(s) = suggestion(&v) { msg.suggest = Some(s) }
                            if !v["error"].is_null() {
                                api::note_refusal_for(&chat_id, 0, &v);
                                let e = v["error"]["message"].as_str().or(v["error"].as_str()).unwrap_or("The model returned an error");
                                if !resent && msg.content.is_empty() && crate::code::too_long(&e.to_lowercase()) {
                                    overflow = true;
                                    break 'read;
                                }
                                msg.error = true;
                                msg.content = if msg.content.is_empty() { e.to_string() } else { format!("{}\n\n{e}", msg.content) };
                                continue;
                            }
                            let d = &v["choices"][0]["delta"];
                            if let Some(s) = d["content"].as_str() { merge(&mut msg.content, s) }
                            if let Some(s) = reasoning(d) { merge(&mut msg.reasoning, s) }
                            if d["reasoning_details"].is_array() { merge_details(&mut msg.details, &d["reasoning_details"]) }
                            let ws = &d["web_search"];
                            if let Some(q) = ws["query"].as_str() {
                                let s = Search { query: q.into(), status: ws["status"].as_str().unwrap_or("").into(), results: ws["results"].as_str().or(ws["error"].as_str()).unwrap_or("").into() };
                                match msg.searches.iter_mut().find(|x| x.query == q) { Some(x) => *x = s, None => msg.searches.push(s) }
                            }
                        }
                        if (drawn == 0 || store::now() - drawn > 60) && !crate::backgrounded() {
                            drawn = store::now();
                            update_live(app, &chat_id, msg.clone());
                        }
                    }
                    if refused && !msg.error && msg.content.trim().is_empty() { msg.content = DECLINED.into() }
                    if !refused || msg.error { msg.suggest = None }
                    if at_length && resp.rest && !msg.error { balance_ended(&chat_id, &mut msg) }
                    if !overflow && msg.content.is_empty() && msg.reasoning.is_empty() && !stop() {
                        msg.error = true;
                        msg.content = "No answer came back. Try again or pick another model.".into();
                    }
                    if ended && !msg.error && !stop() && let Some(sealed) = resp.sealed.take() && let Some(r) = resp.receipt.take() {
                        msg.tee.push(crate::tee::Step { receipt: r.clone(), encrypted: true, ..Default::default() });
                        checked = Some((r, resp.route.take(), std::mem::take(&mut resp.raw), sealed));
                    }
                }
            }
            if overflow {
                resent = true;
                continue;
            }
            break;
        }
        let still_active = app.runs.write().remove(&chat_id).is_some();
        app.set_waiting(&chat_id, false);
        forget_pending(&chat_id);
        app.sync_working();
        if !still_active {
            return;
        }
        if !msg.content.is_empty() || !msg.reasoning.is_empty() {
            if let Some(updated) = mutate_conv(app, &chat_id, |c| {
                c.messages.push(msg);
            }) {
                save_conv(app, &updated, false);
            }
        } else if let Some(c) = read_conv(app, &chat_id) {
            save_conv(app, &c, false);
        }
        if let Some((receipt, route, raw, sealed)) = checked {
            crate::tee::check(app, chat_id.clone(), model, receipt, route, raw, sealed);
        }
        app.after_reply_for(&chat_id, cost, false);
    });
}

/// The iPhone app asks once, before the first message reaches a model, whether chats may be sent to
/// AI model providers (App Store guideline 5.1.2(i)). Agreeing is kept here.
pub const AI_CONSENT: &str = "ai-consent.json";
/// A request was stopped for want of it: the sheet opens wherever the chat is.
pub static ASK_CONSENT: GlobalSignal<bool> = Signal::global(|| false);
pub const NEEDS_CONSENT: &str = "Nothing was sent: agree to sending your chats to AI model providers first.";

/// Nothing may go to a model yet (`api::chat` and the summaries check it too).
pub fn needs_consent() -> bool { crate::IOS && !store::load::<bool>(AI_CONSENT) }

fn send(mut app: App, text: String) {
    let chat_id = app.conv.peek().id.clone();
    if app.runs.peek().contains_key(&chat_id) || (text.trim().is_empty() && app.attach.peek().is_empty() && app.docs.peek().is_empty()) {
        return;
    }
    let images = std::mem::take(&mut *app.attach.write());
    let files = std::mem::take(&mut *app.docs.write());
    {
        let mut c = app.conv.write();
        cancel_title(&c.id);
        if c.title.is_empty() {
            c.title = text.trim().chars().take(60).collect();
            if c.title.is_empty() { c.title = files.first().map_or("Image".into(), |f| f.name.clone()) }
        }
        c.messages.push(Msg { role: "user".into(), content: text.trim().to_string(), images, files, ..Default::default() });
    }
    save(app);
    run(app);
}

/// The suggestion under reply `i` taken: its model is chosen and asked the newest question again,
/// as a new message.
fn ask_instead(mut app: App, i: usize, model: &str) {
    let chat_id = app.conv.peek().id.clone();
    if app.runs.peek().contains_key(&chat_id) { return }
    let text = {
        let mut c = app.conv.write();
        if let Some(m) = c.messages.get_mut(i) { m.suggest = None }
        c.messages.iter().rev().find(|m| m.role == "user").map(|m| m.content.clone()).unwrap_or_default()
    };
    app.settings.write().model = model.to_string();
    app.save_settings();
    if text.trim().is_empty() { return }
    app.conv.write().messages.push(Msg { role: "user".into(), content: text, ..Default::default() });
    save(app);
    run(app);
}

/// Bare http(s) addresses in a piece of text: (start, end) byte ranges. Ends at a space or `<`, and
/// drops trailing punctuation (a `)` only when the address has more `)` than `(`).
fn bare_urls(t: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(i) = t[from..].find("http").map(|i| i + from) {
        let rest = &t[i..];
        let scheme = if rest.starts_with("https://") { 8 } else if rest.starts_with("http://") { 7 } else { 0 };
        let word_start = i == 0 || !t[..i].chars().next_back().is_some_and(|c| c.is_alphanumeric());
        if scheme == 0 || !word_start { from = i + 4; continue }
        let mut end = i + rest.find(|c: char| c.is_whitespace() || c == '<' || c == '>' || c == '"').unwrap_or(rest.len());
        while end > i + scheme {
            let c = t[..end].chars().next_back().unwrap();
            let open = |s: &str| s.matches('(').count() < s.matches(')').count();
            if ".,;:!?'*_".contains(c) || (c == ')' && open(&t[i..end])) { end -= c.len_utf8() } else { break }
        }
        if end > i + scheme { out.push((i, end)) }
        from = end.max(i + 4);
    }
    out
}

/// Math, as on the web chat (chat-markdown.js): TeX between $...$, $$...$$, \(...\) and \[...\] is
/// lifted out before markdown (never from code) and comes back as a plain-text span that KaTeX
/// typesets in the WebView. `$x$` counts only when it can't be money: no space just inside either
/// `$`, no digit right after the closing one, one line ("costs $5 and $10" stays text).
const MATH_TOKEN: &str = "OBSCURIFYMATH";

fn protect_math(s: &str) -> (String, Vec<(String, bool)>) {
    let b = s.as_bytes();
    let (mut out, mut math) = (String::with_capacity(s.len()), Vec::new());
    let (mut i, mut copied) = (0, 0);
    let find = |from: usize, pat: &str| s.get(from..).and_then(|t| t.find(pat)).map(|k| from + k);
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    while i < b.len() {
        let rest = &s[i..];
        // Code: fenced blocks to their end (or the end of a streaming reply), and spans.
        if rest.starts_with("```") || rest.starts_with("~~~") {
            i = find(i + 3, &rest[..3]).map_or(b.len(), |k| k + 3);
            continue;
        }
        if b[i] == b'`' {
            let n = rest.bytes().take_while(|&c| c == b'`').count();
            let ticks = &rest[..n];
            let mut j = i + n;
            i += n;
            while let Some(k) = find(j, ticks) {
                let run = s[k..].bytes().take_while(|&c| c == b'`').count();
                if run == n { i = k + n; break; }
                j = k + run;
            }
            continue;
        }
        let mut found: Option<(usize, usize, bool)> = None; // (tex start, tex end, display); end of match follows
        let mut end = 0;
        if rest.starts_with("$$") && (i == 0 || b[i - 1] != b'\\') {
            if let Some(k) = find(i + 2, "$$") { found = Some((i + 2, k, true)); end = k + 2; }
        } else if rest.starts_with("\\[") {
            if let Some(k) = find(i + 2, "\\]") { found = Some((i + 2, k, true)); end = k + 2; }
        } else if rest.starts_with("\\(") {
            if let Some(k) = find(i + 2, "\\)") { found = Some((i + 2, k, false)); end = k + 2; }
        } else if b[i] == b'\\' {
            // An escaped character (\$ among them), whole: it may be more than one byte.
            i += 1 + s[i + 1..].chars().next().map_or(0, char::len_utf8);
            continue;
        } else if b[i] == b'$' && (i == 0 || !(b[i - 1] == b'\\' || b[i - 1] == b'$' || word(b[i - 1])))
            && b.get(i + 1).is_some_and(|&c| !c.is_ascii_whitespace() && c != b'$')
        {
            let mut k = i + 1;
            while k < b.len() && b[k] != b'$' && b[k] != b'\n' {
                k += if b[k] == b'\\' { 2 } else { 1 };
            }
            if k < b.len() && b[k] == b'$' && !b[k - 1].is_ascii_whitespace() && b[k - 1] != b'\\'
                && !b.get(k + 1).is_some_and(|&c| c.is_ascii_digit() || c == b'$')
            {
                found = Some((i + 1, k, false));
                end = k + 1;
            }
        }
        match found {
            Some((a, z, display)) if !s[a..z].trim().is_empty() => {
                out.push_str(&s[copied..i]);
                let token = format!("@@{MATH_TOKEN}{}@@", math.len());
                out.push_str(&if display { format!("\n\n{token}\n\n") } else { token });
                math.push((s[a..z].trim().to_string(), display));
                i = end;
                copied = end;
            }
            _ => i += rest.chars().next().map_or(1, char::len_utf8),
        }
    }
    out.push_str(&s[copied.min(s.len())..]);
    (out, math)
}

fn restore_math(mut html: String, math: &[(String, bool)]) -> String {
    for (n, (tex, display)) in math.iter().enumerate() {
        let tex = tex.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
        let span = format!(r#"<span class="math-tex{}">{tex}</span>"#, if *display { " math-display" } else { "" });
        let token = format!("@@{MATH_TOKEN}{n}@@");
        html = html.replace(&format!("<p>{token}</p>"), &span).replace(&token, &span);
    }
    html
}

/// Markdown to HTML, a single line break kept, with raw HTML shown as text, only http(s)/mailto links,
/// bare addresses made into links, and images turned into links (a model's image would load from a
/// third party and reveal the phone's IP).
pub fn md(s: &str) -> String {
    let (s, math) = protect_math(s);
    restore_math(md_html(&s), &math)
}

fn md_html<'a>(s: &'a str) -> String {
    use pulldown_cmark::{CowStr, Event, LinkType, Options, Parser, Tag, TagEnd, TextMergeStream, html};
    let safe = |u: &CowStr| { let l = u.to_lowercase(); l.starts_with("https://") || l.starts_with("http://") || l.starts_with("mailto:") };
    let opts = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    // Text inside a link or a code block stays as it is.
    let (mut in_link, mut in_code) = (0, false);
    let link = move |ev: Event<'a>| -> Vec<Event<'a>> {
        match &ev {
            Event::Start(Tag::Link { .. }) => in_link += 1,
            Event::End(TagEnd::Link) => in_link -= 1,
            Event::Start(Tag::CodeBlock(_)) => in_code = true,
            Event::End(TagEnd::CodeBlock) => in_code = false,
            Event::Text(t) if in_link == 0 && !in_code => {
                let urls = bare_urls(t);
                if urls.is_empty() { return vec![ev] }
                let (t, mut out, mut at) = (t.to_string(), Vec::new(), 0);
                for (a, b) in urls {
                    if a > at { out.push(Event::Text(CowStr::from(t[at..a].to_string()))) }
                    let url = CowStr::from(t[a..b].to_string());
                    out.push(Event::Start(Tag::Link { link_type: LinkType::Autolink, dest_url: url.clone(), title: "".into(), id: "".into() }));
                    out.push(Event::Text(url));
                    out.push(Event::End(TagEnd::Link));
                    at = b;
                }
                if at < t.len() { out.push(Event::Text(CowStr::from(t[at..].to_string()))) }
                return out;
            }
            _ => {}
        }
        vec![ev]
    };
    let events = Parser::new_ext(s, opts).map(|ev| match ev {
        Event::Html(h) | Event::InlineHtml(h) => Event::Text(h),
        Event::Start(Tag::Link { link_type, dest_url, title, id }) => {
            let dest_url = if safe(&dest_url) { dest_url } else { CowStr::from("") };
            Event::Start(Tag::Link { link_type, dest_url, title, id })
        }
        Event::Start(Tag::Image { link_type, dest_url, title, id }) => {
            let dest_url = if safe(&dest_url) { dest_url } else { CowStr::from("") };
            Event::Start(Tag::Link { link_type, dest_url, title, id })
        }
        Event::End(TagEnd::Image) => Event::End(TagEnd::Link),
        // A line under another stays under it (poems, addresses, line-by-line answers), as on the web.
        Event::SoftBreak => Event::HardBreak,
        e => e,
    });
    // The parser splits text at `_` and `*`; join it again so an address is one piece.
    let events = TextMergeStream::new(events).flat_map(link);
    let mut out = String::new();
    html::push_html(&mut out, events);
    out
}

fn glob(id: &str, pat: &str) -> bool {
    let pat = pat.trim();
    if !pat.contains('*') {
        return id == pat;
    }
    let parts: Vec<&str> = pat.split('*').collect();
    let mut rest = id;
    for (i, p) in parts.iter().enumerate() {
        if p.is_empty() { continue }
        if i == 0 {
            let Some(r) = rest.strip_prefix(p) else { return false };
            rest = r;
        } else if i == parts.len() - 1 {
            return rest.ends_with(p);
        } else {
            let Some(at) = rest.find(p) else { return false };
            rest = &rest[at + p.len()..];
        }
    }
    true
}

fn per_million(m: &Model) -> String {
    let price = if m.free {
        "Free".into()
    } else if m.request > 0.0 && m.prompt == 0.0 && m.completion == 0.0 {
        format!("{} per request", usd(m.request))
    } else {
        let mut price = format!("{} / {} per 1M tokens", usd(m.prompt * 1e6), usd(m.completion * 1e6));
        if m.request > 0.0 { price.push_str(&format!(" + {} per request", usd(m.request))); }
        price
    };
    let price = if m.context >= 1000 { format!("{price} · {}k context", m.context / 1000) } else { price };
    if m.tools { price } else { format!("{price} · no tools") }
}

/// Who makes a model: fallback for servers from before `/v1/models` carried `providers`.
pub(crate) fn provider_of(name: &str, id: &str) -> String {
    name.split_once(": ").map_or_else(|| id.split('/').next().unwrap_or("").to_string(), |(p, _)| p.to_string())
}

fn slug_norm(s: &str) -> String {
    s.to_ascii_lowercase().chars().filter(|c| c.is_ascii_alphanumeric()).collect()
}

fn strip_ascii_suffix_ci<'a>(s: &'a str, suffix: &str) -> Option<&'a str> {
    if s.len() < suffix.len() { return None; }
    let start = s.len() - suffix.len();
    (s.is_char_boundary(start) && s[start..].eq_ignore_ascii_case(suffix)).then_some(&s[..start])
}

fn host_matches_paren_item(item: &str, host: &str) -> bool {
    let item = item.trim();
    let host = host.trim();
    if item.is_empty() || host.is_empty() { return false; }
    if item.eq_ignore_ascii_case(host) { return true; }
    let a = slug_norm(item);
    let b = slug_norm(host);
    if !a.is_empty() && a == b { return true; }
    item.len() >= 4
        && host.split_whitespace().count() >= 2
        && host.split_whitespace().next().is_some_and(|w| w.eq_ignore_ascii_case(item))
}

/// Remove any legacy `<Host>: `, ` by <Host>`, or trailing `(<Host>)` from a model name
/// so the hosting provider always lives cleanly on its own line.
pub(crate) fn strip_host_label(name: &str, providers: &[String]) -> String {
    let mut rest = name.split_once(": ").map_or(name, |(_, r)| r).trim().to_string();
    let hosts: Vec<&str> = providers.iter().map(|p| p.trim()).filter(|p| !p.is_empty()).collect();
    if hosts.is_empty() { return rest; }
    for host in &hosts {
        let by_suffix = format!(" by {host}");
        if let Some(before) = strip_ascii_suffix_ci(&rest, &by_suffix) {
            rest = before.trim_end().to_string();
        }
    }
    for host in &hosts {
        let exact_paren = format!(" ({host})");
        if let Some(before) = strip_ascii_suffix_ci(&rest, &exact_paren) {
            return before.trim_end().to_string();
        }
    }
    if let Some(before_close) = rest.strip_suffix(')')
        && let Some((before, inner)) = before_close.rsplit_once(" (")
        && !inner.contains('(')
        && !inner.contains(')')
    {
        let mut removed = false;
        let mut remaining = Vec::new();
        for item in inner.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            if hosts.iter().any(|h| host_matches_paren_item(item, h)) {
                removed = true;
            } else {
                remaining.push(item);
            }
        }
        if removed {
            return if remaining.is_empty() {
                before.trim_end().to_string()
            } else {
                format!("{} ({})", before.trim_end(), remaining.join(", "))
            };
        }
    }
    rest
}

/// Compact provider line matching the web picker: `"Phala"`, `"Google, Amazon Bedrock"`,
/// or `"Doubleword, Wafer +5"`.
pub(crate) fn format_providers_label(providers: &[String]) -> String {
    match providers {
        [] => String::new(),
        [a] => a.clone(),
        [a, b] => format!("{a}, {b}"),
        [a, b, rest @ ..] => format!("{a}, {b} +{}", rest.len()),
    }
}

fn provider_str(m: &Model) -> std::borrow::Cow<'_, str> {
    if let Some(first) = m.providers.first() {
        std::borrow::Cow::Borrowed(first)
    } else if m.provider_name.is_empty() {
        std::borrow::Cow::Owned(provider_of(&m.name, &m.id))
    } else {
        std::borrow::Cow::Borrowed(&m.provider_name)
    }
}

fn model_has_provider(m: &Model, p: &str) -> bool {
    if m.providers.is_empty() {
        provider_str(m).as_ref() == p
    } else {
        m.providers.iter().any(|h| h == p)
    }
}

/// Said when images meet a model that can't read them (the model list's `images` is false).
pub const IMAGES_NOT_SUPPORTED: &str = "This model does not support images.";

// ---- views ----

#[component]
fn MessageList() -> Element {
    let app = use_context::<App>();
    let lang = crate::i18n::active(&app);
    let t = |s: &'static str| crate::i18n::tr(lang, s);
    let is_streaming = use_memo(move || {
        let id = app.conv.read().id.clone();
        app.runs.read().contains_key(&id)
    });
    let streaming = is_streaming();
    let c = app.conv.read();
    let n = c.messages.len();
    rsx! {
        if n == 0 && !streaming {
            {
                let model = app.settings.read().model.clone();
                let encrypted = app.settings.read().encrypted && api::has_session();
                let capable = !encrypted && app.code.read().enabled && app.models.read().iter().find(|m| m.id == model).is_none_or(|m| m.tools);
                let tools_on = crate::code::tools_on(&app);
                let code_on = crate::code::code_on(&app);
                let paid_tools = app.code.read().paid_tools;
                rsx! {
                    div { class: "empty", {t("Ask anything.")}
                        if capable && (tools_on || code_on) {
                            p { class: "muted", {t(match (code_on, tools_on, paid_tools) {
                                (true, true, true) => "It can run code, make charts and pages, search the web and use paid tools billed to your balance.",
                                (true, true, false) => "It can run code, make charts and pages and search the web.",
                                (true, false, _) => "It can run code and make charts and pages.",
                                (false, _, true) => "It can search the web and use paid tools billed to your balance.",
                                (false, _, false) => "It can search the web.",
                            })} }
                        }
                    }
                }
            }
        }
        for (i, m) in c.messages.iter().enumerate() {
            MsgView { key: "{c.id}-{i}", i, m: m.clone(), last: i + 1 == n && !streaming }
        }
    }
}

#[component]
fn LiveMsgView() -> Element {
    let app = use_context::<App>();
    let conv_id = use_memo(move || app.conv.read().id.clone());
    let msg_idx = use_memo(move || app.conv.read().messages.len());
    let id = conv_id();
    let live = app.runs.read().get(&id).map(|r| r.msg.clone());
    let n = msg_idx();
    rsx! {
        if let Some(m) = live {
            MsgView { key: "{id}-live", i: n, m, last: false, live: true }
        }
    }
}

#[component]
fn OverlayHost() -> Element {
    let app = use_context::<App>();
    match *app.overlay.read() {
        Overlay::Drawer => rsx! { Drawer {} },
        Overlay::Models => rsx! { Models {} },
        Overlay::None => rsx! {},
    }
}

#[component]
fn PlusMenu(code_enabled: bool, capable: bool, tools_able: bool, separate: bool, tools_on: bool, code_on: bool, encrypted: bool, tor_on: bool) -> Element {
    let mut app = use_context::<App>();
    let lang = crate::i18n::active(&app);
    let t = |s: &'static str| crate::i18n::tr(lang, s);
    let mut menu = use_signal(|| false);
    rsx! {
        if *menu.read() {
            div { class: "menu-veil", onclick: move |_| menu.set(false) }
        }
        div { class: "plus-wrap",
            button { class: if *menu.read() { "plus open" } else { "plus" }, aria_label: "Attach, tools and code", aria_expanded: "{menu}",
                onclick: move |_| { let v = !*menu.peek(); menu.set(v) },
                svg { view_box: "0 0 24 24", width: "22", height: "22",
                    path { d: "M12 5v14M5 12h14", fill: "none", stroke: "currentColor", stroke_width: "2.2", stroke_linecap: "round" }
                }
            }
            div { class: if *menu.read() { "plus-menu open" } else { "plus-menu" }, role: "menu",
                // Any file or photo; the app tells which (see BRIDGE in main.rs).
                button { class: "item attach", role: "menuitem", onclick: move |_| menu.set(false),
                    svg { view_box: "0 0 24 24", width: "20", height: "20",
                        path { d: "M21 11.5l-8.6 8.6a5.5 5.5 0 0 1-7.8-7.8l8.6-8.6a3.7 3.7 0 0 1 5.2 5.2l-8.6 8.6a1.8 1.8 0 0 1-2.6-2.6l7.9-7.9", fill: "none", stroke: "currentColor", stroke_width: "2", stroke_linecap: "round", stroke_linejoin: "round" }
                    }
                    span { class: "label", {t("Attach files")} }
                }
                // Tools and Code on or off; the menu stays open to show the change.
                if code_enabled {
                    button { class: if !tools_able { "item tools-switch na" } else if tools_on { "item tools-switch on" } else { "item tools-switch" },
                        role: "switch", aria_checked: "{tools_able && tools_on}", aria_disabled: "{!tools_able}",
                        onclick: move |_| {
                            if !tools_able { app.say(if encrypted && capable { "Encrypted chats can't use tools" } else { "This model can't use tools" }); return }
                            let v = !app.settings.peek().tools; app.settings.write().tools = v; app.save_settings()
                        },
                        svg { view_box: "0 0 24 24", width: "20", height: "20",
                            path { d: "M14.7 6.3a4 4 0 0 0-5.4 5.4L3 18l3 3 6.3-6.3a4 4 0 0 0 5.4-5.4l-2.5 2.5-2.4-.6-.6-2.4z", fill: "none", stroke: "currentColor", stroke_width: "2", stroke_linecap: "round", stroke_linejoin: "round" }
                        }
                        span { class: "label", {t("Tools")} }
                        span { class: "switch" }
                    }
                    if separate {
                        button { class: if !capable || tor_on { "item code-switch na" } else if code_on { "item code-switch on" } else { "item code-switch" },
                            role: "switch", aria_checked: "{capable && code_on}", aria_disabled: "{!capable || tor_on}",
                            onclick: move |_| {
                                if !capable { app.say("This model can't run code"); return }
                                if tor_on { app.say(crate::code::TOR_NO_CODE); return }
                                let v = !app.settings.peek().code; app.settings.write().code = v; app.save_settings()
                            },
                            svg { view_box: "0 0 24 24", width: "20", height: "20",
                                path { d: "m8 7-5 5 5 5M16 7l5 5-5 5", fill: "none", stroke: "currentColor", stroke_width: "2", stroke_linecap: "round", stroke_linejoin: "round" }
                            }
                            span { class: "label", {t("Code")} }
                            span { class: "switch" }
                        }
                    }
                }
            }
        }
    }
}

#[component]
pub fn ChatView() -> Element {
    let mut app = use_context::<App>();
    let draft = use_signal(|| std::rc::Rc::new(std::cell::RefCell::new(String::new())));
    let mut has_text = use_signal(|| false);
    let conv_id = use_memo(move || app.conv.read().id.clone());
    let is_temp = use_memo(move || app.conv.read().temp);
    let is_streaming = use_memo(move || {
        let id = conv_id();
        app.runs.read().contains_key(&id)
    });
    let is_waiting_memo = use_memo(move || {
        let id = conv_id();
        app.waiting.read().contains(&id)
    });
    let streaming = is_streaming();
    let is_waiting = is_waiting_memo();
    let model = app.settings.read().model.clone();
    // Code works in an encrypted chat (it runs on the phone); server-run tools don't
    // (api::ENCRYPTED_SERVER_TOOLS), unless they run in the sealed VM (code::sealed_on): else the
    // Tools switch shows off and says why.
    let encrypted = app.settings.read().encrypted && api::has_session();
    let code_enabled = app.code.read().enabled;
    let capable = code_enabled && app.models.read().iter().find(|m| m.id == model).is_none_or(|m| m.tools);
    let tools_able = capable && !(encrypted && crate::code::server_tools_off(&app));
    // `settings` and `code` are read above and below, so the view follows the switches.
    let separate = app.code.read().separate;
    let tools_on = crate::code::tools_on(&app);
    let code_on = crate::code::code_on(&app);
    let _ = TOR.read();
    let tor_on = crate::code::code_blocked();

    // The first message waits for the AI providers sheet (iPhone); the text stays meanwhile.
    let mut consent = use_signal(|| false);
    let mut do_send = move || {
        // Images attached for a model that can't read them: nothing is sent, the text stays.
        if !app.attach.peek().is_empty() && !app.takes_images() {
            app.say(IMAGES_NOT_SUPPORTED);
            return;
        }
        let t = draft.peek().borrow().clone();
        if needs_consent() && !(t.trim().is_empty() && app.attach.peek().is_empty() && app.docs.peek().is_empty()) {
            consent.set(true);
            return;
        }
        js("const c = document.getElementById('composer'); c.value = ''; c.style.height = ''");
        draft.peek().borrow_mut().clear();
        has_text.set(false);
        send(app, t);
    };

    let lang = crate::i18n::active(&app);
    let t = |s: &'static str| crate::i18n::tr(lang, s);
    rsx! {
        div { class: "screen",
            div { class: "bar",
                button { class: "icon", onclick: move |_| app.overlay.set(Overlay::Drawer), "☰" }
                div { class: "title model", onclick: move |_| {
                    if api::has_session() { app.overlay.set(Overlay::Models) }
                    else { app.say("Create an account to choose from every model"); app.screen.set(Screen::Signup) }
                },
                    if app.settings.read().encrypted && api::has_session() {
                        svg { class: "verify-mark", view_box: "0 0 24 24", width: "15", height: "15", fill: "none", stroke: "currentColor", stroke_width: "2.2", stroke_linecap: "round", stroke_linejoin: "round",
                            rect { x: "5", y: "11", width: "14", height: "10", rx: "2" } path { d: "M8 11V7a4 4 0 0 1 8 0v4" } }
                    }
                    {app.model_name(&model)} " ▾" }
                button { class: "icon", onclick: move |_| { new_chat(app); }, "＋" }
            }
            div { id: "msgs",
                MessageList {}
                LiveMsgView {}
            }
            if is_waiting {
                div { class: "waiting", {t("Waiting for Obscurify. This picks up by itself.")} }
            }
            if let Some(at) = *crate::private::REFILLING.read() {
                div { class: "waiting", id: "private-wait", {refilling_text(at)} }
            }
            if api::has_session() && !*app.low_dismissed.read() {
                if let Some(rem) = *app.low_balance.read() {
                    div { class: "waiting low-balance",
                        "Low balance (" {crate::usd(rem)} " left)"
                        if !PLAY {
                            " · "
                            a { onclick: move |_| app.screen.set(Screen::Funds), {t("Add funds")} }
                        } else if crate::web_upgrade_allowed() {
                            " · "
                            a { onclick: move |_| crate::open_url(&format!("{}/account", api::BASE)), {t("Add funds")} }
                        }
                        " "
                        button { class: "bare", onclick: move |_| app.low_dismissed.set(true), "✕" }
                    }
                }
            }
            div { class: "composer",
                if !app.docs.read().is_empty() {
                    div { class: "docs",
                        for (i, d) in app.docs.read().iter().enumerate() {
                            span { key: "{i}", class: "chip on", onclick: move |_| { app.docs.write().remove(i); }, "📄 {d.name} ✕" }
                        }
                    }
                }
                if !app.attach.read().is_empty() {
                    div { class: "thumbs",
                        for (i, src) in app.attach.read().iter().enumerate() {
                            img { key: "{i}", src: "{src}", onclick: move |_| { app.attach.write().remove(i); } }
                        }
                    }
                }
                div { class: "line",
                    textarea { id: "composer", rows: 1, placeholder: if is_temp() { t("Temporary chat") } else { t("Message") }, oninput: move |e| {
                        let v = e.value();
                        let nonempty = !v.trim().is_empty();
                        *draft.peek().borrow_mut() = v;
                        if *has_text.peek() != nonempty { has_text.set(nonempty); }
                    } }
                    PlusMenu { code_enabled, capable, tools_able, separate, tools_on, code_on, encrypted, tor_on }
                    if streaming {
                        button { class: "send stop", aria_label: "Stop", onclick: move |_| { let id = app.conv.peek().id.clone(); stop_chat(app, &id); },
                            svg { view_box: "0 0 24 24", width: "18", height: "18", rect { x: "5", y: "5", width: "14", height: "14", rx: "2", fill: "currentColor" } }
                        }
                    } else {
                        button { class: if !*has_text.read() && app.attach.read().is_empty() && app.docs.read().is_empty() { "send idle" } else { "send" }, aria_label: "Send", onclick: move |_| do_send(),
                            svg { view_box: "0 0 24 24", width: "22", height: "22",
                                path { d: "M12 19V5M5.5 11.5L12 5l6.5 6.5", fill: "none", stroke: "currentColor", stroke_width: "2.5", stroke_linecap: "round", stroke_linejoin: "round" }
                            }
                        }
                    }
                }
            }
        }
        OverlayHost {}
        if *consent.read() || *ASK_CONSENT.read() {
            div { class: "veil" }
            div { class: "sheet consent",
                h2 { "Before your first message" }
                p { "To answer, Obscurify sends your messages and anything you attach to the AI model provider that runs the model you pick. Tools such as web search send what they look up to the service behind them. Providers get the chat, not your account." }
                p { class: "muted", "Nothing is sent until you agree. "
                    a { onclick: move |_| crate::open_url(&format!("{}/privacy", api::BASE)), "Privacy Policy" }
                }
                div { class: "row end",
                    button { class: "bare", onclick: move |_| { consent.set(false); *ASK_CONSENT.write() = false }, "Not now" }
                    button { class: "go", onclick: move |_| {
                        store::save(AI_CONSENT, &true);
                        *ASK_CONSENT.write() = false;
                        if *consent.peek() { consent.set(false); do_send() }
                    }, "Agree and send" }
                }
            }
        }
        PrivateSetup {}
    }
}

const PRIVATE_SETUP_LATER: &str = "private-setup-later.json";

/// Signed in on this phone before private sessions existed, so it never got the wallet seed that comes
/// from the account number: its chats are still tied to the account. The server says whether this
/// sign-in is that old (`GET /private_setup`); only then the number is asked for, once ("Not now" is
/// remembered). Entering it signs in with it (only a key derived from it is sent).
#[component]
fn PrivateSetup() -> Element {
    let app = use_context::<App>();
    let mut shown = use_signal(|| false);
    use_hook(move || {
        let may_ask = api::has_session() && !crate::private::on() && !store::load::<bool>(PRIVATE_SETUP_LATER);
        let signed_in = api::has_session();
        bg(async move {
            let v = if signed_in { api::get("/private_setup").await.ok() } else { None };
            let asks = may_ask && v.as_ref().is_some_and(|v| v["ask"] == true);
            // The account got its code on another device since this phone signed in.
            let new_code = !crate::private::has_code() && v.as_ref().is_some_and(|v| v["new_code"] == true);
            *crate::NEW_CODE_ELSEWHERE.write() = new_code;
            if new_code && !asks && !store::load::<bool>(crate::ENTER_CODE_LATER) {
                *crate::ENTER_CODE.write() = true;
            }
            *crate::PRIVATE_SETUP_ASKS.write() = Some(asks);
            if asks { shown.set(true) }
        });
    });
    let mut number = use_signal(String::new);
    let mut error = use_signal(|| None::<String>);
    let mut busy = use_signal(|| false);
    if !shown() || !api::has_session() || crate::private::on() && !busy() {
        return rsx! {};
    }
    let turn_on = move |_| {
        let digits = number().trim().to_string();
        if crate::private::kind_of(&digits).is_none() {
            error.set(Some(if digits.chars().any(|c| c.is_ascii_alphabetic()) { "That isn't a valid account code: check each character." } else { "That is not 16 digits or an account code." }.into()));
            return
        }
        busy.set(true);
        error.set(None);
        bg(async move {
            match api::login(&digits).await {
                Ok(()) => {
                    shown.set(false);
                    *crate::PRIVATE_SETUP_ASKS.write() = Some(false);
                    app.say("Private chats are on".to_string());
                    app.refresh_balance();
                    if crate::private::kind_of(&digits) == Some("number") { crate::offer_code() }
                }
                Err(_) => { crate::private::forget(); error.set(Some("That did not sign in. Check it and try again.".into())) }
            }
            busy.set(false);
        });
    };
    rsx! {
        div { class: "veil" }
        div { class: "sheet private-setup",
            h2 { "Make your chats private here" }
            p { class: "muted", "You signed in here before private chats existed. Enter your account code (or number) once on this phone, and after that we can't tell which chats are yours. "
                a { onclick: move |_| crate::open_url(&format!("{}/blog/unlinkable_inference", api::BASE)), "How this works" }
            }
            label { class: "field-label", r#for: "setup-words", "Account code" }
            input { class: "field", id: "setup-words", autocapitalize: "none", spellcheck: "false", value: "{number}", oninput: move |e| number.set(e.value()) }
            if let Some(e) = error() { p { class: "err", "{e}" } }
            div { class: "row end",
                button { class: "bare", onclick: move |_| { store::save(PRIVATE_SETUP_LATER, &true); shown.set(false); *crate::PRIVATE_SETUP_ASKS.write() = Some(false) }, "Not now" }
                button { class: "go", disabled: busy(), onclick: turn_on, if busy() { "Turning on…" } else { "Turn on" } }
            }
        }
    }
}

/// While an answer arrives it ends in ciphertext, fresh bytes every 110 ms, like the web.
#[component]
fn CipherTail() -> Element {
    rsx! { div { class: "cipher-tail", "aria-hidden": "true" } }
}

#[component]
fn MsgView(i: usize, m: Msg, last: bool, #[props(default)] live: bool) -> Element {
    let mut app = use_context::<App>();
    let mut raw = use_signal(|| false);
    let mut reporting = use_signal(|| false);
    if m.role == "user" {
        return rsx! {
            div { class: "msg user", "data-idx": "{i}",
                for src in m.images.iter() { img { src: "{src}" } }
                for d in m.files.iter() {
                    div { class: "doc", "📄 {d.name}" span { class: "muted", " · {d.kind}, {crate::files::size(d)}" if d.truncated { " (cut)" } } }
                }
                "{m.content}"
            }
        };
    }
    let lang = crate::i18n::active(&app);
    let t = |s: &'static str| crate::i18n::tr(lang, s);
    let (think, answer) = split_think(&m.content);
    let reasoning = if m.reasoning.is_empty() { think.to_string() } else { m.reasoning.clone() };
    let html = md(answer);
    let fold = !m.searches.is_empty() || !reasoning.trim().is_empty() || !m.runs.is_empty();
    let fold_key = format!("{}-{i}", app.conv.peek().id);
    rsx! {
        div { class: if m.error { "msg err" } else { "msg assistant" }, "data-idx": "{i}",
            // How it got the answer, in the order it happened: searches, then each step's
            // reasoning, what it said, and the tools and code it ran. Folded until opened.
            if fold {
                Fold { fold_id: fold_key.clone(), class: "thinking".to_string(),
                    summary: rsx! { span { class: "fold-label", {fold_label(&m, live)} } },
                    for (si, s) in m.searches.iter().enumerate() {
                        ToolRow { key: "s{si}", fold_id: format!("{fold_key}-s{si}"), u: search_use(s) }
                    }
                    for (ri, r) in m.runs.iter().enumerate() {
                        div { key: "step-{ri}", class: "step",
                            if !r.reasoning.trim().is_empty() { div { class: "think", "{r.reasoning.trim()}" } }
                            if !r.intro.trim().is_empty() { div { class: "step-text", dangerous_inner_html: md(&r.intro) } }
                            if r.direct {
                                for (ti, u) in r.tools.iter().enumerate() {
                                    ToolRow { key: "t{ti}", fold_id: format!("{fold_key}-r{ri}-t{ti}"), u: u.clone() }
                                }
                            } else {
                                RunView { r: r.clone(), fold_id: format!("{fold_key}-r{ri}") }
                            }
                        }
                    }
                    if !reasoning.trim().is_empty() { div { class: "think", "{reasoning.trim()}" } }
                }
            }
            // What the tools and code made stays in view: pictures, charts, players, pages.
            for (ri, r) in m.runs.iter().enumerate() {
                RunOutputs { key: "out-{ri}", r: r.clone() }
            }
            if m.compacted { p { class: "compacted", "Compacted earlier work to save context" } }
            if !live && !m.tee.is_empty() { crate::tee::Chip { steps: m.tee.clone() } }
            if m.error { p { "{m.content}" } }
            else if *raw.read() { pre { class: "raw", "{m.content}" } }
            else { div { class: if live { "live" } else { "" }, dangerous_inner_html: "{html}" } }
            if live { CipherTail {} }
            if !live {
                for (pi, page) in crate::code::html_blocks(answer, &m.runs.iter().flat_map(|r| r.pages.iter().map(|p| p.html.as_str())).collect::<Vec<_>>()).into_iter().enumerate() {
                    button { key: "page-{pi}", class: "page-btn", onclick: move |_| crate::code::open_page(&app, "Page", &page), "▶ Open this page" }
                }
            }
            if last || !live && !m.error {
                div { class: "meta",
                    if !m.error {
                        button { class: "bare", onclick: { let t = answer.to_string(); move |_| app.copy(&t, "Answer") }, {t("Copy")} }
                        button { class: "bare", onclick: move |_| { let r = !*raw.peek(); raw.set(r) }, if *raw.read() { {t("Rendered")} } else { {t("Raw")} } }
                        if PLAY { button { class: "bare report-btn", onclick: move |_| { let r = !*reporting.peek(); reporting.set(r) }, {t("Report")} } }
                    }
                    // An answer with tool work continues from it: paid calls aren't made again.
                    // Retry only shows on a failed answer.
                    if last && !m.interrupted.is_empty() {
                        button { class: "go continue", onclick: move |_| crate::code::resume(app), {t("Continue")} }
                    } else if last && m.error && !m.trace.is_empty() {
                        button { class: "bare", onclick: move |_| crate::code::resume(app), {t("Retry")} }
                    } else if last && m.error {
                        button { class: "bare", onclick: move |_| { app.conv.write().messages.pop(); run(app) }, {t("Retry")} }
                    }
                    // Back to the question this answered: later messages go, as on the web.
                    button { class: "bare", onclick: move |_| {
                        if app.runs.peek().contains_key(&app.conv.peek().id) { return }
                        let u = app.conv.peek().messages.iter().take(i).rposition(|m| m.role == "user");
                        let Some(u) = u else { return };
                        let q = { let mut c = app.conv.write(); let q = c.messages[u].clone(); c.messages.truncate(u); if c.compaction.as_ref().is_some_and(|k| k.through >= u) { c.compaction = None } q };
                        app.attach.set(q.images);
                        app.docs.set(q.files);
                        js(&format!("const c = document.getElementById('composer'); c.value = {:?}; c.dispatchEvent(new Event('input', {{bubbles: true}})); c.focus()", q.content));
                        save(app);
                    }, {t("Edit")} }
                    if !m.model.is_empty() { span { " · {app.model_name(&m.model)}" } }
                }
            }
            if *reporting.read() { Report { i, done: move |_| reporting.set(false) } }
            // Refused again today: one button, to ask the suggested model or to see the plans. Not in
            // the Play build: it suggests uncensored models.
            if !live && !PLAY && let Some(s) = m.suggest.clone() {
                div { class: "refusal-suggestion",
                    if if s.private { !app.access.read().as_ref().is_some_and(|a| a.uncensored) } else { s.locked } {
                        button { class: "go", onclick: move |_| app.screen.set(Screen::Account), "Uncensored models need Pro" }
                    } else {
                        button { class: "go", onclick: { let id = s.model.clone(); move |_| ask_instead(app, i, &id) },
                            {format!("Ask {} instead", if s.name.is_empty() { &s.model } else { &s.name })} }
                    }
                }
            }
        }
    }
}

/// Which folds (the thinking section, a tool row) the reader opened, by chat, message and place, so
/// they stay open while the answer is redrawn and when it moves from live to the chat.
static FOLDS: GlobalSignal<std::collections::HashSet<String>> = Signal::global(std::collections::HashSet::new);

/// A `details` that starts folded and remembers being opened.
#[component]
fn Fold(fold_id: String, class: String, summary: Element, children: Element) -> Element {
    let open = FOLDS.read().contains(&fold_id);
    rsx! {
        details { class: "{class}", open,
            summary { onclick: move |_| { let mut f = FOLDS.write(); if !f.remove(&fold_id) { f.insert(fold_id.clone()); } }, {summary} }
            {children}
        }
    }
}

/// The thinking section's title: what it's doing now, or how many tool calls it made and their cost.
fn fold_label(m: &Msg, live: bool) -> String {
    if live {
        let now = m.runs.last().filter(|r| !r.done).map(|r| {
            match r.tools.iter().rev().find(|u| u.ok.is_none()) {
                Some(u) => format!("{} {}", u.name, u.detail),
                None if r.direct => String::new(),
                None => format!("Running {}", if r.language.starts_with('j') { "JavaScript" } else { "Python" }),
            }
        }).or_else(|| m.searches.iter().find(|s| s.status == "searching").map(|s| format!("web_search “{}”", s.query)));
        return match now { Some(n) if !n.trim().is_empty() => format!("Thinking… · {}", n.trim()), _ => "Thinking…".into() };
    }
    let calls: usize = m.searches.len() + m.runs.iter().map(|r| if r.direct { r.tools.len() } else { 1 }).sum::<usize>();
    let cost: f64 = m.runs.iter().map(|r| r.cost).sum();
    let mut label = "Thinking".to_string();
    if calls > 0 { label.push_str(&format!(" · {calls} tool call{}", if calls == 1 { "" } else { "s" })) }
    if cost > 0.0 { label.push_str(&format!(" · {}", usd(cost))) }
    label
}

/// A server web search, shown as a tool call like the others.
fn search_use(s: &Search) -> code::ToolUse {
    let failed = s.status == "error";
    code::ToolUse {
        name: "web_search".into(),
        detail: format!("“{}”", s.query),
        ok: match s.status.as_str() { "searching" => None, "error" => Some(false), _ => Some(true) },
        args: json!({"query": s.query}),
        result: if failed { String::new() } else { code::clip_middle(&s.results, code::SHOWN_CHARS) },
        note: if failed { if s.results.is_empty() { "The search failed.".into() } else { s.results.clone() } } else { String::new() },
        ..Default::default()
    }
}

/// What a call was charged, to the micro-dollar: rows round to cents, this doesn't.
fn exact_usd(d: f64) -> String {
    let s = format!("{d:.6}");
    let s = s.trim_end_matches('0');
    let s = if s.split('.').nth(1).map_or(0, str::len) < 2 { format!("{s:0<width$}", width = s.find('.').map_or(s.len(), |i| i + 3)) } else { s.to_string() };
    format!("${s}")
}

/// One tool call: its name, what it was asked, and its cost; open it for the input, the answer
/// and the cost.
#[component]
fn ToolRow(fold_id: String, u: code::ToolUse) -> Element {
    let (state, cost) = match u.ok {
        None => ("running", String::new()),
        Some(false) => ("failed", if u.cost > 0.0 { usd(u.cost) } else { String::new() }),
        Some(true) => ("", if u.cost > 0.0 { usd(u.cost) } else { "free".into() }),
    };
    let charged = match u.ok {
        None => "Not finished yet".to_string(),
        _ if u.cost > 0.0 => exact_usd(u.cost),
        Some(true) => "Free".into(),
        Some(false) => "Nothing charged".into(),
    };
    let input = match &u.args {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        v => serde_json::to_string_pretty(v).unwrap_or_default(),
    };
    rsx! {
        Fold { fold_id, class: if state.is_empty() { "tool-call".to_string() } else { format!("tool-call {state}") },
            summary: rsx! {
                span { class: "tool-name", "{u.name}" }
                span { class: "tool-detail", "{u.detail}" }
                if !state.is_empty() { span { class: "tool-state", "{state}" } }
                if !cost.is_empty() { span { class: "tool-cost", "{cost}" } }
            },
            div { class: "tool-body",
                if !input.is_empty() {
                    div { class: "tool-label", "Input" }
                    pre { "{input}" }
                }
                if !u.result.is_empty() {
                    div { class: "tool-label", "Result" }
                    pre { "{u.result}" }
                }
                div { class: "tool-label", "Cost" }
                div { class: "tool-charged", "{charged}" }
                if !u.note.is_empty() { p { class: "err", "{u.note}" } }
            }
        }
    }
}

/// One piece of code the model ran, inside the thinking section: its code, the tools it called and
/// what it printed. What it showed (charts, files, pages) is in `RunOutputs`, below the section.
#[component]
fn RunView(r: crate::code::Run, fold_id: String) -> Element {
    let lang = if r.language.starts_with('j') { "JavaScript" } else { "Python" };
    let lines = r.code.lines().count();
    let class = if !r.done { "run going" } else if r.ok { "run ok" } else { "run err" };
    rsx! {
        div { class,
            div { class: "run-head",
                span { class: "run-lang", "{lang}" }
                span { "{r.status}" }
                if r.cost > 0.0 { span { class: "run-cost", {usd(r.cost)} } }
            }
            details { class: "run-code", open: lines <= 12,
                summary { "Code · {lines} " if lines == 1 { "line" } else { "lines" } }
                pre { "{r.code}" }
            }
            if !r.tools.is_empty() {
                div { class: "run-tools",
                    for (ti, u) in r.tools.iter().enumerate() {
                        ToolRow { key: "{ti}", fold_id: format!("{fold_id}-t{ti}"), u: u.clone() }
                    }
                }
            }
            if !r.output.is_empty() || !r.error.is_empty() {
                pre { class: "run-out",
                    "{r.output}"
                    if !r.error.is_empty() { span { class: "run-err", if r.output.is_empty() { "{r.error}" } else { "\n{r.error}" } } }
                }
            }
        }
    }
}

/// What a run or a tool made: charts, pictures, video and audio with a way to keep them, and pages
/// to open. Shown under the thinking section, where it isn't folded away.
#[component]
fn RunOutputs(r: crate::code::Run) -> Element {
    let app = use_context::<App>();
    rsx! {
        for (i, img) in r.images.iter().enumerate() { img { key: "img-{i}", class: "run-img out", src: "{img}" } }
        for (i, url) in r.media.iter().enumerate() {
            div { key: "media-{i}", class: "run-media out",
                // Through Tor, nothing loads from a third party by itself: the button opens it.
                if crate::tor::wanted() || crate::tor::always() {
                } else if code::is_video(url) {
                    video { class: "run-video", controls: true, playsinline: true, preload: "metadata", src: "{url}" }
                } else if code::is_audio(url) {
                    audio { class: "run-audio", controls: true, preload: "metadata", src: "{url}" }
                } else {
                    img { class: "run-img", src: "{url}", loading: "lazy" }
                }
                // The links expire (a day at most), and this is the only way to keep the file.
                button { class: "media-save",
                    onclick: { let url = url.clone(); move |_| crate::open_url(&url) },
                    "⤓ Save " {code::media_filename(url)}
                }
            }
        }
        for (i, p) in r.pages.iter().enumerate() {
            button { key: "page-{i}", class: "page-btn",
                onclick: { let p = p.clone(); move |_| crate::code::open_page(&app, &p.title, &p.html) },
                "▶ Open " {if p.title.is_empty() { "page".to_string() } else { p.title.clone() }}
            }
        }
    }
}

/// Tor's status for the screen. tor.rs works on its own thread; `watch_tor` follows it while it runs.
pub static TOR: GlobalSignal<crate::tor::Status> = Signal::global(crate::tor::status);

/// Follows Tor's status into `TOR` until Tor is off, saying when it connects or fails.
pub fn watch_tor(app: App) {
    use crate::tor::Status;
    static WATCHING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if WATCHING.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    bg(async move {
        loop {
            let s = crate::tor::status();
            if *TOR.peek() != s {
                match &s {
                    Status::On => app.say("Connected through Tor"),
                    Status::Failed(_) => app.say("Tor couldn't connect. Tap Tor to try again."),
                    _ => {}
                }
                *TOR.write() = s.clone();
            }
            if s == Status::Off {
                break;
            }
            crate::sleep(700).await;
        }
        WATCHING.store(false, std::sync::atomic::Ordering::SeqCst);
    });
}

/// The Tor button: connect through Tor, or go back to connecting directly. A failed Tor tries again.
fn toggle_tor(app: App) {
    use crate::tor::{self, Status};
    if !tor::wanted() {
        tor::start();
        watch_tor(app);
        app.say("Connecting through Tor…");
    } else if matches!(tor::status(), Status::Failed(_)) {
        tor::stop();
        tor::start();
        watch_tor(app);
    } else if tor::always() {
        app.say("\u{201c}Always connect through Tor\u{201d} is on");
    } else {
        tor::stop();
        *TOR.write() = Status::Off;
        app.say("Tor is off");
    }
}

/// "3h ago", beside a chat in the list.
fn ago(ms: i64) -> String {
    let m = (store::now() - ms).max(0) / 60_000;
    match m {
        0 => "just now".into(),
        1..=59 => format!("{m}m ago"),
        60..=1439 => format!("{}h ago", m / 60),
        _ => format!("{}d ago", m / 1440),
    }
}

#[component]
fn Drawer() -> Element {
    let mut app = use_context::<App>();
    use_hook(move || warm_search_async(app));
    let mut confirm = use_signal(|| None::<String>);
    let mut wiping = use_signal(|| false);
    let mut renaming = use_signal(|| None::<String>);
    let rename_draft = use_signal(|| std::rc::Rc::new(std::cell::RefCell::new(String::new())));
    let current = app.conv.read().id.clone();
    let temp = app.conv.read().temp;
    let encrypted = app.settings.read().encrypted && api::has_session();
    let _rev = *app.find_rev.read();
    let q = app.find.read().clone();
    let recent = *app.find_recent.read();
    let all_convs = app.convs.read().clone();
    let running_ids_memo = use_memo(move || {
        app.runs.read().keys().cloned().collect::<std::collections::HashSet<String>>()
    });
    let running_ids = running_ids_memo();
    let temp_rows: Vec<Meta> = {
        let mut items = Vec::new();
        let cur = app.conv.read();
        if cur.temp && (!cur.messages.is_empty() || running_ids.contains(&cur.id)) {
            items.push(Meta {
                id: cur.id.clone(),
                title: if cur.title.is_empty() { "Temporary chat".into() } else { cur.title.clone() },
                updated: store::now(),
            });
        }
        for (id, tc) in app.temp_convs.read().iter() {
            if id != &cur.id && (!tc.messages.is_empty() || running_ids.contains(id)) {
                items.push(Meta {
                    id: id.clone(),
                    title: if tc.title.is_empty() { "Temporary chat".into() } else { tc.title.clone() },
                    updated: store::now(),
                });
            }
        }
        items
    };
    let searching = !q.trim().is_empty();
    let rows: Vec<(Meta, Option<crate::search::Hit>)> = if searching {
        query_drawer(app, &all_convs, &q, recent).into_iter().map(|(m, h)| (m, Some(h))).collect()
    } else {
        temp_rows.into_iter().chain(all_convs.iter().cloned()).map(|m| (m, None)).collect()
    };
    use crate::tor::Status;
    let lang = crate::i18n::active(&app);
    let t = |s: &'static str| crate::i18n::tr(lang, s);
    let tor = TOR.read().clone();
    let mut always = use_signal(crate::tor::always);
    rsx! {
        div { class: "veil", "data-back": "1", onclick: move |_| app.overlay.set(Overlay::None) }
        div { class: "drawer",
            div { class: "bar",
                div { class: "title", style: "text-align: left; padding-left: 8px",
                    if searching { "{rows.len()} found" } else { {t("Chats")} }
                }
                button { class: "bare", onclick: move |_| { new_chat(app); app.overlay.set(Overlay::None) }, {t("New chat")} }
            }
            // Quick controls, as on the web (which also has Local; the app has no local models).
            div { class: "quick",
                button { class: if temp { "q on" } else { "q" }, id: "temp", aria_pressed: "{temp}",
                    onclick: move |_| { toggle_temp(app); app.overlay.set(Overlay::None) },
                    svg { view_box: "0 0 24 24", width: "20", height: "20", fill: "none", stroke: "currentColor", stroke_width: "2", stroke_linecap: "round",
                        circle { cx: "12", cy: "12", r: "9", stroke_dasharray: "3 3" } path { d: "M12 7v5l3 2" } }
                    span { {t("Temp")} }
                }
                button { class: if encrypted { "q on" } else { "q" }, id: "encrypted", aria_pressed: "{encrypted}",
                    onclick: move |_| { toggle_encrypted(app); app.overlay.set(Overlay::None) },
                    svg { view_box: "0 0 24 24", width: "20", height: "20", fill: "none", stroke: "currentColor", stroke_width: "2", stroke_linecap: "round", stroke_linejoin: "round",
                        rect { x: "5", y: "11", width: "14", height: "10", rx: "2" } path { d: "M8 11V7a4 4 0 0 1 8 0v4" } }
                    span { {t("E2EE")} }
                }
                if !PLAY { button { class: match &tor { Status::On => "q on", Status::Connecting => "q busy", Status::Failed(_) => "q fail", Status::Off => "q" },
                    id: "tor", aria_pressed: "{tor != Status::Off}",
                    onclick: move |_| toggle_tor(app),
                    svg { view_box: "0 0 24 24", width: "20", height: "20", fill: "none", stroke: "currentColor", stroke_width: "2",
                        circle { cx: "12", cy: "13", r: "8" } circle { cx: "12", cy: "13", r: "5" } circle { cx: "12", cy: "13", r: "2" } }
                    span { {t(match &tor { Status::Connecting => "Tor…", _ => "Tor" })} }
                } }
                button { class: "q danger", id: "wipe", onclick: move |_| wiping.set(true),
                    svg { view_box: "0 0 24 24", width: "20", height: "20", fill: "none", stroke: "currentColor", stroke_width: "2", stroke_linecap: "round",
                        path { d: "M4 7h16M10 11v6M14 11v6M6 7l1 13h10l1-13M9 7V4h6v3" } }
                    span { {t("Wipe")} }
                }
            }
            if !PLAY && (tor != Status::Off || always()) {
                label { class: "tor-always",
                    input { r#type: "checkbox", id: "tor-always", checked: always(),
                        onchange: move |e| {
                            let on = e.checked();
                            crate::tor::set_always(on);
                            always.set(on);
                            if on && !crate::tor::wanted() { crate::tor::start(); watch_tor(app) }
                        } }
                    {t("Always connect through Tor")}
                }
            }
            if wiping() {
                div { class: "wipe-ask",
                    p { {t("Delete every chat and setting on this phone? It can't be undone. You stay signed in, and vouchers you haven't added yet are kept.")} }
                    div { class: "row",
                        button { onclick: move |_| wiping.set(false), {t("Cancel")} }
                        button { class: "danger", id: "wipe-yes", onclick: move |_| { wiping.set(false); wipe(app) }, {t("Wipe")} }
                    }
                }
            }
            if let Some(rid) = renaming() {
                div { class: "wipe-ask",
                    input {
                        key: "rename-{rid}",
                        class: "field rename-input",
                        initial_value: "{rename_draft.peek().borrow()}",
                        placeholder: t("Chat title"),
                        oninput: move |e| *rename_draft.peek().borrow_mut() = e.value(),
                    }
                    div { class: "row end",
                        button { onclick: move |_| renaming.set(None), {t("Cancel")} }
                        button { class: "go", id: "rename-save", onclick: { let rid = rid.clone(); move |_| {
                            let title = rename_draft.peek().borrow().clone();
                            rename_chat(app, &rid, &title);
                            renaming.set(None);
                        } }, {t("Save")} }
                    }
                }
            }
            if !all_convs.is_empty() || !q.is_empty() {
                div { class: "findbar",
                    input {
                        id: "chat-find",
                        class: "find",
                        r#type: "search",
                        placeholder: t("Search titles and chats"),
                        autocomplete: "off",
                        spellcheck: "false",
                        initial_value: "{q}",
                        oninput: move |e| app.find.set(e.value()),
                    }
                    if !q.is_empty() {
                        button {
                            class: if recent { "chip on" } else { "chip" },
                            aria_pressed: "{recent}",
                            onclick: move |_| app.find_recent.set(!recent),
                            {t("Recent")}
                        }
                        button {
                            class: "bare clear",
                            aria_label: t("Clear search"),
                            onclick: move |_| {
                                app.find.set(String::new());
                                js("const f = document.getElementById('chat-find'); if (f) f.value = '';");
                            },
                            "×"
                        }
                    }
                }
            }
            div { class: "scroll", style: "padding: 0",
                if rows.is_empty() && all_convs.is_empty() { p { class: "muted", style: "padding: 16px", if crate::sync::arriving() { {t("Loading chats…")} } else { {t("No chats yet")} } } }
                else if searching && rows.is_empty() { p { class: "muted", style: "padding: 16px", {t("No chats match")} } }
                for (m, hit) in rows {
                    {
                        let is_busy = running_ids.contains(&m.id);
                        rsx! {
                            div { key: "{m.id}", class: if m.id == current { "item on" } else { "item" },
                                div {
                                    class: "grow",
                                    "data-ctx": "1",
                                    oncontextmenu: { let id = m.id.clone(); let t = m.title.clone(); move |e| {
                                        e.prevent_default();
                                        *rename_draft.peek().borrow_mut() = t.clone();
                                        renaming.set(Some(id.clone()));
                                    } },
                                    onclick: { let id = m.id.clone(); let jump = hit.clone(); move |_| {
                                        open_chat(app, &id, jump.clone());
                                        app.overlay.set(Overlay::None)
                                    } },
                                    div { class: "item-title", "{m.title}" }
                                    if let Some(ref h) = hit {
                                        if !h.snip.is_empty() {
                                            span { class: "snip", if h.you { "You: {h.snip}" } else { "{h.snip}" } }
                                        }
                                    }
                                    div { class: "when-row",
                                        span { class: "when", {ago(m.updated)} }
                                        if is_busy { span { class: "busy-dot", aria_label: "Answering" } }
                                    }
                                }
                                if confirm.read().as_deref() == Some(&m.id) {
                                    button { class: "bare", style: "padding: 4px 8px", onclick: { let id = m.id.clone(); let t = m.title.clone(); move |_| { *rename_draft.peek().borrow_mut() = t.clone(); renaming.set(Some(id.clone())); confirm.set(None) } }, {t("Rename")} }
                                    button { class: "danger", style: "padding: 4px 10px", onclick: { let id = m.id.clone(); move |_| { delete(app, &id); confirm.set(None) } }, {t("Delete")} }
                                } else {
                                    button { class: "bare", onclick: { let id = m.id.clone(); move |_| confirm.set(Some(id.clone())) }, "✕" }
                                }
                            }
                        }
                    }
                }
            }
            div { class: "foot",
                if api::has_session() {
                    button { class: "account", onclick: move |_| { app.overlay.set(Overlay::None); app.screen.set(Screen::Account) },
                        span { {t("Account")} }
                        // A plan with weekly limits shows its usage instead of dollars.
                        if !app.plan.read()["usage_week"].is_object() && let Some(b) = *app.balance.read() { span { class: "bal", {usd(b)} } }
                    }
                    crate::UsageBars {}
                } else {
                    button { class: "account", onclick: move |_| { app.overlay.set(Overlay::None); app.screen.set(Screen::Account) }, span { {t("Account")} } }
                }
                // GitHub, X and Reddit above More info; API docs on the bottom line to save a row.
                // Not in the Play build: those pages sell plans and list uncensored models,
                // and the X and Reddit posts are about the same models.
                if !PLAY { div { class: "social",
                    a { href: "https://github.com/Obscurify-ai", aria_label: "Obscurify.ai on GitHub",
                        svg { view_box: "0 0 16 16", width: "20", height: "20", fill: "currentColor", path { d: "M8 0C3.58 0 0 3.58 0 8c0 3.54 2.29 6.53 5.47 7.59.4.07.55-.17.55-.38 0-.19-.01-.82-.01-1.49-2.01.37-2.53-.49-2.69-.94-.09-.23-.48-.94-.82-1.13-.28-.15-.68-.52-.01-.53.63-.01 1.08.58 1.23.82.72 1.21 1.87.87 2.33.66.07-.52.28-.87.51-1.07-1.78-.2-3.64-.89-3.64-3.95 0-.87.31-1.59.82-2.15-.08-.2-.36-1.02.08-2.12 0 0 .67-.21 2.2.82.64-.18 1.32-.27 2-.27.68 0 1.36.09 2 .27 1.53-1.04 2.2-.82 2.2-.82.44 1.1.16 1.92.08 2.12.51.56.82 1.27.82 2.15 0 3.07-1.87 3.75-3.65 3.95.29.25.54.73.54 1.48 0 1.07-.01 1.93-.01 2.2 0 .21.15.46.55.38A8.013 8.013 0 0016 8c0-4.42-3.58-8-8-8z" } } }
                    a { href: "https://x.com/obscurifyai", aria_label: "Obscurify.ai on X",
                        svg { view_box: "0 0 24 24", width: "20", height: "20", fill: "currentColor", path { d: "M14.234 10.162 22.977 0h-2.072l-7.591 8.824L7.251 0H.258l9.168 13.343L.258 24H2.33l8.016-9.318L16.749 24h6.993zm-2.837 3.299-.929-1.329L3.076 1.56h3.182l5.965 8.532.929 1.329 7.754 11.09h-3.182z" } } }
                    a { href: "https://www.reddit.com/r/ObscurifyAI/", aria_label: "r/ObscurifyAI on Reddit",
                        svg { view_box: "0 0 24 24", width: "20", height: "20", fill: "currentColor", path { d: "M12 0C5.373 0 0 5.373 0 12c0 3.314 1.343 6.314 3.515 8.485l-2.286 2.286C.775 23.225 1.097 24 1.738 24H12c6.627 0 12-5.373 12-12S18.627 0 12 0Zm4.388 3.199c1.104 0 1.999.895 1.999 1.999 0 1.105-.895 2-1.999 2-.946 0-1.739-.657-1.947-1.539v.002c-1.147.162-2.032 1.15-2.032 2.341v.007c1.776.067 3.4.567 4.686 1.363.473-.363 1.064-.58 1.707-.58 1.547 0 2.802 1.254 2.802 2.802 0 1.117-.655 2.081-1.601 2.531-.088 3.256-3.637 5.876-7.997 5.876-4.361 0-7.905-2.617-7.998-5.87-.954-.447-1.614-1.415-1.614-2.538 0-1.548 1.255-2.802 2.803-2.802.645 0 1.239.218 1.712.585 1.275-.79 2.881-1.291 4.64-1.365v-.01c0-1.663 1.263-3.034 2.88-3.207.188-.911.993-1.595 1.959-1.595Zm-8.085 8.376c-.784 0-1.459.78-1.506 1.797-.047 1.016.64 1.429 1.426 1.429.786 0 1.371-.369 1.418-1.385.047-1.017-.553-1.841-1.338-1.841Zm7.406 0c-.786 0-1.385.824-1.338 1.841.047 1.017.634 1.385 1.418 1.385.785 0 1.473-.413 1.426-1.429-.046-1.017-.721-1.797-1.506-1.797Zm-3.703 4.013c-.974 0-1.907.048-2.77.135-.147.015-.241.168-.183.305.483 1.154 1.622 1.964 2.953 1.964 1.33 0 2.47-.81 2.953-1.964.057-.137-.037-.29-.184-.305-.863-.087-1.795-.135-2.769-.135Z" } } }
                } }
                if !PLAY { details { class: "more",
                    summary { {t("More info")} }
                    div { class: "links",
                        a { href: "{api::BASE}/tools", {t("All tools")} }
                        a { href: "{api::BASE}/models", {t("All models")} }
                        a { href: "{api::BASE}/about", {t("About")} }
                        a { href: "{api::BASE}/faq", {t("FAQ")} }
                        a { href: "{api::BASE}/guides", {t("Guides")} }
                    }
                } }
                div { class: "legal",
                    if !PLAY { a { href: "{api::BASE}/api-docs", {t("API docs")} } }
                    a { href: "{api::BASE}/privacy", {t("Privacy")} }
                    a { href: "{api::BASE}/terms", {t("Terms")} }
                    a { href: "{api::BASE}/canary", {t("Canary")} }
                    a { href: "{api::BASE}/contact", {t("Support")} }
                }
            }
        }
    }
}

const REASONING: [&str; 5] = ["*thinking*", "*reasoning*", "*deepseek-r1*", "*-r1-*", "*magistral*"];

/// Matched as well as the server's uncensored list, in case it hasn't loaded yet.
const UNCENSORED: [&str; 3] = ["*abliterated*", "*uncensored*", "*venice*"];
/// Roleplay and creative fine-tunes the Play build leaves out too: they write sexual content readily,
/// which Play doesn't allow. (The server's Roleplay tag is checked as well.)
const PLAY_LEFT_OUT: [&str; 34] = ["*mythomax*", "*remm-slerp*", "*rocinante*", "*magnum*", "*hanami*", "*euryale*", "*lunaris*",
    "*weaver*", "*lumimaid*", "*cydonia*", "*magidonia*", "*storybreaker*", "*tenyxchat*", "*aion-rp*", "*airoboros*",
    "thedrummer/*", "sao10k/*", "anthracite-org/*", "neversleep/*", "nothingiisreal/*", "undi95/*", "gryphe/*",
    "marinaraspaghetti/*", "galrionsoftworks/*", "inflatebot/*", "readyart/*", "*-rp", "*-rp-*", "*heretic*",
    "*luminous*", "*nsfw*", "*erotic*", "*lewd*", "*roleplay*"];

/// Whether this build offers the model: always, except that the Play build leaves out uncensored and
/// roleplay models, which Google Play's AI content rules don't allow. `uncensored`: the server's list.
pub fn offered(m: &Model, uncensored: &[String]) -> bool {
    !PLAY || !(UNCENSORED.iter().chain(&PLAY_LEFT_OUT).any(|p| glob(&m.id, p))
        || uncensored.iter().any(|p| glob(&m.id, p))
        || m.categories.iter().any(|c| c == "Roleplay" || c == "Uncensored"))
}

/// The Play build: a chosen model that isn't offered (or isn't listed once the list has loaded)
/// is swapped for the free model before anything is sent.
pub fn keep_offered(mut app: App) {
    if !PLAY { return }
    let model = app.settings.peek().model.clone();
    let ok = {
        let ms = app.models.peek();
        let un = app.uncensored.peek();
        let probe = Model { id: model.clone(), ..Default::default() };
        offered(&probe, &un) && (ms.is_empty() || ms.iter().any(|m| m.id == model))
    };
    if !ok {
        app.settings.write().model = crate::FREE_MODEL.into();
        app.save_settings();
    }
}

const REASONS: [&str; 6] = ["Sexual", "Hateful", "Violent or dangerous", "Self-harm", "Illegal", "Other"];

/// `s` cut to at most `max` bytes, on a character boundary.
fn cut(s: &str, max: usize) -> &str {
    let mut end = s.len().min(max);
    while !s.is_char_boundary(end) { end -= 1 }
    &s[..end]
}

/// The Play build: reports an answer to Obscurify through the contact form (Play requires AI apps to
/// let people flag output in the app). Chats are only on the phone, so the report carries the answer
/// and the question it answered; nothing goes out unless it's sent.
#[component]
fn Report(i: usize, done: EventHandler) -> Element {
    let app = use_context::<App>();
    let mut reason = use_signal(|| None::<&'static str>);
    let mut note = use_signal(String::new);
    let mut busy = use_signal(|| false);
    let send = move |_| {
        let Some(why) = *reason.peek() else { return app.say("Pick a reason") };
        let (question, answer, model) = {
            let c = app.conv.peek();
            let Some(a) = c.messages.get(i) else { return };
            let q = c.messages[..i].iter().rev().find(|m| m.role == "user").map(|m| m.content.clone()).unwrap_or_default();
            (q, a.content.clone(), a.model.clone())
        };
        let head = format!("Content report from the {} app ({}, {})\nReason: {why}\nModel: {model}\nNote: {}\n\n--- Question ---\n{}\n\n--- Answer ---\n",
            if crate::IOS { "iPhone" } else { "Android" }, if crate::IOS { "App Store" } else { "Google Play" },
            env!("CARGO_PKG_VERSION"), cut(note.peek().trim(), 500), cut(&question, 1200));
        // The contact form takes 5000 bytes.
        let message = format!("{head}{}", cut(&answer, 4900usize.saturating_sub(head.len())));
        busy.set(true);
        bg(async move {
            match api::public("POST", "/contact", Some(json!({"name": "Content report", "message": message}))).await {
                Ok(_) => { app.say("Reported. Thank you."); done.call(()) }
                Err(e) => app.say(api::msg(e)),
            }
            busy.set(false);
        });
    };
    rsx! {
        div { class: "report stack",
            p { class: "muted", "Report this answer to Obscurify. The answer and your question are sent with the report; nothing else from your chats is." }
            div { class: "toggles",
                for r in REASONS {
                    button { class: if *reason.read() == Some(r) { "chip on" } else { "chip" }, onclick: move |_| reason.set(Some(r)), "{r}" }
                }
            }
            textarea { class: "field", rows: 2, placeholder: "Anything to add (optional)", oninput: move |e| note.set(e.value()) }
            div { class: "row", style: "border: 0; justify-content: flex-end",
                button { class: "bare", onclick: move |_| done.call(()), "Cancel" }
                button { class: "go", disabled: *busy.read(), onclick: send, if *busy.read() { "Sending…" } else { "Send report" } }
            }
        }
    }
}
/// Roleplay and everything after Frontier (privacy, then use cases) come from the `categories` the
/// server tags models with.
const CATEGORIES: [&str; 17] = ["Favorites", "All", "Free", "Cheap", "Reasoning", "Uncensored", "Roleplay", "Frontier",
    "Zero retention", "TEE", "Writing", "Security", "Legal", "Translation", "Languages", "Code tools", "Documents"];

/// Puts the listed favorites in a new order. Favorites the picker doesn't show (Encrypted on, a
/// provider picked, the Play build) keep their places.
pub fn reorder_favorites(mut app: App, listed: Vec<String>) {
    let current = app.settings.peek().favorites.clone();
    let mut order = listed.iter().filter(|id| current.contains(id));
    let next: Vec<String> = current.iter().map(|id| if listed.contains(id) { order.next().unwrap_or(id).clone() } else { id.clone() }).collect();
    if next != current {
        app.settings.write().favorites = next;
        app.save_settings();
    }
}

/// What the server says a locked model needs on this account's plans (frontier, uncensored);
/// `None` until it has said, then the usual plan names are shown.
static LOCKS: std::sync::Mutex<(Option<String>, Option<String>)> = std::sync::Mutex::new((None, None));

pub fn set_locks(frontier: Option<&str>, uncensored: Option<&str>) {
    *LOCKS.lock().unwrap() = (frontier.map(String::from), uncensored.map(String::from));
}

/// The words for a locked model: "Needs Casual or Pro", "Opens once you've added $5".
fn lock_text(needs: &str) -> String {
    let locks = LOCKS.lock().unwrap();
    let said = if needs == "Pro" { locks.1.clone() } else { locks.0.clone() };
    said.unwrap_or_else(|| format!("Needs {needs}"))
}

/// What the app says when a locked model is tapped.
fn lock_sentence(name: &str, needs: &str) -> String {
    let text = lock_text(needs);
    match text.strip_prefix("Needs ") {
        Some(plans) => format!("{name} needs the {plans} plan"),
        None => format!("{name}: {text}"),
    }
}

static MODELS_CHECKED_AT: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

pub fn note_models_checked() {
    MODELS_CHECKED_AT.store(store::now(), std::sync::atomic::Ordering::SeqCst);
}

pub fn reset_models_checked() {
    MODELS_CHECKED_AT.store(0, std::sync::atomic::Ordering::SeqCst);
}

/// Precomputes category, privacy, access, and price labels once per catalog update so opening the
/// model picker never runs glob patterns or formatting across hundreds of rows.
pub(crate) fn refresh_model_flags(models: &mut [Model], frontier: &[String], uncensored: &[String]) {
    for m in models.iter_mut() {
        m.is_cheap = m.free || (m.request == 0.0 && m.prompt <= 0.000_000_25 && m.completion <= 0.000_000_5);
        m.is_reasoning = REASONING.iter().any(|p| glob(&m.id, p));
        m.is_frontier = frontier.iter().any(|p| glob(&m.id, p));
        m.is_uncensored = uncensored.iter().any(|p| glob(&m.id, p));
        m.zdr = m.categories.iter().any(|c| c == "Zero retention");
        m.tee = m.categories.iter().any(|c| c == "TEE");
        m.price_label = per_million(m);
    }
}

/// The plan a model needs that the account doesn't have (O(1) using precomputed model flags).
fn needs_plan_for(m: &Model, access: Option<Access>) -> Option<&'static str> {
    let a = access?;
    if !a.uncensored && m.is_uncensored {
        Some("Pro")
    } else if !a.frontier && m.is_frontier {
        Some("Casual or Pro")
    } else {
        None
    }
}

/// The plan a model needs that the account doesn't have (uncensored models need Pro, frontier
/// models Casual or Pro, as the server enforces). Nothing is locked until the plan is known.
fn needs_plan(id: &str, access: Option<Access>, frontier: &[String], uncensored: &[String]) -> Option<&'static str> {
    let a = access?;
    if !a.uncensored && uncensored.iter().any(|p| glob(id, p)) {
        Some("Pro")
    } else if !a.frontier && frontier.iter().any(|p| glob(id, p)) {
        Some("Casual or Pro")
    } else {
        None
    }
}

#[component]
fn Models() -> Element {
    let mut app = use_context::<App>();
    // Which models can answer right now, checked off the UI thread when opening the picker (skipped if checked recently at startup).
    use_future(move || async move {
        let mut app = app;
        if store::now() - MODELS_CHECKED_AT.load(std::sync::atomic::Ordering::SeqCst) < 30_000 {
            return;
        }
        let Ok(Ok(down)) = tokio::spawn(async {
            let v = api::public("GET", "/models", None).await?;
            let down: std::collections::HashSet<String> = v["data"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|m| m["available"] == false)
                .filter_map(|m| m["id"].as_str().map(String::from))
                .collect();
            Ok::<_, String>(down)
        })
        .await
        else {
            return;
        };
        note_models_checked();
        if app.models.peek().iter().any(|m| m.available == down.contains(m.id.as_str())) {
            for m in app.models.write().iter_mut() { m.available = !down.contains(m.id.as_str()) }
        }
    });
    let fav_ok = {
        let s = app.settings.read();
        let encrypting = s.encrypted && api::has_session();
        let ms = app.models.read();
        s.favorites.iter().any(|f| !encrypting || ms.iter().any(|m| &m.id == f && m.e2ee))
    };
    let mut cat = use_signal(move || if fav_ok { "Favorites" } else { "All" });
    let mut q = use_signal(String::new);
    let mut prov = use_signal(|| None::<String>);
    let settings = app.settings.read();
    let current = settings.model.clone();
    let favs = &settings.favorites;
    let fav_set: std::collections::HashSet<&str> = favs.iter().map(|s| s.as_str()).collect();
    let encrypted = settings.encrypted && api::has_session();
    let access = *app.access.read();
    let models = app.models.read();
    let query = q.read().trim().to_lowercase();
    let search_words = query.split_whitespace();
    let c = *cat.read();
    let in_cat = |m: &Model, k: &str, fset: &std::collections::HashSet<&str>| {
        match k {
            "Favorites" => fset.contains(m.id.as_str()),
            "Free" => m.free,
            "Cheap" => m.is_cheap,
            "Reasoning" => m.is_reasoning,
            "Uncensored" => m.is_uncensored,
            "Frontier" => m.is_frontier,
            "All" => true,
            _ => m.categories.iter().any(|c| c == k),
        }
    };
    // Categories with models the plan can use come first and ones it can't use any of last;
    // empty ones are hidden (Favorites stays, to say how to fill it).
    let chips_memo = use_memo(move || {
        let s = app.settings.read();
        let enc = s.encrypted && api::has_session();
        let fset: std::collections::HashSet<&str> = s.favorites.iter().map(|f| f.as_str()).collect();
        let acc = *app.access.read();
        let ms_all = app.models.read();
        let mut out: Vec<(&'static str, bool)> = CATEGORIES.iter().filter(|&&k| !PLAY || !matches!(k, "Uncensored" | "Roleplay")).filter_map(|&k| {
            let match_k = |m: &Model| {
                match k {
                    "Favorites" => fset.contains(m.id.as_str()),
                    "Free" => m.free,
                    "Cheap" => m.is_cheap,
                    "Reasoning" => m.is_reasoning,
                    "Uncensored" => m.is_uncensored,
                    "Frontier" => m.is_frontier,
                    "All" => true,
                    _ => m.categories.iter().any(|c| c == k),
                }
            };
            let mut ms = ms_all.iter().filter(|m| (!enc || m.e2ee) && match_k(m)).peekable();
            if ms.peek().is_none() { return (k == "Favorites" || k == "All").then_some((k, false)) }
            Some((k, ms.all(|m| needs_plan_for(m, acc).is_some())))
        }).collect();
        out.sort_by_key(|&(_, locked)| locked);
        out
    });
    let chips = chips_memo();
    let needs = |m: &Model| needs_plan_for(m, access);
    // A search looks through every model, whatever category is picked.
    let shown: Vec<&Model> = models.iter()
        .filter(|m| !encrypted || m.e2ee)
        .filter(|m| !query.is_empty() || in_cat(m, c, &fav_set))
        .filter(|m| {
            if query.is_empty() {
                return true;
            }
            let fallback;
            let haystack = if m.search_lower.is_empty() {
                fallback = format!("{} {}", m.name, m.id).to_lowercase();
                &fallback
            } else {
                &m.search_lower
            };
            search_words.clone().all(|word| haystack.contains(word))
        })
        .collect();
    // Only providers with models in the category (or the search) are offered; a picked provider
    // the category doesn't have stops filtering until one that has it is picked again.
    let mut providers: Vec<String> = shown
        .iter()
        .flat_map(|m| {
            if m.providers.is_empty() {
                vec![provider_str(m).into_owned()]
            } else {
                m.providers.clone()
            }
        })
        .filter(|p| !p.is_empty())
        .collect();
    providers.sort_by_key(|p| p.to_lowercase());
    providers.dedup();
    let chosen = prov.read().clone().filter(|p| providers.contains(p));
    let (usable, locked): (Vec<Model>, Vec<Model>) = shown.into_iter()
        .filter(|m| chosen.as_deref().is_none_or(|p| model_has_provider(m, p)))
        .cloned()
        .partition(|m| needs(m).is_none());
    let locked: Vec<(Model, &'static str)> = locked.into_iter().map(|m| { let n = needs(&m).unwrap_or(""); (m, n) }).collect();
    // Favorites are one list in their own order, dragged by the handle: the ones the plan doesn't
    // include and the ones no longer offered stay in their places, so the order shown is the order
    // new chats follow. (The Play build never names a model it doesn't offer.)
    let ordering = c == "Favorites" && query.is_empty();
    let listed: Vec<(Model, Option<&'static str>, bool)> = if !ordering { vec![] } else {
        favs.iter().filter_map(|f| match models.iter().find(|m| &m.id == f) {
            Some(m) => ((!encrypted || m.e2ee) && chosen.as_deref().is_none_or(|p| model_has_provider(m, p))).then(|| (m.clone(), needs(m), false)),
            None => (!PLAY && !encrypted && chosen.is_none() && !models.is_empty())
                .then(|| (Model { id: f.clone(), name: f.clone(), ..Default::default() }, None, true)),
        }).collect()
    };
    let new_chats = if ordering { first_usable_favorite(&app) } else { None };
    let sortable = listed.len() > 1;
    let (usable, locked) = if ordering { (vec![], vec![]) } else { (usable, locked) };

    let lang = crate::i18n::active(&app);
    let t = |s: &'static str| crate::i18n::tr(lang, s);
    rsx! {
        div { class: "drawer", "data-back": "1", style: "width: 100%; max-width: none; border: 0",
            div { class: "bar",
                button { class: "icon", onclick: move |_| app.overlay.set(Overlay::None), "←" }
                div { class: "title", {t("Model")} }
                div { style: "width: 46px" }
            }
            input { class: "search", placeholder: t("Search models"), oninput: move |e| q.set(e.value()) }
            div { class: "toggles", style: "padding: 0 12px 8px",
                for (k, off) in chips {
                    button { class: format!("chip{}{}", if c == k && query.is_empty() { " on" } else { "" }, if off { " locked" } else { "" }), onclick: move |_| cat.set(k), {t(k)} }
                }
            }
            div { class: "toggles providers", style: "padding: 0 12px 8px",
                for p in providers {
                    button { class: if chosen.as_ref() == Some(&p) { "chip on" } else { "chip" },
                        onclick: { let p = p.clone(); move |_| { let same = prov.peek().as_ref() == Some(&p); prov.set(if same { None } else { Some(p.clone()) }) } }, "{p}" }
                }
            }
            div { class: "scroll", style: "padding: 0",
                if usable.is_empty() && locked.is_empty() && listed.is_empty() { p { class: "muted", style: "padding: 16px", if c == "Favorites" { {t("Star models to keep them here.")} } else { {t("No models")} } } }
                for (m, n, gone) in listed { ModelRow { key: "fav-{m.id}", m: m.clone(), selected: m.id == current, fav: fav_set.contains(m.id.as_str()), needs: n, lang, gone, sortable, new_chats: new_chats.as_ref() == Some(&m.id) } }
                for m in usable { ModelRow { key: "{m.id}", m: m.clone(), selected: m.id == current, fav: fav_set.contains(m.id.as_str()), needs: None, lang } }
                if !locked.is_empty() { h2 { class: "group", if !PLAY || crate::web_upgrade_allowed() { {t("Upgrade to use")} } else { {t("Not on your plan")} } } }
                for (m, n) in locked { ModelRow { key: "{m.id}", m: m.clone(), selected: m.id == current, fav: fav_set.contains(m.id.as_str()), needs: Some(n), lang } }
            }
        }
    }
}

pub fn toggle_favorite_model(mut app: App, id: &str) {
    let mut s = app.settings.write();
    if let Some(i) = s.favorites.iter().position(|f| f == id) {
        s.favorites.remove(i);
    } else {
        s.favorites.push(id.to_string());
    }
    drop(s);
    app.save_settings();
}

pub fn pick_model_row(mut app: App, id: &str) {
    let found = app.models.peek().iter().find(|m| m.id == id).cloned();
    let Some(m) = found else {
        if app.settings.peek().favorites.iter().any(|f| f == id) {
            app.say("This model is no longer offered");
        }
        return;
    };
    if let Some(plan) = needs_plan_for(&m, *app.access.peek()) {
        if PLAY && !crate::web_upgrade_allowed() {
            return app.say(lock_sentence(&m.name, plan));
        }
        app.say(lock_sentence(&m.name, plan));
        app.overlay.set(Overlay::None);
        app.screen.set(Screen::Account);
        return;
    }
    if !m.available {
        return app.say(format!("{} is unavailable right now", m.name));
    }
    app.settings.write().model = m.id;
    app.save_settings();
    app.overlay.set(Overlay::None);
}

/// A model in the picker. One the plan doesn't include (`needs` names the plan it needs) opens
/// Account, where the plan can be changed, instead of being chosen. One that can't answer right now
/// is greyed out and can't be chosen, and so is a favorite that is no longer offered (`gone`).
/// `sortable`: in the Favorites list, the row has a handle to drag it by (see BRIDGE).
/// `new_chats`: the favorite new chats start on.
#[component]
fn ModelRow(m: Model, selected: bool, fav: bool, needs: Option<&'static str>, lang: crate::i18n::Lang, #[props(default)] gone: bool, #[props(default)] sortable: bool, #[props(default)] new_chats: bool) -> Element {
    let t = |s: &'static str| crate::i18n::tr(lang, s);
    let class = format!("pick row{}{}", if selected { " on" } else { "" }, if needs.is_some() || gone || !m.available { " locked" } else { "" });
    rsx! {
        div { class, style: "padding: 10px 16px", aria_disabled: (gone || !m.available).then_some("true"), "data-model-id": "{m.id}", "data-fav": sortable.then(|| m.id.clone()),
            div { class: "grow",
                div { "{m.name}" if !gone && !m.available { {t(" (Unavailable)")} } if new_chats { span { class: "new-chats", {t("New chats")} } } }
                if !m.provider_label.is_empty() || m.zdr || m.tee {
                    div { class: if m.provider_label.is_empty() { "provider bare" } else { "provider" },
                        if !m.provider_label.is_empty() { "{m.provider_label}" }
                        if m.zdr { span { class: "badge", "ZDR" } }
                        if m.tee { span { class: "badge", "TEE" } }
                    }
                }
                div { class: "price", if let Some(plan) = needs { "{lock_text(plan)} · " } if gone { {t("No longer offered")} } else if !m.price_label.is_empty() { "{m.price_label}" } else { {per_million(&m)} } }
            }
            button { class: "bare star", style: if fav { "color: var(--g)" } else { "" }, if fav { "★" } else { "☆" } }
            if sortable {
                button { class: "bare handle", aria_label: "Move {m.name}",
                    svg { view_box: "0 0 24 24", width: "20", height: "20", path { d: "M4 9h16M4 15h16", fill: "none", stroke: "currentColor", stroke_width: "2", stroke_linecap: "round" } }
                }
            }
        }
    }
}

/// What a chat waiting for the private wallet says (`private::REFILLING`).
fn refilling_text(at: u64) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let minutes = at.saturating_sub(now).div_ceil(60).max(1);
    let when = if minutes == 1 { "a minute".to_string() } else { format!("{minutes} minutes") };
    format!("Your private wallet is refilling. Your message will be sent in about {when}.")
}
