# Patched Terminal and Arch Package Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build order step 1 of the spec: an Arch package `warp-local` that runs Warp with no login, the unwanted features hidden, no unprompted network calls except to a configurable companion server, and an inventory of what the terminal asks that server for.

**Architecture:** This repository holds a pinned upstream revision, a short series of patches, a PKGBUILD, and helper scripts. Upstream source is never committed here; it is fetched into `upstream/` and the patches are applied with `git am`. All building and testing happens in an Arch Linux Docker container, because the development host is Debian with no Rust toolchain and no `makepkg`.

**Tech Stack:** Rust (upstream toolchain `1.100.1` from `rust-toolchain.toml`), git patch series, Docker `archlinux:base-devel`, makepkg, Xvfb with Mesa software Vulkan, strace and dnsmasq for the network check, Python 3 standard library for the logging stub.

**Spec:** `docs/superpowers/specs/2026-12-13-warp-local-design.md`

This is plan 1 of 5. Plans for the server with a basic agent, the Drive store, the remaining tools, and the Claude Code provider are written after this one, because they depend on the inventory Task 7 produces and on the spec's early experiments.

## Global Constraints

- Upstream pin: `warpdotdev/warp` commit `4fe8cfccd23c038caa7a86d1d92356b099cd391f`. Fallback if it does not build as `warp-oss`: tag `v0.2026.06.03.09.49.stable_00`.
- Package name and launcher: `warp-local`. Binary stays `warp-oss` inside `/opt/warp-local/`. It must install next to an official Warp package without file conflicts.
- No default server address pointing at Warp. No silent fallback to Warp's servers.
- The client patch stays small and mechanical: one concern per patch, no refactoring of upstream code, no reformatting.
- Each patch is a `git format-patch` file in `patches/`, numbered `NNNN-`, applying cleanly in order with `git am` on the pin.
- Every patch that changes behaviour carries a unit test in upstream's own test files (upstream forbids inline test modules; tests live in `*_tests.rs` siblings).
- Drive itself stays enabled (the companion server will serve it later). Only Drive's sharing controls are hidden.
- Commit messages end with `Co-Authored-By: Claude Fable 5.2 <noreply@anthropic.com>`.
- Icon unchanged while the package stays private. Not published to the AUR.

## Review Focus

1. **Server address unset.** The terminal must start, work as a terminal, and show that AI is off because no server is configured. It must not hang at startup or retry in a tight loop. (Task 3)
2. **Server address set but unreachable.** Same expectation: a visible failure in AI features only, terminal usable. (Task 3)
3. **An existing official Warp profile on the machine.** A stored Warp login in the system keyring or Warp's config directory must not be picked up, sent anywhere, or overwritten. (Task 4)
4. **A malformed server address** (no scheme, trailing spaces, `https://app.warp.dev`). Malformed values are rejected with a logged error and treated as unset; a Warp-operated host is refused. (Task 3)
5. **Hostname lookups, not only connections.** A DNS query for a Warp or telemetry hostname counts as a call out even if the connection never opens. (Task 6)

---

## File Structure

```
upstream.lock                     pinned upstream commit, one line
scripts/fetch-upstream.sh         clone/fetch upstream into upstream/ at the pin
scripts/apply-patches.sh          reset upstream/ to the pin, git am patches/*.patch
scripts/export-patches.sh         regenerate patches/ from commits on top of the pin
scripts/in-container.sh           run a command in the build container, repo mounted at /work
scripts/netcheck.sh               start the terminal headless and assert on its network use
docker/Dockerfile.build           Arch build and test image
patches/0001-…0005-….patch        the patch series
packaging/warp-local/PKGBUILD     package recipe
tools/logstub/logstub.py          logging stub server
docs/audit/outbound-calls.md      what the app fetches unprompted, and what was done about each
docs/audit/server-endpoints.md    what the patched terminal asks the companion server for
```

Working method for every patch task: run `scripts/apply-patches.sh`, make the change as one commit in `upstream/`, run the named test in the container, run `scripts/export-patches.sh`, commit the new patch file in this repository.

