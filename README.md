# kenari

The official Kenari client: run and configure every coding agent on [Kenari](https://kenari.id).

Status: beta. `1.0.0-beta.2` is out for Linux and Windows. macOS, npm and Homebrew come later. It replaces the Node CLI ([`kenarihq/cli`](https://github.com/kenarihq/cli), `npm i -g @kenarihq/cli`), which is still the one to use on macOS until then. The plan is in [DESIGN.md](DESIGN.md).

## Install

Both installers fetch the same single static binary. Neither needs Node, Python or a Rust toolchain.

Linux:

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://kenari.id/install.sh | sh
```

Windows (PowerShell):

```powershell
powershell -ExecutionPolicy Bypass -c "irm https://kenari.id/install.ps1 | iex"
```

`kenari.id/install.sh` and `install.ps1` point at the current release's installers on GitHub. GitHub's own `releases/latest` link skips prereleases, so it finds nothing while 1.0 is in beta.

The installers put `kenari` in `~/.cargo/bin` (or `$CARGO_HOME/bin`) and record how it was installed, so `kenari update` can update it in place. `kenari update` in `1.0.0-beta.1` and `1.0.0-beta.2` cannot see prereleases, so run the installer again to update from those.

Supported platforms: Linux (x86_64, aarch64; static musl) and Windows (x86_64, aarch64). macOS (Intel, Apple silicon) follows with the first Mac build.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md).

## Licence

GPL-3.0-or-later. See [LICENSE](LICENSE).
