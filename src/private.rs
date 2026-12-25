//! Private sessions (Unlinkable inference), on by default once signed in on this phone. The chat's requests
//! (`/web/chat/completions`, tools, held replies) go out with a session secret paid from a wallet of
//! blind vouchers kept here, and with no cookie, so the server can't tell which account a chat
//! belongs to, or which chats go together. The work is done by the open-source crate
//! `unlinkable-inference` (`manager`): the phone keeps only a seed derived from the account number and
//! the manager's state, and a new or wiped phone gets the wallet back at the next sign-in.
//!
//! Encrypted mode goes on the chat's session too: its attestation, sealed request and receipts.
//! The account page and buying vouchers still use the signed-in session.
//!
//! Every `Manager` call (including RSA blind-voucher restore/tick) runs on Tokio's worker pool
//! (`on_worker`), never on Dioxus's UI thread (`Thread-2`), so background crypto never blocks taps.

use crate::{api, store};
use serde_json::{json, Value};
use std::sync::{Mutex, OnceLock};
use unlinkable_inference::manager::Manager;
use unlinkable_inference::seed::{account_keys, normalize_credential, AccountKeys, Credential, Seed};

const SEED_FILE: &str = "unlinkable-seed.json";
const STATE_FILE: &str = "unlinkable-state.json";
/// How this phone signed in: "code" (an account code) or "number" (16 digits). None: before
/// codes existed, so a number. Chat sync is only for codes (sync.rs).
const KIND_FILE: &str = "account-kind.json";

fn state() -> &'static tokio::sync::Mutex<Option<Manager>> {
    static S: OnceLock<tokio::sync::Mutex<Option<Manager>>> = OnceLock::new();
    S.get_or_init(|| tokio::sync::Mutex::new(None))
}

fn seed_cache() -> &'static Mutex<Option<Option<String>>> {
    static C: OnceLock<Mutex<Option<Option<String>>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(None))
}

fn kind_cache() -> &'static Mutex<Option<Option<String>>> {
    static C: OnceLock<Mutex<Option<Option<String>>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(None))
}

fn cached_seed() -> Option<String> {
    let mut g = seed_cache().lock().unwrap();
    if let Some(ref v) = *g {
        return v.clone();
    }
    let v = store::load::<Option<String>>(SEED_FILE);
    *g = Some(v.clone());
    v
}

fn set_seed_cache(v: Option<String>) {
    *seed_cache().lock().unwrap() = Some(v);
}

fn cached_kind() -> Option<String> {
    let mut g = kind_cache().lock().unwrap();
    if let Some(ref v) = *g {
        return v.clone();
    }
    let v = store::load::<Option<String>>(KIND_FILE);
    *g = Some(v.clone());
    v
}

fn set_kind_cache(v: Option<String>) {
    *kind_cache().lock().unwrap() = Some(v);
}

async fn on_worker<T: Send + 'static>(f: impl std::future::Future<Output = T> + Send + 'static) -> Option<T> {
    tokio::spawn(f).await.ok()
}

/// While a chat waits for the wallet to refill (only when the manager is set to wait instead of
/// funding at once): about when it goes on (Unix seconds). The chat screen shows it above the
/// composer.
pub static REFILLING: dioxus::prelude::GlobalSignal<Option<u64>> = dioxus::prelude::Signal::global(|| None);
static REFILL_WAITERS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// On: there is a seed from signing in on this phone.
pub fn on() -> bool { cached_seed().is_some() }

/// The account key and seed for an account code or a 16-digit number, kept nowhere. Argon2id is
/// slow on purpose, so it runs off the UI thread.
pub async fn keys_of(code_or_number: &str) -> Result<AccountKeys, String> {
    let n = code_or_number.to_string();
    let (tx, rx) = futures_channel::oneshot::channel();
    std::thread::spawn(move || { let _ = tx.send(account_keys(&n)); });
    rx.await.map_err(|_| "Could not derive the key".to_string())?.map_err(|e| e.to_string())
}