---

### Task 1: Pin, patch workflow and build container

**Files:**
- Create: `upstream.lock`, `scripts/fetch-upstream.sh`, `scripts/apply-patches.sh`, `scripts/export-patches.sh`, `scripts/in-container.sh`, `docker/Dockerfile.build`
- Create: `patches/.gitkeep`

**Interfaces:**
- Produces:
  - `scripts/fetch-upstream.sh` — no arguments; leaves `upstream/` as a git checkout containing the commit in `upstream.lock`.
  - `scripts/apply-patches.sh` — no arguments; hard-resets `upstream/` to the pin on branch `local`, applies `patches/*.patch` in name order with `git am --3way`, exits non-zero on the first failure.
  - `scripts/export-patches.sh` — no arguments; deletes `patches/*.patch` and runs `git -C upstream format-patch --zero-commit --no-signature -N -o ../patches <pin>..local`.
  - `scripts/in-container.sh <command…>` — builds the image `warp-local-build` if missing, then runs the command with the repository at `/work`, a named volume `warp-local-cargo` at `/cargo` (`CARGO_HOME`) and `warp-local-target` at `/target` (`CARGO_TARGET_DIR`).
  - Image contents: `archlinux:base-devel`; the `makedepends` and `depends` of AUR `warp-terminal` (`git cmake pkgconf protobuf openssl freetype2 expat libgit2 brotli jq cargo-about mold alsa-lib fontconfig libegl libx11 libxcb libxcursor libxi libxkbcommon-x11 xdg-utils`); `rustup` with toolchain `1.100.1`; `xorg-server-xvfb mesa vulkan-swrast xorg-xwd imagemagick strace dnsmasq python namcap`; a non-root user `builder` (makepkg refuses to run as root).

- [ ] **Step 1: Write `upstream.lock`** containing exactly `4fe8cfccd23c038caa7a86d1d92356b099cd391f`.

- [ ] **Step 2: Write the four scripts and the Dockerfile** to the interfaces above. All scripts start with `set -euo pipefail` and resolve paths relative to the repository root.

- [ ] **Step 3: Verify the patch round trip**

Run: `scripts/fetch-upstream.sh && scripts/apply-patches.sh && git -C upstream rev-parse HEAD`
Expected: prints `4fe8cfccd23c038caa7a86d1d92356b099cd391f` (no patches yet).

- [ ] **Step 4: Baseline build of unpatched upstream**

Run: `scripts/in-container.sh bash -c 'cd upstream && cargo build --release --locked --package warp --bin warp-oss --features release_bundle,gui,nld_classifier_v2'`
Expected: exit 0 and `/target/release/warp-oss` exists. Copy it to `/target/baseline/warp-oss`; Task 6 uses the unpatched binary to prove the network check can fail.

The host has 8 cores and about 7 GB of memory. If the build is killed for memory, retry once with `CARGO_BUILD_JOBS=2`; if it still fails, stop and report, do not work around it. If the build fails for a reason in upstream's code, switch `upstream.lock` to the commit of tag `v0.2026.06.03.09.49.stable_00`, record the reason in the commit message, and re-check every file path named in later tasks against that revision before continuing.

- [ ] **Step 5: Commit**

```bash
git add upstream.lock scripts docker patches/.gitkeep
git commit -m "Add upstream pin, patch workflow and build container"
```

---

### Task 2: Headless run harness

Later tasks need to start the terminal without a display and observe it.

**Files:**
- Create: `scripts/run-headless.sh`

**Interfaces:**
- Consumes: `scripts/in-container.sh`, `/target/release/warp-oss`.
- Produces: `scripts/run-headless.sh <seconds> [env VAR=value…]` — to be run inside the container. Starts `Xvfb :99`, launches `warp-oss` with a fresh `HOME` under `/tmp/warp-home`, waits the given seconds, writes a screenshot to `build/screenshot.png` (`xwd -root | convert xwd:- png:…`) and the app log to `build/warp.log`, then terminates the app. Exit code 0 if the process was still alive at screenshot time, 1 if it had exited. The binary is taken from `WARP_BIN`, default `/target/release/warp-oss`.

