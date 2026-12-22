# Cost estimates in the terminal — implementation plan

**Goal.** Replace the meaningless "0 credits" with an estimate of what the conversation's tokens cost at the provider's list prices: per conversation, per turn and per model, in the terminal's existing usage displays. Prices come from the server's config, set by the owner. The figures are estimates, labelled as such: what is actually paid depends on the plan, and a provider may round or discount differently.

Runs after `2026-12-22-remove-dead-entry-points.md` (same branch); that plan left the usage pill, usage footer, `/cost`, the per-turn panel, the conversation usage popover and the context ring in place for this one.

## Facts (static survey 2026-12-22; verify each in the source before relying on it)

- The terminal has two usage displays. Which one shows is decided by `UserWorkspaces::charge_unit()` (`upstream/app/src/workspaces/user_workspaces/billing_workspace_settings.rs:60`), which without a workspace comes from GraphQL `GetWorkspacesMetadataForUser` → `user.billingMetadata.tier.chargeUnit` (`CREDITS|CENTS`). The server answers `billingMetadata: null` (`server/src/drive/ops.rs` ~769) → credits. Dollars also need the setting `agents.warp_agent.other.usage_display_unit = "dollars"` (default credits; `app/src/settings/ai.rs` ~694-717); its only control was on the removed billing page.
- With cents: the pill and usage footer use `StreamFinished.conversation_usage_metadata.total_charges`; the per-turn panel ("Turn: $x", "INFERENCE USAGE" per model: Input / Output / Cache read / Cache write) and the footer popover ("Conversation usage: $x", per model "9.6k tokens / $0.36") use `Message.RequestMetadata` task messages first and fall back to `request_charges` / `total_charges`.
- `RequestCharges.usage_by_category{category → ChargedUsage}`; `ChargedUsage` has `direct_api_`, `byok_` and `custom_endpoint_inference_usage{model → InferenceUsage}`; `InferenceUsage` has `token_count{input, output, input_cache_read, input_cache_write}` and a `cost` oneof: `token_cost` or `estimated_token_cost` (both `TokenCost`: input, output, cache-read, cache-write, each in cents). The terminal counts `estimated_token_cost` as zero (`app/src/ai/agent/request_metadata.rs` ~185, `usage/usage_popover_view.rs` ~1223).
- Amounts are formatted by `format_dollars` (two decimals, "<$0.01"; `ai/blocklist/view_util.rs` ~364).
- The server fills usage in `server/src/agent/events.rs` (`finished_done_with_usage`), keeps one running token total in the root task's `server_data` (`server/src/agent/usage.rs`, `zischt-server:tokens=N`), and `ProviderEvent::Usage` carries only `prompt_tokens` and `completion_tokens`. The Claude Code path parses cache read/write counts but adds them into the prompt count (`provider/claude_code/stream.rs`).
- The real `claude` client reports per call `usage.input_tokens`, `cache_read_input_tokens`, `cache_creation_input_tokens` and `cache_creation.{ephemeral_5m_input_tokens, ephemeral_1h_input_tokens}` (observed: it writes to the 1-hour cache), and in its `result` line `total_cost_usd` and `modelUsage.<model>.costUSD` at list price (cumulative for the process). The alias `haiku` resolved to `claude-haiku-5-5` (client 2.1.354).
- Model picker fields the server controls (`server/src/graphql.rs` ~51-93; `LlmInfo` in `app/src/ai/llms.rs` ~392): `description` (free text, shown in dropdowns), `spec {cost, quality, speed}` (0–1 bars in the "Model Specs" side panel; the panel is hidden when `spec` and `reasoningLevel` are both null), `usageMetadata.creditMultiplier` ("~2x" in dropdowns). No field for an absolute price.

## Prices researched 2026-12-22 (for the sample config; cite source and date in its comments)

Anthropic, USD per million tokens (platform.claude.com/docs/en/about-claude/pricing):

| Model | input | cache write 5 min | cache write 1 h | cache read | output |
|---|---|---|---|---|---|
| claude-fable-5-2 | 8 | 10 | 16 | 0.20 | 40 |
| claude-opus-5-6 | 4 | 5 | 8 | 0.20 | 20 |
| claude-sonnet-5-6 | 2 | 2.50 | 4 | 0.10 | 10 |
| claude-haiku-5-5, prompt ≤ 100 000 tokens | 0.10 | 0.125 | 0.20 | 0.01 | 0.50 |
| claude-haiku-5-5, prompt > 100 000 tokens | 0.50 | 0.625 | 1 | 0.05 | 2.50 |

Haiku 5.5: a request whose prompt (all input tokens, cached ones included) is over 100 000 tokens pays the higher prices, each request on its own. Check: the client's own `costUSD` for a recorded run (4 input, 360 output, 7 541 cache read, 864 one-hour cache write → $0.00042861) equals these prices exactly.

