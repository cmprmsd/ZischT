# Companion server: setup and first run

The patched terminal (`warp-local`) talks only to a server you name. The companion server (`warp-local-server`) is that server. It speaks the terminal's wire protocol and runs the agent on any OpenAI-compatible provider, such as Melious or a local Ollama. This guide takes you from the two packages to a first agent conversation with a real provider key.

## Install

Both packages are built from this repository inside the build container and installed with pacman:

```sh
scripts/in-container.sh scripts/make-package.sh              # the terminal (about 25 minutes)
scripts/in-container.sh scripts/make-server-package.sh       # the server
sudo pacman -U packaging/warp-local/warp-local-*.pkg.tar.zst \
               packaging/warp-local-server/warp-local-server-*.pkg.tar.zst
```

The server package installs these files:

| File | Purpose |
| --- | --- |
| `/usr/bin/warp-local-server` | The server. |
| `/usr/lib/systemd/user/warp-local-server.service` | The systemd user unit. |
| `/usr/share/doc/warp-local-server/config.example.toml` | Example configuration. |
| `/usr/share/doc/warp-local-server/system.md` | The built-in system prompt, for copying and editing. |

## Configure the server

Create the configuration directory and copy the example:

```sh
mkdir -p ~/.config/warp-local-server
( umask 077; cp -n /usr/share/doc/warp-local-server/config.example.toml ~/.config/warp-local-server/config.toml )
```

The `umask 077` creates the copy readable by you only, and `cp -n` leaves an existing config alone, so repeating the command cannot overwrite your settings. Keep it that way (`chmod 600 ~/.config/warp-local-server/config.toml`) whenever the file holds a `token` or an `api_key`.

The server reads `$XDG_CONFIG_HOME/warp-local-server/config.toml` unless you pass `--config <path>`. It reads the file only when it starts, so run `systemctl --user restart warp-local-server` after every change.

The top-level settings are:

- `listen`: the address to listen on, default `127.0.0.1:8787`.
- `token`: a shared secret the terminal must present. It is optional on a loopback address and required on any other (see "Using the server from another machine").
- `default_model`: the model used for "auto" and for ids the server does not know, written `<provider name>/<model id>`. It must name a model you list below.
- `prompts_dir`: an optional directory holding your own system prompt (see "Editing the prompt").

Each `[[providers]]` entry describes one OpenAI-compatible endpoint: `name` (must not contain `/`), `base_url`, and the key as either `api_key_env` (the name of an environment variable) or `api_key` (the key itself, which puts a secret into the config file; prefer `api_key_env`). A provider that needs no key, such as a local Ollama, simply has neither. An optional `idle_timeout_secs` (default 120, minimum 5) is how long a response may stay silent before the server gives up on it; raise it for a local model that takes minutes to load on its first request. Each `[[providers.models]]` entry under it has an `id`, an optional `display_name`, an optional `context_window` (default 128000) and `vision` (default `false`). The server keeps each request within the model's context window, so set `context_window` to the model's real size.

For a local server such as Ollama, the real size is what that server is configured to use, not what the model could do: Ollama runs every model with its own `num_ctx` setting (a few thousand tokens unless you raise it) and silently cuts off whatever does not fit. Set `context_window` to that `num_ctx`. A value that is too large makes the server send requests that the local server truncates without telling anyone, so the model loses the start of the conversation, the system prompt included.

The server only offers the models you list. Their `provider name/id` pairs are what the terminal's model picker shows.

A model id or display name that contains "auto" is treated by the terminal as an automatic-model entry: it is sorted first and gets a different icon. Avoid that word in names unless that is what you want.

### Where model ids come from

The example config uses the placeholders `model-one` and `model-two`. Replace them with ids your provider really offers. The provider lists them at its `/v1/models` endpoint. Once the key is in the env file (see "Provider keys" below), this lists them:

```sh
( set -a; . ~/.config/warp-local-server/env; set +a
  printf 'Authorization: Bearer %s\n' "$MELIOUS_API_KEY" |
    curl -sS -H @- https://api.melious.ai/v1/models | jq -r '.data[].id' )
```

This loads the key from the env file described under "Provider keys", in a subshell, and hands the header to `curl` on its standard input (`-H @-`; `printf` is built into the shell). So the key is never part of a command line, where other users could see it in `ps`, and never lands in your shell history. It works as long as the lines in that file are plain `NAME=value` without spaces or special characters in the value; if your key contains such characters, quote it for the shell here, and keep in mind that systemd applies its own quoting rules to the same file.

Copy the ids you want into `[[providers.models]]` entries, and set `default_model` to one of them as `melious/<id>`. If the provider's `base_url` differs from the example, use the one its documentation gives; it is the address that `/models` and `/chat/completions` hang off.

### Provider keys

Put the key in a file that only you can read. The systemd unit loads `~/.config/warp-local-server/env` if it exists:

```sh
touch ~/.config/warp-local-server/env && chmod 600 ~/.config/warp-local-server/env
```

This is safe to repeat: it does not change the contents of an existing file. Then open the file in an editor (for example `${EDITOR:-nano} ~/.config/warp-local-server/env`) and add the line `MELIOUS_API_KEY=your-key-here`. Typing the key into the editor keeps it out of your shell history.

The unit reads this file as literal `NAME=value` lines: no `export`, and quotes follow systemd's own rules. The variable name must match `api_key_env` in the config. (The terminal's `~/.config/warp-local.env` is different: the launcher sources it with a shell, so shell syntax applies there.)

### Check the configuration

```sh
warp-local-server --check-config
```

For a good config it prints a line like `config ok: 1 providers, 2 models, default melious/model-one` and exits 0. On a mistake it prints what is wrong (an unknown setting, a default model that is not listed, a missing `base_url`) and exits 2. This command checks the file only: it does not read the env file, does not look at the key and does not contact the provider. The key is read when a request is made, so a missing key shows up in the first real run below.

## Start the server

```sh
systemctl --user enable --now warp-local-server
systemctl --user status warp-local-server
curl -sS http://127.0.0.1:8787/healthz     # prints: ok
```

The unit restarts the server if it crashes. Logs go to the journal:

```sh
journalctl --user -u warp-local-server -f
```

The log level comes from the environment variable `WARP_LOCAL_SERVER_LOG` (default `info`; for example `debug`). To set it, add a line `WARP_LOCAL_SERVER_LOG=debug` to the env file and restart the service.

What the log shows:

- At `info`: one `agent_request` line when an agent request arrives (conversation id, model, kinds of input, never their text) and one `agent_finished` line when the reply ends (its reason, the number of characters of text, the names of the tools called).
- As warnings: `turn_failed` for every reply that ended in an error, with the kind of failure, the provider, and the HTTP status the provider answered or the cause (such as "connection refused"); `unhandled` for requests the server does not know; `rejected` for requests it refused: a wrong or missing token (at most once a minute), a request from a web page, a host name other than a loopback one when no token is set, or an agent request without the protobuf body type.
- At `debug`, in addition: the start of the body of a provider's error answer, which can quote your conversation, and the model's attempts to repair invalid tool calls.

The model's output, your prompts, files and command output are never logged, at any level, and neither are keys or the token.

## Point the terminal at the server

The terminal's launcher reads command-line flags from `~/.config/warp-local-flags.conf`, one or more per line (lines starting with `#` are ignored), and environment variables from `~/.config/warp-local.env`. Tell it where the server is:

```sh
echo '--server-root-url http://127.0.0.1:8787' >> ~/.config/warp-local-flags.conf
```

Start the terminal with `warp-local`. Without that flag the terminal has no server and the agent cannot work.

The terminal decides whether the machine is online by looking at NetworkManager's "connected" state. If NetworkManager does not report one, the terminal may treat the machine as offline and disable the agent. A machine with only a local network connection counts as online.