- [ ] **Step 1: Write the script.**

- [ ] **Step 2: Verify against the unpatched baseline**

Run: `scripts/in-container.sh scripts/run-headless.sh 30`
Expected: exit 0, and `build/screenshot.png` shows Warp's login or onboarding screen. Look at the image to confirm; a black frame means software rendering is not working and must be fixed here (check `vulkan-swrast` and `WGPU_BACKEND`) before any later task relies on it.

- [ ] **Step 3: Commit**

```bash
git add scripts/run-headless.sh
git commit -m "Add headless run harness"
```

---

### Task 3: Patch 0001 — configurable server address, no Warp default

**Files (in `upstream/`):**
- Modify: `crates/warp_core/src/channel/config.rs` (add constructor next to `WarpServerConfig::production`)
- Modify: `crates/warp_core/src/channel/mod.rs` (`allows_server_url_overrides`)
- Modify: `crates/warp_core/src/channel/state.rs` (`override_server_root_url`, new query)
- Modify: `app/src/bin/oss.rs` (use the new constructors; set `app_id: AppId::new("org", "warplocal", "WarpLocal")` and `logfile_name: "warp-local.log"` so settings, data and keyring entries never collide with an official Warp or an AUR `warp-terminal` install)
- Modify: `app/src/settings/ai.rs` (`is_any_ai_enabled`, line 2277 at the pin)
- Test: `crates/warp_core/src/channel/state_tests.rs`

**Interfaces:**
- Produces:
  - `WarpServerConfig::unconfigured() -> Self` — `server_root_url: "http://127.0.0.1:9"`, `rtc_server_url: "ws://127.0.0.1:9/graphql/v2"`, `session_sharing_server_url: None`, `firebase_auth_api_key: ""`, `iap_config: None`, `prewarmed_sandbox_control_url: None`. Port 9 is the discard port: connections fail immediately and never leave the machine.
  - `OzConfig::unconfigured() -> Self` — `oz_root_url: "http://127.0.0.1:9"`, `workload_audience_url: None`.
  - `ChannelState::is_server_configured() -> bool` — true once `override_server_root_url` has accepted a value.
  - `Channel::Oss.allows_server_url_overrides()` returns `true`.
  - `ChannelState::override_server_root_url` additionally rejects, with an error, any URL whose host is `warp.dev` or ends in `.warp.dev`.
  - `AISettings::is_any_ai_enabled` returns `false` when `!ChannelState::is_server_configured()`.
  - At startup with no address configured, one log line at warn level, exactly: `warp-local: no companion server configured; AI features are off. Set WARP_SERVER_ROOT_URL or add --server-root-url to warp-local-flags.conf.` An in-app notice with the same text is left for the plan that adds the in-app settings field.
- The address is supplied through the existing `--server-root-url` flag and `WARP_SERVER_ROOT_URL` variable, and likewise `--ws-server-url` / `WARP_WS_SERVER_URL`. The package's launcher (Task 8) reads them from `~/.config/warp-local-flags.conf`. That file is the "setting" the spec asks for in this step; an in-app settings field is left for a later plan.

- [ ] **Step 1: Write the failing tests** in `state_tests.rs`:

```rust
#[test]
fn oss_channel_allows_server_url_overrides() {
    assert!(Channel::Oss.allows_server_url_overrides());
}

#[test]
fn unconfigured_server_config_never_names_warp() {
    let config = WarpServerConfig::unconfigured();
    assert_eq!(config.server_root_url, "http://127.0.0.1:9");
    assert_eq!(config.rtc_server_url, "ws://127.0.0.1:9/graphql/v2");
    assert!(config.session_sharing_server_url.is_none());
    assert_eq!(config.firebase_auth_api_key, "");
}

#[test]
fn override_rejects_warp_hosts_and_malformed_urls() {
    for bad in ["https://app.warp.dev", "https://warp.dev", "app.example", " http://x ", ""] {
        assert!(ChannelState::override_server_root_url(bad.to_owned()).is_err(), "{bad:?}");
    }
}

#[test]
fn server_is_configured_only_after_a_valid_override() {
    // run against a fresh ChannelState built with WarpServerConfig::unconfigured()
    assert!(!ChannelState::is_server_configured());
    ChannelState::override_server_root_url("http://192.168.1.10:8787".to_owned()).unwrap();
    assert!(ChannelState::is_server_configured());
    assert_eq!(ChannelState::server_root_url(), "http://192.168.1.10:8787");
}
```

