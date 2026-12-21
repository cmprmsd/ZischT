# ZischT Rename Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The product is called **ZischT** (lowercase form `zischt`, server `zischt-server`) everywhere a user, a packager or a reader of the repository meets it, carries its own logo, and states its origin and licence correctly — so that the terminal and server can be handed to other people without using Warp's name or logo as ours.

**Why:** The AGPL covers forking and redistribution but grants no trademark rights. "Warp" and Warp's mark (two offset rounded rectangles split by a slanted gap) must not be used as the name or logo of a fork; a statement of origin ("based on Warp") is fine. The owner chose the name on 2026-12-21.

**Architecture:** Three layers, each renamed by the means that survives an upstream rebase best.
1. *Our own tree* (server, packaging, scripts, tools, guide): a plain rename, done by hand with tests.
2. *The terminal's identity* (application id, binary, directories, log file, URL scheme, runtime directories): one new commit on `upstream/` branch `local`, exported as a patch.
3. *The terminal's look and wording* (logo files, the word "Warp" in the interface): logo files are replaced at their existing paths (no code change); interface text is rewritten by a **rule script** (`scripts/rebrand.py`) whose output is committed as one patch, so that after an upstream update the patch is regenerated, not merged by hand.

**Tech stack:** as before (Rust 1.100.1; container image and volumes; Xvfb suites). Python 3 with Pillow on the host for icon rasters; no SVG renderer exists on the host or in the image, so SVGs are checked by the terminal's own renderer in headless screenshots.

**Starting point:** branch `zischt-rename`, created from `agent-extras` at 3637d51 (plan 4 complete, not merged into `main`; the owner has not decided on that merge). `upstream/` branch `local` at dfc60e4 (pin 4fe8cfc + 12 commits).

**Scope map:** the survey behind this plan is summarised under "Facts" below; line numbers are as of the starting point.

## Decisions (made by the controller; the owner may overrule)