/// The account key for the code or number (sent to sign in, instead of it), keeping its seed for
/// the wallet and which kind it was.
pub async fn keys(code_or_number: &str) -> Result<String, String> {
    let k = keys_of(code_or_number).await?;
    let hex: String = k.seed.0.iter().map(|b| format!("{b:02x}")).collect();
    store::save(SEED_FILE, &Some(hex.clone()));
    set_seed_cache(Some(hex));
    set_kind(kind_of(code_or_number).unwrap_or("number"));
    // A sign-in replaces whatever key chat sync moved to after a switch here (sync.rs), which may
    // belong to another account if that session ended without signing out.
    crate::sync::forget_moved_key();
    Ok(k.login_key)
}

/// "code" (an account code whose typo check holds), "number" (16 digits), or None for what was typed.
pub fn kind_of(input: &str) -> Option<&'static str> {
    match normalize_credential(input)? {
        Credential::Number(_) => Some("number"),
        Credential::Code(_) => Some("code"),
    }
}

/// This phone signed in with an account code (or converted to one).
pub fn has_code() -> bool { cached_kind().as_deref() == Some("code") }
pub fn set_kind(kind: &str) {
    let v = Some(kind.to_string());
    store::save(KIND_FILE, &v);
    set_kind_cache(v);
}

/// A new account code (96 random bits), made on the phone (the server never learns it).
pub fn new_code() -> String { unlinkable_inference::seed::new_account_code() }

/// Where requests go changed (Tor on or off): the manager connects again on its next
/// use, to the new address and with a client made for it (its state is saved after every call).
#[cfg(feature = "tor")]
pub fn reset() {
    if let Ok(mut s) = state().try_lock() {
        *s = None;
    } else {
        tokio::spawn(async { *state().lock().await = None; });
    }
}

/// Signing out: the seed and wallet go (they come back from the number at the next sign-in).
pub fn forget() {
    store::remove(SEED_FILE);
    store::remove(STATE_FILE);
    store::remove(KIND_FILE);
    set_seed_cache(None);
    set_kind_cache(None);
    if let Ok(mut s) = state().try_lock() {
        *s = None;
    } else {
        tokio::spawn(async { *state().lock().await = None; });
    }
}

/// Saved after every call (atomically: it holds money). A crash between saves loses nothing either:
/// `Manager::start` brings back whatever it missed.
async fn save_async(m: &Manager) {
    let bytes = m.state().into_bytes();
    let _ = tokio::task::spawn_blocking(move || store::save_bytes(STATE_FILE, &bytes)).await;
}

pub(crate) fn seed() -> Option<[u8; 32]> {
    let hex = cached_seed()?;
    let seed: Vec<u8> = (0..hex.len()).step_by(2).filter_map(|i| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok()).collect();
    seed.try_into().ok()
}

/// Under this balance an account whose API keys are in use gets the wallet's money back.
const GIVE_BACK_UNDER: f64 = 1.0;

/// An account whose API keys are in use (GET /get_user_balance `api_user`) keeps nothing ahead in
/// the wallet (a chat takes $1 when it needs it), and what the wallet holds goes back to the
/// balance when that is under $1, so the keys can spend it (contact obscurify:1284). Others keep
/// $2 ahead, privately.
async fn start() -> Result<Manager, String> {
    let seed = seed().ok_or("no seed")?;
    let saved = tokio::task::spawn_blocking(|| store::load::<Option<Value>>(STATE_FILE).map(|v| v.to_string()))
        .await
        .ok()
        .flatten();
    let account = api::get("/get_user_balance").await.unwrap_or(Value::Null);
    let api_user = account["api_user"].as_bool().unwrap_or(false);
    let mut m = Manager::connect(&api::base(), Seed(seed), saved.as_deref()).await.map_err(|e| format!("{e:#}"))?;
    m.api_key = api::post("/tokens", json!({})).await.ok().and_then(|v| v["token"].as_str().map(str::to_string));
    if api_user {
        m.policy.keep_cents = 0;
    }
    if let Err(e) = m.start().await {
        eprintln!("private: restore: {e:#}");
    }
    if api_user && account["balance"].as_f64().is_some_and(|b| b < GIVE_BACK_UNDER) {
        give_back(&mut m).await;
    }
    save_async(&m).await;
    Ok(m)
}

/// The wallet's money back onto the balance (`POST /vouchers/redeem`); open sessions' comes back
/// when they close. Only what the server took leaves the wallet.
async fn give_back(m: &mut Manager) {
    let codes = m.redeemable();
    let mut taken = Vec::new();
    for part in codes.chunks(20) {
        let Ok(v) = api::post("/vouchers/redeem", json!({"vouchers": part})).await else { break };
        for (code, r) in part.iter().zip(v["results"].as_array().into_iter().flatten()) {
            if matches!(r["status"].as_str(), Some("credited" | "already_redeemed")) {
                taken.push(code.clone());
            }
        }
    }
    if !taken.is_empty() {
        m.forget_vouchers(&taken);
    }
}