`ChannelState` is a process-wide singleton; follow whatever isolation the existing tests in this file use, and if none exists, put the two stateful tests in one test function.

- [ ] **Step 2: Run to verify they fail**

Run: `scripts/in-container.sh bash -c 'cd upstream && cargo test -p warp_core channel::'`
Expected: compile errors for `unconfigured` and `is_server_configured`.

- [ ] **Step 3: Implement** the interfaces above. In `app/src/lib.rs` (lines 795–812 at the pin) the override block is already gated on `allows_server_url_overrides()`; a rejected override must be logged at error level and leave the server unconfigured.

- [ ] **Step 4: Run the tests**

Run: same command as Step 2.
Expected: PASS.

- [ ] **Step 5: Verify the two Review Focus cases by running the app**

Run: `scripts/in-container.sh bash -c 'cd upstream && cargo build --release --locked -p warp --bin warp-oss --features release_bundle,gui,nld_classifier_v2 && cd .. && scripts/run-headless.sh 30'`
Expected: exit 0 (still running after 30 s with no address set), and `build/warp.log` contains the line `warp-local: no companion server configured`.

Run: `scripts/in-container.sh scripts/run-headless.sh 30 WARP_SERVER_ROOT_URL=http://127.0.0.1:1`
Expected: exit 0, and `build/warp.log` contains no more than 20 lines mentioning `127.0.0.1:1` (no tight retry loop).

- [ ] **Step 6: Export and commit**

```bash
scripts/export-patches.sh
git add patches && git commit -m "Patch 0001: configurable server address with no Warp default"
```

---

### Task 4: Patch 0002 — local account placebo

**Files (in `upstream/`):**
- Modify: `crates/warp_server_client/src/auth/session.rs` (`get_or_refresh_access_token`, line 241 at the pin)
- Modify: `crates/warp_server_auth/src/auth_state.rs` (only if Step 5 shows stored credentials are read)
- Test: `crates/warp_server_client/src/auth/session_tests.rs`

**Interfaces:**
- Consumes: the `skip_login` cargo feature of the `warp` package (`app/Cargo.toml:856`), which makes `AuthState::initialize` install `User::test()` with `Credentials::Test` and return before reading secure storage.
- Produces:
  - Build feature list for every later build: `release_bundle,gui,nld_classifier_v2,skip_login`.
  - `get_or_refresh_access_token` under `skip_login`: returns `Ok(AuthToken::Bearer(token))` when the environment variable `WARP_LOCAL_TOKEN` is set and non-empty, otherwise `Ok(AuthToken::NoAuth)`. It no longer bails.
  - The companion server (plan 2) receives the token as `Authorization: Bearer <token>`.

- [ ] **Step 1: Write the failing tests** in `session_tests.rs`, compiled only with `#[cfg(feature = "skip_login")]`:

```rust
#[test]
fn skip_login_sends_configured_token_as_bearer() {
    // with WARP_LOCAL_TOKEN=s3cret
    assert!(matches!(block_on(session.get_or_refresh_access_token()).unwrap(),
                     AuthToken::Bearer(t) if t == "s3cret"));
}

#[test]
fn skip_login_without_token_sends_no_auth() {
    // with WARP_LOCAL_TOKEN unset, and again with it set to ""
    assert!(matches!(block_on(session.get_or_refresh_access_token()).unwrap(), AuthToken::NoAuth));
}
```

Build `session` the way the existing tests in the file do. The variable is read through a small private function `local_token() -> Option<String>` so the tests can avoid mutating the process environment if the file's existing tests run in parallel.

