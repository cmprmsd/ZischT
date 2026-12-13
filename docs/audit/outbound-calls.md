# Outbound calls audit

Status: **preliminary**. This is from reading the source at the pin
(`4fe8cfc`). The network check (`scripts/netcheck.sh`) has only been run
against unpatched Warp so far; the patched build has not completed, so
nothing below is confirmed by observation yet.

## Observed

| Build | Result |
|---|---|
| Unpatched `warp-oss` at the pin, 60 s idle | Looks up `app.warp.dev`. Check exits 1, as it should. |
| Patched build | Not run yet. |

Limit of the check: every hostname resolves to loopback, so a call that
only happens after an earlier one succeeds is not seen. The source reading
below is what covers those.

## From the source

| Destination | Trigger | Source | Status |
|---|---|---|---|
| `app.warp.dev` (HTTP, GraphQL, `/ai/*`) | Startup and most features | `WarpServerConfig::production()` | Removed by patch 0001: placeholder on loopback until the user supplies an address; Warp hosts are refused. |
| `rtc.app.warp.dev` (websocket) | Drive live updates | same | Removed by patch 0001. |
| `sessions.app.warp.dev` (websocket) | Session sharing | same | Removed by patch 0001 (`None`); feature off in patch 0003. |
| `oz.warp.dev` | Cloud agents; also plain links | `OzConfig::production()` and link constants | Config removed by patch 0001; features off in patch 0003. Link constants remain and only open a browser on click. |
| Firebase / `securetoken.googleapis.com` | Login token refresh | `crates/warp_server_client/src/auth/session.rs` | Not reached: patch 0002 returns before any Firebase path when the placebo account is active; API key is empty. To confirm by observation. |
| RudderStack telemetry | Periodic event flush | `app/src/server/telemetry/mod.rs` | `telemetry_config` is `None` in the OSS binary, which yields an empty destination. **Open:** whether a request to an empty URL is still attempted has to be checked on the running build. |
| Sentry crash reporting | Crashes | `crash_reporting` feature | Not compiled in (feature absent from our list); flag also forced off in patch 0003. |
| `releases.warp.dev` update check | Timer | `app/src/autoupdate/` | `autoupdate_config` is `None`; `Autoupdate` flags forced off in patch 0003. To confirm by observation. |
| `api.github.com` | Installing a language server; verifying agent commits | `crates/lsp/src/install.rs`, `app/src/ai/agent_sdk/verified_commit.rs` | Believed user-initiated only. **Open:** confirm neither runs at startup. |
| `sts.googleapis.com`, `iamcredentials.googleapis.com` | Google credential federation (staging proxy, Gemini enterprise) | `crates/warp_server_client/src/iap.rs`, `app/src/ai/geap_credentials.rs` | Only with configuration we never set (`iap_config` is `None`). |
| `auth.x.ai`, `chatgpt.com` | Linking a Grok or ChatGPT subscription | `crates/ai/src/grok_subscription/oauth.rs`, `app/src/ai/llms.rs` | User-initiated. **Open:** hide these entry points, since models come from the companion server. |
| `warp.dev`, `docs.warp.dev`, `github.com/warpdotdev`, typeform | Help and legal links | many | Open a browser on click only. Kept. |

## Still to do

- Run `scripts/netcheck.sh` on the patched build, idle and with a server
  address set, and resolve every item it lists.
- Settle the three **Open** rows above.
- Look for fetches not found by searching for URL constants: MCP gallery,
  skills, changelog, asset downloads.
