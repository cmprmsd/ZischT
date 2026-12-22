# Remove dead entry points from the terminal — implementation plan

**Goal.** In this build (no Warp account, own server, one user) several visible controls lead nowhere: they open a page that was removed, send a request the server cannot answer, open Warp's cloud pages, or toggle nothing. Remove the ENTRY POINTS. Do not delete the code behind them: every deleted file makes moving to a newer upstream harder, and unreachable code shows nothing.

**How.** One or a few new commits on `upstream/` branch `local` (after `a6a7e2b`), exported as new patches (`scripts/export-patches.sh`), following the existing series' style: prefer a feature flag in the locked-off list (`crates/warp_features/src/lib.rs`, `LOCAL_BUILD_DISABLED_FLAGS`) or an existing availability gate (`has_warp_accounts()`, `is_available()`); otherwise the smallest edit at the place the entry is registered or rendered. Commits in `upstream/` are `ZischT <zischt@localhost>`, unsigned, no attribution lines.

**Rule for every item:** trace the gate in the source first. The list below comes from a static survey (file:line may be off by some lines; a row may be wrong). If an item turns out to be unreachable already, or works, leave it and say so. If removing it would need more than a small, local edit, or would touch behaviour that works, leave it and report it. "Safe" means: nothing that works today stops working; all existing checks still pass.

## Items (paths under `upstream/app/src/` unless noted)

A. Credits and usage dead ends
1. Settings > Profiles block "Usage / Credits / Resets … / Upgrade to get more AI usage." (`settings_view/agent_profiles_page.rs` ~935 and ~2108-2258; appears because `UsageBasedPricing` is off): not rendered.
2. Slash command `/usage` ("View account and credit usage", `search/slash_command_menu/static_commands/commands.rs` ~785): not registered. Agent tip mentioning `/usage` (`ai/agent_tips.rs` ~262): removed from the tip list.
3. "This response won't count towards your usage." (`ai/blocklist/view_util.rs` ~32, ~235; `ai/blocklist/block/view_impl/output.rs` ~1276): not shown.
4. KEEP for the next plan (cost estimates): the usage pill, the usage footer, `/cost`, the per-turn panel, the conversation usage popover, the context ring. Do not touch them.