/// The app opened, or Account was shown: an account whose API keys are in use and whose balance
/// is under $1 gets this phone's wallet money back (`start`). True when the wallet was started
/// for it, so the caller reads the balance again.
pub async fn give_back_if_needed(account: &Value) -> bool {
    if !account["api_user"].as_bool().unwrap_or(false) || !account["balance"].as_f64().is_some_and(|b| b < GIVE_BACK_UNDER) {
        return false;
    }
    on_worker(async {
        // A wallet already running gave back when it started.
        let running = state().lock().await.is_some();
        if running || spending().await["prepaid_millicents"].as_i64().unwrap_or(0) < 1_000 {
            return false;
        }
        ready().await.is_some()
    })
    .await
    .unwrap_or(false)
}

async fn ready() -> Option<tokio::sync::MutexGuard<'static, Option<Manager>>> {
    if !on() || !api::has_session() {
        return None;
    }
    let mut g = state().lock().await;
    if g.is_none() {
        match start().await {
            Ok(m) => *g = Some(m),
            Err(e) => {
                eprintln!("private: off for now: {e}");
                return None;
            }
        }
    }
    Some(g)
}

/// The session secret for held reply `reply`: `Ok(None)` when it isn't a private one.
pub async fn reply_secret(reply: &str) -> Result<Option<String>, String> {
    if !on() || !api::has_session() {
        return Ok(None);
    }
    let reply = reply.to_string();
    on_worker(async move {
        let mut g = ready().await.ok_or(NOT_STARTED)?;
        Ok(g.as_mut().ok_or(NOT_STARTED)?.reply(&reply))
    })
    .await
    .unwrap_or_else(|| Err(NOT_STARTED.to_string()))
}

pub const NOT_STARTED: &str = "A private session could not be started, so nothing was sent. Check your connection and try again.";
const USED_UP: &str = "Your balance is used up, so nothing was sent. Add funds, or pick a free model.";
const ALL_USED_UP: &str = "Your balance and this month's free usage are used up, so nothing was sent. Add funds to keep chatting.";

/// The session secret to send for chat `chat`, opening a session. `Ok(None)`: private sessions
/// aren't on here (signed in without the number); use the signed-in session. `Err`: they are on
/// and none could be had, so the request is not sent at all: never through the account instead.
pub async fn secret_for(chat: Option<&str>) -> Result<Option<String>, String> {
    secret_for_until(chat, &|| false).await
}

/// `secret_for`, stopping the refill wait early when `stop()` turns true.
pub async fn secret_for_until(chat: Option<&str>, stop: &(dyn Fn() -> bool + Sync)) -> Result<Option<String>, String> {
    if !on() || !api::has_session() {
        return Ok(None);
    }
    loop {
        if let Some(s) = open(chat).await? {
            return Ok(Some(s));
        }
        if stop() {
            return Err("Stopped before it was sent.".into());
        }
        // No money and no free-model pass, here or in the account.
        if !hold(stop).await {
            if stop() {
                return Err("Stopped before it was sent.".into());
            }
            return Err(limit_note().await.unwrap_or_else(|| ALL_USED_UP.into()));
        }
    }
}

/// What the account said when it last refused to fill the wallet, when that was a plan's weekly
/// or 5-hour limit used up (and when it starts over).
async fn limit_note() -> Option<String> {
    on_worker(async {
        let g = state().lock().await;
        g.as_ref()?.account_note().filter(|n| n.contains("usage is used up")).map(String::from)
    })
    .await
    .flatten()
}