- [ ] **Step 2: Run to verify they fail**

Run: `scripts/in-container.sh bash -c 'cd upstream && cargo test -p warp_server_client --features skip_login auth::session'`
Expected: FAIL with "skip_login enabled; failing all authenticated requests".

- [ ] **Step 3: Implement.**

- [ ] **Step 4: Run the tests** — same command, expected PASS.

- [ ] **Step 5: Verify no login screen and no use of an existing Warp profile**

Rebuild with the new feature list, then:

Run: `scripts/in-container.sh scripts/run-headless.sh 30`
Expected: exit 0 and `build/screenshot.png` shows a terminal session, not a login or sign-up screen. If an onboarding flow still appears, disable it in this patch by the smallest available switch (candidates at the pin: runtime flags `AccountFirstOnboarding`, `AgentOnboarding`, `HOAOnboardingFlow`, `ForceLogin`) and re-run.

Run: `scripts/in-container.sh bash -c 'cd upstream && grep -rn "from_secure_storage" --include=*.rs app crates | grep -v _tests'`
Expected: every call site is unreachable when `should_use_test_user()` is true.

Run: `scripts/in-container.sh bash -c 'find /tmp/warp-home -maxdepth 4 -iname "*warp*"'`
Expected: every path contains `warplocal` or `WarpLocal`; none is named `warp-terminal`, `Warp`, `WarpOss` or `dev.warp.*`. For any that is reachable, gate it on `not(feature = "skip_login")` in this patch.

- [ ] **Step 6: Export and commit**

```bash
scripts/export-patches.sh
git add patches && git commit -m "Patch 0002: local account placebo"
```

---

### Task 5: Patch 0003 — unwanted features off and hidden

**Files (in `upstream/`):**
- Modify: `crates/warp_features/src/lib.rs` (new constant beside `RELEASE_FLAGS`, line 1125 at the pin)
- Modify: `app/src/features.rs` (`enabled_features`)
- Test: `crates/warp_features/src/features_tests.rs`

**Interfaces:**
- Produces: `pub const LOCAL_BUILD_DISABLED_FLAGS: &[FeatureFlag]`, removed from the set at the end of `enabled_features()` when `cfg!(feature = "skip_login")`, so nothing upstream adds later can switch these back on. Contents:

  - Session sharing: `CreatingSharedSessions`, `ViewingSharedSessions`, `SharedWithMe`, `SessionSharingAcls`, `AgentSharedSessions`, `SharedSessionWriteToLongRunningCommands`
  - Cloud agents and Oz: `AmbientAgentsCommandLine`, `AmbientAgentsRTC`, `AmbientAgentsImageUpload`, `ScheduledAmbientAgents`, `SyncAmbientPlans`, `CloudEnvironments`, `CloudMode`, `CloudModeFromLocalSession`, `CloudModeHostSelector`, `CloudModeImageContext`, `CloudModeSetupV2`, `CloudModeInputV2`, `CloudConversations`, `CloudAgentExecutionConfig`, `CloudAgentShellRespawn`, `CloudRunners`, `CloudAgentRunners`, `CwdScopedCloudSkills`, `OzPlatformSkills`, `OzIdentityFederation`, `OzChangelogUpdates`, `OzLaunchModal`, `OzHandoff`, `HandoffCloudCloud`, `HandoffLocalCloud`, `PeriodicHandoffCheckpoints`, `ShellWidgetHandoff`, `WarpManagedSecrets`
  - Teams and billing: `TeamApiKeys`, `UsageBasedPricing`, `BillingAndUsagePageV2`, `CreditEquivalentBillingUsage`, `BuildPlanAutoReloadBannerToggle`, `BuildPlanAutoReloadPostPurchaseModal`
  - Updates and onboarding: `Autoupdate`, `AutoupdateUIRevamp`, `AccountFirstOnboarding`, `HOAOnboardingFlow`, `ForceLogin`

  `CloudObjects` and `DriveObjectsAsContext` are deliberately absent: Drive stays on.

