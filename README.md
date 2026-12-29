<p align="center"><img src="branding/out/zischt-128.png" alt="ZischT logo: a slanted ZT monogram" width="128" height="128"></p>

# ZischT

ZischT is a terminal with a built-in agent that talks only to a server you name. It is a modified build of the open-source Warp terminal, with login removed and no Warp service configured; it connects only to the server you name. (Documentation links still open Warp's pages in your browser when you click them, and the command-line `login`/`logout` subcommands remain; they need Warp's cloud and do not work in this build.) Its companion server, `zischt-server`, speaks the terminal's protocol and runs the agent on any OpenAI-compatible model provider you configure.

ZischT is not affiliated with, endorsed by or supported by Warp / Denver Technologies, Inc. "Warp" is their trademark and is used here only to state what this software is derived from. See [NOTICE](NOTICE) for the origin and the list of changes.

## Packages

Two packages are built from this repository, for Arch Linux (`.pkg.tar.zst`), Debian 12 and 13 and Ubuntu 24.04 (`.deb`), and Fedora (`.rpm`), all x86_64:

| Package | Contents |
| --- | --- |
| `zischt` | The terminal: `/usr/bin/zischt` (launcher), `/opt/zischt/` (binary and bundled resources), desktop file and icons. |
| `zischt-server` | The server: `/usr/bin/zischt-server` and the systemd user unit `zischt-server.service`. |

Built packages are attached to the [releases](https://github.com/cmprmsd/ZischT/releases). In the directory with the two downloaded files:

```sh
sudo pacman -U zischt-*.pkg.tar.zst zischt-server-*.pkg.tar.zst     # Arch Linux
sudo apt install ./zischt_*.deb ./zischt-server_*.deb               # Debian, Ubuntu
sudo dnf install ./zischt-*.rpm                                     # Fedora
```

The packages add no repository and contact nothing when they are installed. They are signed with [packaging/zischt-signing-key.asc](packaging/zischt-signing-key.asc) (the `.deb` files through the signed `SHA256SUMS`); [docs/quickstart.md](docs/quickstart.md) says how to check that, how to install from an address, and how to go on from there.

## Building

The Arch packages are built inside the build container (Arch Linux, `docker/Dockerfile.build`) and installed with pacman:

```sh
scripts/in-container.sh scripts/make-package.sh              # the terminal (about 25 minutes)
scripts/in-container.sh scripts/make-server-package.sh       # the server
sudo pacman -U packaging/zischt/zischt-*.pkg.tar.zst \
               packaging/zischt-server/zischt-server-*.pkg.tar.zst
```

The `.deb` and `.rpm` packages come from one build in a Debian 12 container (`docker/Dockerfile.build-deb`), whose glibc is the oldest supported, and land in `build/packages/`:

```sh
ZISCHT_BUILD_DISTRO=debian scripts/in-container.sh scripts/make-deb-rpm.sh
```

`make-package.sh` fetches Warp's source at the commit in `upstream.lock`, applies the patches in `patches/` and builds it. To work on the terminal's source, `scripts/fetch-upstream.sh` and `scripts/apply-patches.sh` set up the checkout under `upstream/`.

## Guide

- [docs/quickstart.md](docs/quickstart.md): from the installed packages to a first answer from the agent, in six steps. Start here; nothing is configured after installation.
- [docs/server.md](docs/server.md): the full guide. It covers installation, configuration of the server and its providers, the first run, and the features.

Model providers (Claude Code, Melious, any OpenAI-compatible endpoint) can be added, changed and checked in the terminal under **Settings > Agents > Models**; the page writes the server's `config.toml`. The gear in the tab bar opens the settings.

## Session recording with cinelog

[cinelog](https://github.com/cmprmsd/cinelog) records zsh sessions as searchable casts. On its own it replaces the shell with its recorder from `.zshrc`, which a terminal that bootstraps its shells (as ZischT does for blocks) cannot survive. ZischT therefore starts the recorder itself: when cinelog is installed, a new zsh tab runs as `cinelog rec -- zsh …`, and the terminal bootstraps the recorded shell through it. Blocks, completions, the agent and the ssh integration work as without cinelog.

- cinelog is looked for at `${ZIM_HOME:-~/.zim}/modules/cinelog/bin/cinelog`, then `~/.local/bin/cinelog`, then on `PATH`. Nothing changes when it is not installed, and for shells other than zsh.
- `session.record_with_cinelog = false` in the terminal's `settings.toml` turns it off. The environment variable `ZISCHT_SESSION_RECORDER` overrides the lookup for one start of the terminal: a path to the recorder, or `off`.
- After `ssh host` in a recorded tab, cinelog records every command typed on the remote host as its own entry, with its output and the remote user and host, from the hooks of ZischT's ssh integration. Nothing is installed on the remote host. Every block starts and ends with cinelog's right-aligned `Begin [time]` / `End   [time]` line, on remote hosts too. This needs cinelog 1.3.1 or newer (its `record.terminal_hooks`); an older cinelog records, but writes the terminal's bootstrap traffic into the cast.

## Source code

The complete corresponding source of both packages is this repository:

- the server: `server/`;
- the terminal: Warp's source at the commit named in `upstream.lock` (github.com/warpdotdev/warp) plus the patch series in `patches/` (25 patches), applied in order with `git am`;
- the packaging and build scripts: `packaging/`, `scripts/`, `docker/`; the logo sources and generators: `branding/`.

The terminal package also carries its patches and the upstream commit id in `/usr/share/doc/zischt/patches/` (`upstream-commit`), so the source matching an installed binary can be rebuilt from Warp's public repository.

Where to get this repository: <https://github.com/cmprmsd/ZischT>. Each release there is built from the tag of the same name, and that address is the place where the source is offered. Section 13 of the AGPL applies to anyone who runs a modified `zischt-server` (or terminal) for users who interact with it over a network: offering those users the corresponding source is that operator's duty.

## Licence

This repository is licensed under the GNU Affero General Public License, version 3 only (AGPL-3.0-only); the text is in [LICENSE](LICENSE). This covers our changes to the terminal (the patches), the server, the scripts, the guide and the logo, except the font data in the font patch (SIL OFL 1.1 / Apache-2.0, see NOTICE).

ZischT changes, zischt-server, scripts and logo: Copyright (C) 2026 the ZischT authors.

- The terminal is a modified version of Warp, Copyright (C) 2020-2026 Denver Technologies, Inc., licensed under the AGPL v3; Warp's UI framework crates `warpui` and `warpui_core` are licensed under the MIT licence (upstream's `LICENSE-MIT`).
- The logo (`branding/`) is original work for ZischT, licensed under AGPL-3.0-only like the rest of this repository.
- Third-party components and fonts keep their own licences; [NOTICE](NOTICE) lists them, including the bundled Roboto fonts, which ZischT modifies (one glyph; the files' version string says so) and which keep the licence notices they came with (SIL Open Font License 1.1 from upstream, Apache License 2.0 in the font files' own metadata).