/// When the manager says a chat waits for the wallet (set to wait instead of funding at once):
/// show it, keep its clock running until the chat may go on. False: nothing to wait for (the
/// account had nothing at the last contact) or `stop()` ended the wait.
async fn hold(stop: &(dyn Fn() -> bool + Sync)) -> bool {
    let Some(mut when) = on_worker(async {
        ready().await.and_then(|g| (*g).as_ref().and_then(Manager::refilling))
    })
    .await
    .flatten() else {
        return false;
    };
    REFILL_WAITERS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    // Cleared only once the last waiting chat leaves, Stop included.
    struct Shown;
    impl Drop for Shown {
        fn drop(&mut self) {
            if REFILL_WAITERS.fetch_sub(1, std::sync::atomic::Ordering::SeqCst) > 1 {
                return;
            }
            if !crate::away() {
                if dioxus::prelude::ReadableExt::peek(&REFILLING).is_some() { *REFILLING.write() = None }
                return;
            }
            dioxus::core::spawn_forever(async {
                while crate::away() { crate::sleep(1000).await }
                if REFILL_WAITERS.load(std::sync::atomic::Ordering::SeqCst) == 0
                    && dioxus::prelude::ReadableExt::peek(&REFILLING).is_some()
                {
                    *REFILLING.write() = None
                }
            });
        }
    }
    let _shown = Shown;
    loop {
        if stop() {
            return false;
        }
        // Every tick (the minutes left are counted from the clock as it's drawn), but not with the
        // iPhone app in the background: that write waits for the suspended page and holds up every
        // task (src/ios.rs).
        if !crate::away() { *REFILLING.write() = Some(when) }
        crate::sleep(2000).await;
        if stop() {
            return false;
        }
        match on_worker(async {
            let mut g = ready().await?;
            let m = g.as_mut()?;
            m.tick().await;
            save_async(m).await;
            Some(m.refilling())
        })
        .await
        .flatten() {
            Some(Some(w)) => when = w,
            Some(None) | None => break,
        }
    }
    true
}

/// Money was added to the account, or its plan changed, here (a moment of the account's own):
/// the wallet asks it now.
pub async fn money_added() {
    let _ = on_worker(async {
        if let Some(mut g) = ready().await
            && let Some(m) = g.as_mut()
        {
            m.money_added().await;
            save_async(m).await;
        }
    })
    .await;
}

async fn open(chat: Option<&str>) -> Result<Option<String>, String> {
    let chat = chat.ok_or(NOT_STARTED)?;
    open_for(chat).await
}

/// Session secret for `chat_id` without showing a refill banner: `Ok(None)` when private sessions
/// are off, `Err` when private sessions are on and no session is funded.
pub async fn secret_for_quiet(chat_id: &str) -> Result<Option<String>, String> {
    if !on() || !api::has_session() {
        return Ok(None);
    }
    open_for(chat_id).await?.map(Some).ok_or_else(|| USED_UP.into())
}

async fn open_for(chat: &str) -> Result<Option<String>, String> {
    let chat = chat.to_string();
    on_worker(async move {
        let mut g = ready().await.ok_or(NOT_STARTED)?;
        let m = g.as_mut().ok_or(NOT_STARTED)?;
        let s = m.session(&chat).await.ok();
        save_async(m).await;
        Ok(s)
    })
    .await
    .unwrap_or_else(|| Err(NOT_STARTED.to_string()))
}

/// What to say when a request was refused for want of money, with nothing more to add: the
/// account had nothing when it was just asked, so what is left is what this phone holds.
pub async fn refused() -> String {
    let held = spending().await["prepaid_millicents"].as_i64().unwrap_or(0) as f64 / 100_000.0;
    match (held * 100.0).floor() as i64 {
        i64::MIN..1 => limit_note().await.unwrap_or_else(|| USED_UP.into()),
        c @ 1..100 => format!("This needs more than the {c}¢ you have left, so nothing was sent. Pick a cheaper model, or add funds."),
        c => format!("This needs more than the ${}.{:02} you have left, so nothing was sent. Pick a cheaper model, or add funds.", c / 100, c % 100),
    }
}

/// The session ran out (402): add more to it, more each time. False: there is nothing more to
/// add, so the request goes once more as the rest of the session's money (`REST_HEADER`).
pub async fn ran_out_until(secret: &str, attempt: u32, stop: &(dyn Fn() -> bool + Sync)) -> bool {
    loop {
        if stop() {
            return false;
        }
        if add(secret, attempt).await {
            return true;
        }
        if !hold(stop).await {
            return false;
        }
    }
}

async fn add(secret: &str, attempt: u32) -> bool {
    let secret = secret.to_string();
    on_worker(async move {
        if let Some(mut g) = ready().await
            && let Some(m) = g.as_mut()
        {
            let added = m.ran_out(&secret, attempt).await.is_ok();
            save_async(m).await;
            return added;
        }
        false
    })
    .await
    .unwrap_or(false)
}