- [ ] **Step 1: Write the failing tests** in `features_tests.rs`:

```rust
#[test]
fn local_build_keeps_drive_enabled() {
    assert!(!LOCAL_BUILD_DISABLED_FLAGS.contains(&FeatureFlag::CloudObjects));
    assert!(!LOCAL_BUILD_DISABLED_FLAGS.contains(&FeatureFlag::DriveObjectsAsContext));
}

#[test]
fn local_build_disables_sharing_cloud_agents_billing_and_updates() {
    for flag in [FeatureFlag::CreatingSharedSessions, FeatureFlag::CloudMode,
                 FeatureFlag::UsageBasedPricing, FeatureFlag::Autoupdate,
                 FeatureFlag::TeamApiKeys] {
        assert!(LOCAL_BUILD_DISABLED_FLAGS.contains(&flag), "{flag:?}");
    }
}
```

and in the test file beside `app/src/features.rs` (create `app/src/features_tests.rs` wired with `#[cfg(test)] #[path = "features_tests.rs"] mod tests;` if none exists), under `#[cfg(feature = "skip_login")]`:

```rust
#[test]
fn enabled_features_excludes_every_locally_disabled_flag() {
    let enabled = enabled_features();
    for flag in LOCAL_BUILD_DISABLED_FLAGS {
        assert!(!enabled.contains(flag), "{flag:?}");
    }
}
```

- [ ] **Step 2: Run to verify they fail**

Run: `scripts/in-container.sh bash -c 'cd upstream && cargo test -p warp_features && cargo test -p warp --features skip_login features::'`
Expected: compile error, `LOCAL_BUILD_DISABLED_FLAGS` not found.

- [ ] **Step 3: Implement.** If a flag name above does not exist at the pinned revision, drop it from the list and say so in the commit message; do not invent a replacement.

- [ ] **Step 4: Run the tests** — same command, expected PASS.

- [ ] **Step 5: Find what flags alone leave visible**

Rebuild, run `scripts/run-headless.sh 30`, and inspect `build/screenshot.png`. Then list remaining entry points:

Run: `scripts/in-container.sh bash -c 'cd upstream && grep -rn -i -E "\"(Share|Invite|Upgrade|Sign (up|in)|Log ?out|Refer|Billing|Team)[^\"]*\"" --include=*.rs app/src | grep -v _tests'`

For each hit that is a menu item, command-palette action, settings page or Drive sharing control reachable with the flags off, hide it with the narrowest existing predicate (upstream uses `with_context_predicate(id!(flags::…))` on bindings and `FeatureFlag::….is_enabled()` in views). Record every hit and its outcome (hidden, already unreachable, kept and why) in the commit message. Sharing controls on Drive objects (guests, link permissions, transfer ownership, team drives, "Import To Team Drive") are hidden; the rest of Drive is untouched.

- [ ] **Step 6: Export and commit**

```bash
scripts/export-patches.sh
git add patches && git commit -m "Patch 0003: disable and hide sharing, cloud agents, teams, billing, updates"
```

---

### Task 6: Network check and patch 0004 — no unprompted calls out

**Files:**
- Create: `scripts/netcheck.sh`, `docs/audit/outbound-calls.md`
- Modify (in `upstream/`): whatever the audit finds

**Interfaces:**
- Consumes: `scripts/run-headless.sh`, `tools/logstub/logstub.py` is not needed yet (the server address is left unset here).
- Produces: `scripts/netcheck.sh [VAR=value…]` — run inside the container. Starts `dnsmasq` on `127.0.0.1` with `--log-queries --no-resolv --address=/#/127.0.0.1` (every name resolves to loopback, every query is logged) and points `/etc/resolv.conf` at it; runs `warp-oss` under `strace -f -e trace=connect -o build/connect.log` through the same steps as `run-headless.sh` for 90 seconds; then prints two lists: hostnames queried, and non-loopback, non-unix-socket addresses connected to. Exit 0 only if both lists are empty apart from entries in an allowlist passed as `NETCHECK_ALLOW` (space-separated hosts or `ip:port`).

