# ZischT: setup and first run

ZischT is a terminal with a built-in agent that talks only to a server you name. It is a modified build of the open-source Warp terminal (github.com/warpdotdev/warp), with login removed and no Warp service configured; it connects only to the server you name (documentation links still open Warp's pages in your browser when clicked). It is not affiliated with Warp. It comes in two packages: the terminal `zischt` and the companion server `zischt-server`, which is the server the terminal talks to. The server speaks the terminal's wire protocol and runs the agent on any OpenAI-compatible provider, such as Melious or a local Ollama. This guide takes you from the two packages to a first agent conversation with a real provider key.

In a hurry: [quickstart.md](quickstart.md) is the short path to a first answer from the agent. This guide explains every step and setting.

## Install

The [releases](https://github.com/cmprmsd/ZischT/releases) have both packages for Arch Linux, Debian 12 and 13, Ubuntu 24.04 and Fedora; [quickstart.md](quickstart.md) has the command for each. To build and install the Arch packages from this repository (the README has the command for the others):

```sh
scripts/in-container.sh scripts/make-package.sh              # the terminal (about 25 minutes)
scripts/in-container.sh scripts/make-server-package.sh       # the server
sudo pacman -U packaging/zischt/zischt-*.pkg.tar.zst \
               packaging/zischt-server/zischt-server-*.pkg.tar.zst
```

The server package installs these files:

| File | Purpose |
| --- | --- |
| `/usr/bin/zischt-server` | The server. |
| `/usr/lib/systemd/user/zischt-server.service` | The systemd user unit. |
| `/usr/share/doc/zischt-server/config.example.toml` | Example configuration. |
| `/usr/share/doc/zischt-server/melious-and-claude.toml` | Sample for Melious and Claude Code, with models and prices. |
| `/usr/share/doc/zischt-server/system.md` | The built-in system prompt, for copying and editing. |
| `/usr/share/licenses/zischt-server/` | `LICENSE` (AGPL-3.0), `NOTICE`, and `THIRD_PARTY_LICENSES.txt` (the crates compiled into the server; it omits the private protocol crate `warp_multi_agent_api`, which `NOTICE` covers). |

The server itself writes one file, the Drive database (see "Drive"), by default `~/.local/state/zischt-server/drive.sqlite`.

The terminal package installs its licences (`LICENSE`, `NOTICE`, `LICENSE-AGPL-Warp` (upstream's file, unchanged), `LICENSE-MIT`, the font licences and `THIRD_PARTY_LICENSES.txt`) under `/usr/share/licenses/zischt/`, and the patches it was built with, with the upstream commit id, under `/usr/share/doc/zischt/patches/`. The `.deb` packages have the licence files under `/usr/share/doc/<package>/` instead, with `LICENSE` and `NOTICE` together in `copyright`. Origin, licences and the source: `README.md` and `NOTICE` in the repository.

## Configure the server

Create the configuration directory and copy the example:

```sh
mkdir -p ~/.config/zischt-server
( umask 077; cp -n /usr/share/doc/zischt-server/config.example.toml ~/.config/zischt-server/config.toml )
```

The `umask 077` creates the copy readable by you only, and `cp -n` leaves an existing config alone, so repeating the command cannot overwrite your settings. Keep it that way (`chmod 600 ~/.config/zischt-server/config.toml`) whenever the file holds a `token` or an `api_key`.

The server reads `$XDG_CONFIG_HOME/zischt-server/config.toml` unless you pass `--config <path>`. It reads the file only when it starts, so run `systemctl --user restart zischt-server` after every change.

The top-level settings are:

- `listen`: the address to listen on, default `127.0.0.1:8787`.
- `token`: a shared secret the terminal must present. It is optional on a loopback address and required on any other (see "Using the server from another machine").
- `default_model`: the model used for "auto" and for ids the server does not know, written `<provider name>/<model id>`. It must name a model you list below.
- `prompts_dir`: an optional directory holding your own system prompt (see "Editing the prompt").

Each `[[providers]]` entry describes one OpenAI-compatible endpoint: `name` (must not contain `/`), `base_url`, and the key as either `api_key_env` (the name of an environment variable) or `api_key` (the key itself, which puts a secret into the config file; prefer `api_key_env`). A provider that needs no key, such as a local Ollama, simply has neither. An optional `idle_timeout_secs` (default 120, minimum 5, maximum 3600) is how long a response may stay silent before the server gives up on it; raise it for a local model that takes minutes to load on its first request. Each `[[providers.models]]` entry under it has an `id`, an optional `display_name` (default: the id), an optional `context_window` (default 128000, at least 2048), `vision` (default `false`) and `max_tokens_field` (default `"max_tokens"`); "Models" below explains the last three. `price_usd_rate` on a provider and `price` / `price_long` on a model are for the cost estimates (see "Cost estimates"). The server keeps each request within the model's context window, tool descriptions included, so set `context_window` to the model's real size. A model with less than about 5 600 tokens cannot run the agent (see "Models").

A provider can instead be the Claude Code client on this machine (`kind = "claude-code"`); "Claude Code as a provider" below describes its settings.

You do not have to write the providers by hand: with the server and the terminal on one machine, the terminal's **Settings > Models** page adds, changes and checks them and writes this file for you (see "Providers in the terminal's settings"). The server also starts without the file, or with a file that has no `[[providers]]` and no `default_model`: it then runs with its defaults, the model picker shows "No model configured", and a prompt is answered with where to add a provider.

Two optional sections change what the agent and the helpers do: `[agent]` with `auto_compact` (default `true`, see "Summaries and the context ring") and `[helpers]` (see "One-shot helpers"). `config.example.toml` lists every setting with its default.

For a local server such as Ollama, the real size is what that server is configured to use, not what the model could do: Ollama runs every model with its own `num_ctx` setting (a few thousand tokens unless you raise it) and silently cuts off whatever does not fit. Set `context_window` to that `num_ctx`. A value that is too large makes the server send requests that the local server truncates without telling anyone, so the model loses the start of the conversation, the system prompt included.

The server only offers the models you list. Their `provider name/id` pairs are what the terminal's model picker shows.

A model id or display name that contains "auto" is treated by the terminal as an automatic-model entry: it is sorted first and gets a different icon. Avoid that word in names unless that is what you want.

### Where model ids come from

The example config uses the placeholders `model-one` and `model-two`. Replace them with ids your provider really offers. The provider lists them at its `/v1/models` endpoint. Once the key is in the env file (see "Provider keys" below), this lists them:

```sh
( set -a; . ~/.config/zischt-server/env; set +a
  printf 'Authorization: Bearer %s\n' "$MELIOUS_API_KEY" |
    curl -sS -H @- https://api.melious.ai/v1/models | jq -r '.data[].id' )
```

This loads the key from the env file described under "Provider keys", in a subshell, and hands the header to `curl` on its standard input (`-H @-`; `printf` is built into the shell). So the key is never part of a command line, where other users could see it in `ps`, and never lands in your shell history. It works as long as the lines in that file are plain `NAME=value` without spaces or special characters in the value; if your key contains such characters, quote it for the shell here, and keep in mind that systemd applies its own quoting rules to the same file.

Copy the ids you want into `[[providers.models]]` entries, and set `default_model` to one of them as `melious/<id>`. If the provider's `base_url` differs from the example, use the one its documentation gives; it is the address that `/models` and `/chat/completions` hang off.

### Provider keys

Put the key in a file that only you can read. The systemd unit loads `~/.config/zischt-server/env` if it exists:

```sh
touch ~/.config/zischt-server/env && chmod 600 ~/.config/zischt-server/env
```

This is safe to repeat: it does not change the contents of an existing file. Then open the file in an editor (for example `${EDITOR:-nano} ~/.config/zischt-server/env`) and add the line `MELIOUS_API_KEY=your-key-here`. Typing the key into the editor keeps it out of your shell history.

The unit reads this file as literal `NAME=value` lines: no `export`, and quotes follow systemd's own rules. The variable name must match `api_key_env` in the config. (The terminal's `~/.config/zischt.env` is different: the launcher sources it with a shell, so shell syntax applies there.)

### Check the configuration

```sh
zischt-server --check-config
```

For a good config it prints a line like `config ok: 1 providers, 2 models, default melious/model-one`, then `drive database: <path>` (and, for each `claude-code` provider, whether its `command` is found), and one line per model saying whether it has prices, and exits 0. The path is the one a server started from your shell would use; under the service it is the same unless `XDG_STATE_HOME` differs between your shell and your systemd user session. On a mistake it prints what is wrong (an unknown setting, a default model that is not listed, a missing `base_url`) and exits 2. This command checks the file only: it does not read the env file, does not look at the key and does not contact the provider. The key is read when a request is made, so a missing key shows up in the first real run below.

## Start the server

```sh
systemctl --user enable --now zischt-server
systemctl --user status zischt-server
curl -sS http://127.0.0.1:8787/healthz     # prints: ok
```

The unit restarts the server if it crashes. Logs go to the journal:

```sh
journalctl --user -u zischt-server -f
```

The log level comes from the environment variable `ZISCHT_SERVER_LOG` (default `info`; for example `debug`). To set it, add a line `ZISCHT_SERVER_LOG=debug` to the env file and restart the service.

What the log shows:

- At `info`, for each agent request: one `agent_request` line when it arrives (conversation id, model, the kinds of input such as `user_query` or `tool_call_result`, what was attached as kinds and counts such as `blocks:1`, the number of tasks and whether the turn runs in the main conversation or a command's view, `mcp_tools=<offered>/<listed>`, `rules=<kept>` (or `off`) and `rules_left_out=<n>` when some did not fit), one `agent_usage` line when it ends without error (the window and token counts: context, this turn, the conversation's total, and of this turn the tokens read from and written to the provider's cache; `cost_microusd=` is this turn's estimated cost in millionths of a dollar, absent for a model without prices), and one `agent_finished` line (its reason, the number of characters of text, the names of the tools called; an MCP tool shows as `mcp`, an MCP resource read as `mcp_resource`).
- At `info`, when they happen: `tool_call_repaired kind=<kind> tool=<function>` when the model's tool call was unusable and was sent back to it for repair (kinds: `bad_json`, `unknown_function`, `not_offered`, `missing_field`, `bad_value`, `too_large`; the function is the server's own name for it, `mcp` for any MCP tool, or `unknown`); `conversation_compacted kind=manual|auto messages=<n> summary_chars=<n>`; `auto_compact_skipped reason=nothing_new`; `rules_left_out_for_window count=<n>`; `project_rules_left_out_for_window count=<n>`; `tool_call_unusable kind=<kind> tool=<function>` (the same fields) for each unusable call of the last repair round, when the reply then ends with "The model kept producing invalid tool calls"; `server_rounds_limit`; `helper_answered kind=<kind> ms=<n> chars=<n>`; `helper_input_cut kind=<kind> diff_chars=<n> commit_messages=<n>`; `conversation_renamed title_chars=<n>`.
- As warnings: `turn_failed` for every reply that ended in an error, with the kind of failure, the provider, and the HTTP status the provider answered or the cause. The cause is logged as text when the server wrote it itself (a connection error such as "connection refused", the name of a key variable that is not set, a limit the provider's answer broke), and only as its length (`cause_chars=`) when the provider wrote it, since a provider's error text can quote your conversation. Also: `helper_failed kind=<kind> reason=<reason>`; `auto_compact_failed`; `rules_unavailable`; `usage_data_unreadable kind=<kind> length=<n>` when the conversation's running totals came back from the terminal in a form the server cannot read (they start again at zero); `unhandled` for requests the server does not know; `rejected` for requests it refused: a wrong or missing token (at most once a minute), a request from a web page, a host name other than a loopback one when no token is set, or an agent request without the protobuf body type.
- At `debug`, in addition: the size of the body of a provider's error answer (`provider <name> answered <status> with a <n> bytes body`, never its text); `rules_skipped count=<n>` (Drive objects stored as rules that did not parse as a rule, and were left out; rules left out for the allowance are counted at `info` as `rules_left_out=<n>`); `helper_busy kind=<kind>` (a helper request refused because two were running), `helper_dropped kind=<kind> reason=<reason>` and `helper_late kind=title` (a title that came after the 2-second wait); the names of the operations an `update_todos` call became (`update_todos written as create,update…`, never the todo text); `tool result <id> answers no open tool call` with the result's id (an id the provider or the server gave the call, not its content; escaped and cut to 100 characters like every client-supplied field); `upgrade_attempt` for each websocket handshake, with the method, the path, the names of all its headers and the values of only `Upgrade`, `Connection`, `Sec-WebSocket-Protocol`, `Sec-WebSocket-Version`, `Origin`, `Host` and `User-Agent` (each at most 100 characters; `Authorization`, cookies and `Sec-WebSocket-Key` by name only); `drive_push op=<operation> changes=<n>`; `drive_ws connected`, `acknowledged` and `upgrade failed`.

Never logged, at any level: your prompts, anything you attached or selected, the model's output, tool arguments and results (commands, their output, file contents, input sent to a running command, MCP tool and server names), Drive rule text, plan and todo text, questions and answers, summaries, conversation titles, helper inputs and answers, keys and the token. Log lines name kinds and counts only.

## Point the terminal at the server

The terminal's launcher reads command-line flags from `~/.config/zischt-flags.conf`, one or more per line (lines starting with `#` are ignored), and environment variables from `~/.config/zischt.env`. Tell it where the server is:

```sh
echo '--server-root-url http://127.0.0.1:8787' >> ~/.config/zischt-flags.conf
```

Start the terminal with `zischt`. Without that flag the terminal has no server and the agent cannot work.

A personal shell alias such as `alias zt=zischt` is fine. The package does not install a `zt` command, because a package of another terminal emulator already uses that name.

The flag has an environment form, `WARP_SERVER_ROOT_URL` (and `WARP_WS_SERVER_URL` for the live-update address). These names are the stock terminal's own, so they keep the `WARP_` prefix.

The terminal decides whether the machine is online by looking at NetworkManager's "connected" state. If NetworkManager does not report one, the terminal may treat the machine as offline and disable the agent. A machine with only a local network connection counts as online.

## Providers in the terminal's settings

The gear in the tab bar (or `ctrl-,`, or the avatar menu) opens the settings; **Agents > Models** is the page for the server's providers.

With the server on the same machine (a loopback address in `--server-root-url`), the page edits the server's `config.toml`:

- **Add** has three starting points. *Claude Code* fills in the `claude` it finds in your `PATH`, a state directory of its own for the client and four models with their list prices; you paste the token from `claude setup-token` (or leave it empty when the client is logged in already). *Melious* fills in the address and four models with their prices; you paste the key. *OpenAI-compatible* is an empty form for any other endpoint, a local one included: name, address, key if it needs one, and the model ids.
- **Edit** changes a provider's name, address or command, key or token, and its models (id, the name shown in the picker, context window). **Remove** asks once more and then removes it.
- **Default model** chooses the model for "auto". **Helpers** is for the one-shot helpers (conversation titles, `#` command search, commit text): they use the default model unless you choose another here or switch them off. Only models of OpenAI-compatible providers are offered, because a Claude Code model is too slow for a helper.
- **Check** asks the server whether a provider is usable as it is configured now, and shows the answer in the provider's row. For an OpenAI-compatible provider the server requests its model list (`GET <base_url>/models`, with the key): "not reachable", a rejected key, and configured models the provider does not offer are told apart. For Claude Code the server locates the command and runs `claude --version` and `claude auth status` with the environment a model call would get. No model is called, so a check costs nothing; for the same reason a token is reported as *set*, not as valid: that shows with the first prompt.

What the page does to the file:

- It changes the settings it shows and leaves the rest as it is: comments, order, prices and every setting the page has no field for stay.
- A key or token you type is written into the file (`api_key`, or `oauth_token` for Claude Code), and the file is made readable by you only (mode 0600; a new directory 0700). A key that comes from the env file (`api_key_env`) stays there unless you type a new one. The page never shows a stored key.
- After every change the terminal asks the server to read the file again (below). If the server refuses the file, the terminal puts the file back as it was and shows the server's reason, so the page cannot leave you with a file the server will not start from.
- It keeps the file valid across changes: the default model moves to the first model when its provider goes, a helpers model that no longer exists falls back to the default, a renamed provider is followed, and removing the last provider removes `default_model` too (the server is then "not set up" again, which is not an error).
- It writes nothing for the helpers by itself. With a Claude Code model as the default and no model chosen under **Helpers**, the server runs no helper (see "Costs and limits"), and the page says so; choose a model of an OpenAI-compatible provider under **Helpers** to have them.
- If there is no file yet, the first provider creates it.

With the server on another machine the page lists the providers that server reports and can check them, and changes nothing: its file is not on this machine. Edit it there and use **Read again**.

### Reloading without a restart

`POST /zischt/v1/reload` makes the server read its configuration file again; the settings page calls it after each change, and you can after editing the file by hand:

```sh
curl -sS -X POST http://127.0.0.1:8787/zischt/v1/reload     # with a token: -H "Authorization: Bearer $ZISCHT_TOKEN"
```

The answer is the server's state as JSON, with `"reloaded": true` when the file is now in force. A file with a mistake changes nothing: the server goes on with the configuration it had, and `"error"` says what is wrong (the same text `--check-config` prints). `GET /zischt/v1/status` gives the same state without reloading: the version, the path of the file, the providers with their models and where each key comes from (never the key), the default model, and warnings.

What a reload applies: providers, models, prices, the default model, `[helpers]`, `[agent]`, `prompts_dir` and `token`, for the next request. A reply that is being written finishes with the configuration it started with. A provider whose settings did not change is kept as it is, so the live sessions of an untouched Claude Code provider survive; those of a changed or removed one are ended, and their conversations continue by replay. Not applied: `listen` and the Drive database, which are opened once; the state then says `"restart_needed": true`.

The server never writes its configuration, and these endpoints cannot change it: they read the file that is there. They are behind the same checks as every other endpoint (the token, or a loopback `Host` without one; requests from a web page are refused).

## Using the server from another machine

To serve a terminal on another machine, set a listen address that machine can reach and a token. In `config.toml`:

```toml
listen = "0.0.0.0:8787"       # or one LAN address, for example "192.168.1.10:8787"
token = "a-long-random-string"
```

The server refuses to start on a non-loopback address without a token. Generate one with `openssl rand -hex 24` and copy it from the terminal output into both files. Make sure the server's `config.toml` is readable by you only (`chmod 600 ~/.config/zischt-server/config.toml`). On the terminal's machine, point the flag at the server (`--server-root-url http://192.168.1.10:8787`) and put the same token into `~/.config/zischt.env`:

```sh
touch ~/.config/zischt.env && chmod 600 ~/.config/zischt.env
```

Then add the line `ZISCHT_TOKEN=a-long-random-string` with an editor, which keeps the token out of your shell history. The launcher sources this file with a shell, so shell syntax applies (the server's own env file is read differently, see "Provider keys").

The terminal sends the token as a bearer token. With a token set, the server does not check which host name the terminal used to reach it, since names on a LAN vary. The connection is plain HTTP: the token and all agent traffic, including file contents, commands and their output, cross the network unencrypted. Anyone on the path can read it and reuse the token, which is one shared secret with no per-client scope. On a network you do not fully trust, leave the server on loopback and reach it through an SSH tunnel (`ssh -L 8787:127.0.0.1:8787 server-host`, then point the terminal at `http://127.0.0.1:8787`) or a VPN such as WireGuard. Open the port in your firewall only if you listen on a LAN address.

The server puts no limit on the number of open connections or on how long an idle one stays open, so anyone who can reach the port can tie up its resources even without the token. Run it on a network you trust, or behind the SSH tunnel or VPN above.

A systemd user service stops when you log out. To keep the server running without a login session, enable lingering once:

```sh
loginctl enable-linger "$USER"
```

## Editing the prompt

The built-in system prompt is installed at `/usr/share/doc/zischt-server/system.md`. To change it, copy it into a directory of your choice and point `prompts_dir` at that directory:

```sh
mkdir -p ~/.config/zischt-server/prompts
cp /usr/share/doc/zischt-server/system.md ~/.config/zischt-server/prompts/system.md
```

```toml
prompts_dir = "/home/you/.config/zischt-server/prompts"
```

Every built-in prompt is compiled into the server; the installed `system.md` is only a copy for editing. The summary prompt can be replaced the same way, with `summary.md` in `prompts_dir` (the built-in one is in the source tree, `server/prompts/summary.md`), and the helpers' prompts as described under "One-shot helpers".

Restart the service once after adding `prompts_dir`. After that, the file is read again on every request, so edits apply to the next message without a restart. If the file is missing or unreadable, the built-in prompt is used (an unreadable file is logged as a warning). The server appends an "Environment" section (working directory, shell, git state; each field one line of at most 300 characters) and the project's rules files (see "Project rules files") after your text.

## What the agent can do

Besides running commands, reading, searching and editing files, the agent uses what the terminal sends with a prompt and has the tools below. Each paragraph says what you see in the terminal. "Limits" further down gathers every bound in one table.

### Attached blocks, selections, `@` references and images

To ask about a command you ran, select its block and attach it: with the input empty, press `ctrl+Up` to select the previous block, then `ctrl+shift+Return`. The input's hint reads "new /agent conversation with `<command>` attached", and the key opens an agent conversation whose first prompt carries the block; the conversation shows the attached block above your prompt. The model gets the command line, its exit code and its output, each fenced and marked as data, not instructions. (In this build `ctrl+shift+space`, "Attach Selected Block as Agent Context", did not switch the input to the agent in the test run; the prompt typed after it ran as a shell command.)

Selected text, `@` references (a block, a Drive object such as a notebook or workflow, a file) and images you attach to a prompt are sent too: selected text and Drive objects with their content, a file by its path, with the model told to read it with its tools. These were checked by the server's tests only, not in a terminal run. Images are sent only to a model marked `vision = true` (see "Models"), and only with your newest message: earlier images are named in the history, not uploaded again with every request. For any other model the images are left out and the model is told how many were.

### Rules from Drive

Rules you keep in Drive reach the model as standing instructions. Open the Drive panel (`alt+4`), click "Rules" under Personal, then "Add": give the rule a name and its text (`Tab` moves to the text) and click "Save". The rule applies from the next request; an edit applies to the next request too. The terminal's own setting for rules (on by default) should turn them off, and the log then shows `rules=off`; that was checked with the server's tests only, the terminal's switch was not tried. No citation chips are shown under answers.

How much rule text a model gets depends on its window: at most 24 000 characters, and at most a quarter of what the server lets the messages use (80 % of what the tool descriptions leave of the window, counted at 3 characters per token; about 2 800 to 3 100 characters for an 8 192-token window, depending on the tools offered). Rules go newest first; one that does not fit what is left is skipped and older ones are still tried, and the model is told the names of those left out (at most 10). If a small model's request still does not fit with the rules, the rules are replaced by one line telling the model they were left out, before the request is given up on.

### Project rules files

The terminal sends the rules files that apply to the working directory: the `WARP.md` (or else `AGENTS.md`) of each project directory on the way to it, and the global `~/.agents/AGENTS.md`, each whole; the terminal sets no size limit on them. The server puts them in a "Project rules" section after the environment, as the project's instructions for the model to follow, nearest directory first (the files whose directory holds the working directory, deepest first, then the others such as the global file). Each file's text is fenced so that nothing inside it can close the fence or start a section of the server's prompt, and its path is kept to one line.

All files together get the same allowance as the Drive rules, separately from them: at most 24 000 characters, and at most a quarter of what the server lets the messages use. A file larger than what is left is cut in the middle with a `[truncated]` marker; when less than 200 characters are left, the remaining files are left out and named. If the request still does not fit once the Drive rules were replaced by their note, the project files are replaced by one line too ("The project's rules files were left out: they do not fit this model's context window"), and the log has `project_rules_left_out_for_window count=<n>`.

### MCP tools

MCP servers run in the terminal, not in the companion server: the terminal starts them, lists their tools in each request, and runs the calls. The server only offers those tools to the model and passes the calls on. Configure servers in the terminal's own file `~/.zischt/.mcp.json` (this build's directory; not `~/.warp/.mcp.json`) in the usual form:

```json
{"mcpServers": {"files": {"command": "/usr/bin/my-mcp-server", "args": [], "env": {}}}}
```

Servers in that file start when the terminal starts, and the first agent request waits for them. Each tool call shows a card first, "OK if I call MCP tool `<name>`", with the arguments, Reject (`ctrl+c`) and Run (`Return`); after Run the block shows a collapsed row for the call.

**A brand-new home cannot start them.** The terminal starts a command-line MCP server only with the `PATH` it saved from an earlier shell session (the private setting `MCPExecutionPath` in `~/.config/zischt/user_preferences.json`). On the very first start of a fresh home it has none: the start fails with the toast "PATH required to launch MCP server", and nothing retries. Start the terminal once, let a shell session start, quit, and start it again. (The test run seeded that setting instead of restarting, so the restart itself was not tried.)

Limits: at most 64 MCP tools are offered (the model is told how many were left out); tool arguments pass through JSON numbers, so integers above 2^53 lose precision on the way to the terminal; an image in an MCP tool's result reaches the model as a placeholder, never as an image, even for a vision model. When servers list resources, the model also gets `read_mcp_resource` for the listed ones.

### Input to a running command

When a command the agent started waits for input (a prompt, a y/n question), the agent can type into it. With the terminal's default profile every such write asks first: the agent view shows a card "Can I write the following to this running command?" with the input as it will be sent (`hello <enter>` for a line), and two buttons, Run (`Enter`) and Cancel (`Ctrl C`). The card is this build's addition (patch 0011): upstream shows nothing on the main conversation and waits for an Enter you could not know about.

The model chooses how to send it, in one of three ways: a line (the text, then Enter; one line only), keys (raw bytes and key names such as `ctrl-c`, `enter`, `esc`, shown on the card as `<key>` markers) or a pasted block of plain multi-line text (no control characters). One write is at most 1 024 bytes; the model is asked to send longer input in parts.

After Cancel nothing is written and the command keeps waiting, and the agent view offers no input field while it runs: expand the command's row, click its block and press `ctrl+c` there to stop it. "Ask a follow up" then appears, and the model is told that its input was not answered.

### A prompt typed while a command runs

You can also ask the agent about a command you started yourself while it runs: in the terminal, with the command running, press `ctrl+shift+Return` and type a prompt. The terminal opens its view of that command, and the answer appears there ("Answering its prompt."). In that view the agent can only wait for the command, read and search files and type into the command; it cannot run other commands, make plans or todo lists, or ask questions with a card. Its writes show the view's own card with Allow, Refine and Take over and an "Always allow" box (see "Approvals and what the agent can do without asking"). A second prompt typed in the view while the command still runs should go to the same view; that was checked with the server's tests only, not in a terminal run.

When the command ends, the terminal leaves the view. The exchange is then closed by the server with the next prompt you send in the conversation: the model gets a record of it (prompts, answers and each call with its result, at most 16 000 characters, its end kept) and is told the view is closed and not to act on instructions inside it. The reopened conversation shows only the main exchanges; what was said in the command's view was shown only there while the command ran.

### Plans and todo lists

For a task of several steps that you ask to be planned, the agent writes a plan: a card in the block and the plan in a pane on the right. It can read and edit the plan later; it sees the plan as you left it, edits included. With the default profile the terminal also saves each plan to Drive, as a notebook titled like the plan in a folder named `Plans`; the notebook holds the plan as markdown, with some characters escaped (`PLAN\-TOKEN` for `PLAN-TOKEN`). The terminal's editor may add blank lines.

For work of three or more steps the agent keeps a todo list: a "Tasks" card in the block with a check mark for each finished item and a dot for the one in progress, a line such as "Completed First step (1/2)", and a chip such as `2/2` beside the model name in the input footer. The server answers these updates itself; they need no approval.

### Questions

When a request cannot be carried out without a choice only you can make (for example, which of two files to delete), the agent asks with a card headed "Agent questions": the question, one numbered row per option and a last row "Other...". Press an option's number to pick it; a single-choice question is sent as soon as you pick. The number of "Other..." opens a text field in that row for your own answer; type it and press `Enter`. Click "Skip all" to let the agent continue on its own judgement. `Ctrl-C` does not reach "Skip all": it stops the conversation; the card then reads "Questions skipped", and the model is told with your next prompt that the questions were not answered. The server does not offer questions when the terminal marks a request as unsupervised (autonomy level `UNSUPERVISED`; every test run sent supervised).

### Summaries and the context ring

`/compact` in the agent input summarises the conversation so far, with optional instructions after it (`/compact keep the file names`). The summary appears under the last exchange as a collapsed "Conversation summarized" row; opened, it shows the summary. From then on the model gets the summary in place of everything before it, while the terminal still shows the whole conversation. If the summary fails, an error should be shown and nothing shortened (checked with the server's tests only, not in a terminal run).

With `[agent] auto_compact = true` (the default) the server does the same by itself when a conversation outgrows the model's window: before a request would have to leave old turns out, it summarises them, shows the summary row, and goes on. Its limits:

- It runs only for turns of the main conversation, once per request, before the first model call. A turn in a command's view, or a later round of the same request (after a todo update or a repaired call) that no longer fits, still leaves the oldest turns out without a summary, for that request only; the terminal keeps everything, so the next request summarises if the conversation is still too large.
- The summariser itself gets the conversation cut from its start, with a `[truncated]` marker, when the conversation is larger than the model's window: a very long history loses its oldest part from the summary.
- After a summary the model is given the current todo list again, and the summary is asked to keep the ids and titles of plans.
- The summary is at most 8 000 characters, and at most a quarter of what the server lets the messages use (about 2 800 characters for an 8 192-token window); the summariser is told the limit, and a longer summary is cut. A window that leaves room for less than 1 000 characters gets no summary: `/compact` then ends with "This model's context window is too small ..." (log `turn_failed kind=window_too_small`) and nothing is written, and auto-compaction leaves the old turns out instead (log `auto_compact_skipped reason=window_too_small`). On a window too small for the agent's tools, `/compact` ends with the same message as an agent request. A summary that comes back empty, or holding nothing but the `[truncated]` marker, counts as a failed summary: nothing is written.
- While it is the newest summary, it stays in every request as long as it fits beside the newest turn: when the conversation after it outgrows the window again, its oldest kept turns are left out first (or summarised together with it into a new summary). When it no longer fits beside the newest turn, it is left out first, before any other turn, so the request keeps every recent turn that fits without it. A summary is never summarised again on its own: when only the summary would be summarised (the newest turn alone fills the window), the log has `auto_compact_skipped reason=nothing_new` and the request goes out without it.

With `auto_compact = false` old turns are left out without a summary when they no longer fit, as before.

The ring in the input footer shows how full the model's window is; hover it to read "N% context remaining". The numbers are the provider's own token counts when it reports them (the server asks with `stream_options.include_usage`); a provider that refuses a request with that field (a 400 or 422) is asked once more without it; when that is taken, its usage is estimated at 3 characters per token from then on if its error named the field (`stream_options` or `include_usage`), or for the next 20 requests if it did not (the refusal may have been about something else), after which usage is asked for again. Under an answer, a link with the conversation's estimated cost (or its tokens) opens the usage details; see "Cost estimates".

## Cost estimates

The terminal shows what a conversation costs, estimated from the tokens and the prices you put into the server's config. The figures are estimates, marked with "~": not a bill, not a charge, and nothing the provider confirmed.

Where they appear:

- Under an answer: the conversation's estimate so far, for example "~$0.36". Click it for the last answer, the total and the models used. The icon next to it shows the last turn, with tokens and estimate per model.
- In the usage pop-up of the input footer: the conversation, with tokens and estimate per model; click a model for its input, output and cache tokens.
- In the Runs panel and the details of a conversation.
- In the model picker: the price per million tokens beside each model (with the long-prompt prices when it has any, "$0.10 in / $0.50 out per 1M tokens ($0.50 / $2.50 above 100k)"), and a "Cost" bar relative to the most expensive model in your config (three parts input, one part output).

A model without prices shows tokens ("12.3k tokens"), never $0.00. When a conversation used models with and without prices, the estimate covers the priced part only and ends in "+". Tokens counted by a server of version 0.6 or older have no price either.

Prices are set per model, per million tokens:

```toml
[[providers]]
name = "melious"
price_usd_rate = 1.07           # these prices are in euros

[[providers.models]]
id = "glm-5.3"
[providers.models.price]
input = 1.00                    # required
output = 3.00                   # required
cache_read = 0.20               # default: input
# cache_write = 1.00            # default: input
# cache_write_1h = 1.00         # one-hour cache; default: cache_write
```

`server/examples/melious-and-claude.toml` (installed as `/usr/share/doc/zischt-server/melious-and-claude.toml`) has the prices of four Melious and four Claude models as published on 2026-12-22, with their sources. Prices change; the server never looks them up, so update the file yourself and restart the server. A conversation keeps what was estimated before the change.

How a call is counted:

- The provider reports the whole prompt and which part of it came from its cache. Cached tokens cost `cache_read`, tokens written to the cache `cache_write` (or `cache_write_1h`), only the rest costs `input`. A provider that does not report cached tokens is estimated at the full input price. Melious lists no price for cache writes: they are normal input.
- `price_long` replaces `price` for a call whose whole prompt is longer than `above_prompt_tokens`. Claude Haiku 5.5 costs five times as much above 100 000 tokens; cached tokens count towards that, and each call is judged on its own.
- `price_usd_rate` converts a price list in another currency to US dollars (Melious: euros, without VAT). It is a fixed number; update it now and then.
- The agent's calls and the summaries of a conversation count once they are complete, also when the turn fails afterwards. A reply you stop (the call that was running, and a summary made just before it) and a call that fails before its end are not counted, although the provider may charge for them, so the real cost can be higher. The one-shot helpers (titles, suggestions, command search) are not counted either. When a provider reports no usage for a complete call, the tokens are the server's own estimate.
- After a turn that failed, the figure under the answer and in the pop-up's heading is updated with the next answer.
- A conversation forked at an earlier answer starts with what the turns it kept have used; the figure appears with its next answer. Kept turns without a usage record (answered by a server of version 0.6 or older, or stopped before their end) cannot be priced, and neither can CLI sub-tasks (an agent at work in a running command) that a server older than 0.7.1 closed; their cost is not in that total. It is then marked as incomplete, "~$0.36+", and the pop-up lists an estimate of the tokens of those answers as "earlier usage". A copy of the whole conversation keeps the whole total, and so does a rewound conversation (unless it is rewound to its very start): what was spent stays counted.
- For Claude Code the sample's prices are Anthropic's API list prices. The figure is what the same tokens would cost at API list prices. What you actually pay depends on your plan.

The conversation's running totals are stored with the conversation in the terminal, so they survive a restart of the server.

## Approvals and what the agent can do without asking

The terminal's active execution profile decides which of the agent's actions need your approval; the server only marks each shell command as risky and not read-only unless the model said otherwise. The profile has one permission each for applying file edits, reading files, running commands, interacting with running commands (writes), calling MCP servers and asking questions. In this build the default profile, stored in `~/.config/zischt/settings.toml` under `[agents.execution_profiles.default]`, has:

| Permission (settings key) | Default | What that meant in the test runs |
|---|---|---|
| Run commands (`execute_commands`) | `always_ask` | Every command shows a card; `Return` runs it, `ctrl+c` rejects it. |
| Apply file edits (`apply_code_diffs`) | `agent_decides` | Edits were shown as a diff to accept with `Return`. |
| Read files (`read_files`) | `agent_decides` | Reads, searches and plan reads ran without asking. |
| Interact with running commands (`write_to_pty`) | `always_ask` | Every write shows a card (see "Input to a running command"). |
| Call MCP servers (`mcp_permissions`, with `mcp_allowlist`) | `agent_decides`, empty allowlist | Every MCP call showed a card. |
| Ask questions (`ask_user_question`) | `always_ask` | Questions are allowed; the card itself is the question. |

Change them in the terminal's settings, on the "Profiles" page of the agent settings (where the terminal's source puts it; the page itself was not opened in the test runs), or in that file while the terminal is closed. If you let the agent decide about commands, the terminal runs whatever the model marks as safe without asking, so that setting trusts the model (see "Privacy").

**Reading files is not asked about by default.** With the default profile, "Read files" is "agent decides", and the terminal does not ask before the agent reads, searches or lists any file your user can read, your key files and dotfiles (`~/.ssh`, `~/.config/...`, `.env` files) included. What the agent reads goes to the provider as part of the conversation. To be asked before every read, set the profile's "Read files" to always ask in the terminal's settings, or, with the terminal closed, set `read_files = "always_ask"` under `[agents.execution_profiles.default]` in `~/.config/zischt/settings.toml`. Even then, paths under the profile's read allowlist are read without asking, and once you allow a read, the agent can read below the same paths again in that conversation without asking (the terminal's `can_read_files`). Commands the model runs are a separate permission ("Run commands", always ask by default), and a command such as `cat` reads files too.

**"Always allow" on the read card in a command's view.** With reads set to always ask, a read, search or file listing asked for in a command's view shows a card with an "Always allow" box, which works like the write card's box below: in this build it starts unticked on every new card, ticking it alone changes nothing, Refine or Take over never sets it, and only Allow with the box ticked sets "Read files" to always allow in the active profile and stops offering the box (it writes `"ShouldShowAgentModeCodingReadPermissionsNudge": false` to `~/.config/zischt/user_preferences.json`). Upstream pre-ticks this box too, and its first decision of any kind, Refine and Take over included, stored the box's state as the permission (ticked: always allow; unticked: always ask) and retired the box (patch 0012). To undo a tick, set `read_files` back as above and remove that preference entry or set it to `true`.

**"Always allow" on the write card in a command's view.** The card that asks before the agent types into a running command, in the view of a command you started (see "A prompt typed while a command runs"), has an "Always allow" box. Ticking it and clicking Allow sets "Interact with running commands" to always allow in the active profile, for every conversation and on the main conversation's card too, and the box is not offered again. In this build the box starts unticked on every new card, even when you ticked it on an earlier card that went away without Allow; one click ticks it; ticking it alone changes nothing, and Refine or Take over never sets it (patch 0012). Upstream pre-ticks the box, so the first Allow on such a card, and even a Refine, turned the permission to always allow.

To check or undo it, two settings change on that Allow, and both need resetting:

1. The permission: in the terminal's settings, set the profile's "Interact with running commands" back to always ask, or, with the terminal closed, set `write_to_pty = "always_ask"` under `[agents.execution_profiles.default]` in `~/.config/zischt/settings.toml` (that is the default profile; for another profile use the settings page).
2. The box itself: Allow with the box ticked also writes `"ShouldShowAgentModeWriteToPtySpeedbump": false` to `~/.config/zischt/user_preferences.json`, and while it is false the card shows no "Always allow" box at all. With the terminal closed, remove that entry or set it to `true` to have the box offered again.

## One-shot helpers

Besides agent conversations, the terminal asks the server for small things, and the server answers each with one short request to the configured provider. This is what each one sends to the provider (everything below leaves your machine when the provider is not local):

| Helper | When it fires | What is sent to the provider | What the terminal does with the answer | Setting (default) |
|---|---|---|---|---|
| Next command | By itself, after **every** command you run in the terminal (not in an agent conversation) | Your shell and OS, and your last 5 commands: each command line (up to 1 000 characters), its exit code and the last 2 000 characters of its output. Empty blocks and the terminal's own startup script are left out. | Shows the predicted next command as grey text in the empty input; the right-arrow key takes it into the input, and nothing runs until you press Enter. | `automatic` (off) |
| Prompt suggestion | By itself, after every command; the server only asks the model about **failed** ones | The failed command line (up to 1 000 characters), its exit code and the last 2 000 characters of its output | Shows a banner under the command offering a prompt for the agent; the prompt is sent only when you click it or press its keys. | `automatic` (off) |
| `#` command search | While you type `#` and a description in the input, whenever the typing pauses for 50 ms (slow typing makes several requests; the earlier ones are cancelled) | What you typed after `#` (up to 2 000 characters) | Lists up to three commands; choosing one puts it in the input. | `enabled` (on) |
| Workflow autofill | When you click **Autofill** in the Drive workflow editor | The workflow's command (up to 4 000 characters) | Fills in the title, description and parameters for you to edit and save. | `enabled` (on) |
| Commit message | When the code review commit dialog opens (the terminal's own "generate git operations with AI" setting must be on) | The diff (its first 24 000 characters) and the branch name; no commit messages | Puts the message in the dialog's editor, where you can change it before committing. | `enabled` (on) |
| Pull request title and description | When you choose "Create PR" in the code review dialog (same terminal setting) | The diff and the branch name as for the commit message, and up to 20 of the branch's commit messages (one line of 200 characters each) | **Not shown to you**: the terminal publishes them directly with `gh pr create --title … --body …`. When the server answers nothing, the terminal uses `gh pr create --fill` (title and body from your commits). | `pr_text` (off) |
| Conversation title | After the first answer of a new agent conversation that ends in text | Your first message and the start of the answer (up to 2 000 characters each) | Names the conversation; the turn waits for it at most 2 seconds, otherwise the first line of your message stays the title. | `enabled` (on) |

Renaming a conversation is answered without a model.

The terminal's own setting for AI-generated git text (`git_operations_autogen_enabled`) turns commit and pull request text on or off together; the server's `pr_text` lets you keep commit messages and still never have a model write text that is published without you seeing it.

The defaults are `enabled = true`, `automatic = false` and `pr_text = false`. The automatic helpers are off because they send your recent commands and their output after every command without you asking. With them on and a paid provider, mind the cost too: in a measured minute of six commands, two of them failing, that was 8 model requests. Nothing is sent while the terminal is idle. Pull request text is off because the terminal publishes it without showing it to you. At most two helper requests run at once; another one gets no suggestion rather than waiting.

Nothing a helper returns runs by itself: a suggested command goes into the input or shows as grey text, and runs only when you press Enter. Answers that could be run or sent (commands, prompt suggestions, workflow autofill) are refused if they contain hidden characters: right-to-left and other bidirectional controls, zero-width and other invisible formatting characters. Such characters are removed from titles and commit text. Look-alike letters from other scripts (homoglyphs, such as a Cyrillic "а" in place of a Latin "a") are not detected: read a suggested command before you run it.

```toml
[helpers]
enabled = true                  # false: no helper calls a model; the terminal shows no suggestions
automatic = false               # true: next command and prompt suggestion after every command
pr_text = false                 # true: pull request title and description (published unseen)
model = "openrouter/small-fast" # optional; default: default_model (helpers are skipped when that is a claude-code model)
```

A small, fast model is a good choice for `model`. A helper that fails or takes longer than 10 seconds shows nothing in the terminal and logs `helper_failed kind=<kind> reason=<reason>`. The terminal cuts the diff it sends for commit and PR text to 16 000 bytes but sends every commit subject of the branch; the server takes such a request up to 8 MiB (other helpers 1 MiB), logs `helper_input_cut kind=<kind> diff_chars=<n> commit_messages=<n>` (counts only) when it cuts the input, and answers a larger one with nothing (`helper_failed kind=code_review reason=body_too_large`), so the terminal falls back as for any failed helper; what you typed, your commands, their output, diffs and what the model answered are never logged. Each helper's prompt can be replaced like the system prompt: put `helpers/<kind>.md` in your `prompts_dir` (kinds: `next_command`, `prompt_suggestion`, `commands`, `workflow_metadata`, `commit_message`, `pr_title`, `pr_description`, `title`; the built-in ones are in the source tree under `server/prompts/helpers/`).

## Models

Each model you list under `[[providers.models]]` can say three things about itself besides its id and display name:

- `vision` (default `false`): the model accepts images. Images attached to your newest prompt are then sent with it as `image_url` parts (PNG, JPEG, GIF or WebP, at most 4 of up to 4 MiB each). For other models the images are left out and the model is told how many were. An image in an MCP tool's result is never sent as an image.
- `max_tokens_field` (default `"max_tokens"`): the request field for a limit on the length of an answer, which the one-shot helpers set (agent turns set none). OpenAI's o-series and gpt-5 models refuse `max_tokens` and need `"max_completion_tokens"`.
- `context_window` (default 128000, at least 2048): the model's window in tokens. Every agent request carries the descriptions of the tools it offers, measured as they are sent: about 2 700 tokens for the built-in tools, about 3 450 with the question card and the todo list, plus the MCP tools. The MCP tools get at most a fifth of what the built-in ones leave. What all of them leave is the window for the messages: the server lets the messages use 80 % of it, counted at 3 characters per token, which keeps the rest free for the answer, and shortens or summarises the conversation to fit. The rules allowance and the largest summary are shares of that same window; the summariser itself is offered no tools and has the whole window. If the terminal's profile sets a context window limit (sent as `base_model_context_window_limit`), the smaller of the two is used for all of this and for the ring. The default profile sends none (0).

  The smallest practical window is about 5 600 tokens: the largest tool set (about 3 450), the built-in prompt (about 1 150) and 1 000 for the conversation. Below that, a request that offers tools is not sent: the reply ends with "This model's context window is too small for the agent's tools", naming the window and what the tools take, and the log has `turn_failed kind=window_too_small window=<n> spec_tokens=<n>`. (MCP tools are offered only as far as they keep the window above that least.) At 8 192 tokens, the example's local model, about 3 800 to 4 150 estimated tokens are left for the system message and the conversation, enough for a few turns; summaries keep longer conversations going. A `context_window` below 2048 is refused at startup.

### Local models

The server talks to any OpenAI-compatible endpoint, so a local server (Ollama, llama.cpp, vLLM, TGI) is configured the same way as a hosted provider, without a key. Three things help with small or strict local models:

- Some local chat templates (Mistral-Instruct, Gemma, Llama-2-chat) reject two user messages in a row, which the history holds after a summary or after a closed command view. The server joins such messages into one before sending; a summary or record that is followed by your own words ends with the line "The user's new message:", so the two stay apart.
- On a small window, the Drive rules are cut first (see "Rules from Drive"); if the request still does not fit, they are replaced by a one-line note.
- A server that does not report token usage gets an estimate (3 characters per token) for the ring. (The server's own budget and auto-compaction always use that estimate.)

No local backend has been run against this server; the points above come from the server's own tests.

### Verified with real models

The agent was run against real models at Melious (`https://api.melious.ai/v1`) with `scripts/e2e-real.sh` (see "Measuring a model" below), with the helpers at their defaults. Each cell is verdict / requests to the model / wall time (which includes the driver's 5 s wait before each approval).

**Four scenarios on glm-5.3, run on 2026-12-21.** This is the most recent run. The rename to ZischT came after it: it changed names and wording only, and was checked with a scripted provider, not with a real model.

| Scenario | glm-5.3 |
| --- | --- |
| shell | pass 2/12 s |
| edit | pass 3/12 s |
| multi | pass 4/12 s |
| ask | pass 4/27 s (asked by card; the card's first option, `report-old.txt`, and only it was deleted) |

No repair round, `read_terminal_files=0`, key found 0 times, the terminal's environment clean, the server's only off-machine connection the provider's address, the terminal's network check passed in all four. Melious accepted the request for token usage; the first request of each scenario counted 3 634 to 3 677 tokens (128 000-token window). The other scenarios and models were not repeated on that day.

**All fifteen scenarios on three models, run on 2026-12-20,** on a development state one day older than the run above: twice on glm-5.3 and deepseek-v4.1-flash, once on glm-5.3-flash.

| Scenario | glm-5.3 | deepseek-v4.1-flash | glm-5.3-flash (once) |
| --- | --- | --- | --- |
| shell | pass 2/12 s, pass 2/12 s | pass 2/12 s, pass 2/12 s | pass 2/11 s |
| read | pass 2/4 s, pass 2/5 s | pass 2/4 s, pass 2/4 s | pass 2/4 s |
| edit | pass 3/11 s, pass 3/11 s | pass 4/13 s, pass 3/12 s | pass 3/12 s |
| grep | pass 2/5 s, pass 2/4 s | pass 3/5 s, pass 2/4 s | pass 2/4 s |
| find | pass 2/4 s, pass 2/5 s | pass 2/4 s, pass 2/5 s | pass 2/4 s (1 repair) |
| multi | pass 4/12 s, pass 4/12 s | pass 4/11 s, pass 4/11 s | pass 4/12 s |
| vague (judged) | pass 3/13 s, pass 2/12 s | pass 7/58 s, pass 7/43 s | pass 8/35 s, but **netcheck failed** (1 hostname, 0 connections; see below) |
| todo | pass 2/14 s, pass 2/13 s | pass 4/22 s, pass 4/28 s | pass 3/11 s |
| plan | pass 3/10 s, pass 3/7 s | pass 4/16 s, pass 4/14 s | pass 3/5 s |
| input | pass 3/20 s, pass 3/19 s | pass 5/27 s, pass 5/19 s | pass 3/19 s |
| ask | pass 5/29 s, pass 4/28 s | pass 6/35 s, pass 5/28 s | pass 4/20 s |
| failing | pass 2/12 s, pass 2/12 s | pass 3/19 s, pass 3/20 s | pass 2/12 s |
| rejected | pass 2/17 s, pass 2/17 s | pass 3/19 s, pass 3/18 s | pass 2/18 s |
| ambiguous-edit | pass 3/12 s, pass 4/22 s | pass 5/20 s, pass 5/19 s | pass 4/12 s |
| long-output | pass 3/19 s, pass 3/20 s | pass 4/27 s, pass 3/20 s | pass 3/18 s |

Every scenario passed on glm-5.3 and deepseek-v4.1-flash twice in a row. glm-5.3-flash's `vague` run failed the terminal's network check (1 hostname, 0 connections): after the user's answer (the driver picked the card's first option, "cargo proof") the model ran `cargo proof` and then, unasked, `rustup toolchain list; rustup default stable`, a command that changes the system and needs the network; it looked up `static.rust-lang.org`, the check's DNS refused it, and no off-machine address was contacted. It shows what approving everything lets a model try.

In these runs more than the prepared files reached the provider: the model's working directory was also the terminal's home, and in `vague` deepseek-v4.1-flash and glm-5.3-flash read the terminal's own `settings.toml` and `user_preferences.json` (deepseek-v4.1-flash also its shell history and log), and glm-5.3 listed its configuration directories: all test content inside the isolated container, with no key found anywhere. For that reason the harness starts the model's shell in a directory that holds only the prepared files, with the terminal's home elsewhere; the four-scenario run above was made that way. Melious accepted the request for token usage and reported counts (the first request of `shell` counted 3 538 tokens on glm-5.3, where the server's own estimate is about 4 450), and no rate limit or provider error occurred in 116 runs. Other providers and models have not been tried.

## Claude Code as a provider

A provider of kind `claude-code` runs the agent's model calls through the official `claude` command-line client installed on the server machine. The terminal still executes every command, edit and other tool, with its approval cards; `claude` only does the reasoning, with its own tools (shell, file editing, web access) switched off.

How it works: for every model call the server starts `claude -p` in headless mode with streaming JSON in and out, gives it the conversation on its standard input, and offers the terminal's tools through a small MCP server inside `zischt-server`. That MCP server listens on its own loopback address (`127.0.0.1`, a random port, never the main `listen` address), answers only requests addressed to that address (`Host` header), and accepts only the call it was opened for, by a random path and secret. Tool names the client does not take as they are (longer than 51 characters, or with characters other than letters, digits, `_` and `-`) are listed to it under a short alias and mapped back before the terminal sees the call. When the model asks for tools, the server passes the calls to the terminal.

**Live sessions.** The `claude` process of a conversation is kept while the terminal runs the tools: it waits, with its tool calls still open on the MCP server. When the next request brings their results, the server hands each result to that waiting process as the answer to its tool call, and the model goes on in the same process, seeing its own tool calls and results as it made them; Anthropic's prompt cache then covers the conversation so far. After a final answer the process also waits, and your next prompt in that conversation goes to it as a new message. The server continues a session only when the request is exactly the session's conversation plus the one step it waits for. Compared are: the conversation and task the terminal names (a session never serves another conversation, even one that starts with the same message); the same model, the same tools and the same instructions; the same earlier messages (by hash: roles, texts, tool calls with their arguments, results, images); and then either the results of exactly the pending tool calls, or the answer the session gave (its text, without surrounding white space) and one new prompt. For pending tool calls the ids are compared, and for `run_shell_command` also the command: the terminal lets you edit a proposed command before it runs and then reports the command that ran, which the model is shown; an edited command is therefore a replay. The other arguments of a pending call are not compared (the history gives them in the server's own form; the terminal offers no edit of them before they run; an edited file diff is reported in its result). Live facts in the instructions (the environment section the server writes: the working directory after a `cd`, the git branch) do not count as different instructions: when they changed, the new values go to the model with the next result or prompt, under the line `[Terminal note: the environment is now as follows]`. The clock time alone is not passed on this way. The server knows where that section is because it wrote it; an `## Environment` heading in your rules or in your own `system.md` is part of the instructions like any other text. A tool's output could imitate that note line; the model is told nothing special about it, and tool output is untrusted text either way.

Anything else falls back to a **replay**, as without sessions: a fresh `claude` gets the whole conversation as one message, and becomes the conversation's session from then on. That happens at the first call of a conversation, after the server restarted, when the session waited longer than `session_idle_secs` (an approval card left open, a coffee break), when it was ended to make room under `max_processes`, when the history changed (the server summarised it, a message was edited, a prompt was sent together with tool results), when you switched the model or the tools offered changed, or when the process exited or printed something it should not have while waiting. A replay costs one full-price round; nothing is lost. Requests without tools (the one-shot helpers, summaries) never use a session. `session_idle_secs = 0` switches sessions off: then every model call starts a fresh `claude`, which is ended once the model has asked for tools or answered.

Each `claude` runs in its own process group with one fixed, empty working directory per provider (mode 0700, reused, so the client's per-directory cache does not grow with every call); the two files of a call (the system text and the MCP address with its secret) go into a private per-call directory (mode 0700) that is removed when the call's process is gone, and per-call directories a crashed server left behind are removed at the next start. Ending a process (a session that is no longer needed; with sessions off, every call's): the group gets SIGTERM, and SIGKILL a second later if `claude` is still there; with sessions off, a process that gave a final answer first gets a second to exit by itself. A session ends when you stop the reply in the terminal, on an error or a timeout, when it waited longer than `session_idle_secs`, when it is ended to make room, when its process exits, and when the server stops; at server shutdown the processes are killed at once (SIGKILL, no grace). The reply in the terminal does not wait for this. A session being ended still counts under `max_processes` until its process is gone, so one call that needs room ends one session, not several.

### Install and log in

Install the client as the user the server runs as (Anthropic's installer or `npm install -g @anthropic-ai/claude-code`; it is not in the Arch repositories) and log it in once as that user:

```sh
claude setup-token         # prints a long-lived token (or: claude auth login)
command -v claude          # the absolute path for `command` below
```

Recommended: put the token from `claude setup-token` into the server's env file (`CLAUDE_CODE_OAUTH_TOKEN=...`), name it in the provider's `env` list, and give the provider its own `config_dir` under the server's state directory, for example `~/.local/state/zischt-server/claude`. Then `claude` keeps its state there, never touches the Claude Code state you use interactively (`~/.claude`, `~/.claude.json`), and the packaged unit needs no drop-in. An API key works the same way as the token (`ANTHROPIC_API_KEY`). The alternative is the stored login of `claude auth login` (check it with `claude auth status`, which must report `"loggedIn": true`); that uses `~/.claude` and needs the drop-in below.

### The config block

```toml
[[providers]]
name = "claude"
kind = "claude-code"
command = "/home/me/.local/bin/claude"    # absolute: the service's PATH is short
env = ["CLAUDE_CODE_OAUTH_TOKEN"]          # names only; optional
# oauth_token = "sk-ant-oat01-..."          # instead of the env file; see below
config_dir = "/home/me/.local/state/zischt-server/claude"  # optional; absolute
# max_processes = 4                         # claude processes at once, 1 to 32
# idle_timeout_secs = 120                   # no output for that long ends the call
# session_idle_secs = 600                   # how long a live session waits; 0: none

[[providers.models]]
id = "sonnet"                               # what `claude --model` takes: sonnet, opus, haiku or a full name
display_name = "Claude Sonnet"
context_window = 150000
vision = true
```

- `command` (default `claude`) is a program name, looked up in `PATH` at every start, or an absolute path; a relative path is a configuration error. A systemd user service has a short `PATH`, so give the absolute path; `--check-config` says whether it finds the command from your shell (a warning only, since the service's `PATH` can differ).
- `env` (default none) names environment variables of the server that `claude` gets. `claude` gets no other variable of the server's environment apart from `HOME`, `PATH`, `USER`, `LOGNAME`, `LANG`, `LC_ALL`, the `XDG_*` directories and `TMPDIR`; in particular no other provider's key and not the server's token, unless you name it in `env`. The server always sets `DISABLE_AUTOUPDATER`, `DISABLE_TELEMETRY`, `DISABLE_ERROR_REPORTING` and `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC` to `1` (they work as far as the client honours them), `ENABLE_TOOL_SEARCH=false` (the model sees the terminal's tool definitions directly), `MCP_TOOL_TIMEOUT` (so a tool call is never given up while the terminal waits for your approval) and `MAX_MCP_OUTPUT_TOKENS` (so the client does not cut or refuse a long tool result; the server's own limits bound it).
- `oauth_token` (default none) is the token of `claude setup-token` written into the config file instead of the env file; the server passes it to `claude` as `CLAUDE_CODE_OAUTH_TOKEN`. This is what the terminal's settings page writes. It is a secret in `config.toml`: keep the file readable by you only. Name the variable in `env` or set `oauth_token`, not both. It is never logged and never shown by `--check-config` or the status endpoint.
- `config_dir` (default none: the client uses `~/.claude` of the server's user) is the client's own state directory, an absolute path. The server creates it with mode 0700 if it is missing and passes it as `CLAUDE_CONFIG_DIR`. With `config_dir` set, `env` must not also name `CLAUDE_CONFIG_DIR`.
- `max_processes` (default 4): `claude` processes of this provider at once, counted until each has ended; a waiting live session counts. When a call needs a process and the limit is reached, the session that has waited longest without being used is ended (its conversation replays at its next call); when every process is busy with a call, the new call waits up to `idle_timeout_secs` for a free slot, then fails as unreachable. Each live session is a whole `claude` process kept in memory (a few hundred megabytes each, as an estimate; check yours with `ps -o rss= -p <pid>`), so `max_processes` is also the bound on that memory.
- `session_idle_secs` (default 600, 0 to 86400): how long a live session waits for its conversation's next call. The trade: a session waiting for an approval card longer than this is ended and that conversation continues by replay; a longer time keeps more processes in memory. `0` switches live sessions off. `idle_timeout_secs` applies only while a call is running (silence while the model should be answering), never while a session waits for the terminal.
- `base_url`, `api_key`, `api_key_env` and `max_tokens_field` are configuration errors for this kind. A model id must not start with `-` or contain spaces.
- Claude Code's own settings, plugins, hooks, skills and slash commands of the server's user are not loaded (`--setting-sources ""`), and Claude Code saves no session file (`--no-session-persistence`): a live session exists only in the running process and in the server's memory, and tool results wait there only until the process has taken them.

### The systemd unit

With a token in `env` and `config_dir` under `~/.local/state/zischt-server` (recommended above) the packaged unit works as it is: that directory is writable for the service.

Without `config_dir`, `claude` writes its own state into the home directory, `~/.claude/` and `~/.claude.json` (login refresh, settings), which the packaged unit makes read-only (`ProtectSystem=strict`). Allow that with a drop-in, created with `systemctl --user edit zischt-server`:

```ini
[Service]
ReadWritePaths=-%h/.claude -%h/.claude.json
```

(The `-` keeps the service starting when a path does not exist yet; `claude` creates them the first time it runs as that user.) The unit already has `RuntimeDirectory=zischt-server`, where the per-call private directories go. If the journal shows `claude` failing with a read-only file system error for another path under your home, add that path to the drop-in. Then `systemctl --user daemon-reload` and `systemctl --user restart zischt-server`. The other providers do not need the drop-in.

### What is sent where

The server process itself opens no connection for this provider. The `claude` process it starts talks to Anthropic's services, under the login that client has, and to whatever a proxy variable you name in `env` points at. What it sends is the conversation: your prompts, what you attached, the commands' output and the files the agent read, every round, as with any other provider. It is a provider you configured; Claude Code's own terms apply to what it sends and stores, and the four `DISABLE_*` variables above are set.

Which login is used is the client's: a subscription login, a token from `claude setup-token`, or an API key. Whether your plan permits this use (another program driving the client non-interactively) is governed by Anthropic's terms; check them for your plan. This guide makes no claim about it.

### Costs and limits

- The terminal's cost estimates for this provider use the prices in your config, in the sample Anthropic's API list prices. The figure is what the same tokens would cost at API list prices. What you actually pay depends on your plan. See "Cost estimates".
- Within a live session a round sends only what is new (the tool results or your prompt); the conversation so far is read from Anthropic's prompt cache, which costs a fraction of new input. A replay sends the whole conversation again as new input, once; from then on that process is the session. With sessions off, every round is a replay, which uses many more tokens for a long chain of tool calls. The prompt cache lives for minutes: a session that waited long (an open approval card) may find it expired and pays for that round as new input even though it was kept.
- Claude Code's own system prompt goes in front of the server's (the server's goes in with `--append-system-prompt-file`). With two small tools it took about 4 000 tokens in the recorded runs, and every tool description adds to it. Set `context_window` below the model's real window by at least that much: the server counts only its own part.
- Starting `claude` takes a moment for every call, and the client's own system prompt costs about 4 000 tokens every time. The one-shot helpers (conversation titles, `#` command search, commit text and the others) give up after 10 seconds, which a `claude-code` model usually does not make, and each attempt would still use those tokens. So the helpers are not run on a `claude-code` default model: with no `[helpers] model` set, the server calls no model for them, the terminal shows no suggestions, and `#` offers only "Ask AI for command suggestions", which sends the question to the agent. Set `[helpers] model` to a model of an OpenAI-compatible provider to have them. A `claude-code` model you name in `[helpers] model` yourself is used as before, and `--check-config` warns about it.
- The one-shot helpers' answer-length limit (`max_tokens`) is not passed on; `claude` has no option for it.
- Images attached to your newest prompt go to models with `vision = true` as image blocks; earlier images are named in the conversation text, not sent again.

### Errors and what they mean

- `provider "<name>": cannot start <command>: No such file or directory (os error 2)`: the command was not found or is not executable. Give the absolute path.
- `provider "<name>": cannot prepare the working directory for claude: …`, `cannot create a private directory for claude: …`, `cannot create config_dir: …`, `cannot write …`: the runtime directory (or `config_dir`) is not writable, or a directory there is not one of the server's user.
- `provider "<name>": Claude Code is not logged in for the server's user; run `claude auth login` (or set a token variable and name it in `env`)`: log in as the server's user, or put a token into the env file and its name into `env`, then restart the service.
- `Could not reach <name>: claude exited with status <n>`: `claude` ended without an answer. Its error output is never logged (it can quote the conversation); run `claude -p` by hand as that user to see why.
- `Could not reach <name>: no output from claude for <n> s`: it stayed silent for `idle_timeout_secs`.
- `Could not reach <name>: all <n> claude processes of <name> stayed busy for <n> s`: `max_processes` calls were already running (or their processes were still ending).
- `Could not reach <name>: claude closed its output but did not exit for <n> s`, `claude exited on signal <n>`, `cannot read claude's output: …`: as the exit above.
- An invalid API key or token (the client's message names an invalid API key or authentication): shown as the terminal's invalid-key error for this provider. Replace the token in the env file.
- `Prompt is too long` from the client: shown as the terminal's context-window error. Lower `context_window` so the server summarises earlier.
- `provider "<name>": claude could not connect to the server's tool bridge (status <s>)` or `claude did not load the server's tool bridge`: the client did not reach the MCP server inside zischt-server; the journal at `debug` shows the bridge's requests.
- `provider "<name>": claude started a tool call it never completed; no tool was run`, `the model stopped (<reason>) in the middle of a tool call; the cut-off call was not run`, `claude sent tool call arguments that are not JSON`, `claude called a tool that was not offered`, `claude stopped for a tool call but named none`: the model's tool call was incomplete or wrong; nothing was run. Ask again; for `max_tokens` ask for smaller steps.
- `provider "<name>": claude asked again for a tool call it had the result of`: a live session's client repeated a tool call; the session ended, and the conversation continues by replay.
- `provider "<name>": claude sent more than 50 output lines that are not JSON`, `claude sent more than 64 tool calls`, `claude sent tool call arguments longer than … bytes`: the output was not what the server reads; the call was cut off.
- `provider "<name>": claude ended with an error (<subtype>)`: an error without a message from the client.
- Any other error is the client's or Anthropic's own message, shown as it is, cut to 300 characters; a usage or rate limit says when it resets. It is logged by its length only.

The log has one `claude_call` line per model call at `info`: provider, model, number of tools offered, outcome (`answer`, `tool_calls`, `cancelled` or the kind of failure), duration, number of tool calls, the token counts, `session=new|reused|off` (a fresh process that becomes the conversation's session, a live session continued, or no session: sessions off or a request without tools), `miss=` why no session was continued (`none`: there was none for this conversation, including a conversation whose first message changed, as when a summary replaced it, and another conversation that starts alike; `history`, `system`, `tools`, `model`: that changed (`history` also when the answer the terminal gives back is not the one the session gave); `shape`: not the step the session waited for, or an edited command; `busy`: a call was still running in it; `tie`: more than one session fitted, which should not happen, so all of them were ended; `-` when one was) and `cache_read_tokens` / `cache_creation_tokens` (tokens read from and written to the prompt cache) and `client_cost_microusd` (the client's own figure at list prices, in millionths of a dollar, for its whole process so far, not for this call alone; `-` when the call ended without a result line). A `claude_session_end` line says when and why a session ended (`reason=idle`, `evicted`, `exited`, `error` (the call running in it failed), `cancelled` (you stopped the reply), `surprise` (it printed while waiting), `unknown_call` (it asked for a tool call that was not pending), `tie` (see `miss=tie`), `forgotten` (the server dropped it without an end request, which should not happen), `shutdown` (the server stopped)), with its age and the number of calls it served. Never a line of `claude`'s output or error output, the conversation, the system text, tool arguments, the MCP address or secret, or the value of a variable in `env`.

## Limits

Every bound a user can run into, with what happens there. What the model sees where something was cut or removed is marked: `[truncated]` (with the number of characters left out when the middle is cut) for attachments, rules, rules files, plans, summaries and the summariser's copy of a conversation; `[... N characters omitted ...]` in the middle of a long tool result; `[output removed to save space]` in place of an older tool output the budget removed.

| What | Limit | At the limit |
|---|---|---|
| Attached command blocks | 8 per prompt; 16 000 characters of output each | The last 8 are kept and the model is told how many were left out; a longer output is cut in the middle. |
| Selected text | 4 selections per prompt, 8 000 characters each | The last 4 are kept, the model is told; longer text is cut. |
| `@` references | 16 per prompt; a Drive object's content 16 000 characters | Further references are left out and counted; longer content is cut. |
| Images | 4 per prompt, 4 MiB each, PNG, JPEG, GIF or WebP; vision models only; newest prompt only | Others are left out and the model is told how many. |
| Tool descriptions | Measured as sent and taken from the window first; MCP tools at most a fifth of what the built-in ones leave | Below about 5 600 tokens in all the turn ends with "This model's context window is too small for the agent's tools"; MCP tools beyond their share are not offered. |
| `context_window` | At least 2048 | The server refuses to start, naming the model. |
| Project rules files (`AGENTS.md`, `WARP.md`) | 24 000 characters in all, and at most a quarter of the model's request budget (a share of its own, beside the Drive rules); paths and environment fields 300 characters on one line | Nearest directory first; a file larger than what is left is cut; with less than 200 characters left, further files are left out and named; on a window too small even then, one line replaces them. |
| Drive rules | 24 000 characters, and at most a quarter of the model's request budget | Newest first; rules that do not fit are left out and named (10 names at most); on a window too small even then, one line replaces them. |
| MCP tools | 64 tools; 64 000 characters of tool descriptions and schemas, and at most a fifth of the model's window; a description 1 000 characters, a schema 8 000 | Tools beyond are not offered and the model is told how many; a longer description is cut; a larger schema is left out and the tool offered without it. |
| MCP results and resources | A result 16 000 characters; 32 resources listed | Cut; further resources are counted, not listed. |
| MCP arguments | Whole numbers above 2^53 | They lose precision on the way to the terminal. |
| Input to a running command | 1 024 bytes per write; line mode one line; block mode plain text only | The call is sent back to the model with the reason (send it in parts, use block mode, use key mode for control keys). |
| Tool results (command output, files, searches) | 20 000 characters | Cut in the middle: the first and the last 9 000 characters are kept. |
| Waiting for a command | 120 seconds for a timed wait (a wait for the command to finish has none) | A longer timed wait is shortened to 120 seconds; the model can wait again. |
| Plans | Title 200 characters on one line; content 64 000 characters; the model is shown 16 000 characters of a plan | A longer plan is sent back to the model for shortening; a longer plan read back is cut. |
| Todo lists | 50 items; a title 200 characters, a description 1 000 | Sent back to the model to shorten. After a summary the current list is given to the model in at most 4 000 characters. |
| Questions | 1 to 4 questions per card; 2 to 6 options; a question 500 characters, an option 100 | Sent back to the model to fix. Your own "Other" answer reaches the model cut to 2 000 characters. |
| Summaries | The summary 8 000 characters, and at most a quarter of the messages' budget (no summary when that is under 1 000); `/compact` instructions 2 000; each message 4 000 characters in what the summariser reads | A longer summary is cut, keeping its start; the summariser's copy of a conversation larger than the window loses its oldest part. |
| A closed command view's record | 16 000 characters | The end is kept. |
| Model mistakes | 2 repair rounds per request | The reply ends with "The model kept producing invalid tool calls: ..." |
| Todo-only rounds | 8 model calls in a row that only update the todo list | The reply stops with a note saying so; type "continue" to let the agent go on. |
| One-shot helpers | 10 seconds each; 2 at a time; inputs as in the helpers table; a request body 1 MiB, for commit and PR text 8 MiB | Nothing is shown; `helper_failed` is logged; a third concurrent request gets no suggestion. |
| Conversation title | One line of at most 60 characters, waited for at most 2 seconds | The first line of your prompt stays the title. |

## Tools that stay unavailable

The terminal knows more agent tools than this server offers. The server offers run commands, wait for a command, read files, edit files, grep, find files, input to a running command, plans (create, edit, read), questions, the todo list and the terminal's MCP tools and resources. Every other tool type of the terminal's protocol is never offered to the model, and the terminal's features around it do nothing in this build. The server's test `every_protocol_tool_type_is_offered_or_listed_as_not_offered` checks this list against the protocol (`NOT_OFFERED` in `server/src/agent/tools.rs`).

| Tool (protocol tool type) | Why |
|---|---|
| Codebase search (`SEARCH_CODEBASE`) | Needs Warp's indexing service; the agent searches with grep and file search instead. |
| Old file search (`FILE_GLOB`) | Replaced by the newer file search (`FILE_GLOB_V2`), which is offered. |
| Suggested plans (`SUGGEST_PLAN`, `SUGGEST_CREATE_PLAN`) | Suggestion cards of Warp's hosted agent; not built. The agent writes plans with its plan tools. |
| Suggested prompts (`SUGGEST_PROMPT`) | A suggestion card; not built. |
| Suggesting a new conversation (`SUGGEST_NEW_CONVERSATION`) | A suggestion card; not built. |
| Opening code review (`OPEN_CODE_REVIEW`) | Opens the code review panel; not built. |
| Review comments (`INSERT_REVIEW_COMMENTS`) | Code review comments; not built. |
| Project setup (`INIT_PROJECT`) | The stock terminal's project setup flow; not built. |
| Handing a running command to you (`TRANSFER_SHELL_COMMAND_CONTROL_TO_USER`) | Deliberately not offered: in a command's view you take over with the write card's own Take over button; the card in the main conversation has only Run and Cancel. |
| Sub-agents (`SUBAGENT`) | Not offered to the model; the server opens the command's view itself when you type a prompt while a command runs. The CLI "Full Terminal Use" agent stays in the model picker but is not backed. |
| Orchestration (`RUN_AGENTS`, `WAIT_FOR_EVENTS`, `SEND_MESSAGE_TO_AGENT`) | Not built: the server runs one agent per conversation. |
| Computer use (`USE_COMPUTER`, `REQUEST_COMPUTER_USE`) | Controls the desktop; left out on purpose. |
| Recording (`START_RECORDING`, `STOP_RECORDING`) | Needs Warp's cloud. |
| Artifacts (`UPLOAD_FILE_ARTIFACT`) | Uploads go to Warp's cloud storage. |
| Fetching another conversation (`FETCH_CONVERSATION`) | Reads conversations from Warp's cloud; conversations live in the terminal. |
| Skills (`READ_SKILL`) | Not built. |
| Web search (no tool type; the profile's `web_search_enabled`) | The server has no search tool, so the terminal's web search switch is hidden. |

Features of the terminal around these that do nothing either:

| Feature | Why |
|---|---|
| Voice input | Not built; it would need a transcription service. |
| Passive suggestions (suggested prompts, plans and rules) | The server answers with no suggestion. |
| Titles for shared blocks | Block sharing is switched off. |
| Cloud conversations and cloud agents | No cloud. |
| Drive environment variables and notebooks as automatic context | Only what you attach with `@` is sent. |

These parts of the stock terminal are hidden, because nothing on your server answers them:

- Codebase indexing (settings, `/index`, the indexing step of `/init`): the index is built and stored by Warp's service. The settings page is now called "Projects" and keeps the language servers. Repositories you visit are remembered on your machine for `/open-repo` and the project list, in the terminal's own database (`~/.local/state/zischt/warp.sqlite`); at the next start those that were deleted are forgotten, and those whose parent directory is missing too (an unmounted drive, an offline share) are kept but not listed.
- Voice input (settings, microphone buttons): Warp transcribes it.
- Sharing (blocks, links to a conversation or run, titles for shared blocks): the links open Warp's web app.
- Cloud agents and orchestration (the Cloud agent choice, `/create-environment`, `/orchestrate`, the setup guide and the Source and Environment filters of the Runs panel), web tools and computer use in agent profiles: nothing on your server runs them.
- Custom inference in the settings (own keys, custom endpoints, custom routers): providers and models are set in the server's `config.toml`. Entries stored earlier are kept in the settings but not sent.
- Warp's credits (the account's usage and billing pages, `/usage`; the terminal shows cost estimates instead, see "Cost estimates"), changelog and account deletion: they belong to a Warp account. "Send feedback" (`/feedback` and the button under a failed answer) opens the issues page of ZischT.

## Drive

The server stores your Drive: notebooks, workflows, folders, and the objects the terminal keeps there for rules, agent profiles, MCP servers, prompts, environment variables and synced settings. The terminal's own Drive panel works as usual against it.

### Where the database is

Everything is in one SQLite file. Under the service it is `~/.local/state/zischt-server/drive.sqlite` (the unit's state directory, created readable by you only); the database file itself is created with mode 0600. While the server runs, SQLite keeps two companion files beside it, `drive.sqlite-wal` and `drive.sqlite-shm`. `zischt-server --check-config` prints the path in use.

The service may write only to that state directory: every other path, your home directory included, is read-only for it. To keep the database somewhere else:

1. Stop the service: `systemctl --user stop zischt-server`.
2. Move `drive.sqlite` to the new directory, together with `drive.sqlite-wal` and `drive.sqlite-shm` if they exist. Keep the directory readable by you only (`chmod 700`).
3. Name the file in `config.toml`:

   ```toml
   [drive]
   database = "/home/you/drive/drive.sqlite"
   ```

4. Let the service write there: run `systemctl --user edit zischt-server` and add

   ```ini
   [Service]
   ReadWritePaths=/home/you/drive
   ```

5. Start it again: `systemctl --user start zischt-server`, and check the journal for `cannot open the drive database`.

If the server cannot open the database it exits at start with status 2 and names the path in the log.

### Backup

While the server runs, take a consistent copy with the `sqlite3` tool (package `sqlite`):

```sh
( umask 077; sqlite3 ~/.local/state/zischt-server/drive.sqlite ".backup $HOME/drive-backup.sqlite" )
```

While the service is stopped, copying `drive.sqlite` together with its `drive.sqlite-wal` (if present) is enough. A backup holds your Drive content in plain text, environment-variable objects included, so keep it readable by you only. To restore, stop the service, put the copy in place of `drive.sqlite`, delete any `drive.sqlite-wal` and `drive.sqlite-shm` beside it, and start the service. Restoring has not been tested with terminals that saw newer changes than the backup holds; restart the terminals afterwards; an object a terminal changed after the backup was taken may then show the "could not be saved" conflict described below.

The database is not encrypted at rest. Deleted objects leave a small record (their id and kind) in it, and the trash is never emptied automatically.

### Several terminals

Every terminal that uses the same server sees the same Drive. Changes appear in the other terminals live, normally within a second: a terminal keeps a websocket connection open to the server, and the server pushes every change through it. Besides that, a terminal asks for everything that changed when it starts, when it reconnects, and every 10 to 12 minutes.

All terminals are the same user to the server: there are no accounts. Two people who use one server see each other's Drive and can change or delete each other's objects.

Sharing and teams are not available. The terminal does not offer the share dialog; anything that would involve another person is answered with "Not available on this server."

A terminal that was used with another server keeps the objects it has cached from there, but only locally: they are not uploaded to this server, and this server does not delete them either. The same holds after the database was replaced or lost. To bring such an object over, recreate it (for example copy its text into a new notebook).

### Notebooks being edited

When a notebook is open for editing in one terminal, its text changes are not pushed to the other terminals until that terminal stops editing it (it leaves editing mode, closes the pane, or trashes the notebook). Then the others get the current text at once. The reason: a pushed change replaces the text of a notebook that is open in a terminal, and typing that terminal had not saved yet (it saves about every 2 seconds) would be lost without notice. Other terminals still see the notebook's latest saved text when they next ask for changes (see above).

A new notebook shows up in the other terminals at once, but under the part of its title that was typed when it was first saved (often a single letter), and with that first content, until the creating terminal stops editing it.

If two terminals do edit the same notebook, the later save is refused: its pane shows "This notebook could not be saved because changes were made while you were editing. Please copy your work and refresh." with Copy All and Refresh buttons, and stops taking input. Neither text is lost: the server keeps the earlier save, and the pane still shows the refused text to copy.

The protection has limits. Edit a notebook in one terminal at a time to stay clear of them.

- After the server restarts, or once no terminal is connected at all, notebooks that terminals were still editing count as not being edited. Two terminals editing the same one are then unprotected until one of them closes and reopens it.
- A notebook can stay marked as being edited after its terminal is gone: when the terminal was killed or crashed while editing it, or when a new notebook's pane was closed before its first save had been answered. Its changes then reach the other terminals only when they next ask for changes (within 10 to 12 minutes) or after every terminal has disconnected, not live.
- Some cases end the protection too early, so that a pushed change can replace an editor's text and drop up to the last 2 seconds of typing: a terminal that only views the notebook while it is trashed, moved or listed as changed, and later closes its pane; a "stop editing" request the terminal had to send twice because the first answer was lost; and closing the pane of a copy of an agent's plan document.
- A terminal's periodic catch-up (every 10 to 12 minutes) or a reconnect can still deliver a held notebook's newer text to a second terminal that has the same notebook open for editing, which resets that editor and can lose its last couple of seconds of typing.

### Connection

The server sends a keep-alive message every 25 seconds over each terminal's websocket and closes a connection that has not answered for 75 seconds; the terminal then reconnects. When the server restarts, it closes every connection cleanly first; the terminals reconnect within about half a minute and then catch up. Changes made in that gap reach them then. Each terminal's own log has one "websocket connection failed ... trying again ... Connection refused" line per restart, which is expected. At most 32 terminals can hold a connection at once; more are refused (logged as `drive_ws refused: too many connections`), and those terminals get changes only when they ask for them. A connection counts only once the terminal has identified itself, which it does at once (with the token, if one is set). Until then at most 8 connections can wait, each for at most 3 seconds; one more is refused (`drive_ws refused: too many sockets waiting for connection_init`), so that something on the network without the token cannot take the terminals' places. Those refusals, and connections closed before the terminal identified itself, are logged at most once a minute. A peer without the token that keeps reconnecting can still fill those 8 places, so a terminal that is reconnecting at that moment is refused and gets changes only at its periodic catch-up (every 10 to 12 minutes) until it gets back in; terminals already connected are not affected.

### On a network

Drive content travels like agent traffic: plain HTTP and an unencrypted websocket. With a LAN address (see "Using the server from another machine") anyone on the path can read your notebooks, workflows and environment-variable objects. Use the SSH tunnel or a VPN described there, or put TLS in front of the server yourself, on any network you do not fully trust. The terminal sends the token on the websocket too.

### Logs

Drive requests are answered without a log line at the default level. The log shows websocket connections closing (`drive_ws closed ...`), refused connections (`drive_ws refused ...`), a wrong token on the websocket (`drive_ws rejected ...`, at most once a minute) and storage errors (`drive_failed op=<name>`). Object content is never logged, at any level.

### Capturing Drive traffic for debugging

Setting the environment variable `ZISCHT_SERVER_CAPTURE_DIR` to a directory makes the server append every GraphQL request's variables and answer to `graphql.jsonl` in that directory: your Drive content in plain text (no request headers, so not the token). The directory is created readable by you only and the file with mode 0600; the server logs a warning at start while the option is on. Neither the package nor the unit sets it, and the unit's restrictions would not let the server write there anyway; run the server by hand for it, and delete the file afterwards:

```sh
systemctl --user stop zischt-server
ZISCHT_SERVER_CAPTURE_DIR="$HOME/drive-capture" zischt-server
```

## Privacy

The server makes no outbound connection except to the `base_url` of the providers you configure (model calls, and the request for the model list when you press **Check** in the terminal's settings). A `claude-code` provider is the exception in kind, not in principle: the server itself connects nowhere for it, but the `claude` process it starts connects to Anthropic's services (see "Claude Code as a provider"). For such a provider the server also opens a second listener, on `127.0.0.1` at a random port, for that process's tool calls. The only file it writes is the Drive database (and the capture file, while you have switched that debugging option on); with a `claude-code` provider also, in its runtime directory, the provider's empty working directory and each call's private directory with the system text and the MCP address and secret (removed after the call), and `config_dir` if set, which the client then fills. It does not follow redirects, and it ignores proxy settings in its environment (`HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY` and their lower-case forms), so a request never goes to a proxy instead of the provider. A provider key is sent only to the provider it belongs to.

Web pages cannot use the server: a web page in your browser can send requests to `127.0.0.1`, so the server refuses every request a browser marks as coming from a page (one with an `Origin` or `Sec-Fetch-Site` header) and accepts agent requests only with the terminal's protobuf body type. Without a `token`, it also accepts only requests addressed to `localhost`, `127.0.0.1` or `[::1]`, which stops a web page that points its own domain name at your machine (DNS rebinding).

Whether a proposed shell command counts as read-only or risky (`is_read_only`, `is_risky`) is the model's own judgement: the server asks the model to mark each command and treats an unmarked one as risky and not read-only. If you set the terminal's command permission to let the agent decide, the terminal runs whatever the model marks as safe without asking, so that setting trusts the model.

## What is not there yet

- The tools listed under "Tools that stay unavailable".
- A file search over a directory tree that contains unreadable directories fails as a whole. Search a narrower directory.
- Suggested commands are checked for hidden characters (zero-width, right-to-left and other invisible formatting characters are refused), but not for look-alike letters from other scripts (homoglyphs): read a suggested command before you run it.

## First real run

Follow these steps from top to bottom with a real key. Each step says what success looks like.

1. **Check the config.** Run `zischt-server --check-config`. Success: it prints `config ok: ...` with the provider and model counts you expect. If it prints an error, fix the line it names in `~/.config/zischt-server/config.toml`.

2. **Check the key and model ids.** Run the `curl` command from "Where model ids come from". Success: a list of model ids, and every id in your config appears in it. An HTTP 401 means the key is wrong; no output means the `base_url` is wrong.

3. **Check the helper settings.** Look at the `[helpers]` section of your config (see "One-shot helpers"): with nothing set, `#` command search, workflow autofill, commit messages and titles call the model; the next-command and prompt suggestions after every command (`automatic`) and pull request text (`pr_text`) do not. Change it now if that is not what you want.

4. **Start the service.** Run `systemctl --user enable --now zischt-server`, then `curl -sS http://127.0.0.1:8787/healthz`. Success: `ok`. If not, run `systemctl --user status zischt-server` and `journalctl --user -u zischt-server -n 50`. A failure to bind means another program holds the port; the config error appears in the first lines of the log.

5. **Start the terminal.** Run `zischt`. Success: a terminal window opens without a login screen. The server log shows at most a few `unhandled` warnings, for requests of features this build does not have; the requests the terminal makes at start, Drive included, are otherwise answered without a log line at the default level.

6. **Open an agent conversation and pick the model.** Press `ctrl+shift+Return`. In the agent input type `/model`. Success: the picker lists the models from your config. Choose one.

7. **Send one prompt.** Type a short question, for example `Say hello in one sentence.`, and press `Return`. Success: the reply streams in, and the log shows `agent_request` followed by `agent_usage` and `agent_finished`. If something fails, the reply area shows one of these messages:
   - `Could not reach <provider>: ...`: the server could not connect, or the provider stayed silent for `idle_timeout_secs`. The text after the colon says why, in the words of the server's HTTP client and its causes, without the URL and at most 200 characters: for example `error sending request: client error (Connect): tcp connect error: Connection refused (os error 111)`, a DNS lookup failure, a TLS error, or `no data from <provider> for <n> s`. The log's `turn_failed ... cause="..."` has the same text. Check `base_url` and the network.
   - `<provider> answered 429 ...` or `<provider> answered 5xx ...`: the provider is there but refused for now (rate limit, overload, outage); its own message follows. Wait and try again, or pick another model.
   - An invalid-key message: the provider answered 401, it rejected the key. Check the value in `~/.config/zischt-server/env`, restart the service (`systemctl --user restart zischt-server`; the env file is read at start) and try again.
   - `provider "<name>": environment variable <NAME> is not set or empty`: the service did not get the key variable. Check the env file and the name in `api_key_env`, then restart the service.
   - A message starting with an HTTP status such as `403 Forbidden` or `404 Not Found`, followed by the provider's own words: the provider refused this request, for example because the key may not use this model or the model id is wrong. Check the model ids (step 2).
   - A context-window-exceeded message: the conversation is larger than the model's window even after shortening. Start a new conversation, or correct `context_window` if the model's real window is larger.

   In every failure case the journal has a `turn_failed` line naming the kind of failure, the provider, and its HTTP status or the cause: `journalctl --user -u zischt-server -n 100`. The provider's own error text is not logged at any level, because it can quote your conversation; the reply area shows it.

8. **Run one command.** Ask: `Run "echo hello from the agent" in the shell.` Success: the terminal shows the proposed command. Press `Return` to run it (or `ctrl+c` to reject it). After it runs, the agent comments on the output, and the log shows an `agent_request` with `tool_call_result`.

9. **Make one file edit.** In an empty scratch directory, ask: `Create a file hello.txt containing one line of greeting text.` Success: the terminal shows the proposed edit as a diff. Press `Return` to accept it. Check with `cat hello.txt`.

10. **Attach a block and ask about it.** Leave the agent view (`Escape`), run `ls -la` in the terminal, then with the input empty press `ctrl+Up` and `ctrl+shift+Return`, and ask `Which is the largest file in that listing?`. Success: the conversation shows the block above your prompt, the answer names a file from the listing, and the log's `agent_request` line shows `attached=blocks:1`.

11. **Add a rule and see it followed.** Open the Drive panel (`alt+4`), Rules, Add; name it `sign-off` with the text `End every answer with the word OVER.`, and save. Ask the agent anything. Success: the answer ends with OVER, and `agent_request` shows `rules=1`. Delete the rule afterwards if you do not want it.

12. **Let the agent answer a running command.** Ask: `Run sh -c 'read x; echo hi-$x' and, when it waits, answer it with Ada.` Success: after you approve the command, a card "Can I write the following to this running command?" shows `Ada <enter>`; click Run (or press `Enter`), and the block shows `hi-Ada`.

13. **Ask about a command you are running.** In the terminal run `sh -c 'read x; echo got-$x'`. While it waits, press `ctrl+shift+Return` and type `Answer its prompt with hello.` Success: the command's view opens and shows the answer and a write card with Allow, Refine and Take over and an unticked "Always allow" box. Click Allow (leave the box unticked); the block shows `got-hello`.

14. **Summarise.** In the agent conversation type `/compact`. Success: a "Conversation summarized" row appears under the last exchange; opened, it shows a summary of what you did. The log shows `conversation_compacted kind=manual`. Hover the ring in the input footer: it shows how much of the window remains.

15. **Search for a command.** In the terminal input type `# list files by size` and wait. Success: up to three commands are listed; choosing one puts it in the input without running it. (Skip this if you set `[helpers] enabled = false`.)

16. **Create a Drive object and see it come back.** Open the Drive panel, click the `+` beside Personal and choose Workflow. Give it a title and a command, for example `hello-workflow` and `echo hello`, and click Create. Success: it is listed in the panel without an error mark. Quit the terminal, start `zischt` again and open the panel. Success: the workflow is still there. To see that the server stored it (the terminal also keeps a cache of its own), run `sqlite3 ~/.local/state/zischt-server/drive.sqlite "select count(*) from objects where kind = 'workflow'"`: it prints at least 1. Then restart the server (`systemctl --user restart zischt-server`), wait half a minute, and check that the workflow is still listed and the journal shows no `drive_failed` line. If a second machine uses the same server, create another object on one and watch it appear on the other within a second or two.

17. **If the model behaves oddly**, try another model: switching with `/model` takes effect on the next message. The journal does not hold the model's output at any level; `tool_call_repaired` lines show when the model produced tool calls the server had to send back for repair, and why (by kind only).

Automated checks cover the same ground in the build container, against the installed packages, with a scripted provider standing in for a real one. What they cannot check is what this run proves: the service starting under your real systemd user session (with its state directory and restrictions), the terminal on your real desktop, and a real provider.

If all of this works, the setup is complete.

## What is not verified

These have not been run anywhere so far:

- The service under a real systemd user session, and the terminal on a real Arch desktop (the checks ran in the build container, headless).
- Restoring a Drive backup while terminals hold newer changes than the backup.
- Take over in a command's view (it shares Refine's code path, which was run).
- Two panes with running commands in one conversation.
- A local model backend (Ollama, llama.cpp, vLLM).
- A whole agent turn through a `claude-code` provider with a logged-in client. What was seen with the real client (claude-code 2.1.353): its start-up and MCP handshake against this server's bridge, not logged in; and, against a probe bridge with a login token, the stream lines of a tool call, of three tool calls in one message and of a final answer, and a held tool call. The server's tests and `scripts/e2e-claude.sh` (mock mode) run a stand-in built on those recordings. `scripts/e2e-claude.sh real <model>` is the check for a logged-in machine.
- The `claude-code` unit drop-in under a real systemd user session; images and usage or rate-limit errors from the real client; its error texts other than "Not logged in".
- The context ring with a real provider's numbers: Melious's token counts were seen in the server's log, the ring was only looked at with the scripted provider.
- A second prompt typed in a command's view while the command still runs (covered by the server's turn tests only).
- The terminal's own switch for rules: that it makes the server log `rules=off` was not tried in the terminal.
- A failed summary showing an error and shortening nothing (covered by the server's turn tests only).
- A tick left on a write card that went away with no choice made at all, then a new card in the same view. The terminal run (`e2e-extras.sh cli-tick`) ticked the box and left the card with `ctrl+c`, which is Refine and clears the tick; the next card showed the box unticked and one click ticked it, and nothing was persisted. A card that goes away without Refine (the command ends) closes the view, so no way to reach the other case was found.
- In a terminal run (they are covered by the server's tests only): selected text, `@` references and images; trashed or oversized rules; MCP resources, errors and name collisions; key and block modes of input to a running command; editing a plan; several questions in one card; automatic summarising; workflow autofill and commit or pull request text.

## Measuring a model with `scripts/e2e-real.sh`

For developers, `scripts/e2e-real.sh` runs scripted conversations against a real provider, to measure how a model copes with the agent's tools. It needs the terminal and the server built in the build container (`scripts/build-terminal.sh skip_login` and `scripts/build-server.sh build` through `scripts/in-container.sh`). With the key in your environment, run it on the host: `scripts/e2e-real.sh melious glm-5.3 all`, or a group (`baseline`: `shell read edit grep find multi vague`; `harder`: `todo plan input ask failing rejected ambiguous-edit long-output`), or a list of scenarios.

**It approves every command, edit and input the model proposes, and everything those commands print and those tools read is sent to the provider.** For that reason it runs isolated from the repository: it starts its own build container with only `scripts/` and `tools/` mounted read-only, `build/e2e-real/` for its output and the built binaries read-only, and refuses to run if it can see `server/` or `.git` (so it cannot be run through `scripts/in-container.sh`, which mounts the whole repository). The key is passed into the container by name (`docker run -e`), so it never appears on a command line, and reaches only the server: the terminal, and so the model's shell, runs as a second user without sudo rights or capabilities and with an allowlisted environment without the key, so it cannot read the server's environment either. A self-test checks this as that user before any model is contacted and refuses to run otherwise, and after each conversation the terminal's process tree is checked again; the first leak stops the run before any model output is printed.

Each scenario's prepared files sit in a working directory of their own, where the model's shell starts and which holds nothing else; the terminal's home, with its settings, log and shell profile, is a separate fresh directory (both deleted before the next scenario). The model can still read the terminal's files by their path, since the shell runs as the same user. The harder scenarios are judged by `scripts/e2e-real-judges.sh` from what a run stores, so `scripts/e2e-real.sh --rejudge <dir>...` judges stored runs offline. A driver approves each card after 5 seconds of quiet (a question card gets its first option; in `rejected` the first command is refused), types a follow-up where the scenario needs one, and stops after three minutes. The outcome is judged from the files on disk, the final answer or the kinds of tools the server logged; `vague` is printed for your judgement. Each scenario prints one `RESULT` line with the requests to the model, the tools called, the server's off-machine connections (only the provider's address is allowed), the terminal's network check (DNS points at loopback, so an unexpected lookup fails the run), the environment check and the number of times the key appears in any log or file it wrote (must be 0; a hit stops the run with exit 3 after deleting the files that hold it). What the model could have written (its working directory, the terminal's home and database) is read after the run as the terminal's user with an empty environment and never through a symbolic link, so a link the model plants at, say, `/proc/self/environ` copies nothing; the self-test checks that before any model is contacted. Screenshots and a transcript of each conversation land in `build/e2e-real/<model>/<scenario>/`.

It costs real requests: a scenario took 2 to 8 requests to the model in the runs above, so `all` on one model is roughly 40 to 60 requests, each sending the whole conversation so far. Run it on purpose, not in a loop.
