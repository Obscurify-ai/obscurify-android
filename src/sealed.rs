//! Sealed tools: Code Mode's web search and marketplace calls run in Obscurify's sealed tool VM
//! (a confidential VM, Intel TDX) instead of on Obscurify's server, as on the web (obscurify
//! docs/sealed-relay.md, "Sealed tools"). The phone checks the VM's attestation for a nonce of its
//! own (genuine TDX running the pinned guest OS boot registers and compose), pads `{lease, name,
//! arguments, request_id?}` to a fixed byte bucket, encrypts each call to the attested key with no
//! `Authorization` header, and decrypts the padded answer.
//!
//! The VM is pinned at build time (`OBSCURIFY_SEALED_TOOLS_URL`, `OBSCURIFY_SEALED_TOOLS_COMPOSE`,
//! optional `OBSCURIFY_SEALED_TOOLS_BOOT`). The sealed path is taken only when `/code_mode` names
//! the pinned VM; otherwise tools go to the server as before.

use crate::{App, api, code};
use obscurify_tee_verify::e2ee;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

const DEFAULT_URL: &str = "https://2f8529d5f8deaa823b88262719630eddad540043-8095.dstack-pha1-prod9.phala.network";
const DEFAULT_COMPOSE: &str = "633b4353cf739f0744ae3618308c9cbe1c517d9da0bde1f1c2140c1446906a01";
const DEFAULT_BOOT: &str = "5116a21bf8d014d61cfbbfa57ed567336731447d45139cde3102515ec9d38905";

const PIN: Option<(&str, &str)> = match (option_env!("OBSCURIFY_SEALED_TOOLS_URL"), option_env!("OBSCURIFY_SEALED_TOOLS_COMPOSE")) {
    (Some(url), Some(compose)) => Some((url, compose)),
    (None, None) => Some((DEFAULT_URL, DEFAULT_COMPOSE)),
    _ => None,
};
const BOOT_PIN: Option<&str> = match option_env!("OBSCURIFY_SEALED_TOOLS_BOOT") {
    Some(b) => Some(b),
    None => Some(DEFAULT_BOOT),
};

const SERVICE: &str = "obscurify-sealed-tools";
const REQUIRED: &[&str] = &["nonce_binding", "tdx_hardware", "gateway_code", "e2ee_key"];
const REATTEST_MS: i64 = 10 * 60 * 1000;
const MAX_REFRESHES: u32 = 5;
const PAD_BUCKETS: &[usize] = &[4096, 16384, 65536, 262144];

/// The attested key and when it was checked.
static ATTESTED: Mutex<Option<(String, i64)>> = Mutex::new(None);
/// Ed25519 tool leases by chat (`chat_id`, `ticket`, `credit_usd`, `until_ms`): two chats never share one.
static TICKETS: Mutex<Vec<(String, String, f64, i64)>> = Mutex::new(Vec::new());

fn pin() -> Option<(&'static str, String)> {
    let (url, compose) = PIN?;
    let url = url.trim_end_matches('/');
    (url.starts_with("https://") && compose.len() == 64).then(|| (url, compose.to_ascii_lowercase()))
}

fn boot_pin() -> Option<String> {
    BOOT_PIN.filter(|b| b.len() == 64 && b.bytes().all(|c| c.is_ascii_hexdigit())).map(|b| b.to_ascii_lowercase())
}

/// The server's `sealed_tools` names the VM this build pins.
pub fn matches(advertised: &Value) -> bool {
    let boot_ok = match boot_pin() {
        Some(b) => advertised["boot"].as_str().is_none_or(|ab| ab == b),
        None => true,
    };
    boot_ok && pin().is_some_and(|(url, compose)| advertised["url"].as_str() == Some(url) && advertised["compose"].as_str() == Some(compose.as_str()))
}

fn tool_name(path: &str) -> Option<&'static str> {
    match path {
        "/web_search" => Some("web_search"),
        "/search" => Some("market_search"),
        "/inspect" => Some("market_inspect"),
        "/call" => Some("market_call"),
        _ => None,
    }
}

fn pad_json(obj: &Value) -> String {
    let raw = obj.to_string();
    let len = raw.len();
    let Some(&bucket) = PAD_BUCKETS.iter().find(|&&b| b >= len + 16) else {
        return raw;
    };
    let mut padded = obj.clone();
    if let Some(map) = padded.as_object_mut() {
        map.insert("_p".to_string(), Value::String("0".repeat(bucket.saturating_sub(len + 10))));
    }
    padded.to_string()
}

