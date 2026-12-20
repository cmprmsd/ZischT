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

The server itself writes one file, the Warp Drive database (see "Warp Drive"), by default `~/.local/state/warp-local-server/drive.sqlite`.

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

For a good config it prints a line like `config ok: 1 providers, 2 models, default melious/model-one`, then `drive database: <path>`, and exits 0. The path is the one a server started from your shell would use; under the service it is the same unless `XDG_STATE_HOME` differs between your shell and your systemd user session. On a mistake it prints what is wrong (an unknown setting, a default model that is not listed, a missing `base_url`) and exits 2. This command checks the file only: it does not read the env file, does not look at the key and does not contact the provider. The key is read when a request is made, so a missing key shows up in the first real run below.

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
- As warnings: `turn_failed` for every reply that ended in an error, with the kind of failure, the provider, and the HTTP status the provider answered, the cause (such as "connection refused"), or, for an error the provider reported in its own words inside a started reply, only the length of its text (`cause_chars=`); `unhandled` for requests the server does not know; `rejected` for requests it refused: a wrong or missing token (at most once a minute), a request from a web page, a host name other than a loopback one when no token is set, or an agent request without the protobuf body type.
- At `debug`, in addition: the size of the body of a provider's error answer (never its text, which can quote your conversation), and the model's attempts to repair invalid tool calls.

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

## One-shot helpers

Besides agent conversations, the terminal asks the server for small things, and the server answers each with one short request to the configured provider. This is what each one sends to the provider (everything below leaves your machine when the provider is not local):