Melious, EUR per million tokens, net of VAT (melious.ai/pricing): 

| Model id | input | output | cached input |
|---|---|---|---|
| deepseek-v4.1-flash-1214 | 0.30 | 1.20 | 0.03 |
| deepseek-v4.1-flash-1017 | 0.30 | 1.20 | 0.03 |
| deepseek-v4.1-flash | 0.20 | 1.00 | 0.01 |
| deepseek-v4-flash-0731 | 0.10 | 0.25 | 0.02 |
| glm-5.3 | 1.00 | 3.00 | 0.20 |
| glm-5.3-flash | 0.15 | 0.40 | 0.05 |
| gemma-4-31b | 0.10 | 0.30 | 0.02 |
| qwen3.8-27b | 0.40 | 2.40 | 0.10 |
| kimi-k2.6 | 0.70 | 3.50 | 0.15 |
| gpt-oss-120b | 0.15 | 0.60 | none (all input at the regular price) |

No cache-write price is listed (writes are billed as normal input). ECB reference rate 2026-12-21: 1 EUR = 1.0707 USD.

## Decisions

1. **Prices in the config, per model, optional.**
   ```toml
   [[providers]]
   name = "melious"
   price_usd_rate = 1.07          # one unit of this provider's prices in US dollars (default 1.0)

   [[providers.models]]
   id = "glm-5.3"
   [providers.models.price]        # per million tokens
   input = 1.00
   output = 3.00
   cache_read = 0.20               # default: the input price
   cache_write = 1.00              # default: the input price
   cache_write_1h = 2.00           # default: cache_write
   [providers.models.price_long]   # optional: other prices for a request whose prompt is longer
   above_prompt_tokens = 100000
   input = 0.50                    # same fields as price; each defaults as above within this table
   output = 2.50
   ```
   Validation: numbers finite and ≥ 0, `input` and `output` required in a price table, rate > 0, unknown keys are errors (as elsewhere in the config). Estimates are shown in US dollars (the terminal's formatting); the rate converts a price list in another currency. `--check-config` prints per model whether it has prices (no amounts needed) and warns when some models have prices and others do not.
2. **Per-call token split.** `ProviderEvent::Usage` gains `cache_read_tokens`, `cache_write_tokens`, `cache_write_1h_tokens` (all default 0; `prompt_tokens` stays the whole prompt, so the context ring and the budget are unchanged). OpenAI-compatible path: read `usage.prompt_tokens_details.cached_tokens`, and `usage.prompt_cache_hit_tokens` where a server reports that instead; absent → 0. Claude Code path: the four counts from the stream, with the 5-minute / 1-hour split when present (without the split, all cache creation counts as 5-minute).
3. **Cost of a call** = uncached input × input + cache read × cache_read + cache writes × their prices + output × output, with `price_long` when the call's `prompt_tokens` exceed its threshold, × the provider's rate. Computed when the call ends, in integer micro-dollars (round half up per call); a model without prices has no cost (not zero: unknown).
4. **Running totals** ride in the root task's `server_data`, as today, in a versioned compact form: per `<provider>/<model>` the five token counts and the micro-dollar sum (absent when unpriced), plus the conversation token total. The old form `zischt-server:tokens=N` is still read (as a total without a split). Bound its size (a conversation rarely uses more than a few models; cap at 16 model rows, folding further ones into an "other" row). Helper and summary calls made for a conversation count too if they are counted today; say what is counted.
5. **What the terminal is told.**
   - `GetWorkspacesMetadataForUser`: `billingMetadata` with `tier.chargeUnit = CENTS` and everything else such that no purchase, plan or upgrade UI appears (`purchaseAddOnCreditsPolicy` null…). Check every reader of `billing_metadata` / `user_tier` in the client for side effects of a non-null value and list them in the report.
   - `StreamFinished`: `conversation_usage_metadata.total_charges` (whole conversation) and `request_charges` (this response) with per-model `InferenceUsage` (token counts and cost); the existing fields stay (`context_window_usage`, token rows). Choose the `ChargedUsage` bucket (`direct_api_`, `byok_` or `custom_endpoint_`) by reading how each is labelled; no key icon or wording that suggests a Warp plan.
   - The per-turn panel and the popover: make them work from what the server sends. Prefer `request_charges` / `total_charges`; send `Message.RequestMetadata` only if the panels need it, and then make sure the server's history code ignores it when the terminal sends it back, and that it never reaches a provider.
   - `tool_usage_metadata` (commands executed, files changed, diffs applied, tool calls): fill from the conversation's history if the counts can be derived exactly; otherwise leave unset and hide those rows in the terminal patch. No invented numbers.
   - A model without prices: the same structures with token counts and no cost.
6. **Terminal patch** (one new patch after the removal patches; small):
   - `usage_display_unit` defaults to dollars.
   - Costs are shown as estimates: where the server sent a cost it is displayed whether it arrived as `token_cost` or `estimated_token_cost` — pick one on the wire (prefer `estimated_token_cost`, which is what the protocol means, and make the terminal count it) and label the displays: pill "~$0.36" with tooltip "Estimated cost of this conversation at the prices in your server's config. Not a bill."; "Usage charged" → "Estimated cost"; "Turn: $x" → "Turn: ~$x"; "Conversation usage: $x" → "Conversation usage: ~$x".
   - No cost known (unpriced model): the pill and totals show tokens ("12.3k tokens"), never "$0.00" or "0 credits".
   - Remove the popover's "View account usage" link. `/cost` description: "Toggle cost details".
   - Mixed conversations (priced and unpriced models): show the estimate with "+" and the tooltip saying some models have no prices (or the simplest honest equivalent).
   - Texts go through the rebrand tooling's rules where it owns the text; `scripts/rebrand.py --check` stays green.
7. **Model picker.** `spec.cost` = the model's blended price (0.75 × input + 0.25 × output, × rate) divided by the highest blended price among the configured models, so the most expensive configured model has a full bar; unpriced → no spec. `description` = "$2.00 in / $10.00 out per 1M tokens" (converted to dollars; "~" when a rate other than 1 was applied). If `spec` needs quality and speed too, render only the cost bar when the others are missing (small terminal edit) rather than inventing ratings.
8. **Logging.** `agent_usage` gains `cache_read_tokens`, `cache_write_tokens`, `cost_microusd` (numbers; absent when unpriced). Claude Code: when the client's `result` line carries `total_cost_usd`, log it as `client_cost_microusd` on that call's `claude_call` line (a number, cumulative for the process). Nothing else changes in what is logged; prices are not secrets but conversation content stays out as before.
9. **Sample configuration.** `server/examples/melious-and-claude.toml`: a complete config ready to copy — listen/token placeholders as in `config.example.toml`, a `melious` provider (`api_key_env = "MELIOUS_API_KEY"`, `price_usd_rate = 1.07` with the ECB date and a note to update it) with `deepseek-v4.1-flash-1214`, `glm-5.3`, `glm-5.3-flash`, `deepseek-v4.1-flash`, and a `claude-code` provider with `claude-opus-5-6`, `claude-sonnet-5-6`, `claude-haiku-5-5` (with `price_long`) and `claude-fable-5-2`, each with all prices from the tables above, sources and date in comments, and one comment that the Claude figures are what the same tokens would cost at API list prices and that what is paid depends on the plan. Context windows and vision flags: take them from what the guide and the existing example already say for these models; where the repository has no value, use the guide's recommended setting for Claude Code models and mark anything unverified in a comment. A test loads the file through the real config loader (with the key variable set to a dummy) so it cannot rot. `config.example.toml` documents the new settings; the guide gets a section "Cost estimates" (what is shown where, how prices are set, the rate, that figures are estimates, the subscription note, Haiku's long-prompt prices, that Melious lists no cache-write price) and the quick-start points to the sample.