1. **Forms of the name.** Display name `ZischT`. Lowercase `zischt` for packages, commands, directories, units. Server `zischt-server`, crate `zischt_server`. Environment variables `ZISCHT_…`. Application id `org.zischt.ZischT` (three parts are required).
2. **No compatibility with `warp-local` names.** Nobody runs an installed `warp-local` (it has only ever been installed in test containers), so there is no migration code, no acceptance of old marker prefixes, no old environment variable names. The guide gets a short "coming from a warp-local build" section with the `mv` commands. If that premise is wrong, say so before Task 1 lands.
3. **What keeps the word "Warp" on purpose** (identifiers of Warp's protocol or source, not our branding):
   - the protocol crate `warp_multi_agent_api`, GraphQL operation and field names, HTTP routes and headers, the harness enum value `OZ`;
   - the shell integration: `TERM_PROGRAM=WarpTerminal`, every `WARP_*` variable and `warp_*` function in the bootstrap scripts and their Rust counterparts (third-party tools detect the terminal by these; our server matches on some);
   - the keyring fallback key derivation (`secure_storage/linux.rs:109`) and the file name `warp.sqlite`;
   - project file names the terminal reads (`WARP.md`, `.warp/`), because users' repositories contain them;
   - `upstream/` paths, the upstream URL, the cargo package name `warp` (`--package warp`), `upstream.lock`;
   - statements of origin ("based on Warp", copyright notices, the patch descriptions that talk about Warp's hosts);
   - historical documents: plans, specs, research and audit notes under `docs/` are a record of what was done under the old name and are not rewritten. Only `docs/server.md` (the guide) and one note at the top of the spec change.
4. **Interface text.** The product name in the interface becomes ZischT. Warp's feature names are replaced by neutral ones: "Warp Drive" → "Drive", "Warp AI" → "AI", "Warp Agent" → "Agent", "Oz" (as the agent's name) → "Agent", "Warpify"/"Warpified" → "Shell integration"/"integrated" (exact wording per string, decided in Task 4 from the screens). Links to `docs.warp.dev` stay (they document the stock features and open only when clicked) but lose any wording that presents them as ours.
5. **Logo.** Draft C (slanted ZT monogram, white Z, pink T stem, dark ground; `branding/zischt-mark-draft.svg`), confirmed by the owner on 2026-12-21. All logo files live under `branding/` with a script that produces every derived file, so a different mark later is a file swap and a re-run.
6. **Licence.** The whole repository is AGPL-3.0-only (the patches modify AGPL code; the server links an AGPL crate). Root gets `LICENSE`, `NOTICE` (Warp's copyright, what we changed, "not affiliated"), `README.md`.
7. **Versions.** Terminal package `zischt` `pkgrel=1` (new package name; same upstream version string). Server `zischt-server` 0.4.0.
9. **No `zt` command in the package.** The AUR already has a package `zt`, a terminal emulator (github.com/midasdf/zt), so shipping `/usr/bin/zt` would collide with another terminal by name and by file. The guide shows how to set a personal shell alias (`alias zt=zischt`). Script-only variables use the prefix `ZISCHT_`, not `ZT_`.
8. **The repository directory** (`…/warp-local`) and git history are not renamed or rewritten. Commit author identity in `upstream/` (`warp-local <warp-local@localhost>`) is changed to `ZischT <zischt@localhost>` for all our commits there in Task 2, since the series is re-exported anyway.

## Global constraints (binding, unchanged from earlier plans)

- The terminal talks only to the owner's server; the server only to configured providers. No new outbound contact of any kind; idle netcheck stays 0 hostnames / 0 off-machine.
- Provider keys and the token are never logged, printed or written to files. Nothing a user typed, no tool arguments or results, rule text, summaries or titles are logged.
- A provider key is present in the host environment: never print, echo or search for environment values. `scripts/e2e-real.sh` runs only in its `mock` mode in this plan.
- One heavy process at a time (cargo, terminal build, package build). If a command is stopped by a low-memory guard, do not restart it: report BLOCKED.
- One implementer in the tree at a time. Never `git stash`. Commit with explicit paths. No crate-wide `cargo fmt`. Nothing under `build/` or `.superpowers/` is committed.
- `upstream/` is changed only by commits on its branch `local`; patches are regenerated with `scripts/export-patches.sh` and must apply to the pin with `git am` giving a tree identical to `local`.
- Renaming must not change behaviour. Every suite that passed before passes after, with the same counts unless a test was added.

## Facts (from the survey; verify before relying on a line number)

**Terminal identity (`upstream/`):**
- `app/src/bin/oss.rs:11-25`: `app_id: AppId::new("org","warplocal","WarpLocal")`, `logfile_name: "warp-local.log"` (both set by patch 0001).
- `app/Cargo.toml:3,20-23`: `[[bin]] name = "warp-oss"`, `default-run`; `:1061-1068` bundle metadata (identifier, name, icon, description).
- `crates/warp_core/src/channel/mod.rs:54-88`: CLI command name `warp-oss`, `warpctrl-oss`, channel display string.
- `crates/warp_core/src/channel/state.rs:522-533`: URL scheme `warposs` (used internally for the second-instance "new window" message; 9 call sites).
- `crates/warp_core/src/paths.rs:384-409`: XDG directory names derive from the app name; a name starting with "Warp" becomes `warp-terminal-…`, any other name is used as is (lowercased) → `zischt`. `paths.rs:35-45` `oss_config_dir_name` (patch 0007) hard-codes the `.warp-` prefix → would give `~/.warp-zischt`; must become `~/.zischt`.
- Window class / Wayland app id, D-Bus name and path, hotkey window instance, keyring service name, MCP client info: all derive from the app id.
- `crates/local_control/src/discovery.rs:280-288`: `$XDG_RUNTIME_DIR/warp/local-control` (shared with a stock Warp install on the same machine). `crates/ipc/src/protocol.rs:25`: `/tmp/warp-ipc-<rand>.sock`. `crates/remote_server/src/setup.rs:344-355`: `~/.warp-dev/remote-server`.
- `crates/warp_server_auth/src/local_token.rs:6`: `WARP_LOCAL_TOKEN` (ours, patch 0002). `app/src/lib.rs:788,798-799`: our log hints (`warp-local:` prefix, `warp-local-flags.conf`).
- Tests in patches 0001/0007 assert `.warp-local` and `org.warplocal.WarpLocal`; the PKGBUILD `check()` runs the channel-state tests in a process of their own (order dependence).

**Logo files (`upstream/app/`):** `channels/oss/icon/no-padding/512x512.png` (the app icon we install; it is Warp's mark), `icon.ico`; under `assets/bundled/svg/`: `warp.svg`, `warp-2.svg`, `warp-3.svg`, `warp-drive.svg`, `warp-logo-{light,dark,neutral}.svg`, `warp-logo-with-{light,dark}-title.svg` (mark + wordmark, About page), `warp-loading-0..11.svg` (animation frames). About 50 code sites use these through `Icon::{Warp, WarpDrive, Agent, Oz, WarpLogoLight, Warping0..11}`; `Icon::Agent` (the agent's avatar) is the Warp mark. PNGs: `assets/async/png/onboarding/openwarp_launch_banner.png`, `assets/async/png/oz_*.png` (launch modals), `assets/bundled/png/{local,dev,blue}.png` (macOS only).

**Interface text:** no central product name. Non-test string literals containing "Warp": about 860 in `app/src`, 189 in `crates`; "Oz": about 100; `warp.dev` URLs: 175 (143 `docs.warp.dev`). Prominent: window title (`root_view.rs:121,705,…`), app menu, "About Warp", "Quit Warp", About page, "Welcome to Warp!", onboarding, "Warp Drive" (259), "Warp AI" (69), "Warp Agent" (156), "Warpify" (338), `--help` banner (`crates/warp_cli/src/lib.rs:130-139`, clap name `oz`, "The Oz CLI…").

**Our tree:** 1 520 case-insensitive hits outside `upstream/`. Forms: `warp-local`, `warp-local-server`, `warp_local_server` (crate, log target), `WARP_LOCAL_SERVER_LOG`, `WARP_LOCAL_SERVER_CAPTURE_DIR`, `WARP_LOCAL_TOKEN`, `WARP_LOCAL_PASS_ENV`, test variables, `warp-terminal-local`, `.warp-local`, `org.warplocal.WarpLocal`, `warp-oss`, `/opt/warp-local`, `~/.config/warp-local-flags.conf`, `~/.config/warp-local.env`, `warp-local.desktop`, docker image `warp-local-build`, volumes `warp-local-cargo`/`warp-local-target`, unit `warp-local-server.service` (`StateDirectory`, `EnvironmentFile`), config `~/.config/warp-local-server/config.toml`, database `~/.local/state/warp-local-server/drive.sqlite`, server-defined markers stored in conversations (`warp-local-server:notice`, `:summary`, `:update_todos:`, `:tokens=`, `warp-local:running_command`), harness `displayName: "Warp"` (`server/src/graphql.rs:19`), "Warp Drive" in prompt text (`agent/rules.rs`, `agent/attachments.rs`), "Warp's cloud" in unavailable-tool reasons (`agent/tools.rs:138-161`), clap about text, script variables `WARP_UI_SCRIPT`, `WARP_OUT`, `WARP_HOME`, `WARP_KEEP_HOME`, `WARP_BIN`, `WARP_DISPLAY`, `WARP_SERVER_BIN`.

**Licence:** no README, LICENSE or NOTICE in the root; `server/Cargo.toml` has no `license` field; no file carries a licence header. The server's AGPL status rests on the claim that `warp-proto-apis` is AGPL-3.0-only (stated in the server PKGBUILD; not verified from a checkout).

## Review focus (for every task's reviewer)

1. Nothing in decision 3's list was renamed; nothing outside it still presents Warp's name or mark as ours.
2. Behaviour unchanged: suites and counts; the idle netcheck; the approvals behaviour of patches 0011/0012.
3. No secret reaches a log, a file or a command line through a renamed variable or path.
4. The rename is complete *as a set*: application id ↔ desktop file name ↔ `StartupWMClass` ↔ icon name; unit name ↔ state directory ↔ documented paths; crate name ↔ log filters in scripts and guide.

---

### Task 1: Rename our own tree

**Files:** `server/**` (crate, binary, defaults, markers, texts, tests), `packaging/warp-local-server/**` → `packaging/zischt-server/**`, `scripts/**`, `tools/**`, `docker/**`, `.gitignore`, `docs/server.md`.
Not in this task: `upstream/`, `patches/`, `packaging/warp-local/` (Tasks 2-5), licence files (Task 5).

- [ ] **Step 1: Baseline.** Run the server suite and note the counts per test binary (expected: lib 328, drive 51, drive_ws 37, front 13, helpers 32, proxy 1, turn 108).
- [ ] **Step 2: Server crate.** Package `zischt-server`, lib `zischt_server`, binary `zischt-server`, version 0.4.0, `license = "AGPL-3.0-only"`. Defaults: config `$XDG_CONFIG_HOME/zischt-server/config.toml`, database under `zischt-server/`. Variables `ZISCHT_SERVER_LOG`, `ZISCHT_SERVER_CAPTURE_DIR`, test variables likewise. Markers `zischt-server:notice`, `:summary`, `:update_todos:`, `:tokens=`, `zischt:running_command` (single constants if they are not already). clap about text: "Companion server for the ZischT terminal". Harness `displayName`: "ZischT". Prompt and reason texts: "Warp Drive" → "Drive"; "Warp's cloud" → wording that names the cause without the brand where it reads naturally, or keeps "Warp's cloud" where it is a statement of fact about what the stock feature needs (decide per string, list each in the report). `server/prompts/*.md`: same rule. Fixtures that expect the old texts change with them.
- [ ] **Step 3: Server packaging.** Directory `packaging/zischt-server/`, `pkgname=zischt-server`, `pkgver=0.4.0`, `pkgrel=1`, description without "Warp" as our name ("Companion server for the ZischT terminal: runs the agent on OpenAI-compatible providers"), unit `zischt-server.service` with `StateDirectory=zischt-server`, `EnvironmentFile=-%h/.config/zischt-server/env`. `scripts/make-server-package.sh` follows.
- [ ] **Step 4: Scripts and tools.** `WARP_LOCAL_PASS_ENV` → `ZISCHT_PASS_ENV`; `WARP_LOCAL_TOKEN` → `ZISCHT_TOKEN` in scripts/tools (the terminal side changes in Task 2 — until then the suites need the old name on the terminal's side: see Step 6); script-only variables `WARP_UI_SCRIPT`, `WARP_OUT`, `WARP_HOME`, `WARP_KEEP_HOME`, `WARP_BIN`, `WARP_DISPLAY`, `WARP_SERVER_BIN` → `ZISCHT_…` equivalents; log filters `zischt_server::…`. Docker image `zischt-build`; volumes `zischt-cargo`, `zischt-target`: docker cannot rename a volume, so create the new ones and copy the contents across (`docker run --rm -v old:/from -v new:/to … cp -a`), verify by a no-op build, and leave the old volumes in place (say so in the report; do not delete them). Retag the image rather than rebuilding it.
- [ ] **Step 5: Guide.** `docs/server.md`: every name, path, variable, unit, command. Title and intro say what ZischT is and that it is based on Warp. A section "Coming from a warp-local build" with the `mv` commands for the server's config, env file and Drive database. Paths that belong to the terminal are renamed in Task 2; mark them with one consistent placeholder comment so Task 2 can find them, or leave them and list them in the report.
- [ ] **Step 6: Keep the suites working with the not-yet-renamed terminal.** The terminal binary is still `warp-oss` with `WARP_LOCAL_TOKEN`, `~/.warp-local`, `warp-terminal-local`, `org.warplocal.WarpLocal` until Task 2. Scripts take these from ONE place (a small `scripts/names.sh` sourced by the others: terminal binary name, token variable, home config dir, XDG dir name, app id, log file name) so Task 2 changes one file.
- [ ] **Step 7: Verify.** Server suite: same counts as Step 1. Release server built. `scripts/in-container.sh scripts/e2e-extras.sh all`, `scripts/e2e-openai.sh core`, `scripts/e2e-drive.sh`, one `scripts/e2e-real.sh mock mockmodel ask`. `grep -rniI warp` over our tree (excluding `upstream/`, `patches/`, `packaging/warp-local/`, `build/`, historical docs): every remaining hit classified in the report as decision-3 item or Task 2-5 item.
- [ ] **Step 8: Commit** (a few coherent commits; `git mv` for moved files).

### Task 2: The terminal's identity

**Files:** `upstream/` (new commit(s) on `local`), `patches/`, `packaging/warp-local/` → `packaging/zischt/`, `scripts/names.sh`, `scripts/build-warp.sh` (→ `scripts/build-terminal.sh`), `scripts/export-patches.sh`, `scripts/make-package.sh`, `docs/server.md`.

- [ ] **Step 1:** In `upstream/` on `local`: rewrite the author of our 12 commits to `ZischT <zischt@localhost>` (committer too), tree unchanged (verify `git diff` against the old tip is empty). Record old and new tip ids.
- [ ] **Step 2: One new commit "Call the build ZischT"** containing: app id `org.zischt.ZischT`; log file `zischt.log`; binary `zischt` (`[[bin]]`, `default-run`, the `src/bin` file name if it must match, bundle metadata identifier/name/description without Warp's name as ours); CLI command name and channel display string `zischt` (control CLI name `zischtctl` if that binary exists in our build; otherwise leave and say so); URL scheme `zischt`; home config directory `~/.zischt` (remove the hard-coded `.warp-` prefix for this channel only); runtime directories and sockets that would be shared with a stock Warp on the same machine (`$XDG_RUNTIME_DIR/warp/local-control`, `/tmp/warp-ipc-…`, `~/.warp-dev/remote-server`) → `zischt` names, each only after reading how it is used (if a name is part of a protocol with an external program, leave it and report); `WARP_LOCAL_TOKEN` → `ZISCHT_TOKEN`; our log hints (`zischt:` prefix, `zischt-flags.conf`); tests updated (the path and channel-state tests from patches 0001/0007 now assert the new values). Stock environment variables `WARP_SERVER_ROOT_URL`, `WARP_WS_SERVER_URL`, `WARP_SESSION_SHARING_SERVER_URL`, `WARP_ENABLE_WAYLAND`: add `ZISCHT_…` names as the documented ones and keep reading the stock names (they are upstream's interface; scripts in the wild use them) — if that is more than a few lines, keep the stock names only and document them as they are.
- [ ] **Step 3: Verify the derived names** by running the built terminal headless once on a fresh home and listing what it created: `~/.config/zischt`, `~/.local/state/zischt/zischt.log`, `~/.local/share/zischt`, `~/.cache/zischt`, `~/.zischt`; window class `org.zischt.ZischT` (`xprop`); no directory with "warp" in its name is created in the home or runtime directory except those decision 3 keeps (list what is found).
- [ ] **Step 4: Packaging.** `packaging/zischt/`: `pkgname=zischt`, `pkgrel=1`, description "Terminal with a built-in agent that talks only to your own server (based on Warp)", `/opt/zischt/zischt`, launcher `/usr/bin/zischt` reading `~/.config/zischt-flags.conf` and `~/.config/zischt.env`, desktop file `org.zischt.ZischT.desktop` (`Name=ZischT`, `StartupWMClass=org.zischt.ZischT`, `Icon=zischt`), icon installed as `zischt.png` (still the old image until Task 3 — the package is not built in this task), licence and patch documentation paths under `zischt`. `conflicts`/`replaces` are not set. `check()` still splits the channel-state tests.
- [ ] **Step 5:** `scripts/names.sh` to the new values; build script renamed; guide's terminal paths and variables; the "Coming from a warp-local build" section gains the terminal's directories, the two launcher files and a sentence on saved provider keys (stored in the keyring under the old application id: they have to be entered again).
- [ ] **Step 6: Verify.** Terminal built; patches exported (now 13) and applied to the pin with an identical tree; `e2e-extras.sh all`, `e2e-openai.sh core`, `e2e-drive.sh`, idle netcheck 0/0; the upstream unit tests the PKGBUILD's `check()` runs pass.
- [ ] **Step 7: Commit.**

### Task 3: The logo

**Files:** `branding/**` (sources, generator, outputs), `upstream/` (one commit replacing asset files), `patches/`, `packaging/zischt/PKGBUILD` (icon sizes).

- [ ] **Step 1: Read how each existing asset is drawn and coloured** (`upstream/app/assets/bundled/svg/warp*.svg`): view box, whether colour comes from `currentColor`/a fill the code overrides (find how `Icon::…` tints: search the icon renderer) or is baked in, and how the 12 loading frames animate. The replacements must behave the same way (same view box, same tinting contract), or every `Icon::Agent` site changes appearance.
- [ ] **Step 2: Sources under `branding/`:** `mark.svg` (the app icon: mark on the dark ground), `glyph.svg` (the mark alone, single colour, for small tinted icons), `wordmark-light.svg` / `wordmark-dark.svg` (glyph + "ZischT" as outlined paths — no font reference; the letters are drawn as geometry in the mark's style), `loading/0..11.svg` (a 12-frame animation of the glyph: e.g. the speed streaks sweeping, or the T stem filling). The mark is draft C (`branding/zischt-mark-draft.svg`): keep its geometry as the starting point; fix what Step 1 shows it needs at 16 px (the glyph must read at 16, 24 and 48 px: check counters and stroke weight). `branding/build.py` (Pillow) produces the PNG rasters (16, 24, 32, 48, 64, 128, 256, 512) from the same geometry definitions that produce the SVGs, so SVG and PNG cannot drift; state plainly in `branding/README.md` that the PNGs are drawn by the script, not converted from the SVG.
- [ ] **Step 3: Replace at the same paths** in `upstream/` (one commit "Use the ZischT logo"): every file listed under Facts → Logo files, including the About page's mark-with-wordmark files, the loading frames, `channels/oss/icon/no-padding/512x512.png` and `icon.ico` (multi-size), the launch-modal PNGs that show Warp's or Oz's branding (replace with a neutral ZischT image of the same dimensions, or — better, if the modal is reachable in our build at all — check whether patches already keep it from showing and say so), and the macOS channel PNGs (same mark, so no Warp mark remains in the shipped resources). Do not rename files or touch code unless an asset cannot be made to work otherwise.
- [ ] **Step 4: Package** installs the icon in the standard hicolor sizes (16…512) as `zischt.png`.
- [ ] **Step 5: Verify by screenshots** (headless, the terminal's own renderer): the window with a tab showing the agent avatar, the agent view, the About page, the onboarding/first-run screen, the loading animation mid-frame, Drive panel icon, slash-command menu. Save under `build/branding-check/` and LOOK at each: the new mark renders (no blank, no clipped or mis-scaled glyph, correct tint in light and dark theme) and no Warp mark is visible. List in the report every `Icon::…` family and where it was seen. Suites as in Task 2 Step 6 (cheap subset allowed: `e2e-extras.sh context plan ask`, `e2e-openai.sh core`), patches exported (14) and verified against the pin.
- [ ] **Step 6: Commit.**

### Task 4: Interface text

**Files:** `scripts/rebrand.py`, `scripts/rebrand-rules.toml` (or inside the script), `upstream/` (one generated commit), `patches/`, server texts if any remain, `docs/server.md` (names of features as the interface now shows them).

- [ ] **Step 1: The rule script.** Input: the `upstream/` tree at the commit before this task's commit. It rewrites **string literals only** (Rust string and raw-string literals, plus the few non-Rust resources that carry interface text — find them: bundled markdown/skills, JSON/YAML resource files, the bootstrap scripts are excluded entirely), never identifiers, never comments, never test files unless a test asserts a rewritten string (then the test's literal follows). Rules are ordered phrase replacements (longest first): "Warp Drive" → "Drive", "Warp AI" → "AI", "Warp Agent"/"Warp's agent" → "Agent"/"the agent", "Warpify…" forms → the neutral wording, "Welcome to Warp" → "Welcome to ZischT", "Get Warping" → "Get started", "Oz" as the agent's name (whole word, in interface strings only) → "Agent", then bare "Warp" (whole word) → "ZischT". An **exclusion list** keeps: anything matching decision 3 (protocol strings, GraphQL names, header names, environment variable names, `TERM_PROGRAM` values, `WARP.md`, `.warp`, URLs — a literal containing `://` or `warp.dev` is not rewritten except by an explicit rule), serde/enum names, settings keys and anything persisted or compared (a literal used as a key, an id, a telemetry event name, a feature-flag name, a file name), log messages (leave: they are not interface), CLI flags. Because "string literal" does not tell interface text from keys, the script works from an **allowlist of contexts** where that is decidable (e.g. arguments of the text/label/tooltip/menu constructors — find the real ones) and reports every remaining literal containing "Warp"/"Oz" it did NOT rewrite into `build/rebrand/unrewritten.txt` with file:line, for the implementer to classify: add a rule, add an exclusion with a reason, or leave. The run is deterministic and idempotent (second run changes nothing), and has a `--check` mode that fails if the tree differs from what the rules produce.
- [ ] **Step 2: Grammar pass.** After the mechanical run, read the changed strings (the diff, all of it — it is the deliverable) and fix by explicit per-string rules what reads wrong ("Drive" at sentence start, "an Agent", "ZischT's", doubled words, a string where "Warp" meant the company — those become "Warp" again via exclusion, e.g. "operated by Warp", the model-benchmark description, licence/about credits). The About page states: "ZischT — based on Warp (© Denver Technologies, Inc.), licensed under AGPL-3.0. Not affiliated with Warp." in whatever form the page's layout allows, with the version.
- [ ] **Step 3: `--help`/`--version`:** program name `zischt`, banner text without "Oz"/"Warp" as ours; subcommands that only work against Warp's cloud are not this task (leave their existence; fix their descriptions by the rules).
- [ ] **Step 4: Commit in `upstream/`** as one commit "Say ZischT in the interface" whose message states it is generated by `scripts/rebrand.py` and how to regenerate it; `scripts/export-patches.sh` documents the regeneration step for a future upstream update (apply 0001…0014, run the script, commit, export).
- [ ] **Step 5: Verify.** Terminal builds; upstream's unit tests that the PKGBUILD runs pass; `e2e-extras.sh all`, `e2e-openai.sh core`, `e2e-drive.sh` (UI scripts that look for a text by name follow the new wording — change the script's expectation, never the check's meaning); netcheck 0/0. Screenshots as in Task 3 Step 5 plus: settings pages (each tab), the app/context menus, the command palette filtered by "warp" and by "zischt", the Drive panel, the model picker, an agent conversation, the approval cards. LOOK at each; report every place "Warp" or "Oz" still shows and why it stays or is fixed. Report counts: literals rewritten, excluded by rule (per reason), left unclassified (must be 0).
- [ ] **Step 6: Commit** in the repository (script, rules, patches, guide wording).

### Task 5: Licence, notice, readme, packages

**Files:** `LICENSE`, `NOTICE`, `README.md`, `server/Cargo.toml`, both PKGBUILDs, `docs/server.md`, the spec (one note at the top), `docs/audit/**` only if a path in it is wrong for a reader today (add a note, do not rewrite).

- [ ] **Step 1: Verify the licence chain.** From the cargo cache in the build volume (read-only, no network), read the licence of the `warp_multi_agent_api` checkout at the pinned revision (`LICENSE*`, `Cargo.toml` `license`). Record what it says. The server is AGPL-3.0-only either way (our choice); the record matters for NOTICE.
- [ ] **Step 2: Files.** `LICENSE` = the AGPL v3 text (copy of `upstream/LICENSE-AGPL`, byte-identical apart from nothing). `NOTICE`: ZischT is a modified version of Warp (© 2020-2026 Denver Technologies, Inc., AGPL-3.0; the UI framework crates `warpui` and `warpui_core` MIT); what is modified (the patch series under `patches/`, each with a description; date of the pin); the server is original work under AGPL-3.0-only and links the AGPL protocol crate; third-party licences ship in the package (`THIRD_PARTY_LICENSES`); fonts and other bundled assets keep their own licences (list from `upstream/`); "ZischT is not affiliated with, endorsed by or supported by Warp / Denver Technologies, Inc. 'Warp' is their trademark and is used here only to state what this software is derived from." `README.md`: what it is (three sentences), the two packages, how to build, where the guide is, the origin statement, licence, how to get the source matching a binary (AGPL §6: the package ships the patches and the upstream commit id; say where), and the logo's licence (ours, same licence as the repository, or CC0 — choose the repository's licence and say so).
- [ ] **Step 3:** Both packages install `LICENSE`, `NOTICE`; the terminal package keeps `LICENSE-MIT`, third-party notices, patches and the upstream commit id under `/usr/share/doc/zischt/`.
- [ ] **Step 4: Build both packages**, install in a clean container the established way (see the findings of plan 4 Task 11), `namcap` (no new errors against the recorded baseline), every mock suite on the installed binaries (`e2e-openai.sh` core edit wait picker down, `e2e-drive.sh`, `e2e-extras.sh all`, `e2e-agent.sh`), idle netcheck 0/0. `pacman -Ql zischt zischt-server | grep -i warp`: every hit explained (expected: none in installed paths except inside `/opt/zischt/resources` where upstream file names are kept — list them).
- [ ] **Step 5: Residue report.** `grep -rniI warp` over the repository outside `upstream/` and over the installed package file lists and the binary's embedded strings (`strings /opt/zischt/zischt | grep -ci warp` — a count and a sample, classified: protocol/shell-integration/origin statement vs. interface text that escaped). Write the classified result into this plan under "Findings from Task 5".
- [ ] **Step 6: Commit.**

### Findings from Task 5

Counted on the packages built from the 16-patch series (terminal `zischt-0.2026.12.13.g4fe8cfc-1`, server `zischt-server-0.4.0-1`), installed in a fresh `zischt-build` container, 2026-12-21.

1. **Licence chain.** `warp_multi_agent_api` at c70916a6c1b491a5a430b1e9ae839ed14b30b99d: LICENSE.md is "Copyright (C) 2020-2026 Denver Technologies, Inc." followed by the AGPL v3 text; Cargo.toml says `license = "AGPL-3.0-only"`. Recorded in NOTICE.
2. **Where the licences are installed.** Both packages: `/usr/share/licenses/<pkg>/LICENSE` and `NOTICE` (identical to the repository's). Terminal: also `LICENSE-MIT`, `OFL-Roboto.txt`, `LICENSE-Hack.md` and `THIRD_PARTY_LICENSES.txt`, a link to upstream's generated `/opt/zischt/resources/THIRD_PARTY_LICENSES.txt` (25 643 lines, the Apache-2.0 text included); the patches and the upstream commit id stay in `/usr/share/doc/zischt/patches/`. Server: `THIRD_PARTY_LICENSES.txt` generated by cargo-about at build time (`server/about.toml`, `server/about.hbs`; 5 424 lines). The licences go in `/usr/share/licenses/` (Arch's place) rather than `/usr/share/doc/zischt/` as Step 3 said.
3. **Package facts.** URL none in both (not published yet; README "Source code" says where it will go), licences `AGPL-3.0-only MIT` and `AGPL-3.0-only`, no provides/conflicts/replaces. namcap: no new findings. Terminal: the recorded error `ELF files outside of a valid path ('opt/')` and the 34 warnings. Server: 3 warnings (implicit libgcc, `gcc-libs` maybe not needed, ld-linux unused). `desktop-file-validate` clean. Icons resolve at eight sizes. `systemd-analyze verify` clean.
4. **Installed paths with "warp".** Terminal: 3. `/opt/zischt/resources/bundled/skills/warpctrl/` and its `SKILL.md` (upstream skill name), and the patch file `0001-...-no-Warp-d.patch` (its subject). Server: none.
5. **Our tree** (`git grep -ciI warp`, outside `upstream/`). Every hit is in one of these classes: patches (upstream code in context, subjects that name Warp), rule and research docs, the protocol crate and its GraphQL/header names in `server/`, `WARP_*` variables the terminal reads, cargo package `warp`, volume names `warp-local-*` (recorded deviation), statements of origin (README, NOTICE, desktop Comment, Dockerfile, PKGBUILD comments). No unexpected hit.
6. **Binary strings.** `strings /opt/zischt/zischt | grep -ci warp` = 3 392 lines (5 141 occurrences). Classified with `excluded.txt` of `rebrand.py --check`:
   - code identifiers (crate and module paths, symbols): 1 633
   - shell integration (bootstrap scripts, `WARP_*`, `warp_*`, `TERM_PROGRAM`): 1 237, plus the bootstrap scripts' comments
   - multi-agent protocol (protobuf names and doc comments): 688
   - other identifier-like tokens (Warpify, warpctrl, ...): 666
   - URLs (docs.warp.dev, github.com/warpdotdev): 214
   - file names (assets, WARP.md, .warp): 81
   - GraphQL names: 66
   - header names: 46
   - literals that Task 4 kept with a reason: telemetry event names, log messages, protected company/cloud statements, the accepted leftovers ("Enable Warp Credit Fallback", the two Privacy lines, the About origin line, "(based on Warp)" in `--help`)

   `zischt-server`: 11 lines, all protocol or GraphQL names.
7. **Unexpected (interface text that escaped): 2.** Both are non-Rust resources outside `rebrand.py`'s scope (it covers Rust literals, clap doc comments and skill descriptions):
   - `app/assets/bundled/bootstrap/legacy_remote_subshell_bootstrap_block_output.txt` ("In remote subshells, Warp runs commands in the background ..."), shown in the legacy remote-subshell success block;
   - `app/resources/tab_configs/new_tab_config_template.toml` (comments "# Warp Tab Config", "Stored in ~/.warp/tab_configs/", "Ask Oz ..."), written into a new tab config file.

   Not fixed in Task 5 (it changes no behaviour or text). Each needs a rule for a non-Rust file, or a hand patch, in a follow-up.
8. **Suites on the installed binaries** (`ZISCHT_BIN=/usr/bin/zischt`, `ZISCHT_SERVER_BIN=/usr/bin/zischt-server`): all pass. `e2e-openai` core edit wait picker down; `e2e-drive` create restart trash live reconnect conflict, and create restart relaunch; `e2e-extras all` (15 phases); `e2e-agent` scripted. Idle netcheck: 0 hostnames, 0 off-machine connections. `e2e-real.sh mock` ran its container part on the packaged files (`/opt/zischt` and `/usr/bin/zischt-server` laid out as its `/target`) with a dummy key:
   - `ask` with `real-ask`: PASS;
   - `shell` with `core` and with `real-layout`: FAIL, as in Task 1 (those scripts do not answer the scenario);
   - harness fields clean in every run.
9. **Version.** `zischt --version` prints `ZischT <unknown>`, and About shows `v#.##.###`: the build sets no release version (not changed by this plan).

## After the last task

Final whole-branch review (cross-task: the set-completeness points of the review focus, the licence texts read by someone who checks them against the AGPL's requirements for modified versions — notices kept, changes marked with dates, source offer — and a walk through the installed package's screenshots), one fix wave, then report to the owner with the screenshots. Merging `zischt-rename` (which contains `agent-extras`) into `main` needs the owner's word.

## Not in this plan

- Trademark-register searches for "ZischT" (DPMA, EUIPO, USPTO): the owner's step before publishing.
- Publishing anywhere (remote repository, AUR): nothing is pushed.
- Removing cloud-only features from the interface beyond what patches 0003-0010 already do.
- macOS and Windows identities (plist, bundle ids, `.ico` beyond replacing the image).
- A custom documentation site: links to `docs.warp.dev` remain.
