# kenari

The official Kenari client: run and configure every coding agent on [Kenari](https://kenari.id).

Status: under construction. **1.0 is not released yet**: there are no published builds, and the commands below start working with the first tagged release. Until then the Node CLI ([`kenarihq/cli`](https://github.com/kenarihq/cli), `npm i -g @kenarihq/cli`) is the one to use. This repo replaces it; the plan is in [DESIGN.md](DESIGN.md).

## Install

Every method installs the same single static binary. None of them needs Node, Python or a Rust toolchain (the npm package only downloads the binary).

macOS and Linux:

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/kenarihq/kenari-cli/releases/latest/download/kenari-installer.sh | sh
```

Windows (PowerShell):

```powershell
powershell -ExecutionPolicy Bypass -c "irm https://github.com/kenarihq/kenari-cli/releases/latest/download/kenari-installer.ps1 | iex"
```

npm:

```sh
npm install -g @kenarihq/kenari
```

Homebrew:

```sh
brew install kenarihq/tap/kenari
```

The shell and PowerShell installers put `kenari` in `~/.cargo/bin` (or `$CARGO_HOME/bin`) and record how it was installed, so `kenari update` can update it in place. Installed with npm or Homebrew, update with `npm i -g @kenarihq/kenari` or `brew upgrade kenari`.

Supported platforms: Linux (x86_64, aarch64; static musl), macOS (Intel, Apple silicon) and Windows (x86_64, aarch64).

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md).

## Licence

GPL-3.0-or-later. See [LICENSE](LICENSE).
