# Outbound calls audit

> Note (2026-12-21): a record of a build made before the rename to ZischT. Names in it are the old ones: the binary `warp-oss` is now `zischt`, the token variable `WARP_LOCAL_TOKEN` is now `ZISCHT_TOKEN`, the server `warp-local-server` is now `zischt-server`. The observations themselves are unchanged.

Status: **observed** on the build with patches 0001-0005 at the pin
(`4fe8cfc`), in the build container with software rendering. The table
further down is from reading the source and covers calls the check cannot
trigger.

## Observed

`scripts/netcheck.sh` resolves every hostname to loopback, logs each lookup
and traces every `connect`/`sendto`/`sendmsg`.

| Build and setup | Result |
|---|---|
| Unpatched `warp-oss`, 60 s idle | Looks up `app.warp.dev`. Check exits 1, so the check can fail. |
| Patched, no server set, 90 s idle | 0 hostnames looked up, 0 off-machine addresses. Exit 0. |
| Patched, server `10.99.0.1:8787` set and allowed | Only that address contacted. Exit 0. (Run on patches 0001-0003.) |
| Patched, logging stub on loopback, 120 s | 0 hostnames, 0 off-machine addresses. 9 requests, all to the stub, all with the token; see `server-endpoints.md`. |
| Patched, `WARP_SERVER_ROOT_URL=https://app.warp.dev` | Refused with an error in the log; stays unconfigured. |

Found by observation and fixed in patch 0004: a telemetry flush that
posted to an empty address (failed locally with "builder error"), and an
update check (`GET /client_version` on the server, then a storage-bucket
fallback) that ran although updates are off.

Limits: every hostname resolves to loopback, so a call that only happens
after an earlier one succeeds is not seen; and nothing was clicked, so
only start-up and timer traffic is covered. The interface entry points
that would reach Warp services were removed separately (patches 0003 and
0005, checked with `scripts/ui-tour.sh`).

## From the source

| Destination | Trigger | Source | Status |
|---|---|---|---|
| `app.warp.dev` (HTTP, GraphQL, `/ai/*`) | Startup and most features | `WarpServerConfig::production()` | Removed by patch 0001: placeholder on loopback until the user supplies an address; Warp hosts are refused. |
| `rtc.app.warp.dev` (websocket) | Drive live updates | same | Removed by patch 0001. |
| `sessions.app.warp.dev` (websocket) | Session sharing | same | Removed by patch 0001 (`None`); feature off in patch 0003. |
| `oz.warp.dev` | Cloud agents; also plain links | `OzConfig::production()` and link constants | Config removed by patch 0001; features off in patch 0003. Link constants remain and only open a browser on click. |
| Firebase / `securetoken.googleapis.com` | Login token refresh | `crates/warp_server_client/src/auth/session.rs` | Not reached: patch 0002 returns before any Firebase path when the placeholder account is active; API key is empty. Confirmed: no lookup observed. |
| RudderStack telemetry | Periodic event flush | `app/src/server/telemetry/mod.rs` | `telemetry_config` is `None` in the OSS binary. A request to the empty address was still attempted; patch 0004 skips it. Confirmed gone. |
| Sentry crash reporting | Crashes | `crash_reporting` feature | Not compiled in (feature absent from our list); flag also forced off in patch 0003. |
| `releases.warp.dev` update check | Timer | `app/src/autoupdate/` | `autoupdate_config` is `None`; flags forced off in patch 0003; the version fetch itself stopped by patch 0004. Confirmed gone. |
| `api.github.com` | Installing a language server; verifying agent commits | `crates/lsp/src/install.rs`, `app/src/ai/agent_sdk/verified_commit.rs` | User-initiated only. Confirmed: no lookup at start-up. |
| `sts.googleapis.com`, `iamcredentials.googleapis.com` | Google credential federation (staging proxy, Gemini enterprise) | `crates/warp_server_client/src/iap.rs`, `app/src/ai/geap_credentials.rs` | Only with configuration we never set (`iap_config` is `None`). |
| `auth.x.ai`, `chatgpt.com` | Linking a Grok or ChatGPT subscription | `crates/ai/src/grok_subscription/oauth.rs`, `app/src/ai/llms.rs` | Entry points removed by patch 0007 (`SuperGrok`, `ChatGPTSubscription`, own API keys and Gemini Enterprise are switched off); confirmed on the AI settings page. |
| `warp.dev`, `docs.warp.dev`, `github.com/warpdotdev`, typeform | Help and legal links | many | Open a browser on click only. Kept. |

## Still open

- Fetches that need a click and were not exercised: MCP gallery, skills,
  changelog ("What's new" is removed from the menu by patch 0005, the
  command may remain), asset downloads. To be walked through once the
  companion server exists and AI is on.
- Help and documentation links still open Warp's web pages in a browser.