- [ ] **Step 1: Write `scripts/netcheck.sh`.**

- [ ] **Step 2: Prove the check can fail**

Run it against the unpatched baseline binary saved in Task 1 (`/target/release/warp-oss` built from the pin; keep a copy as `/target/baseline/warp-oss` before Task 3 rebuilds).
Expected: exit 1, with `app.warp.dev` among the hostnames. A check that passes on unpatched Warp is broken.

- [ ] **Step 3: Run it against the patched build**

Run: `scripts/in-container.sh scripts/netcheck.sh`
Expected at this point: probably exit 1. Every hostname and address listed is an audit item.

- [ ] **Step 4: Audit and remove**

For each item, find the caller in `upstream/` and decide: remove, compile out, or put behind a setting that is off by default. Candidates seen in the source at the pin, to check whether they are fetched unprompted or only on user action: `api.github.com` and `github.com` (skills, MCP gallery, repository metadata), `*.googleapis.com` (Firebase token exchange, Google credential federation), RudderStack, `oz.warp.dev`, `platform.warp.dev`, `docs.warp.dev` and `www.warp.dev` (links: user-initiated, fine), asset or changelog downloads. `telemetry_config`, `crash_reporting_config` and `autoupdate_config` are already `None` in `app/src/bin/oss.rs`; confirm in the audit that `None` means no connection is attempted.

Write `docs/audit/outbound-calls.md` as a table: destination, what triggers it, source location, decision, patch that implements it.

- [ ] **Step 5: Re-run until clean**

Run: `scripts/in-container.sh scripts/netcheck.sh`
Expected: exit 0 with an empty `NETCHECK_ALLOW`.

Run: `scripts/in-container.sh scripts/netcheck.sh WARP_SERVER_ROOT_URL=http://10.99.0.1:8787 NETCHECK_ALLOW=10.99.0.1:8787`
Expected: exit 0; `build/connect.log` shows attempts to `10.99.0.1:8787` and nothing else off the machine.

- [ ] **Step 6: Export and commit**

```bash
scripts/export-patches.sh
git add patches scripts/netcheck.sh docs/audit/outbound-calls.md
git commit -m "Patch 0004: remove unprompted outbound calls; add network check"
```

---

### Task 7: Logging stub and server endpoint inventory

**Files:**
- Create: `tools/logstub/logstub.py`, `docs/audit/server-endpoints.md`

**Interfaces:**
- Produces:
  - `python tools/logstub/logstub.py --port 8787 --log build/stub.jsonl` — HTTP server on `127.0.0.1` that accepts every method and path, appends one JSON line per request (`time`, `method`, `path`, `query`, selected headers `authorization content-type`, `body_bytes`, and for GraphQL bodies the `operationName`), and answers `404` with an empty JSON object. WebSocket upgrade requests are logged and refused.
  - `docs/audit/server-endpoints.md` — the list plan 2 starts from.

- [ ] **Step 1: Write the stub's test** (`tools/logstub/test_logstub.py`, standard library `unittest`): start the server on an ephemeral port, send `POST /graphql/v2` with body `{"operationName":"GetUser","query":"…"}` and header `Authorization: Bearer t`, then assert the log file has one line whose `path == "/graphql/v2"`, `operationName == "GetUser"`, `authorization == "Bearer t"`, and that the response status was `404`.

- [ ] **Step 2: Run to verify it fails**

Run: `scripts/in-container.sh python -m unittest tools/logstub/test_logstub.py`
Expected: FAIL (module missing).

- [ ] **Step 3: Implement `logstub.py`**, then re-run — expected PASS.

- [ ] **Step 4: Capture what the terminal asks for**

Run in the container: the stub in the background, then `scripts/run-headless.sh 120 WARP_SERVER_ROOT_URL=http://127.0.0.1:8787 WARP_WS_SERVER_URL=ws://127.0.0.1:8787/graphql/v2 WARP_LOCAL_TOKEN=t`.
Expected: `build/stub.jsonl` is non-empty and every line carries `authorization: Bearer t`.