const NOT_VERIFIED: &str = "Not encrypted: the enclave's attestation didn't verify, so nothing was sent.";
const UNAVAILABLE: &str = "Tools are not available right now.";

/// The key to encrypt to: the VM's attestation for a fresh nonce, checked on the phone.
async fn attest() -> Result<String, String> {
    if let Some((key, at)) = ATTESTED.lock().unwrap().clone() && crate::store::now() - at < REATTEST_MS {
        return Ok(key);
    }
    let (url, compose) = pin().ok_or(UNAVAILABLE)?;
    let boot = boot_pin();
    let nonce = obscurify_tee_verify::new_nonce();
    let text = match api::outside("GET", &format!("{url}/aci/attestation?nonce={nonce}"), &[], None, 60).await {
        Ok(t) => t,
        Err(e) if api::status_of(&e).0 == 0 || api::transient(&e) => return Err(e),
        Err(e) => return Err(format!("Not encrypted: the enclave's attestation couldn't be fetched (error {}), so nothing was sent.", api::status_of(&e).0)),
    };
    let options = obscurify_tee_verify::Options {
        pccs_url: format!("{}/tee/pccs", api::base()),
        base_rpc_url: None,
        expected_boot: boot.clone(),
        ..Default::default()
    };
    let att_text = text.clone();
    let att_nonce = nonce.clone();
    let report = tokio::spawn(async move { obscurify_tee_verify::verify_attestation(&att_text, &att_nonce, &options).await })
        .await
        .map_err(|_| NOT_VERIFIED.to_string())?;
    let passed = |id: &str| report.checks.iter().any(|c| c.id == id && c.status == obscurify_tee_verify::Status::Pass);
    let doc: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    let keyset = &doc["attestation"]["workload_keyset"];
    let key = e2ee::keyset_e2ee_key(keyset);
    let failed = report.checks.iter().any(|c| c.id != "approved_release" && c.status != obscurify_tee_verify::Status::Pass);
    let Some(key) = key.filter(|_| !failed && REQUIRED.iter().all(|id| passed(id))) else { return Err(NOT_VERIFIED.into()) };
    if report.compose_hash.as_deref() != Some(compose.as_str()) || keyset["service"] != SERVICE {
        return Err(NOT_VERIFIED.into());
    }
    if let Some(b) = boot && report.boot_digest.as_deref() != Some(b.as_str()) {
        return Err(NOT_VERIFIED.into());
    }
    *ATTESTED.lock().unwrap() = Some((key.clone(), crate::store::now()));
    Ok(key)
}

/// Chat `chat`'s Ed25519 tool lease, asked for on its own session (private session secret or cookie).
async fn ticket(chat: &str, want_usd: f64, strict: bool, force: bool, stop: &(dyn Fn() -> bool + Sync)) -> Result<String, String> {
    let now = crate::store::now();
    if !force
        && let Some((_, t, _, _)) = TICKETS.lock().unwrap().iter().find(|(c, _, credit, until)| c == chat && *until > now && (!strict || *credit >= want_usd))
    {
        return Ok(t.clone());
    }
    let req = if want_usd > 0.0 {
        if strict { json!({"lease_usd": want_usd, "strict": true}) } else { json!({"lease_usd": want_usd}) }
    } else {
        json!({})
    };
    let v = api::web_post_on_until("/web/tools/ticket", &req, 30, Some(chat), stop).await?;
    let t = v["ticket"].as_str().filter(|t| !t.is_empty()).ok_or(UNAVAILABLE)?.to_string();
    let credit = v["credit_usd"].as_str().and_then(|s| s.parse::<f64>().ok()).or_else(|| v["credit_usd"].as_f64()).unwrap_or(0.0);
    let life = v["expires_in"].as_i64().unwrap_or(3600);
    let mut tickets = TICKETS.lock().unwrap();
    tickets.retain(|(c, _, _, until)| c != chat && *until > now);
    tickets.push((chat.to_string(), t.clone(), credit, now + (life - 300).max(60) * 1000));
    Ok(t)
}