| Helper | When it fires | What is sent to the provider | What the terminal does with the answer | Setting (default) |
|---|---|---|---|---|
| Next command | By itself, after **every** command you run in the terminal (not in an agent conversation) | Your shell and OS, and your last 5 commands: each command line (up to 1 000 characters), its exit code and the last 2 000 characters of its output. Empty blocks and the terminal's own startup script are left out. | Shows the predicted next command as grey text in the empty input; the right-arrow key takes it into the input, and nothing runs until you press Enter. | `automatic` (off) |
| Prompt suggestion | By itself, after every command; the server only asks the model about **failed** ones | The failed command line (up to 1 000 characters), its exit code and the last 2 000 characters of its output | Shows a banner under the command offering a prompt for the agent; the prompt is sent only when you click it or press its keys. | `automatic` (off) |
| `#` command search | While you type `#` and a description in the input, whenever the typing pauses for 50 ms (slow typing makes several requests; the earlier ones are cancelled) | What you typed after `#` (up to 2 000 characters) | Lists up to three commands; choosing one puts it in the input. | `enabled` (on) |
| Workflow autofill | When you click **Autofill** in the Warp Drive workflow editor | The workflow's command (up to 4 000 characters) | Fills in the title, description and parameters for you to edit and save. | `enabled` (on) |
| Commit message | When the code review commit dialog opens (the terminal's own "generate git operations with AI" setting must be on) | The diff (its first 24 000 characters), the branch name and up to 20 of the branch's commit messages | Puts the message in the dialog's editor, where you can change it before committing. | `enabled` (on) |
| Pull request title and description | When you choose "Create PR" in the code review dialog (same terminal setting) | The same as for the commit message | **Not shown to you**: the terminal publishes them directly with `gh pr create --title … --body …`. When the server answers nothing, the terminal uses `gh pr create --fill` (title and body from your commits). | `pr_text` (off) |
| Conversation title | After the first answer of a new agent conversation that ends in text | Your first message and the start of the answer (up to 2 000 characters each) | Names the conversation; the turn waits for it at most 2 seconds, otherwise the first line of your message stays the title. | `enabled` (on) |

Renaming a conversation is answered without a model.

The terminal's own setting for AI-generated git text (`git_operations_autogen_enabled`) turns commit and pull request text on or off together; the server's `pr_text` lets you keep commit messages and still never have a model write text that is published without you seeing it.

The automatic helpers are off by default because they send your recent commands and their output after every command without you asking. With them on and a paid provider, mind the cost too: in a measured minute of six commands, two of them failing, that was 8 model requests. Nothing is sent while the terminal is idle. At most two helper requests run at once; another one gets no suggestion rather than waiting.

```toml
[helpers]
enabled = true                  # false: no helper calls a model; the terminal shows no suggestions
automatic = false               # true: next command and prompt suggestion after every command
pr_text = false                 # true: pull request title and description (published unseen)
model = "openrouter/small-fast" # optional; default: default_model
```

A small, fast model is a good choice for `model`. A helper that fails or takes longer than 10 seconds shows nothing in the terminal and logs `helper_failed kind=<kind> reason=<reason>`; what you typed, your commands, their output, diffs and what the model answered are never logged. Each helper's prompt can be replaced like the system prompt: put `helpers/<kind>.md` in your `prompts_dir` (kinds: `next_command`, `prompt_suggestion`, `commands`, `workflow_metadata`, `commit_message`, `pr_title`, `pr_description`, `title`; the built-in ones are in the source tree under `server/prompts/helpers/`).

## Warp Drive

The server stores your Warp Drive: notebooks, workflows, folders, and the objects Warp keeps there for rules, agent profiles, MCP servers, prompts, environment variables and synced settings. The terminal's own Drive panel works as usual against it.

### Where the database is

Everything is in one SQLite file. Under the service it is `~/.local/state/warp-local-server/drive.sqlite` (the unit's state directory, created readable by you only); the database file itself is created with mode 0600. While the server runs, SQLite keeps two companion files beside it, `drive.sqlite-wal` and `drive.sqlite-shm`. `warp-local-server --check-config` prints the path in use.

The service may write only to that state directory: every other path, your home directory included, is read-only for it. To keep the database somewhere else:

1. Stop the service: `systemctl --user stop warp-local-server`.
2. Move `drive.sqlite` to the new directory, together with `drive.sqlite-wal` and `drive.sqlite-shm` if they exist. Keep the directory readable by you only (`chmod 700`).
3. Name the file in `config.toml`:

   ```toml
   [drive]
   database = "/home/you/drive/drive.sqlite"
   ```

4. Let the service write there: run `systemctl --user edit warp-local-server` and add

   ```ini
   [Service]
   ReadWritePaths=/home/you/drive
   ```

5. Start it again: `systemctl --user start warp-local-server`, and check the journal for `cannot open the drive database`.

If the server cannot open the database it exits at start with status 2 and names the path in the log.

### Backup

While the server runs, take a consistent copy with the `sqlite3` tool (package `sqlite`):

```sh
( umask 077; sqlite3 ~/.local/state/warp-local-server/drive.sqlite ".backup $HOME/drive-backup.sqlite" )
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

Setting the environment variable `WARP_LOCAL_SERVER_CAPTURE_DIR` to a directory makes the server append every GraphQL request's variables and answer to `graphql.jsonl` in that directory: your Drive content in plain text (no request headers, so not the token). The directory is created readable by you only and the file with mode 0600; the server logs a warning at start while the option is on. Neither the package nor the unit sets it, and the unit's restrictions would not let the server write there anyway; run the server by hand for it, and delete the file afterwards:

```sh
systemctl --user stop warp-local-server
WARP_LOCAL_SERVER_CAPTURE_DIR="$HOME/drive-capture" warp-local-server
```

## Privacy

The server makes no outbound connection except to the `base_url` of the providers you configure. The only file it writes is the Drive database (and the capture file, while you have switched that debugging option on). It does not follow redirects, and it ignores proxy settings in its environment (`HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY` and their lower-case forms), so a request never goes to a proxy instead of the provider. A provider key is sent only to the provider it belongs to.

Web pages cannot use the server: a web page in your browser can send requests to `127.0.0.1`, so the server refuses every request a browser marks as coming from a page (one with an `Origin` or `Sec-Fetch-Site` header) and accepts agent requests only with the terminal's protobuf body type. Without a `token`, it also accepts only requests addressed to `localhost`, `127.0.0.1` or `[::1]`, which stops a web page that points its own domain name at your machine (DNS rebinding).

Whether a proposed shell command counts as read-only or risky (`is_read_only`, `is_risky`) is the model's own judgement: the server asks the model to mark each command and treats an unmarked one as risky and not read-only. If you set the terminal's command permission to let the agent decide, the terminal runs whatever the model marks as safe without asking, so that setting trusts the model.

## What is not there yet

- Rules, agent profiles and MCP servers kept in Warp Drive are stored and shared between terminals, but the agent does not use them yet.
- MCP tools, block titles, Claude Code integration and summarising of long histories are not implemented. When a conversation outgrows the model's context window, the reply ends with a context-window-exceeded message; start a new conversation (there is no summarising yet).
- The agent start page still shows hints about cloud agents. They do nothing in this build.
- A file search over a directory tree that contains unreadable directories fails as a whole. Search a narrower directory.

## First real run

Follow these steps from top to bottom with a real key. Each step says what success looks like.

1. **Check the config.** Run `warp-local-server --check-config`. Success: it prints `config ok: ...` with the provider and model counts you expect. If it prints an error, fix the line it names in `~/.config/warp-local-server/config.toml`.

2. **Check the key and model ids.** Run the `curl` command from "Where model ids come from". Success: a list of model ids, and every id in your config appears in it. An HTTP 401 means the key is wrong; no output means the `base_url` is wrong.

3. **Start the service.** Run `systemctl --user enable --now warp-local-server`, then `curl -sS http://127.0.0.1:8787/healthz`. Success: `ok`. If not, run `systemctl --user status warp-local-server` and `journalctl --user -u warp-local-server -n 50`. A failure to bind means another program holds the port; the config error appears in the first lines of the log.

4. **Start the terminal.** Run `warp-local`. Success: a terminal window opens without a login screen. The server log shows at most a few `unhandled` warnings, for requests of features this build does not have; the requests the terminal makes at start, Drive included, are otherwise answered without a log line at the default level.

5. **Open an agent conversation and pick the model.** Press `ctrl+shift+Return`. In the agent input type `/model`. Success: the picker lists the models from your config. Choose one.

6. **Send one prompt.** Type a short question, for example `Say hello in one sentence.`, and press `Return`. Success: the reply streams in, and the log shows `agent_request` followed by `agent_finished`. If something fails, the reply area shows one of these messages:
   - `Could not reach <provider>: ...`: the server could not connect, or the provider stayed silent for `idle_timeout_secs`. The text after the colon says why (connection refused, DNS failure, timeout). Check `base_url` and the network.
   - `<provider> answered 429 ...` or `<provider> answered 5xx ...`: the provider is there but refused for now (rate limit, overload, outage); its own message follows. Wait and try again, or pick another model.
   - An invalid-key message: the provider answered 401, it rejected the key. Check the value in `~/.config/warp-local-server/env`, restart the service (`systemctl --user restart warp-local-server`; the env file is read at start) and try again.
   - A message starting with an HTTP status such as `403 Forbidden` or `404 Not Found`, followed by the provider's own words: the provider refused this request, for example because the key may not use this model or the model id is wrong. Check the model ids (step 2).
   - A context-window-exceeded message: the conversation is larger than the model's window. Start a new conversation, or correct `context_window` if the model's real window is larger.

   In every failure case the journal has a `turn_failed` line naming the kind of failure, the provider, and its HTTP status or the cause: `journalctl --user -u warp-local-server -n 100`. The provider's own error text is not logged at any level, because it can quote your conversation; the reply area shows it.

7. **Run one command.** Ask: `Run "echo hello from the agent" in the shell.` Success: the terminal shows the proposed command. Press `Return` to run it (or `ctrl+c` to reject it). After it runs, the agent comments on the output, and the log shows an `agent_request` with `tool_call_result`.

8. **Make one file edit.** In an empty scratch directory, ask: `Create a file hello.txt containing one line of greeting text.` Success: the terminal shows the proposed edit as a diff. Press `Return` to accept it. Check with `cat hello.txt`.

9. **Create a Drive object and see it come back.** Open the Warp Drive panel, click the `+` beside Personal and choose Workflow. Give it a title and a command, for example `hello-workflow` and `echo hello`, and click Create. Success: it is listed in the panel without an error mark. Quit the terminal, start `warp-local` again and open the panel. Success: the workflow is still there. To see that the server stored it (the terminal also keeps a cache of its own), run `sqlite3 ~/.local/state/warp-local-server/drive.sqlite "select count(*) from objects where kind = 'workflow'"`: it prints at least 1. Then restart the server (`systemctl --user restart warp-local-server`), wait half a minute, and check that the workflow is still listed and the journal shows no `drive_failed` line. If a second machine uses the same server, create another object on one and watch it appear on the other within a second or two.

10. **If the model behaves oddly**, try another model: switching with `/model` takes effect on the next message. The journal does not hold the model's output at any level; with `WARP_LOCAL_SERVER_LOG=debug` set (see above) it shows when the model produced tool calls the server had to send back for repair, and the status and size of the provider's error answers.

Automated checks cover the same ground in the build container, against the installed packages, with a scripted provider standing in for a real one. Three things could not be checked there and are what this run proves: the service starting under your real systemd user session (with its state directory and restrictions), the terminal on your real desktop, and a real provider.

If all of this works, the setup is complete.

For developers, `scripts/e2e-real.sh` runs the same kind of conversations against a real provider, to measure how a model copes with the agent's tools: with the key in your environment, run `scripts/e2e-real.sh melious glm-5.3 all` on the host (or a list of scenarios: `shell read edit grep find multi vague`). **It approves every command and edit the model proposes, and everything those commands print and those tools read is sent to the provider.** For that reason it runs isolated from the repository: it starts its own build container with only `scripts/` and `tools/` mounted read-only, `build/e2e-real/` for its output and the built binaries read-only, and refuses to run if it can see `server/` or `.git` (so it cannot be run through `scripts/in-container.sh`, which mounts the whole repository). The key is passed into the container by name (`docker run -e`), so it never appears on a command line, and reaches only the server: the terminal, and so the model's shell, runs as a second user without sudo rights or capabilities and without the key in its environment, so it cannot read the server's environment either. A self-test checks this as that user before any model is contacted and refuses to run otherwise, and after each conversation the terminal's process tree is checked again; the first leak stops the run before any model output is printed. Each scenario runs in a fresh temporary home holding only its prepared files, approves tool calls with `Return` until the conversation ends (three minutes at most), judges the outcome from the file on disk or the final answer, and prints one `RESULT` line with the model steps, the tools called, the server's off-machine connections (only the provider's address is allowed), the terminal's network check, the environment check and the number of times the key appears in any log or file it wrote (must be 0). Screenshots and a transcript of each conversation land in `build/e2e-real/<model>/<scenario>/`. It costs real requests on your subscription; run it on purpose, not in a loop.