- [ ] **Step 5: Write `docs/audit/server-endpoints.md`**: a table of distinct (method, path, GraphQL operation) with call count, whether it repeats (polling), and the client source location that issues it. Mark each as: needed for startup, needed for agent, needed for Drive, belongs to a disabled feature. A request from a disabled feature is a gap in Task 5; go back and close it.

- [ ] **Step 6: Commit**

```bash
git add tools/logstub docs/audit/server-endpoints.md
git commit -m "Add logging stub and server endpoint inventory"
```

---

### Task 8: Arch package

**Files:**
- Create: `packaging/warp-local/PKGBUILD`, `packaging/warp-local/warp-local.desktop`

**Interfaces:**
- Consumes: `upstream.lock`, `patches/*.patch`.
- Produces: `warp-local-<version>-1-x86_64.pkg.tar.zst` where version is `0.<pin commit date as YYYY.MM.DD>.g<first 7 of pin>`.
  - `/opt/warp-local/warp-oss`, `/opt/warp-local/resources/`
  - `/usr/bin/warp-local` — launcher that reads `${XDG_CONFIG_HOME:-~/.config}/warp-local-flags.conf` (lines not starting with `#`, passed as arguments) and, if present, sources `${XDG_CONFIG_HOME:-~/.config}/warp-local.env` for `WARP_LOCAL_TOKEN`.
  - `/usr/share/applications/warp-local.desktop` with `Name=Warp Local`, `Exec=/usr/bin/warp-local %U`
  - `/usr/share/icons/hicolor/512x512/apps/warp-local.png`
  - `/usr/share/licenses/warp-local/` with `LICENSE-AGPL`, `LICENSE-MIT` and the `cargo-about` third-party notices
  - `/usr/share/doc/warp-local/patches/` containing the patch series (AGPL: the modifications travel with the binary).
  - No `provides` or `conflicts` on `warp-terminal`; no file under a path the official packages use (`/opt/warpdotdev`, `dev.warp.Warp*.desktop`).

- [ ] **Step 1: Write the PKGBUILD**, derived from AUR `warp-terminal` (same `depends`, `makedepends`, `optdepends`, `options=('!lto' '!debug')`, same `RUSTFLAGS`). Differences: `source` is `git+https://github.com/warpdotdev/warp.git#commit=<pin>` plus the patch files; `prepare()` applies them with `git am`; the toolchain is `1.100.1` through `rustup` (do not delete `rust-toolchain.toml`); the build features are `release_bundle,gui,nld_classifier_v2,skip_login`; `check()` runs the three test commands from Tasks 3, 4 and 5.

- [ ] **Step 2: Build the package in the container**

Run: `scripts/in-container.sh bash -c 'cd packaging/warp-local && makepkg -f --noconfirm'`
Expected: exit 0 and one `warp-local-*.pkg.tar.zst`.

- [ ] **Step 3: Verify the package**

Run: `scripts/in-container.sh bash -c 'cd packaging/warp-local && namcap warp-local-*.pkg.tar.zst; pacman -Qlp warp-local-*.pkg.tar.zst | grep -c -E "warpdotdev|dev\.warp\."'`
Expected: namcap reports no errors (warnings are reviewed and listed in the commit message); the count is `0`.

Run: `scripts/in-container.sh bash -c 'sudo pacman -U --noconfirm packaging/warp-local/warp-local-*.pkg.tar.zst && WARP_BIN=/usr/bin/warp-local scripts/netcheck.sh'`
Expected: installs, and the network check exits 0 against the installed launcher. (`netcheck.sh` and `run-headless.sh` take the binary from `WARP_BIN`, default `/target/release/warp-oss`.)

- [ ] **Step 4: Commit**

```bash
git add packaging
git commit -m "Add warp-local Arch package"
```

- [ ] **Step 5: Hand over for a real-machine check.** Tell the owner where the package file is and ask them to install it on an Arch machine and confirm: it starts without a login screen, a shell session works, AI shows as off with no server configured, and no sharing, team, billing or upgrade entries are visible. Headless screenshots are evidence, not a substitute for this.
