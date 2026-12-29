# ZischT: quick start

From two installed packages to a first answer from the agent. This is the short path for one machine and one OpenAI-compatible provider; [server.md](server.md) is the full guide and explains every setting.

To use the Claude Code client installed on this machine as the provider instead (its own login, no API key in the server), see "Claude Code as a provider" in [server.md](server.md); the steps below still apply apart from the key.

Nothing is configured after installation: neither the server's config nor the terminal's flags file exists until you create them in steps 2 and 5.

The providers can also be set up in the terminal instead of in a file: do step 5 (the server starts without a config), then open **Settings > Agents > Models** (the gear in the tab bar) and add a provider there. Steps 2 to 4 are then not needed; [server.md](server.md), "Providers in the terminal's settings", has the details.

## 1. Install

Download the two packages for your distribution from the [releases](https://github.com/cmprmsd/ZischT/releases) (or build them, see the README): the terminal `zischt` and the server `zischt-server`, for x86_64. In the directory with the files:

**Arch Linux**

```sh
sudo pacman -U zischt-*.pkg.tar.zst zischt-server-*.pkg.tar.zst
```

**Debian 12 and 13, Ubuntu 24.04** (the `./` matters; apt cannot install from an address)

```sh
sudo apt install ./zischt_*.deb ./zischt-server_*.deb
```

**Fedora**

```sh
sudo dnf install ./zischt-*.rpm
```

pacman and dnf can also install from the addresses of the files, see "Signatures" below. The packages add no repository: a new version is installed the same way. Each prints what to do next, which is steps 2 to 5.

### Signatures

The Arch packages, the `.rpm` packages and `SHA256SUMS` are signed with the key [`packaging/zischt-signing-key.asc`](https://raw.githubusercontent.com/cmprmsd/ZischT/main/packaging/zischt-signing-key.asc), fingerprint `1051A75D7760602DDB6B0D413E500F5FC23A33E3`. Releases up to 0.7.0 are not signed.

```sh
curl -fsSLO https://raw.githubusercontent.com/cmprmsd/ZischT/main/packaging/zischt-signing-key.asc
gpg --show-keys zischt-signing-key.asc      # compare the fingerprint
```

To check downloaded files of any kind, with `SHA256SUMS` and `SHA256SUMS.asc` from the release beside them:

```sh
gpg --import zischt-signing-key.asc
gpg --verify SHA256SUMS.asc SHA256SUMS && sha256sum --ignore-missing -c SHA256SUMS
```

gpg says "Good signature" and warns that the key is not certified with a trusted signature: that is the fingerprint comparison above, which only you can make.

To install from the addresses on **Arch Linux**, make the key known to pacman once. pacman then fetches each package's signature and refuses a package without a valid one:

```sh
sudo pacman-key --add zischt-signing-key.asc
sudo pacman-key --lsign-key 1051A75D7760602DDB6B0D413E500F5FC23A33E3
sudo pacman -U <address of zischt-….pkg.tar.zst> <address of zischt-server-….pkg.tar.zst>
```

On **Fedora**. dnf checks packages that do not come from a repository only when it is told to; with the option it refuses one without a valid signature:

```sh
sudo rpm --import zischt-signing-key.asc
sudo dnf install --setopt=localpkg_gpgcheck=1 <address of zischt-….rpm> <address of zischt-server-….rpm>
```

## 2. Configure the server

```sh
mkdir -p ~/.config/zischt-server
( umask 077; cp -n /usr/share/doc/zischt-server/config.example.toml ~/.config/zischt-server/config.toml )
${EDITOR:-nano} ~/.config/zischt-server/config.toml
```

For Melious or Claude Code there is a complete sample with models and their prices: copy `/usr/share/doc/zischt-server/melious-and-claude.toml` instead (`server/examples/` in the repository), remove the provider you do not use, and go on with step 3.

The example file documents every setting. The least you need is one provider, its models, and a default model that is one of them:

```toml
listen = "127.0.0.1:8787"
default_model = "melious/model-one"      # "<provider name>/<model id>"

[[providers]]
name = "melious"
base_url = "https://api.melious.ai/v1"
api_key_env = "MELIOUS_API_KEY"          # the NAME of the variable, not the key

[[providers.models]]
id = "model-one"                         # exactly as the provider names it, see step 4
display_name = "Model One"
context_window = 128000                  # the model's real window in tokens
```

A local server such as Ollama needs no `api_key_env`; see "Local models" in the full guide.

## 3. Give the server the key

The service reads `~/.config/zischt-server/env`. Create it readable by you only, then add one line `MELIOUS_API_KEY=your-key-here` in an editor (typing it there keeps the key out of your shell history):

```sh
touch ~/.config/zischt-server/env && chmod 600 ~/.config/zischt-server/env
${EDITOR:-nano} ~/.config/zischt-server/env
```

## 4. Check the model ids and the config

List the ids your provider offers and make sure every `id` in your config is among them:

```sh
( set -a; . ~/.config/zischt-server/env; set +a
  printf 'Authorization: Bearer %s\n' "$MELIOUS_API_KEY" |
    curl -sS -H @- https://api.melious.ai/v1/models | jq -r '.data[].id' )
```

Then check the file:

```sh
zischt-server --check-config     # prints "config ok: ..." or what is wrong
```

## 5. Start the server and point the terminal at it

```sh
systemctl --user enable --now zischt-server
curl -sS http://127.0.0.1:8787/healthz     # prints: ok
```

The terminal reads its command-line flags from `~/.config/zischt-flags.conf`. Create the file with the server's address:

```sh
echo '--server-root-url http://127.0.0.1:8787' >> ~/.config/zischt-flags.conf
```

## 6. Talk to the agent

Start `zischt` (or restart it, if it was open before step 5).

| Keys | What happens |
| --- | --- |
| `Ctrl+Shift+Enter` | Opens an agent conversation. Type the prompt, press `Enter`. |
| `/model` in the agent input | Picks one of the models from your config. |
| `Esc` | Back to the terminal. |
| `Ctrl+Up`, then `Ctrl+Shift+Enter` (input empty) | Opens a conversation with the previous command and its output attached. |

A line starting with `/agent` typed at the shell prompt is sent to the shell, not to the agent: open the conversation with the key first.

## If it does not answer

| What you see | Cause and fix |
| --- | --- |
| The terminal's log (`~/.local/state/zischt/zischt.log`) says `Connection refused` for `127.0.0.1:8787` | The server is not running. `systemctl --user status zischt-server`, then `journalctl --user -u zischt-server -n 50`. A configuration error is in the first lines. |
| `environment variable … is not set or empty` in the reply | The env file is missing the key, or its name differs from `api_key_env`. Fix it, then `systemctl --user restart zischt-server`. |
| An invalid-key message, `403` or `404` in the reply | The provider refused the key or does not know the model id. Repeat step 4. |
| The agent is disabled and the terminal says it is offline | The terminal takes "online" from NetworkManager's connected state; see "Point the terminal at the server" in the full guide. |

The server reads its config and env file only when it starts: restart the service after every change.

Using the server from another machine needs a token on both sides; see "Using the server from another machine" in the full guide.