## Using the server from another machine

To serve a terminal on another machine, set a listen address that machine can reach and a token. In `config.toml`:

```toml
listen = "0.0.0.0:8787"       # or one LAN address, for example "192.168.1.10:8787"
token = "a-long-random-string"
```

The server refuses to start on a non-loopback address without a token. Generate one with `openssl rand -hex 24` and copy it from the terminal output into both files. Make sure the server's `config.toml` is readable by you only (`chmod 600 ~/.config/warp-local-server/config.toml`). On the terminal's machine, point the flag at the server (`--server-root-url http://192.168.1.10:8787`) and put the same token into `~/.config/warp-local.env`:

```sh
touch ~/.config/warp-local.env && chmod 600 ~/.config/warp-local.env
```

Then add the line `WARP_LOCAL_TOKEN=a-long-random-string` with an editor, which keeps the token out of your shell history. The launcher sources this file with a shell, so shell syntax applies (the server's own env file is read differently, see "Provider keys").

The terminal sends the token as a bearer token. With a token set, the server does not check which host name the terminal used to reach it, since names on a LAN vary. The connection is plain HTTP: the token and all agent traffic, including file contents, commands and their output, cross the network unencrypted. Anyone on the path can read it and reuse the token, which is one shared secret with no per-client scope. On a network you do not fully trust, leave the server on loopback and reach it through an SSH tunnel (`ssh -L 8787:127.0.0.1:8787 server-host`, then point the terminal at `http://127.0.0.1:8787`) or a VPN such as WireGuard. Open the port in your firewall only if you listen on a LAN address.

The server puts no limit on the number of open connections or on how long an idle one stays open, so anyone who can reach the port can tie up its resources even without the token. Run it on a network you trust, or behind the SSH tunnel or VPN above.

A systemd user service stops when you log out. To keep the server running without a login session, enable lingering once:

```sh
loginctl enable-linger "$USER"
```

## Editing the prompt

The built-in system prompt is installed at `/usr/share/doc/warp-local-server/system.md`. To change it, copy it into a directory of your choice and point `prompts_dir` at that directory:

```sh
mkdir -p ~/.config/warp-local-server/prompts
cp /usr/share/doc/warp-local-server/system.md ~/.config/warp-local-server/prompts/system.md
```

```toml
prompts_dir = "/home/you/.config/warp-local-server/prompts"
```

Restart the service once after adding `prompts_dir`. After that, the file is read again on every request, so edits apply to the next message without a restart. If the file is missing or unreadable, the built-in prompt is used (an unreadable file is logged as a warning). The server appends an "Environment" section (working directory, shell, git state, project rules) after your text.

## Privacy

The server makes no outbound connection except to the `base_url` of the providers you configure. It does not follow redirects, and it ignores proxy settings in its environment (`HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY` and their lower-case forms), so a request never goes to a proxy instead of the provider. A provider key is sent only to the provider it belongs to.

Web pages cannot use the server: a web page in your browser can send requests to `127.0.0.1`, so the server refuses every request a browser marks as coming from a page (one with an `Origin` or `Sec-Fetch-Site` header) and accepts agent requests only with the terminal's protobuf body type. Without a `token`, it also accepts only requests addressed to `localhost`, `127.0.0.1` or `[::1]`, which stops a web page that points its own domain name at your machine (DNS rebinding).

Whether a proposed shell command counts as read-only or risky (`is_read_only`, `is_risky`) is the model's own judgement: the server asks the model to mark each command and treats an unmarked one as risky and not read-only. If you set the terminal's command permission to let the agent decide, the terminal runs whatever the model marks as safe without asking, so that setting trusts the model.

## What is not there yet

- Warp Drive: the terminal still polls two Drive operations (`GetUpdatedCloudObjects` and `GetWorkspacesMetadataForUser`). The server answers them with 404 on purpose. They appear as `unhandled` warnings in the server log and are expected until Drive is implemented.
- MCP tools, input and query suggestions, block titles, Claude Code integration and summarising of long histories are not implemented. When a conversation outgrows the model's context window, the reply ends with a context-window-exceeded message; start a new conversation (there is no summarising yet).
- The agent start page still shows hints about cloud agents. They do nothing in this build.
- A file search over a directory tree that contains unreadable directories fails as a whole. Search a narrower directory.

## First real run

Follow these steps from top to bottom with a real key. Each step says what success looks like.

1. **Check the config.** Run `warp-local-server --check-config`. Success: it prints `config ok: ...` with the provider and model counts you expect. If it prints an error, fix the line it names in `~/.config/warp-local-server/config.toml`.

2. **Check the key and model ids.** Run the `curl` command from "Where model ids come from". Success: a list of model ids, and every id in your config appears in it. An HTTP 401 means the key is wrong; no output means the `base_url` is wrong.

3. **Start the service.** Run `systemctl --user enable --now warp-local-server`, then `curl -sS http://127.0.0.1:8787/healthz`. Success: `ok`. If not, run `systemctl --user status warp-local-server` and `journalctl --user -u warp-local-server -n 50`. A failure to bind means another program holds the port; the config error appears in the first lines of the log.

4. **Start the terminal.** Run `warp-local`. Success: a terminal window opens without a login screen. The server log shows a few `unhandled` warnings for the two Drive operations named above; those are expected. (Other requests the terminal makes at start are answered without a log line at the default level.)

5. **Open an agent conversation and pick the model.** Press `ctrl+shift+Return`. In the agent input type `/model`. Success: the picker lists the models from your config. Choose one.

6. **Send one prompt.** Type a short question, for example `Say hello in one sentence.`, and press `Return`. Success: the reply streams in, and the log shows `agent_request` followed by `agent_finished`. If something fails, the reply area shows one of these messages:
   - `Could not reach <provider>: ...`: the server could not connect, or the provider stayed silent for `idle_timeout_secs`. The text after the colon says why (connection refused, DNS failure, timeout). Check `base_url` and the network.
   - `<provider> answered 429 ...` or `<provider> answered 5xx ...`: the provider is there but refused for now (rate limit, overload, outage); its own message follows. Wait and try again, or pick another model.
   - An invalid-key message: the provider answered 401, it rejected the key. Check the value in `~/.config/warp-local-server/env`, restart the service (`systemctl --user restart warp-local-server`; the env file is read at start) and try again.
   - A message starting with an HTTP status such as `403 Forbidden` or `404 Not Found`, followed by the provider's own words: the provider refused this request, for example because the key may not use this model or the model id is wrong. Check the model ids (step 2).
   - A context-window-exceeded message: the conversation is larger than the model's window. Start a new conversation, or correct `context_window` if the model's real window is larger.

   In every failure case the journal has a `turn_failed` line naming the kind of failure, the provider, and its HTTP status or the cause: `journalctl --user -u warp-local-server -n 100`. The provider's error text itself is logged only at `debug`, because it can quote your conversation.

7. **Run one command.** Ask: `Run "echo hello from the agent" in the shell.` Success: the terminal shows the proposed command. Press `Return` to run it (or `ctrl+c` to reject it). After it runs, the agent comments on the output, and the log shows an `agent_request` with `tool_call_result`.

8. **Make one file edit.** In an empty scratch directory, ask: `Create a file hello.txt containing one line of greeting text.` Success: the terminal shows the proposed edit as a diff. Press `Return` to accept it. Check with `cat hello.txt`.

9. **If the model behaves oddly**, try another model: switching with `/model` takes effect on the next message. The journal does not hold the model's output at any level; with `WARP_LOCAL_SERVER_LOG=debug` set (see above) it shows when the model produced tool calls the server had to send back for repair, and the provider's error answers.

If all of this works, the setup is complete.
