//! Sealed tools: Code Mode's web search and marketplace calls run in Obscurify's sealed tool VM
//! (a confidential VM, Intel TDX) instead of on Obscurify's server, as on the web (obscurify
//! docs/sealed-relay.md, "Sealed tools"). The phone checks the VM's attestation for a nonce of its
//! own (genuine TDX running exactly the compose this build pins), encrypts each call to the key that
//! attestation vouches for, and pays with a tool ticket the server issued for the chat. The server
//! learns who used which tool and what a paid call cost; the query, the tool's id, its input and
//! its output stay between the phone and the VM.
//!
//! The VM is pinned at build time (`OBSCURIFY_SEALED_TOOLS_URL`, `OBSCURIFY_SEALED_TOOLS_COMPOSE`):
//! a pin the server handed out would guard against nothing the server does. The sealed path is
//! taken only when the server's `/code_mode` names exactly the pinned VM; otherwise tools go to the
//! server as before, and a build without a pin behaves as before.

use crate::{App, api, code};
use dioxus::prelude::*;
use obscurify_tee_verify::e2ee;
use serde_json::{Value, json};
use std::sync::Mutex;

/// The VM this build trusts: its https address and the compose hash it must run.
const PIN: Option<(&str, &str)> = match (option_env!("OBSCURIFY_SEALED_TOOLS_URL"), option_env!("OBSCURIFY_SEALED_TOOLS_COMPOSE")) {
    (Some(url), Some(compose)) => Some((url, compose)),
    _ => None,
};

/// The service the VM's attested keyset must name.
const SERVICE: &str = "obscurify-sealed-tools";
/// Checks that must pass. The release check isn't one: it reads an app contract the VM (on
/// Phala's own KMS) doesn't have, and the exact compose pin is stricter.
const REQUIRED: &[&str] = &["nonce_binding", "tdx_hardware", "gateway_code", "e2ee_key"];
/// An attestation is trusted this long, then checked again.
const REATTEST_MS: i64 = 10 * 60 * 1000;
/// Times a call is asked again after the VM says the key (409) or the ticket (401) is stale.
const MAX_REFRESHES: u32 = 5;

/// The attested key and when it was checked.
static ATTESTED: Mutex<Option<(String, i64)>> = Mutex::new(None);
/// Tool tickets by chat (id, ticket, good until): two chats never share one.
static TICKETS: Mutex<Vec<(String, String, i64)>> = Mutex::new(Vec::new());

fn pin() -> Option<(&'static str, String)> {
    let (url, compose) = PIN?;
    let url = url.trim_end_matches('/');
    (url.starts_with("https://") && compose.len() == 64).then(|| (url, compose.to_ascii_lowercase()))
}

/// The server's `sealed_tools` names exactly the VM this build pins.
pub fn matches(advertised: &Value) -> bool {
    pin().is_some_and(|(url, compose)| advertised["url"].as_str() == Some(url) && advertised["compose"].as_str() == Some(compose.as_str()))
}

/// The VM's tool for a Code Mode tool path.
fn tool_name(path: &str) -> Option<&'static str> {
    match path {
        "/web_search" => Some("web_search"),
        "/search" => Some("market_search"),
        "/inspect" => Some("market_inspect"),
        "/call" => Some("market_call"),
        _ => None,
    }
}

const NOT_VERIFIED: &str = "Not encrypted: the enclave's attestation didn't verify, so nothing was sent.";
const UNAVAILABLE: &str = "Tools are not available right now.";

/// The key to encrypt to: the VM's attestation for a fresh nonce, checked on the phone.
async fn attest() -> Result<String, String> {
    if let Some((key, at)) = ATTESTED.lock().unwrap().clone() && crate::store::now() - at < REATTEST_MS {
        return Ok(key);
    }
    let (url, compose) = pin().ok_or(UNAVAILABLE)?;
    let nonce = obscurify_tee_verify::new_nonce();
    let text = match api::outside("GET", &format!("{url}/aci/attestation?nonce={nonce}"), &[], None, 60).await {
        Ok(t) => t,
        Err(e) if api::status_of(&e).0 == 0 || api::transient(&e) => return Err(e),
        Err(e) => return Err(format!("Not encrypted: the enclave's attestation couldn't be fetched (error {}), so nothing was sent.", api::status_of(&e).0)),
    };
    // No release check (see REQUIRED), so no call to its chain either.
    let options = obscurify_tee_verify::Options { pccs_url: format!("{}/tee/pccs", api::base()), base_rpc_url: None, ..Default::default() };
    let report = obscurify_tee_verify::verify_attestation(&text, &nonce, &options).await;
    let passed = |id: &str| report.checks.iter().any(|c| c.id == id && c.status == obscurify_tee_verify::Status::Pass);
    let doc: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    let keyset = &doc["attestation"]["workload_keyset"];
    let key = e2ee::keyset_e2ee_key(keyset);
    let failed = report.checks.iter().any(|c| c.id != "approved_release" && c.status != obscurify_tee_verify::Status::Pass);
    let Some(key) = key.filter(|_| !failed && REQUIRED.iter().all(|id| passed(id))) else { return Err(NOT_VERIFIED.into()) };
    if report.compose_hash.as_deref() != Some(compose.as_str()) || keyset["service"] != SERVICE {
        return Err(NOT_VERIFIED.into());
    }
    *ATTESTED.lock().unwrap() = Some((key.clone(), crate::store::now()));
    Ok(key)
}