## Tasks
1. Server: config (Decision 1), per-call split and cost (2, 3), totals (4), wire (5 server side, 7), logging (8), sample and docs (9). Tests: config validation and defaults; cost arithmetic including the tier boundary (100 000 and 100 001 prompt tokens), the rate, rounding; the recorded Haiku run above gives exactly 428.61 micro-dollars before rounding (429 after); old `server_data` form read; totals across several calls and two models; unpriced and mixed; OpenAI-path cached-token parsing (both field spellings, absent); Claude path split; the GraphQL answers; `StreamFinished` contents through the HTTP front with the scripted provider (it must be able to report cache counts); the stand-in `fakeclaude` reports `total_cost_usd`; nothing of prices or costs leaks conversation content into logs.
2. Terminal patch (6, and 7's terminal part if needed), exported; one build; headless UI evidence (the `scripts/ui-*.sh` way) for: the pill with an estimate after a scripted conversation with known token counts (the amount must equal the hand-computed one), the pill for an unpriced model, the per-turn panel, the popover, the model picker's cost bar and description, and that no purchase/upgrade UI appeared with `chargeUnit = CENTS`.
3. Mock end-to-end: `scripts/e2e-openai.sh` / `scripts/e2e-claude.sh` mock gain a check of `cost_microusd` in the server log against the expected value. `scripts/e2e-claude.sh real` prints per scenario the server's summed `cost_microusd` and the client's `client_cost_microusd` (numbers only) so the controller can compare them. Not run by the implementer in real mode.

## Review focus
Arithmetic and units (per million, micro-dollars, cents on the wire, the rate applied once); cached tokens not counted twice (uncached input = prompt − cache read − cache writes); the tier chosen per call; totals surviving a server restart and an old `server_data`; no purchase or plan UI woken by `chargeUnit`; estimates never presented as charges; unpriced never shown as free; the sample config loads; prices in the sample equal the tables here.