B. Custom inference
5. Settings > Agents > Agent, "Custom Inference": the disabled own-key fields with "Upgrade to the Build plan…" and its link, "Warp credit fallback", Custom Routers, and "Add custom endpoint" (the server reads none of them; models come from the server's config): the whole section not rendered. Check that hiding it cannot leave a stored custom endpoint or router active in requests (if settings could already contain one, make sure it is not sent or has no effect; report what you found).

C. Sharing
6. Block context menu "Share…" and palette "Share selected block" (`terminal/view.rs` ~17743, `terminal/view/init.rs` ~565): removed. With them "Manage shared blocks" is unreachable.
7. "Copy link" for a conversation in Runs entries and the details panel (`ai/agent_conversations_model/entry.rs` ~688): removed (the link points at a page the server does not have). Also "View in web app" if it is reachable.
8. Setting "Shared Block Title Generation" (`settings_view/warp_agent_page.rs` ~3613): not rendered (flag `SharedBlockTitleGeneration`).

D. Cloud agents
9. "New agent" dialog: the "Cloud agent" option (`agent_type_selector.rs` ~129, ~336): removed; if only one option is left and the dialog then makes no sense, open the local agent directly.
10. Runs panel: the cloud setup guide ("Getting started with cloud agents", Slack/Linear, oz.warp.dev; `ai/agent_management/cloud_setup_guide_view.rs`) and its "Get started" entry: not shown (an empty list shows a plain empty state). Source and Environment filters (`ai/agent_management/view.rs` ~590, ~751): removed; make sure no request to `agent/runs` is sent by the panel.
11. `/create-environment` (flag `CreateEnvironmentSlashCommand`) and the environment step that `/init` always adds (`terminal/view/init_project/model.rs` ~165): removed. `/init`'s other steps stay.
12. `/orchestrate`: not registered. Setting "Orchestration message display" (~4504) and "Computer use in Cloud Agents" (~4756-4771): not rendered.
13. Agent tips about `/create-environment`, sharing MCP servers with a team, and the `oz` command (`ai/agent_tips.rs` ~206-269): removed from the list.
14. Bundled skills that describe Warp's cloud (oz-platform, factory-files, factory-deferred-repositories; `ai/skills/bundled.rs`): not offered. First find out whether they are offered at all in this build.

E. Things that cannot work without a service
15. Codebase indexing: the setting (default on), "Index new folder", the statuses (Settings > Code > Indexing and projects), the indexing steps of `/init` and `/index`, and the texts "No code is stored on Warp servers": hidden, and indexing never starts (flag `RemoteCodebaseIndexing` / `FullSourceCodeEmbedding` off, or the setting forced off) so no embedding request is sent. The LSP part of that page stays. `/init`'s AGENTS.md step stays.
16. Voice input ("Voice Input… Wispr Flow", ~4122-4180) and the microphone entry points: hidden.
17. "Suggested Code Banners" setting, "Suggested Rules" in Knowledge (`knowledge_page.rs` ~280): not rendered (the server never suggests any). Only if a small edit.
18. Profile editor "Call web tools" and "Computer use" (`ai/execution_profiles/editor/ui_helpers.rs`): not rendered (the server offers neither tool).

F. Changelog, feedback, privacy
19. Changelog: "View latest changelog", `/changelog`, the changelog panel section, "Show changelog toast after updates" (flag `Changelog`), "Show Agent changelog in new conversation view" (~4336): removed.
20. `/feedback` and "Send feedback" entries: open `https://github.com/cmprmsd/ZischT/issues/new` instead of Warp's form, with no query parameters (no OS version or other data in the URL).
21. Privacy page: the block "Manage your data… delete your Warp account permanently" (`privacy_page.rs` ~84-87) removed; palette toggles for app analytics and crash reporting (~1966-1985) not registered.
22. Palette entry "Toggle team workflows modal" (`terminal/view/init.rs` ~446): renamed "Toggle workflows modal" (it works; only the name is wrong) — put the rename where the rebrand rules expect generated text or as a plain edit, whichever keeps `scripts/rebrand.py --check` green.

Leave as they are: links to Warp's documentation, the "Install the Warp plugin" chips, "Read Warp's privacy policy", the shell-terminated banner's links, anything unreachable.

## Checks
- `scripts/rebrand.py --check --from <font commit> --strict` and `--self-test` still pass; adjust `scripts/rebrand-rules.toml` only where a rule's text was removed.
- `scripts/export-patches.sh`; a fresh `git am` of all patches onto the pin reproduces the `local` tree (the script or `scripts/apply-patches.sh` shows how the series is verified).
- ONE terminal build in the container (`scripts/build-terminal.sh skip_login` via `scripts/in-container.sh`; about 30 minutes; one heavy process at a time). Warnings are fine; no new errors.
- Existing headless UI checks that touch changed areas still pass (`scripts/e2e-extras.sh`, `scripts/e2e-openai.sh` core set, `scripts/e2e-drive.sh`, idle `scripts/netcheck.sh`): run those that the changes could affect and say which you ran. Where a check script used a removed entry (for example `/init` steps), fix the script.
- For at least items 1, 2, 5, 9, 11, 15, 19, 20: evidence from the running headless build that the entry is gone (the UI scripts under `scripts/ui-*.sh` and `scripts/ui-shot.sh` show how screenshots and input are done). No model calls to real providers; the scripted provider is enough.
- Docs: `docs/server.md` — remove the outdated line about cloud-agent hints on the start page; add to "What is not there yet" (or the fitting section) one short list of what was hidden and why (indexing, voice, sharing, cloud agents, custom inference in settings). `README.md` patch count. `docs/quickstart.md` only if it mentions a removed entry.

## Report
Per item: done / left (why) / different (what), with file:line of the edit and the evidence. Then: commands run with results, the new patch names, anything that works differently than before.