/// The server asked this chat's session for a pass (a 403 with `x-pass-required: <label>`):
/// proof the account's plan gives what the request needs (a frontier or uncensored model,
/// free-model tokens), which says nothing of which account. True when one was shown: ask
/// again. False (the plan doesn't give it): show the error.
pub async fn needs_pass_until(secret: &str, label: &str, stop: &(dyn Fn() -> bool + Sync)) -> bool {
    loop {
        if stop() {
            return false;
        }
        let s = secret.to_string();
        let l = label.to_string();
        let answer = on_worker(async move {
            let mut g = ready().await?;
            let m = g.as_mut()?;
            let res = m.needs_pass(&s, &l).await.map_err(|_| ());
            save_async(m).await;
            Some(res)
        })
        .await
        .flatten();
        match answer {
            Some(Ok(retry)) => return retry,
            // The account gets that label and the stock ran out, and the manager waits for it.
            Some(Err(())) if hold(stop).await => continue,
            _ => return false,
        }
    }
}

/// The server no longer takes this session (401): the chat gets a new one next time.
pub async fn expired(secret: &str) {
    let secret = secret.to_string();
    let _ = on_worker(async move {
        if let Some(mut g) = ready().await
            && let Some(m) = g.as_mut()
        {
            m.expired(&secret);
            save_async(m).await;
        }
    })
    .await;
}

pub async fn note_reply(id: &str, secret: &str) {
    let id = id.to_string();
    let secret = secret.to_string();
    let _ = on_worker(async move {
        if let Some(mut g) = ready().await
            && let Some(m) = g.as_mut()
        {
            m.note_reply(&id, &secret);
            save_async(m).await;
        }
    })
    .await;
}

/// Every 30 s while the app runs: close quiet chats' sessions for their change, top up.
pub async fn tick() {
    let _ = on_worker(async {
        if let Some(mut g) = ready().await
            && let Some(m) = g.as_mut()
        {
            m.tick().await;
            save_async(m).await;
        }
    })
    .await;
}

/// A reply in `chat` said it cost this much (dollars): what its session still holds, as far as
/// this phone knows.
pub async fn note_cost_for(chat: &str, usd: f64) {
    let chat = chat.to_string();
    let _ = on_worker(async move {
        if let Some(m) = state().lock().await.as_mut() {
            m.note_cost(&chat, (usd * 100_000.0).round() as i64);
            save_async(m).await;
        }
    })
    .await;
}

/// What this phone's wallet holds and has spent, from what the phone keeps (no request names a
/// session): `{spent: [{at, millicents}], prepaid_millicents}`. `Null` when private sessions are off.
/// Read-only: uses the running manager if there is one, else reads the saved state without
/// starting anything (no restore, no top-up from the account).
pub async fn spending() -> Value {
    if !on() || !api::has_session() {
        return Value::Null;
    }
    on_worker(async {
        let g = state().lock().await;
        let s = match g.as_ref() {
            Some(m) => m.spending().await,
            None => {
                drop(g);
                return tokio::task::spawn_blocking(|| {
                    let saved = store::load::<Option<Value>>(STATE_FILE)?;
                    let w = saved.get("wallet").filter(|v| !v.is_null())?;
                    let w_json = match w {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    };
                    let wallet = unlinkable_inference::Wallet::from_json(&w_json).ok()?;
                    let mut spent = wallet.spending().to_vec();
                    let mut prepaid_millicents = wallet.balance_millicents(unlinkable_inference::Family::Paid);
                    for open in wallet.sessions() {
                        prepaid_millicents += open.left_millicents();
                        let used = open.funded_millicents - open.left_millicents();
                        if used > 0 {
                            spent.push(unlinkable_inference::Spend {
                                at: open.used_at.max(open.opened_at),
                                millicents: used,
                            });
                        }
                    }
                    Some(json!({ "spent": spent, "prepaid_millicents": prepaid_millicents }))
                })
                .await
                .ok()
                .flatten()
                .unwrap_or(Value::Null);
            }
        };
        serde_json::to_value(s).unwrap_or(Value::Null)
    })
    .await
    .unwrap_or(Value::Null)
}
