# Obscurify for Android

Private AI chat from [Obscurify](https://obscurify.ai): hundreds of models behind one anonymous account.
There's no email, username or password, only an account code: 20 characters made on the phone (accounts from before 2026-11 have a 16-digit number, which still signs in and can convert to a code). A payment goes straight on
the account's balance, or, if you choose, buys blind vouchers the server signs without seeing them, so
the payment can't be linked to the account it funds.

The app is a small, native Rust client of the Obscurify API (Dioxus 0.7 in the system WebView). Chats
are stored on the phone and sync, encrypted on the phone with a key from the account code (sync is only for accounts with a code), with
the website and other phones on the same number (`src/sync.rs`; the server holds only ciphertext).

## Features

- **Tools and Code.** Two switches in the message line, both on unless you turn them off. Tools: the assistant searches the web and finds and uses paid tools billed to the balance, calling them directly. Code: it runs code on the phone and makes charts and pages. With both on it calls tools directly and writes code only when the job needs it; with both off it's plain chat. Guests get them too, except paid tools.
- **Chat as a guest**, with no account.
- **A lost connection doesn't fail anything.** Tool calls and answers wait for up to 15 minutes and deliver when it's back. Paid calls carry a request id, so the server runs them once.
- **Long-running agent.** A reply can take 100 steps and a run 30 minutes, and keeps going in the background with a notification. What it has spent shows as it goes. A lost connection is waited out for as long as it takes. A request that keeps failing goes back to the model. Requests only ever append, which keeps the provider's prompt cache working, and a conversation near the model's context is compacted into a summary instead of having old results trimmed.
- **Nothing paid is thrown away.** A failed step retries by itself, then the answer stops, keeps its runs and tool results, and offers Continue; a new message carries them too, and they survive the app closing.
- **Answers keep going when the app closes.** A signed-in answer is written on the server whatever happens to the phone, and held there for up to an hour. A dropped connection picks it up from where it was, and one that died quietly while the phone slept is replaced the moment the app is back on screen or online; an app that was closed or killed finishes it into its chat when it opens again, and Code Mode carries on its run. Stop ends it on the server too.
- **Encrypted.** End-to-end encrypted chat with TEE models (confidential-computing enclaves), using [obscurify-tee-verify](https://github.com/Obscurify-ai/tee-verify). Before anything is sent, the phone checks the enclave gateway's attestation for a nonce of its own (a genuine Intel TDX machine running an approved gateway release) and encrypts every message to the key that attestation vouches for. Obscurify's server passes the request to the enclave without being able to read it, and each piece of the answer comes back encrypted to the phone's key. Then the receipt is checked: the reply's bytes are the ones the gateway signed, the enclave received exactly the conversation the phone encrypted, and the gateway verified the model host. Each answer gets a chip with the checks: "Encrypted" when every one passes, "Check failed" when one doesn't. If the attestation doesn't check out, the phone says "Not encrypted" and sends nothing. Chats from the old Verify mode keep their "Verified" or "Not verified" chips, since they weren't encrypted. While Encrypted is on, the picker lists only the models that take encrypted requests. Code still works: its tool calls travel inside the encrypted text (tee-verify's `tooltext`, with a random tag kept with each chat), the code runs in the phone's sandbox, and its result goes back encrypted in the next request, so the enclave never runs a tool and the server never sees one; every step's receipt is checked. Web search, the tool marketplace and summarizing long chats are off, since they would show the server the text (`api::ENCRYPTED_SERVER_TOOLS`); a build that pins Obscurify's sealed tool VM (below) turns web search and the marketplace back on, since they then run where the server can't read them, and never fall back to the server. On a private session the attestation, the request and the receipt all go on the chat's own session, never with the account's cookie, and each request states its own output limit (the server can't add one to a body it can't read).
- **Temp, Encrypted, Tor and Wipe** at the top of the chat list. Temp starts a chat that is never written to the phone. Tor connects through Tor inside the app (below). Wipe deletes every chat and setting on the phone but keeps the sign-in and the wallet, since unspent vouchers are money.
- **Tor, in the app.** Tap Tor and the app connects through Tor ([Arti](https://gitlab.torproject.org/tpo/core/arti)) and talks only to Obscurify's onion address. Until then Tor isn't started at all. "Always connect through Tor" (shown under the buttons once Tor is used) starts Tor with the app, and nothing goes around it: if Tor can't connect, requests fail. Where Tor itself is blocked, the app falls back to Tor's built-in bridges (obfs4 and Snowflake, through [lyrebird](https://gitlab.torproject.org/tpo/anti-censorship/pluggable-transports/lyrebird)) and starts with them next time. Through Tor, Code is off (the code runs with the phone's own connection) and media from tools shows as a button instead of loading. The Play app has no Tor.
- **Mirrors (Pro).** If obscurify.ai can't be reached at all (no DNS, no connection, a TLS reset), a Pro account's requests move to one of its mirrors, other addresses of the same server that the server gives the signed-in account. An error from the server never moves them. The next launch tries obscurify.ai first again.
- **Account number sign-in.**
  - Sign-up shows the number once.
  - The app keeps only the session, never the number.
  - You can replace the number from the Account page.
- **Chat.**
  - Answers stream in as they're written.
  - Web search, image attachments (shrunk on the phone before upload) and collapsible reasoning.
  - One attach button for photos and files. PDFs, spreadsheets (CSV, TSV, Excel, OpenDocument), Word, PowerPoint and text or code files are read on the phone and sent as text, so every model can use them. The file itself never leaves the phone.
  - Copy, Retry, Edit and Stop.
  - Markdown is rendered safely: raw HTML shows as text, links open in your browser, and remote images become links, so they never load by themselves and reveal your IP.
- **Code Mode.** The assistant can run Python (numpy, pandas, matplotlib) and JavaScript on the phone to calculate, analyze data and draw charts; build pages and small apps that open full screen; search the web; and use paid tools billed to your balance (at most $1 per reply).
  - Code runs in a WebView of its own with none of the app's bridges. It loads only the server's `/sandbox/` pages, whose CSP gives them an opaque origin and no network, and every other request is refused at the native layer. It talks to the app over one native message port.
  - Code, data and results stay on the phone; only tool calls leave it.
  - **Sealed tools.** A build with the sealed tool VM pinned (`OBSCURIFY_SEALED_TOOLS_URL` and `OBSCURIFY_SEALED_TOOLS_COMPOSE` at build time) runs web search and the marketplace in that VM when a signed-in account's server names exactly the same VM: the phone checks its attestation (genuine Intel TDX running exactly the pinned compose), encrypts each call to the key it vouches for, and pays with a tool ticket the server issues per chat, on that chat's private session. The server learns who used which tool and what a paid call cost, never the query, the tool's id, its input or its output. A pin from the server alone is never trusted: without the build's own pin, or when the server names another VM, tools go to the server as before.
- **Models.** Search, categories (Free, Cheap, Reasoning, Uncensored, Roleplay, Frontier) and favorites. Models and categories your plan includes come first; the rest are listed last.
- **Account.** Balance, plans, API key, referral link and transactions. A plan is paid from the balance; when that's too little, Upgrade goes straight to paying for the plan (Monero first, any other coin or card one tap away, 1 or 12 months) and the plan switches on when the payment confirms.
- **Add funds.** Pay by card, Bitcoin, Lightning or Monero.
  - By default it's a top-up tied to the account: the server puts every confirmed payment on the balance by itself, so you can close the app, and any device lists it under Payments.
  - In progress lists only payments with money in them: seen and waiting to confirm, part paid, or on their way to the balance. One opened and left unpaid isn't listed, but it's still watched (by the server, or by the app for a blind one), so leaving it can't lose a payment.
  - **Blind voucher** (off each time Add funds opens) makes the payment unlinkable. The app blinds random voucher messages (RFC 9474, RSABSSA-SHA384-PSS-Deterministic), the server signs them blind, and the app unblinds them into voucher codes. Each code is added to the balance at its own random time within the hour, so timing doesn't link the payment to the account either. Orders go out with no cookie or key.
  - The catch: until a blind voucher is added it exists only on this phone, and the app adds it only while it's open. Open the app again after paying, and don't uninstall it or clear its data before the credit is on the balance, or the money is lost. Copy codes keeps them safe. The app warns and asks before every blind payment.
  - Every step is saved before the next request, so a crash never loses a payment.

## Build

Requirements:

- Rust with the `aarch64-linux-android` target (`x86_64-linux-android` for the emulator)
- The Android SDK with the NDK and build tools
- Java 17 or newer
- `dioxus-cli`: `cargo install dioxus-cli --version 0.7.10 --locked`
- Go, for the Tor bridges' transport (`tools/lyrebird.sh`, run by `build.sh`); without it the app is built without bridges

```sh
./build.sh          # arm64 phone: target/obscurify.apk, or obscurify-unsigned.apk without a keystore
./build.sh x86_64   # emulator
./build.sh play     # the Google Play app (ai.obscurify.play): see play/README.md
```

The versionCode is `version-code` in `Cargo.toml` (1000000 + major·10000 + minor·100 + patch); bump it with the version.

Releases are signed with the Obscurify release key, so updates install over each other. The key isn't
in this repo. A build without it is unsigned, and you can sign it with your own key.

Its certificate's SHA-256 is
`7c:a4:01:a8:fe:d2:19:c1:7f:19:7a:f6:b0:7c:10:d0:63:09:7f:b6:39:98:90:b5:8b:58:d5:8c:d8:72:a7:1c`.

Every release carries exactly one APK, `obscurify.apk` (the tag holds the version), which
obscurify.ai/android links through `releases/latest/download/obscurify.apk`. Never add a second
APK: Obtainium then asks which one to install.

Releases are automatic: pushing a new `version` (and `version-code`) in `Cargo.toml` to main makes
the release machine build and sign both apps from that commit, publish `obscurify.apk` on a GitHub
release `v<version>` with `fastlane/metadata/android/en-US/changelogs/<version-code>.txt` as its
notes, and send the Play bundle to Google Play's production track (Google reviews each update).
Write the changelog file in the same commit. The Play app shows the same notes unless `play/changelogs/<version-code>.txt` exists: write one
when the notes are about something the Play app doesn't have (payments, uncensored models).

## Code

| File | What |
|---|---|
| `src/main.rs` | `PLAY` (the Google Play build), app state, the JS bridge (links, Back, image picker, pinned scrolling), sign-in, sign-up, Account, Add funds and top-ups |
| `src/chat.rs` | Chat, streaming, chats on the phone, conversation search, model-written titles, model picker, safe markdown |
| `src/search.rs` | Hybrid conversation search: BM25 word-prefix ranking + local `BAAI/bge-small-en-v1.5` int8 embeddings on CPU |
| `src/files.rs` | Reading attached files into text: PDF, spreadsheets, Word, PowerPoint, OpenDocument, text |
| `src/code.rs` | Code Mode: the agent loop, the sandbox bridge, tools the model calls directly, budgets, runs on the message |
| `src/tee.rs` | Encrypted: checking TEE replies against their receipts and attestation, the chip (sealing a request is `api::chat_encrypted`; Code Mode's tool calls in the encrypted text, `code::turn_following` and `chat::stream_noting`) |
| `src/compact.rs` | Compaction: earlier messages summarized in chunks so a chat goes on past the model's context |
| `src/api.rs` | HTTP. Signed-in calls (top-ups too) carry the session; blind voucher calls carry nothing |
| `src/wallet.rs` | Top-ups (`/top_ups`), and blind voucher orders: blind, sign, unblind, redeem |
| `src/sync.rs` | Encrypted chat sync with the website and other phones: chats and favorites, AES-256-GCM with a key from the account code's seed (code accounts only), opaque records with no cookie, merges by server revision; the Account switch (off deletes the synced copy) |
| `src/private.rs` | Private sessions (default once signed in): chat requests carry a session secret and no cookie, paid from a blind-voucher wallet derived from the account number (the open-source [unlinkable-inference](https://github.com/Obscurify-ai/unlinkable-inference) crate); a wiped phone gets it back at sign-in. Sign-up makes an account code on the phone and sends only a key derived from it; Account converts a number account to a code the same way |
| `src/sealed.rs` | Sealed tools: Code Mode's web search and marketplace calls in the pinned sealed tool VM: its attestation checked on the phone, each call encrypted to it (tee-verify's e2ee), a tool ticket per chat |
| `src/store.rs` | JSON files in the app's private storage |
| `src/ios.rs`, `tools/ios.sh`, `ios/` | The iPhone app (the store build for iOS): native glue, Code Mode's sandbox WKWebView, the bundle and the App Store listing. See [docs/ios.md](docs/ios.md); its e2e is `e2e/ios/` |
| `src/tor.rs` | In-app Tor: Arti on its own thread behind a SOCKS5 proxy on 127.0.0.1 (random port and password per run), built-in bridges through lyrebird (`tools/lyrebird.sh` builds it; `src/tor_off.rs` for the Play app) |
| `MainActivity.kt` | The only Kotlin: Back asks the page first; opening links and wallet URIs; copy; Code Mode's sandbox WebView and full-screen pages |
| `assets/style.css` | OLED black, green trim |

## Tests

The tests are end to end only: they drive the real app on an emulator against an Obscurify dev server
with the regtest payment stack.

```sh
OBSCURIFY_API=https://<dev server> DEVTOOLS=1 ./build.sh x86_64 && adb install -r target/obscurify.apk
cd e2e && npm i playwright
BTC_RPC_PASSWORD=… node app.mjs   # sign-up, BTC blind voucher, chat, web search, models, restart, new number, sign in
BTC_RPC_PASSWORD=… node top-ups.mjs  # BTC top-up paid while the app is closed, added on relaunch; the Blind voucher warning and confirm
adb reverse tcp:8097 tcp:8097 && node eth-top-ups.mjs  # against obscurify tests/e2e/eth-stack.sh: Ethereum → ETH/USDC/USDT and networks (no USDT on Base), USDC on Base paid with the app closed, added on relaunch
node card.mjs                     # image picker and a vision model; Stripe test-card blind voucher
adb reverse tcp:8241 tcp:8241 && node plan-checkout.mjs  # Upgrade with nothing on the balance: straight to paying for the plan, method and term changes, BTC payment switches it on
ACCOUNT=… PLAN=casual node plans.mjs  # models the plan can use first, the rest under "Upgrade to use"
adb reverse tcp:8099 tcp:8099 && DB=… [CATALOG=…] node plan-offers.mjs  # the Account screen lists this account's plans (asked with its key) and buying one charges exactly the price shown
adb reverse tcp:8099 tcp:8099 && DB=… node plan-downgrade.mjs  # moving down a plan keeps the current one until the month paid for ends, nothing charged or refunded; the screen says when it changes and Keep takes it back
UPSTREAM_PORT=… DB=… node plan-bought.mjs  # a plan bought in the app opens its models in the very next private chat, no restart (test APK with OBSCURIFY_API=http://127.0.0.1:8232)
ACCOUNT=… node agent.mjs             # Long runs, compaction, errors back to the model, background work (scripted replies, through flaky-proxy.mjs)
ACCOUNT=… node code.mjs              # Code Mode: Python, a chart, a paid tool, a page full screen, the sandbox sealed off
node flaky-proxy.mjs & ACCOUNT=… node switches.mjs  # Tools and Code switches: on by default, a lookup is a direct web_search, code off, tools off (code can't reach them), both off is plain chat
ACCOUNT=… node parity.mjs            # guest chat and tools, Tools switch, provider filter, raw, edit, plan confirmation, delete account
node flaky-proxy.mjs & ACCOUNT=… node outage.mjs  # lost connections wait and deliver; PAID=1 also loses a paid answer and checks it's charged once
node flaky-proxy.mjs & ACCOUNT=… node resume.mjs  # failures keep tool work: retries, Continue, new messages, Retry only on failures, a killed app; the Copy toolbar (test APK with OBSCURIFY_API=http://127.0.0.1:8093, adb reverse tcp:8093 tcp:8093)
node notification.mjs                # background-only notifications and saved preferences; uses flaky-proxy.mjs
node flaky-proxy.mjs & node math.mjs   # math in replies typeset by the bundled KaTeX; money, code and broken TeX stay text (scripted reply, test APK with OBSCURIFY_API=http://127.0.0.1:8093)
ACCOUNT=… node files.mjs             # files: PDF, CSV, Excel, Word, PowerPoint, OpenDocument, text; refusals; a long file cut
node guest-model.mjs                 # a guest sees the server's guest model (DeepSeek V4 Flash) in the title and beside the answer (dev server with DEFAULT_FREE_MODEL=deepseek/deepseek-v4-flash)
node categories.mjs                  # specialist categories (Writing, Security, Translation…) from the server's model tags
node flaky-proxy.mjs & ACCOUNT=… node background.mjs  # background answers: a dropped connection, a killed app (plain and Code Mode), Stop
TARGET=<dev server> node flaky-proxy.mjs & adb root; ACCOUNT=… LOG=<server log> DB=<its database> node encrypted-tools.mjs  # Encrypted Code Mode on a private session: the model must run code for a SHA-256, the answer and every step check out, the marker and digests never leave the phone (nor reach the log or database), session secret and never the cookie on the chat's requests, no tool request, the chat's tool-call tag kept across a restart and a kill mid-step (its Tools-off check holds on a build without the sealed tool VM pinned, or pinned to another)
TARGET=<dev server> node flaky-proxy.mjs & ACCOUNT=… LOG=<server log> [EXPECT=server] node sealed-tools.mjs  # sealed tools (test APK pinned to the server's VM: OBSCURIFY_SEALED_TOOLS_URL, OBSCURIFY_SEALED_TOOLS_COMPOSE): a direct web_search and one from code are answered by the VM with real results, no search request reaches the server and the queries are in no request but the chat's own (scripted replies) nor in the server log, one tool ticket per chat on its private session, Tools on in an encrypted chat; EXPECT=server on a build pinned to another compose sends them to the server and asks for no ticket. SLOW=N stretches the waits on an emulator without hardware acceleration
node flaky-proxy.mjs & adb root; ACCOUNT=… node encrypted.mjs   # Encrypted (no request ever asks for tee_verify): e2ee models only, a marker word never leaves the phone, Encrypted chip after eight checks, history recalled, a swapped key sends nothing, a changed byte fails, a killed app reads the rest, kept after a restart
TARGET=<dev server> node flaky-proxy.mjs & ACCOUNT=<Pro> node refusal.mjs  # Claude refusals (server's fake upstream): "declined" in italics, no button the first time, then "Ask <model> instead" bottom right that switches and asks again, plain and Code Mode; "Uncensored models need Pro" opens Account; the suggestion isn't kept
node tor.mjs                         # in-app Tor (rooted emulator): off by default and not started, the button connects and chat goes to the onion address (the app's sockets never reach obscurify.ai's address), Code off, "Always" starts Tor with the app and can't be bypassed, off again goes direct
node bridges.mjs                     # Tor bridges: a phone that needed them connects through the built-in bridges (lyrebird runs), never directly, and chats
node mirror-proxy.mjs & ACCOUNT=… node mirror.mjs  # mirrors: the list kept at sign-in, an unreachable server moves requests to a mirror and they stay there, the next launch goes back (test APK with OBSCURIFY_API=http://127.0.0.1:8094, adb reverse tcp:8094 and tcp:8095)
TARGET=http://127.0.0.1:8098 CODE=… node unavailable.mjs  # a model that can't answer is greyed out, can't be chosen, and comes back when the picker opens again (test APK with OBSCURIFY_API=http://127.0.0.1:8097, adb reverse tcp:8097 tcp:8097)
adb root; DB=obscurify_sync node sync.mjs  # chat sync: a website chat (image, folder) on the phone, the phone's answer back exactly, a phone chat on the website, an edit into the open chat, a delete, favorites, nothing readable or cookie on /sync, the switch off stops the website too, a phone with its own chats asks "Combine chats?" (Not on this phone, then Combine), two different additions to one chat keep both (test APK with OBSCURIFY_API=http://127.0.0.1:8232)
adb root; node account-code.mjs           # account codes: sign-up makes a 20-character code on the phone (only a key leaves it), sign-in however it's typed, a typo caught on the phone, a code for no account refused and never sent, a 16-digit account converts (saved first) and sync turns on (test APK with OBSCURIFY_API=http://127.0.0.1:8232)
adb root; DB=… node private.mjs      # private sessions: number made on the phone, only a key sent; chat with a session secret and no cookie, not charged to the account, each chat on its own session; a 402 (a pricey model's hold, and one injected on a tool call) tops the session up and asks again; wiped app signs in and gets every millicent back (test APK with OBSCURIFY_API=http://127.0.0.1:8231: the test records what leaves the phone)
UPSTREAM_PORT=… DB=… node private-refused.mjs  # a chat that can't go privately is not sent and says why; free models with no money; the last cents spent; money added elsewhere found the moment a message needs it (test APK with OBSCURIFY_API=http://127.0.0.1:8232)
UPSTREAM_PORT=… DB=… node private-timing.mjs  # a chat that needs more than the wallet holds is funded at once: no wait, $5 taken (a fixed size), sent privately (test APK with OBSCURIFY_API=http://127.0.0.1:8232)
ACCOUNT=… node chat-model.mjs            # reopening the app or opening a saved chat from the drawer restores that chat's model instead of overwriting it with the default or favorite (desktop harness: node desktop-chat-model.mjs)
```

## License

GPL-3.0. See [LICENSE](LICENSE). The Obscurify service the app talks to is not open source.