/// One sealed call: lease embedded inside padded plaintext, encrypted to the attested key with no
/// Authorization header, its padded answer decrypted with this call's own key.
async fn send(chat: &str, base_call: &Value, want_usd: f64, strict: bool, force_ticket: bool, timeout: u64, stop: &(dyn Fn() -> bool + Sync)) -> Result<Value, String> {
    let (url, _) = pin().ok_or(UNAVAILABLE)?;
    let own = |e: String| if matches!(api::status_of(&e).0, 401 | 402 | 409) { api::msg(e) } else { e };
    let key = attest().await.map_err(own)?;
    let lease = ticket(chat, want_usd, strict, force_ticket, stop).await.map_err(own)?;
    let mut call_obj = base_call.clone();
    call_obj["lease"] = Value::String(lease);
    let plain = json!({"messages": [{"role": "user", "content": pad_json(&call_obj)}]}).to_string();
    let session = e2ee::Session::new();
    let sealed = session.encrypt_request(&key, &plain).map_err(|e| format!("Not encrypted: {e}, so nothing was sent."))?;
    let headers = [
        (e2ee::HEADER_CLIENT_KEY, session.public_key_hex().to_string()),
        (e2ee::HEADER_MODEL_KEY, key),
        (e2ee::HEADER_SIGNING_ALGO, e2ee::SIGNING_ALGO.to_string()),
    ];
    let text = api::outside("POST", &format!("{url}/v1/tools/call"), &headers, Some(sealed.body), timeout).await?;
    let mut v: Value = serde_json::from_str(&text).map_err(|_| UNAVAILABLE.to_string())?;
    let content = v["choices"][0]["message"]["content"].as_str().unwrap_or("");
    if content.len() < 186 || !content.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(UNAVAILABLE.into());
    }
    session.decrypt_answer(&mut v).map_err(|_| UNAVAILABLE.to_string())?;
    serde_json::from_str(v["choices"][0]["message"]["content"].as_str().unwrap_or("")).map_err(|_| UNAVAILABLE.to_string())
}

pub async fn call(app: App, chat: &str, path: &str, body: &Value, timeout: u64, stop: Arc<AtomicBool>) -> Result<Value, String> {
    let name = tool_name(path).ok_or(UNAVAILABLE)?;
    let mut args = body.clone();
    let request_id = args.as_object_mut().and_then(|o| o.remove("request_id"));
    let mut base_call = json!({"name": name, "arguments": args});
    if let Some(id) = request_id.filter(|i| !i.is_null()) {
        base_call["request_id"] = json!(id.as_str().map(str::to_string).unwrap_or_else(|| id.to_string()));
    }
    let mut want_usd = 0.25;
    let mut strict = false;
    let mut force_ticket = false;
    let (mut delay, mut waits, mut refreshes) = (1000, 0, 0);
    let stopped = || stop.load(Ordering::SeqCst);
    loop {
        match send(chat, &base_call, want_usd, strict, force_ticket, timeout, &stopped).await {
            Ok(result) => {
                app.set_waiting(chat, false);
                return answer(name, result);
            }
            Err(e) if api::status_of(&e).0 == 402 && e.contains('\u{1}') && name == "market_call" && !strict => {
                want_usd = args["max_cost_usd"].as_f64().unwrap_or(0.5).max(0.25);
                strict = true;
                force_ticket = true;
            }
            Err(e) if matches!(api::status_of(&e).0, 401 | 409) && e.contains('\u{1}') && refreshes < MAX_REFRESHES => {
                refreshes += 1;
                if api::status_of(&e).0 == 409 {
                    *ATTESTED.lock().unwrap() = None;
                    force_ticket = false;
                } else {
                    TICKETS.lock().unwrap().retain(|(c, _, _, _)| c != chat);
                    force_ticket = true;
                }
            }
            Err(e) if api::transient(&e) && !(name == "market_call" && api::status_of(&e).0 == 503) && !stopped() => {
                let offline = api::status_of(&e).0 == 0 && !api::reachable().await;
                if !code::wait_again(app, chat, &mut delay, &mut waits, offline, &stopped).await {
                    return Err(format!("The tool request kept failing ({}). Try again later, or carry on without it.", api::msg(e)));
                }
            }
            Err(e) => {
                app.set_waiting(chat, false);
                return Err(api::msg(e));
            }
        }
    }
}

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