/// Chat `chat`'s tool ticket, asked for on its own session (its private session's secret, or the
/// cookie), kept until five minutes before it expires.
async fn ticket(chat: &str) -> Result<String, String> {
    let now = crate::store::now();
    if let Some((_, t, _)) = TICKETS.lock().unwrap().iter().find(|(c, _, until)| c == chat && *until > now) {
        return Ok(t.clone());
    }
    let v = api::web_post_on("/web/tools/ticket", &json!({}), 30, Some(chat)).await?;
    let t = v["ticket"].as_str().filter(|t| !t.is_empty()).ok_or(UNAVAILABLE)?.to_string();
    let life = v["expires_in"].as_i64().unwrap_or(3600);
    let mut tickets = TICKETS.lock().unwrap();
    tickets.retain(|(c, _, until)| c != chat && *until > now);
    tickets.push((chat.to_string(), t.clone(), now + (life - 300).max(60) * 1000));
    Ok(t)
}

/// One sealed call: encrypted to the attested key, its answer decrypted with this call's own key.
async fn send(chat: &str, plain: &str, timeout: u64) -> Result<Value, String> {
    let (url, _) = pin().ok_or(UNAVAILABLE)?;
    // Only the VM's own 401 and 409 mean a stale ticket or key; the same from elsewhere is final.
    let own = |e: String| if matches!(api::status_of(&e).0, 401 | 409) { api::msg(e) } else { e };
    let key = attest().await.map_err(own)?;
    let ticket = ticket(chat).await.map_err(own)?;
    let session = e2ee::Session::new();
    let sealed = session.encrypt_request(&key, plain).map_err(|e| format!("Not encrypted: {e}, so nothing was sent."))?;
    let headers = [
        ("Authorization", format!("Bearer {ticket}")),
        (e2ee::HEADER_CLIENT_KEY, session.public_key_hex().to_string()),
        (e2ee::HEADER_MODEL_KEY, key),
        (e2ee::HEADER_SIGNING_ALGO, e2ee::SIGNING_ALGO.to_string()),
    ];
    let text = api::outside("POST", &format!("{url}/v1/tools/call"), &headers, Some(sealed.body), timeout).await?;
    let mut v: Value = serde_json::from_str(&text).map_err(|_| UNAVAILABLE.to_string())?;
    // The answer must come encrypted to this call's key: anything else is ignored.
    let content = v["choices"][0]["message"]["content"].as_str().unwrap_or("");
    if content.len() < 186 || !content.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(UNAVAILABLE.into());
    }
    session.decrypt_answer(&mut v).map_err(|_| UNAVAILABLE.to_string())?;
    serde_json::from_str(v["choices"][0]["message"]["content"].as_str().unwrap_or("")).map_err(|_| UNAVAILABLE.to_string())
}

/// A Code Mode tool call (`path` and `body` as the server's `/web/tools` takes them) run in the
/// sealed VM for chat `chat`. Answers as the server's endpoint does. A lost connection is waited
/// out as for the server's tools; a paid call keeps its request id, so the VM runs it once.
pub async fn call(mut app: App, chat: &str, path: &str, body: &Value, timeout: u64) -> Result<Value, String> {
    let name = tool_name(path).ok_or(UNAVAILABLE)?;
    let mut args = body.clone();
    let request_id = args.as_object_mut().and_then(|o| o.remove("request_id"));
    let mut sealed_call = json!({"name": name, "arguments": args});
    if let Some(id) = request_id.filter(|i| !i.is_null()) {
        sealed_call["request_id"] = json!(id.as_str().map(str::to_string).unwrap_or_else(|| id.to_string()));
    }
    let plain = json!({"messages": [{"role": "user", "content": sealed_call.to_string()}]}).to_string();
    let (mut delay, mut waits, mut refreshes) = (1000, 0, 0);
    loop {
        match send(chat, &plain, timeout).await {
            Ok(result) => {
                app.waiting.set(false);
                return answer(name, result);
            }
            // The VM restarted (a new key): attest again. The ticket ran out: ask for new ones.
            Err(e) if matches!(api::status_of(&e).0, 401 | 409) && e.contains('\u{1}') && refreshes < MAX_REFRESHES => {
                refreshes += 1;
                if api::status_of(&e).0 == 409 { *ATTESTED.lock().unwrap() = None } else { TICKETS.lock().unwrap().clear() }
            }
            // A paid call's 503 may have charged: not repeated.
            Err(e) if api::transient(&e) && !(name == "market_call" && api::status_of(&e).0 == 503) && !*app.stop.peek() => {
                // No answer from the VM is waited out for good only while Obscurify can't be
                // reached either (the phone is offline); a VM that's down is given up on.
                let offline = api::status_of(&e).0 == 0 && !api::reachable().await;
                if !code::wait_again(app, &mut delay, &mut waits, offline).await {
                    return Err(format!("The tool request kept failing ({}). Try again later, or carry on without it.", api::msg(e)));
                }
            }
            Err(e) => {
                app.waiting.set(false);
                return Err(api::msg(e));
            }
        }
    }
}

/// The VM's result as the server's endpoint answers: a free tool's output, or a paid call's
/// status, output and cost. A free tool that failed is an error.
fn answer(name: &str, r: Value) -> Result<Value, String> {
    let error = r["error"].as_str().filter(|e| !e.is_empty()).unwrap_or(UNAVAILABLE).to_string();
    if name == "market_call" {
        if r["ok"] != true && r["error"].is_string() && r["status"].is_null() {
            return Err(error);
        }
        let cost = r["cost_usd"].as_f64().or_else(|| r["cost_usd"].as_str().and_then(|c| c.parse().ok())).unwrap_or(0.0);
        return Ok(json!({"ok": r["ok"] == true, "status": r["status"], "output": r["output"], "truncated": r["truncated"] == true, "cost_usd": cost}));
    }
    if r["ok"] != true {
        return Err(error);
    }
    Ok(r["output"].clone())
}
