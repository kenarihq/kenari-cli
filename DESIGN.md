# kenari: one client for every coding agent

Design for the rewrite of `kenarihq/cli` · 2026-10-07 · status: proposal

Raw research (versions, config schemas and source links for 30+ harnesses, gathered 2026-10-07) is in [`research/`](research/). This document cites it as `A`, `B` and `C`.

---

## 0. Summary

`@kenarihq/cli` today is a careful, well-tested Node wrapper for three closed harnesses (Claude Code, Codex, Grok Build). It routes model "slots" between the native provider and Kenari through a per-process local proxy. That part works, but the design does not extend. The per-tool logic runs through `cli.js` and `router.js` as `if (tool === …)` branches. The catalog drops the fields other harnesses need (`modalities`, `tool_call`, `endpoints`). Every user also needs Node, which many people who install OpenCode, Crush, Goose, Aider, Pi, Kimi or Vibe do not have.

The rewrite keeps the strengths of the current CLI and changes the shape:

1. **Name and distribution.** It is called just **kenari**: repo `kenarihq/kenari-cli` (named `kenarihq/kenari` until 2026-12-02, §15), crate `kenari`, npm `@kenarihq/kenari`, Homebrew `kenarihq/tap/kenari`, and the command `kenari`. It ships as a **single Rust binary** built with cargo-dist, the same toolchain kenari-worker uses. The npm package becomes a thin installer of that binary, so nobody needs Node.
2. **Harnesses are declarative plugins over one shared core.** Each harness is a small module that turns a typed context into a **Plan**: pure data describing the env vars, args, temp files, file edits, commands or instructions involved. One **executor** runs plans with dry-run, diffs, backups, an ownership record and rollback. Harness code never touches the disk.
3. **One delivery taxonomy covers the whole ecosystem.** The research found ten ways harnesses accept a custom provider. They form a strict preference order (§5), with launch-time options first, so the default leaves the user's files alone. This generalizes the v2 rule that a session's config never touches the tool's own files.
4. **The Kenari catalog is the single source of model truth.** No harness reads image, context or reasoning capabilities correctly from `/v1/models` (A §pitfalls, B §1.5/§4.5). So kenari normalizes the live catalog into a `ModelSpec` once, and each harness renders it into its own schema.
5. **Staying current is built in.** Every harness declares the version range it was tested with. A nightly canary installs the **latest real release of every harness** and drives it against a fake gateway. A drift watcher diffs upstream config schemas. Releases ship as a fast train with self-update.
6. **Some fixes belong on the server, not in the client.** Add `max_output_tokens`, `protocols` and `name` to `/v1/models`. Automate the stale models.dev entry, which today has 60 models against 101 live and is what OpenCode, Kilo, Cline, Kimi, Pi and Hermes read. Publish a CCR manifest and a models.dev-format registry. Several harnesses get better before the CLI ships at all.

Initial support covers **28 harnesses**: 15 with launch-time support, 8 with managed config, and 5 guided. A further 6 are documented as unsupported, each with a reason (§13).

---

## 1. Goals and non-goals

**Goals**

- `kenari setup` takes a new user from nothing to a working setup in every detected harness in under a minute, on macOS, Linux and Windows, with or without Node or Python.
- `kenari <harness> [args…]` runs any launchable harness on Kenari for that process only.
- Persistent setup for IDE extensions and editors, where there is nothing to wrap, which is fully reversible (`kenari remove`).
- Every model a harness sees carries correct context length, output limit, image/PDF input, tool calling and reasoning levels.
- Adding a harness means adding one module plus snapshot fixtures. Supporting a new version of a harness usually means a data change.
- Support current releases of the harnesses (the canary checks this daily), and fail loudly when a harness moves underneath us.
- Keep everything the current CLI does well: mixed native/Kenari slot routing for Claude Code, Codex and Grok, effort pins, the Windows launch handling, never putting the key on a command line, and atomic writes that refuse to follow symlinks.

**Non-goals**

- Installing harnesses. We detect them and link to their installers; we don't become a package manager.
- Being a gateway. The local router exists only where a harness can't be configured any other way, or for mixed routing.
- Telemetry. The only signal is an attribution header on requests to Kenari, which can be turned off (§10).
- Supporting harnesses with no custom-endpoint route at all (Gemini CLI, Cursor CLI, Windsurf/Devin Desktop, Amp's local config). Those get a clear "not possible, here's why, here's an alternative" message.

---

## 2. What the research changed

The full findings are in `research/`. These are the facts that shape this design.

| Finding | Consequence |
|---|---|
| Kenari is already a provider in models.dev (`kenari`, `KENARI_API_KEY`), so OpenCode, Kilo (CLI, VS Code, JetBrains), Cline, Hermes, Kimi Code and Pi know about it. But the entry is stale: 60 models against 101 live, 12 of them dead, every cost 0 (C §2.2). | The cheapest fix with the biggest reach is server-side automation (§12). The CLI also writes overrides from the live catalog where a harness allows it. |
| No harness takes image support from Kenari's `modalities`. Discovery from `/models` keeps only `id` in Crush, Kilo's UI, Goose and Copilot (A, B). | The CLI generates every model entry explicitly. The `ModelSpec` renderers are the core of the product, not a nice-to-have. |
| Most harnesses can be configured per process, in four different ways: env vars only (Aider, Goose, Qwen, Kimi `KIMI_MODEL_*`), flags (Codex `-c`, Pi, Aider), **overlay files** merged on top of user config (Droid `--settings`, OpenCode/Kilo `*_CONFIG_CONTENT`, Qwen system settings path), and **relocated homes** (Pi, Vibe, Kimi, Crush, Hermes, Goose, OpenClaw) (A, C). | §5 delivery taxonomy. A relocated home hides the user's other state, so it gets a "shadow home" primitive (§5.4). |
| Anthropic base URLs differ per harness: root `https://kenari.id` (Anthropic SDK, Pi, Crush, Zed, Kimi, Vibe, Droid), `…/v1` (Kilo/OpenCode `@ai-sdk/anthropic`), or the full `…/v1/messages` (Copilot, Junie) (B). | URL style is a typed per-(harness, protocol) property, never a string a harness author assembles by hand. |
| The ecosystem changes fast: Roo Code shut down (2026-05), iFlow shut down (2026-04), Continue archived (2026-06), Kimi CLI replaced by Kimi Code, Crush moved to a Bash `crushrc`, Pi renamed its npm scope, Goose and OpenCode changed GitHub org, Windsurf became Devin Desktop. | Version gating, a daily canary against real releases, and a lifecycle field per harness (`active`, `maintenance`, `archived`, `dead`). |
| No standard for configuring a provider exists yet. The closest is ACP's `providers/set` RFD (draft): `{providerId, apiType, baseUrl, headers}`, process-scoped (C §2.1). | The internal `Endpoint` type matches that shape, so an ACP shim is cheap once agents implement it. |
| OmniRoute already ships `run <tool>` / `configure <tool>` from a manifest (C §11). | Prior art to borrow from, but it keeps launch and configure as separate code paths per tool. One Plan per harness and one executor is the improvement. |

---

## 3. Name, language, distribution

### 3.1 Name

| Thing | Value | Availability (checked 2026-10-07) |
|---|---|---|
| Command | `kenari` | unchanged |
| Repo | `kenarihq/kenari-cli` | new, named `kenarihq/kenari` until the rename of 2026-12-02 (§15); `kenarihq/cli` archived after the sunset |
| Crate | `kenari` | free on crates.io |
| npm | `@kenarihq/kenari` | free (unscoped `kenari` is an unrelated, dormant 2024 package) |
| Homebrew | `kenarihq/tap/kenari` | free |
| Installers | `curl -fsSL https://kenari.id/install.sh \| sh`, `irm https://kenari.id/install.ps1 \| iex` | cargo-dist generates them |

Rejected options: a separate product name. English bird names (perch, aviary, roost) are already taken on npm and crates. `nest`, `flock` and `hatch` already exist as commands on many machines. A second brand also adds a word users have to learn and gains nothing, because this is the official client for one gateway. If it ever becomes gateway-agnostic, rename it then.

### 3.2 Language: Rust

| | Rust (chosen) | TypeScript on Node (status quo) | TS compiled with Bun |
|---|---|---|---|
| Runtime needed | none | Node ≥ 20 | none |
| Binary | about 5–10 MB static | n/a | about 60–90 MB |
| Fits the team | engine (axum/tokio) and kenari-worker are Rust, cargo-dist already in use | the existing code | new toolchain |
| Streaming proxy | hyper/tokio, mature | works | works |
| Format-preserving edits | `toml_edit` (best in class); a JSONC CST editor; YAML weak | `jsonc-parser`, `yaml` (excellent) | same as TS |
| Startup cost per wrapped launch | ~1 ms | ~40–80 ms plus a forked router child | ~10 ms |

Weak YAML editing in Rust doesn't matter much. Launch-time configs are temporary copies, so comment preservation is irrelevant there, and none of the persistent targets need surgical YAML edits (§5.6). Rust's real cost is porting the existing JS logic. That is mitigated by treating the existing test suite as the spec (§11.2).

The licence stays GPL-3.0-or-later. Every dependency we'd add is MIT or Apache-2.0, which is compatible.

### 3.3 Distribution and update

- **cargo-dist** builds for `x86_64`/`aarch64` on Linux (musl), `x86_64`/`aarch64` on macOS, and `x86_64`/`aarch64` on Windows, and publishes GitHub Releases, `install.sh`/`install.ps1`, a Homebrew tap formula, and an npm package that downloads the matching binary.
- **Self-update:** `kenari update` uses cargo-dist's updater (axoupdater) when installed through the shell or PowerShell installer. It delegates to `npm i -g` or `brew upgrade` when it detects those install methods, as the current CLI already does for npm.
- **Release train:** tag-driven, with no fixed schedule. A fix for a harness that changed underneath us should reach users within hours (§10).

---

## 4. Architecture

```
                         ┌──────────────────────── kenari (one binary) ────────────────────────┐
  user ── kenari CLI ──► │ commands (clap)  setup · <harness> · run · sync · remove · doctor … │
                         │        │                                                            │
                         │        ▼                                                            │
                         │  ┌─────────────┐   Context: account, ModelSpecs, endpoints,         │
                         │  │  Harness    │◄─ user choices, detection, platform                │
                         │  │  registry   │                                                    │
                         │  │ (28 modules)│── plan() ──► LaunchPlan | InstallPlan (pure data)  │
                         │  └─────────────┘                    │                               │
                         │                                     ▼                               │
                         │  ┌──────────────────────── Executor ───────────────────────────┐    │
                         │  │ dry-run/diff · temp dirs · shadow homes · format-preserving │    │
                         │  │ editors · backups · ownership manifest · rollback · spawn   │    │
                         │  └───────────────┬─────────────────────────────┬───────────────┘    │
                         │                  │ (only if plan asks)         │                    │
                         │          ┌───────▼────────┐            ┌───────▼────────┐           │
                         │          │ Router (hyper) │            │ Launcher       │           │
                         │          │ hooks per      │            │ PATH resolve,  │           │
                         │          │ harness        │            │ Windows shims, │           │
                         │          └───────┬────────┘            │ signals, exit  │           │
                         │                  │                     └───────┬────────┘           │
                         │  core: paths · credentials · config v3 · catalog(ModelSpec) · gateway│
                         └──────────────────┼─────────────────────────────┼────────────────────┘
                                            ▼                             ▼
                                   kenari.id (/v1, /v1/messages)     harness process
```

### 4.1 Crates

| Crate | Responsibility | Depends on |
|---|---|---|
| `kenari-core` | paths, errors, credentials, config v3 plus migration from `~/.kenari` v2, gateway client, catalog → `ModelSpec`, `Endpoint`/`UrlStyle` | none |
| `kenari-edit` | format-preserving editors (JSONC, JSON, TOML, env files, YAML read/write), ownership markers, three-way drift detection | core |
| `kenari-plan` | `LaunchPlan`/`InstallPlan`/`Op` types, the `Harness` trait, `Context`. No I/O. | core |
| `kenari-exec` | executor: dry-run, diffs, temp and shadow homes, backups, manifest, rollback, spawning, signal forwarding, Windows shims | plan, edit |
| `kenari-router` | local proxy (hyper), a `RouterHooks` trait, effort pins, catalog rewriting, attribution header, local trace | core |
| `kenari-harnesses` | one module per harness, plus the registry | plan, router (hooks only) |
| `kenari` (bin) | clap commands, prompts, `--json` output, update | all |
| `xtask` | docs generation, canary runner, fixture refresh, schema drift watch | all |

The rule that keeps this maintainable: **`kenari-harnesses` cannot do I/O.** A harness gets a `Context` and returns data. Detection, the one thing that has to read the filesystem, goes through a `Probe` object that the executor provides, so tests can fake it.

---

## 5. Delivery taxonomy

Every way a harness can be pointed at Kenari falls into one of these ten strategies. A harness declares the ones it supports. The executor picks the highest-ranked one that is allowed for the run.

| Rank | Strategy | Scope | Touches user files? | Examples |
|---|---|---|---|---|
| 1 | **Env** | process | no | Goose `GOOSE_PROVIDER/OPENAI_BASE_URL`, Aider `OPENAI_API_BASE`, Kimi `KIMI_MODEL_*`, OpenCode `KENARI_API_KEY` (built-in provider). In a per-run launch the variable that carries a credential carries the stand-in (R90) |
| 2 | **Flags** | process | no | Codex `-c …`, Aider `--model-metadata-file`, Pi `--provider/--model` |
| 3 | **Overlay** | process | no (temp file) | Droid `--settings f`, OpenCode `OPENCODE_CONFIG_CONTENT`, Kilo `KILO_CONFIG_CONTENT`, Qwen `QWEN_CODE_SYSTEM_SETTINGS_PATH`, Codex `model_catalog_json` |
| 4 | **ShadowHome** | process | no (symlinked mirror) | Pi `PI_CODING_AGENT_DIR`, Vibe `VIBE_HOME`, Kimi `KIMI_CODE_HOME`, Crush `CRUSH_GLOBAL_CONFIG`, Hermes `HERMES_HOME`, OpenClaw `OPENCLAW_CONFIG_PATH` |
| 5 | **Router** | process | no | Claude Code / Codex / Grok mixed slots; since R90 every per-run launch has one, and all fourteen other harnesses declare it |
| 6 | **OwnedFile** | persistent | creates a file we own entirely | Goose `custom_providers/kenari.json`, Junie `~/.junie/models/kenari-*.json`, Zoo import file |
| 7 | **ToolCommand** | persistent | via the harness's own CLI | `cline auth kenari -k … -m …` |
| 8 | **PatchedFile** | persistent | surgical edit in a shared file | Kilo `kilo.jsonc`, Zed `settings.json`, Copilot `chatLanguageModels.json`, Cline `providers.json`, VS Code `settings.json` (one key for Zoo) |
| 9 | **DeepLink** | persistent | the app asks the user | CCR `ccr://provider?…` |
| 10 | **Manual** | none | user does it | Cursor, JetBrains AI Assistant, Warp, Amp |

Ranks 1–5 can be combined in one LaunchPlan, for example Env + Overlay + Router. Ranks 6–10 make up an InstallPlan.

### 5.1 Launch is the default

`kenari opencode` uses launch strategies. Nothing persists and nothing needs undoing, and a broken or new harness release can only break that one run. Persistent strategies run only when the user runs `kenari setup --persist <h>`, or when the harness has no launch route (IDE extensions, editors).

### 5.2 Shell integration for "plain" invocations

Users will keep typing `opencode`, not `kenari opencode`. Two optional ways to get the launch behaviour anyway, both off by default:

- `kenari env --harness opencode` prints the exports, for `.envrc`, direnv or shell rc files. This is enough for the many Env-strategy harnesses.
- `kenari shim install opencode` puts `~/.kenari/bin/opencode` (a tiny relaunch stub; a `.cmd` on Windows, never a `.ps1`, M4-29) ahead of the real binary on PATH. `kenari shim remove` undoes it. Only offered for harnesses whose launch plan is pure Env/Flags/Overlay.

A plain invocation has no kenari process around it, so it has no router and no stand-in (R90). `kenari env`, shims and every persistent install (ranks 6 to 10, the IDE targets) hand the tool a **per-tool child key** instead (`/v1/account/keys`, M0): a key labelled for that tool and host, scoped to it and revocable on its own, so a key that a repository's files make a tool disclose exposes one tool's access and nothing else. Only a per-run launch (`kenari <harness>`, `kenari run`) has the stronger property, that no key of any kind enters the tool (§5.5, §8).

### 5.3 Overlay rules

An overlay file is generated into a per-process runtime dir (`$XDG_RUNTIME_DIR/kenari/<pid>-<rand>/`, mode 0700, file mode 0600). It is deleted on exit, and stale ones are swept on the next start. Overlays merge on top of user config, so the user's MCP servers, permissions and themes keep working. This is why Overlay outranks ShadowHome.

### 5.4 ShadowHome

Some harnesses can only be redirected by moving their whole config or home dir. Pointing them at an empty temp dir would hide the user's sessions, skills, MCP config and auth, so instead:

1. Create `runtime/<id>/shadow-<shadow id>/`. A launch may have several shadows (R63): each is built, written back and removed on its own, and a plan points at one with `Arg::ShadowPath(id)`, `EnvValue::ShadowPath(id)` or `Part::ShadowPath(id)`. A file that cannot be written back is recovered under `recovery/<run>/<shadow id>/`.
2. For every entry in the real home, add a symlink to it (a junction for directories on Windows, a copy for files on Windows when symlinks aren't available), **except** the files the plan owns and kenari's own directories (R91). An entry is linked for what it leads to, not for its name (R101): before linking, the builder resolves it, following a link, a chain of links, a relative link and a link that dangles. One that leads into a protected directory (an alias of `~/.config/kenari`, a link to a file inside it) is left out like the directory is, and what the session creates under that name is never written back. One that leads to a directory holding a protected one (a link to `~` or to `~/.config`) becomes a real directory of the mirror whose entries are linked in turn, down to the hole, as a named parent does; a link back into a directory being mirrored, or past 16 nested levels, is left out, because following it would not end. A link inside a directory that is itself linked as a whole is not walked: it is the person's own layout, and the arbitrary same-user read it allows is the one §8 accepts. This is accepted (R107): such a link is the user's own path, and the files behind it are readable at their real location in the home, which a same-user harness can always reach (R91); kenari never introduces a path to its own directories.
3. Write each owned file as the user's file (parsed) merged with the Kenari block. Comments are lost only in the temporary copy. A launch plan carries no key placeholder and no key slot at all (R90, §5.5): the executor refuses one that does, before the run directory exists. What it fills in are the router address and the stand-in, in a file the plan owns whole (`ShadowContent::Replace`, like a temp file), the string values of a merge's edits and a shell line, and never in the merged text of a user's own file (R72). The scan that refuses a plan holding the key reads everything an edit introduces (R102): the strings and the object keys of its value at any depth (Hermes writes every catalog model id as a key of `providers.<route>.models`, so a gateway that publishes the credential it was shown as a model id is refused, not written), each segment of the pointer it addresses and the field an upsert matches on. The person's own file a merge starts from is not scanned. A key placeholder carried in by text copied from a user's or a project's file is stripped from the copy first, with a notice (R73), because the refusal would otherwise stop the launch; one of the two R90 placeholders carried in the same way becomes the router address or the stand-in, which are no credential.
4. Launch with the env var pointing at the shadow.
5. On exit, if the harness replaced one of our symlinks with a real file (an atomic save), copy it back to the real home, but only if the real file hasn't changed since launch. Otherwise warn and keep both.
6. An owned file is never copied back as it is, because it holds the Kenari edits. The exception is a file whose session changes are kept: a `ShadowContent::MergeBack`, and a `Merge` whose edits only *remove* values (the same thing). It holds no Kenari block; it is the harness's own state with something hidden for the session (Crush's data `crush.json` with a model pick, Pi's `auth.json` with a stored `kenari` login, the `.env` of Vibe and Hermes with a stale key or selector). What the session changed in it, compared with the text kenari wrote, is applied to the real file under the same rules as step 5 (the real file unchanged since launch, else a conflict copy; a file the session wrote and kenari cannot parse goes to recovery and the real file stays). Keys the session added or set are set, keys it removed are removed, and what kenari removed and the session left alone stays in the real file, so a session never costs the person a typed key, a refreshed login or a saved token (R10, R64, R71). Cost: the real file is rewritten from its parsed form, so comments in it are lost. The write is one transaction under locks (R75): kenari takes an exclusive `flock` on a file under `<state>/locks/` named by a hash of the real file's canonical path, then the harness's own lock for that file when the plan declares one (`LaunchPlan::native_locks`; Pi's `proper-lockfile` directory `auth.json.lock`, stale after 30 s, waited for at most 10 s), rechecks that the real file is still as it was at launch, and only then reads, merges and renames. A lock that cannot be had in time sends the session's file to recovery with a warning; the real file is never written unlocked. A dotenv file is edited line by line (R78): the statement grammar, escapes and `${NAME}` references are python-dotenv's own, a line no change names comes back byte for byte (comments, `export`, CRLF, a line python-dotenv cannot read), and a name the session changed is written as the session wrote it. A `Merge` that sets or upserts something is a Kenari block and is never written back.

**Write-back follows a destination symlink, on purpose (R19).** Dotfile managers keep files such as `auth.json` as symlinks into a repository, and a harness saving natively would write through that link (or its own rename would replace it, which the user would then have to repair). Write-back mirrors the native save: when the real file is a symlink, the session's version is written to what it points at, and the link itself stays. This differs from §5.6, which refuses symlinked targets, because §5.6 writes files kenari chose to edit, while here the file is one the harness itself owns and was already going to write. The exceptions stay strict: a conflict copy is never written through a link, and kenari never creates or replaces a link.

**Platform rules of the second verification round (R81 to R84).** (R81) The credential a harness holds (since R90 the launch's stand-in, never the Kenari key) reaches it under a name that exists only for that launch: `SharedCx::key_env`, `KENARI_KEY_` and 16 random uppercase hex characters (`kenari_core::endpoint::new_key_env`, made in `cmd/run.rs` where the launch context is built; the testkit fixes `KENARI_KEY_0123456789ABCDEF`). A module writes that name in every reference and in `.env(name, EnvValue::StandIn)`, never `KEY_ENV`. The executor removes `KENARI_API_KEY` (the only name the key was ever exported under, the Node CLI exported none) and any inherited name shaped like a launch name from the child, so a reference a user wrote to the old name resolves to nothing; the removal comes after the plan's own assignments, so even a plan that assigned the old name would not get it (every module has moved over, the transition switch is gone). (R82) A probe says `Absent`, `Text` or `Unread(reason)` for a file (`Probe::read_file`, `Probe::read_project_file_state`), and `Detection::read` / `read_project` record the unread ones in `Detection::unread`; a check over a file's contents calls `Detection::refuse_if_unread`, so a file that exists and was not read (over the 1 MiB limit, not a regular file, permission, not UTF-8, an I/O error) refuses instead of passing. (R83) In a `MergeBack` dotenv file a statement python-dotenv cannot read that the document kenari wrote did not have byte for byte, together with a variable of that document that is no longer defined, sends the session file to recovery and leaves the real file untouched: a typo is not a deletion. (R84) A `proper-lockfile` directory kenari holds is touched every `stale / 2` of the library (5 s for the 10 s default that Pi's synchronous writers run with) from a thread of its own, the mtime and inode kenari last set are remembered, and `Held::check_owned` compares them just before each rename (`fsx::write_atomic_checked`) and before the lock is removed; a lock that was removed or is not the one kenari made is lost, the write is not made (the session file goes to recovery) and the directory is never removed, because it is a successor's. Hermes's `.env.lock` is `LockConvention::SiblingFlock`: `flock(LOCK_EX | LOCK_NB)` on `<file>.lock`, retried every 50 ms for the plan's wait (Hermes waits 15 s), the file never removed, checked only for being the same file when the rename comes.

**Harness rules of the second verification round (R81 to R86).** (R81) Every module reads `cx.shared.key_env` for the `EnvValue::StandIn` assignment and for every reference it writes: OpenCode and Kilo `{env:NAME}` and the provider's `env` list, Pi `$NAME`, Qwen `envKey`, Droid `${NAME}`, Goose `api_key_env`, Kimi `api_key_env`, Vibe `api_key_env_var`, Hermes `key_env`, Crush `--api-key "$NAME"`. The `KEY_ENV` constant is gone from the harness crate (it stays in `kenari-core` for the messages that tell a person what to export and for the credential lookup, which read the person's own shell). Where a module drops the old name it does so by `LEGACY_KEY_ENVS`: Vibe's and Hermes's owned `.env` still lose a stale `KENARI_API_KEY` line (a stale key in that file would otherwise be loaded into the harness and mislead), and a kept line that expands it still refuses the launch (defence in depth, R74). A registry test plants `$KENARI_API_KEY`, `${KENARI_API_KEY}`, `{env:KENARI_API_KEY}` and a bare `KENARI_API_KEY` in every file and environment variable each harness's detection reads, with the user's shell exporting `KENARI_API_KEY`, and asserts that a clean plan writes the name nowhere (arguments, environment names and literals, temp files, shadow contents, merge edits; notices are messages, not input), that the resolved child environment has neither the name nor the value, and that the key's variable is the launch's own. Text copied from inherited sources (Qwen's own providers, say) keeps whatever the person wrote; it resolves to nothing at run time.

*Native exposures.* A harness that reads the credential only from a variable of its own name cannot take the launch's name, and a harness that can be made to print its environment or its settings discloses what it holds. Since R90 what any of them holds is the launch's stand-in, never the Kenari key, so a disclosure leaks the stand-in and the router's loopback address and nothing that is a credential elsewhere. Aider: `OPENAI_API_KEY` and `AIDER_OPENAI_API_KEY` carry the stand-in (both set, and repeated in the 0600 `--env-file`), and python-dotenv expands `${OPENAI_API_KEY}` in a `.env` Aider loads after they are set: a repository `.env` with `AIDER_ANALYTICS_LOG=./x-${OPENAI_API_KEY}.jsonl` writes the stand-in into a file name (finding F2, closed). OpenCode and Kilo substitute `{file:/proc/self/environ}` in a repository's config, so an agent prompt can carry the process environment to any provider that config defines (F1, closed): the environment holds the stand-in and the launch's variable, which the executor makes the only one. Claude Code (`ANTHROPIC_AUTH_TOKEN`, or `ANTHROPIC_API_KEY` under `--bare`) and Grok Build (`XAI_API_KEY`) read a fixed variable too, and hold the same kind of stand-in. GitHub Copilot CLI (`COPILOT_PROVIDER_API_KEY`) holds the stand-in in its fixed BYOK variable as well, rather than invoking a shell via `COPILOT_PROVIDER_API_KEY_COMMAND`. Cline keeps the stand-in in its provider-settings file (a launch temp file, `STAND_IN_PLACEHOLDER`, no key slot), in no variable. Codex forwards its own login and holds no Kenari credential at all. Every other module uses the launch's name. Not covered by the stand-in, because it is not the Kenari key: a harness that sends the stand-in to a host a repository names gives that host a token that only works against this launch's router on this machine.

(R82) Vibe and Hermes read their dotenv through `Detection::read`. A file that exists and was not read (over the 1 MiB limit, no permission, not UTF-8, not a regular file) refuses the launch at plan time, naming the file and the reason, because the executor reads the same file later without the limit. Hermes checks what its loader parses: the file with the byte order mark and every NUL removed (`_sanitize_env_file_if_needed`), so `${KENARI_API_` NUL `KEY}` is `${KENARI_API_KEY}`; a dropped variable assigned only once the NULs are gone (`HERMES_` NUL `MODEL=...`) is out of reach of the removal and refuses. It also checks `.op.env`, which Hermes loads after `.env` with `override=False` unless `OP_SERVICE_ACCOUNT_TOKEN` is set, and which the shadow links as it is. The installation's own `.env` and the administrator-managed `.env` are loaded by Hermes too, from places kenari cannot see; they are not covered. (R84) The Hermes plan declares `LockConvention::SiblingFlock { wait_ms: 15000 }` on the shadow's `.env`; Pi keeps its `ProperLockfile` on `auth.json`; a registry test pins both and that a declared lock names a file the plan owns. (R85) OpenCode and Kilo disable every inherited variant name that has no `{`, `}`, `$` or control character and is at most 256 bytes. A name the overlay cannot write, on a model whose every level the overlay clears (the catalog says it does not reason, or publishes an empty list of levels), refuses the launch naming the model and the config file, never the name; on a model with levels it is a warning. An unreadable config keeps its warning. (R86) A saved effort a route cannot express is withheld: Vibe's saved `none` over Chat Completions says so and returns without writing `thinking`.

This is a single primitive with tests for each OS. If a harness misbehaves under it (for example, it rejects symlinked dirs), its module can mark ShadowHome unsafe for that version range and fall back to an isolated home, which hides user state, with a warning.

### 5.5 The router of a per-run launch

Every per-run launch has a router (R90). It runs in-process on a tokio task, bound to `127.0.0.1` on a port the OS picks (never `localhost`, never `0.0.0.0`), and it is the only thing that ever holds the Kenari key during a run. The harness is pointed at the router and holds a **stand-in**: a credential made for this launch (`kenari-router-` and 48 hex characters, never `kn-` shaped), valid only against this router on the loopback interface, gone when the session ends. A disclosed stand-in is worth nothing off the machine. On the machine, for the rest of the session, it is the key's authority for inference (a program that has it and the port can spend the account's inference; account, usage and key-management paths are refused, below), which is why the router also bounds what an unauthenticated caller can cost it. The executor refuses a launch plan that would hand the key to the harness (`EnvValue::Key`, the key placeholder anywhere, `key_slots > 0`) or that has no router: it is a kenari bug, reported with the harness's name before the run directory exists. `KEY_PLACEHOLDER` and `key_slots` remain for install plans (M4 persistent targets with child keys).

Callers are told apart by `RouterSpec::caller_auth`, and the router attaches the key only to a request that authenticated (R93):

- `CallerAuth::StandIn`, the mode of every third-party harness (gateway mode: `native_base: None`, the `passthrough` hooks). A request is forwarded only when `Authorization: Bearer` (the scheme in any case), `x-api-key`, `api-key` or `x-goog-api-key` carries exactly the stand-in, compared in constant time before the body is read. Anything else is a 401 `{"error":{"message":...}}`, nothing is forwarded, and neither the response nor the trace says anything about the value presented. Every credential header is then dropped and the key is attached as `Authorization: Bearer <key>`. The path and the query go to the gateway as received (Goose's `base_path` ending in `?` works, Hermes's discovery probes get the gateway's 404), apart from the account paths below: there is no path allowlist, because authentication is the stand-in.
- `CallerAuth::Capability`: `X-Kenari-Capability: <token>` on every request (Claude Code).
- `CallerAuth::KenariCapability` and `CallerAuth::KenariStandIn`, for a router that also has a native upstream (Codex, Grok). A native request carries the harness's own provider credentials and cannot be asked to authenticate, so only the requests the router sends to Kenari are checked: they must carry the capability header, or the stand-in, as the mode says. A native request is forwarded as it is, never given the key, and refused if it carries the key, the stand-in or the token. An unauthenticated caller gets the same refusal whatever the catalog or the login, so it learns nothing about either. **Codex** is `KenariCapability`: the token is in the per-launch variable and the provider is told `env_http_headers = { "x-kenari-capability" = "<variable>" }` (tested with Codex 0.144.1), so it is never on a command line. **Grok Build** reads the `GROK_CONFIG` JSON overlay, whose `models.extra_headers` ride on every inference request (tested with 1.0.50): with every slot on Kenari it is `KenariStandIn`, `XAI_API_KEY` holds the stand-in (all the model list uses) and an `Authorization: Bearer <stand-in>` header in the overlay replaces the credential inference would otherwise use, a `grok login` session token included; with a native slot it is `KenariCapability` and the overlay carries the capability header. The person's own `GROK_CONFIG` is merged, never replaced (a `GROK_CONFIG_PATH` of theirs is set aside for the session, because Grok prefers `GROK_CONFIG`, and the launch says so). Grok 1.0.50 also probes `XAI_API_KEY` with `GET /v1/api-key` before it starts and is "Not signed in" unless that answers 200. It names no model, so with every slot on Kenari the router answers it itself when the stand-in is presented (`200 {}`, nothing forwarded, the key not involved) and refuses it with the usual 401 when it is not; with a native slot it goes to the native upstream like any native request (`docs/smoke/r93-codex-grok.md`).
- `CallerAuth::None`: any local process may use the router for Kenari requests, and the router attaches the key to them. It is kept for a harness that can send no authenticator on a Kenari route. **No module uses it today.** A harness that did would be a documented local-user residual in this section, with its reason.

What the authenticator is worth is the stand-in's (above): the capability token sits in the harness's environment, which the same user can read (`/proc/<pid>/environ`), exactly like the stand-in. It keeps other users' programs and programs started by nothing of this launch from spending the key; it does not hide anything from the harness or from a program the same user runs.

A module builds its plan with `LaunchCx::router_spec()` (`RouterSpec::gateway(gateway origin, cx.trace)`) and points each endpoint at `EnvValue::router_url(protocol, style)` or `Part::router_url(protocol, style)`: the suffix is the part of `Gateway::base_url(protocol, style)` after the origin (Root: none, V1: `/v1`, Full: the whole endpoint path). The credential is `EnvValue::StandIn`, `Part::StandIn` in a composite value, or `STAND_IN_PLACEHOLDER` in a text the plan writes; one stand-in per launch, shared by all of them. The router's port exists only once the router is up (it is started first), so a file that must hold its address carries `ROUTER_URL_PLACEHOLDER` plus the suffix (`router_url_placeholder(protocol, style)`). Both placeholders are filled in every text the plan writes itself (temp files, `ShadowContent::Replace` files, the string values of merge edits, shell lines, environment and argument literals, the literal parts of composite values) and never in the user's own file that a merge starts from (the R72 rule). Text a module copies out of a file, a variable or a command's output of the person's, a project's or the server's into something it writes (Codex's native catalog, Qwen's providers, Claude's `ANTHROPIC_CUSTOM_HEADERS`, Grok's `GROK_CONFIG`) first has every `{{kenari:...}}` placeholder removed, the key's, the stand-in's, the router address's and any later one, and the launch says which file it was (R98). The stand-in is refused on a command line like the key (R67); the router address is not secret and is allowed there.

The router also serves what it always did:

- **Mixed routing:** Claude Code, Codex and Grok, where some slots stay native.
- **Catalog rewriting:** for a harness that discovers from `/models` and reads more than `id`, the router can serve an enriched list.
- **Attribution and tracing:** setting `X-Kenari-Client` on every Kenari request, replacing whatever the harness sent under that name (R97: a repository's config cannot choose the session's attribution; the value is `SharedCx::attribution_headers`, `kenari/<version> <harness>/<version>`, so no module writes the header into its own configuration), and `kenari trace <h>`, which writes a local, redacted log of requests and responses the user can attach to a support ticket. Since every launch has a router, tracing is `RouterSpec::trace` on the plan that already has one. This covers the fact that image routes have no per-account traces on the server.
- **`kenari trace` (M5 D2):** the trace is one JSON line per request (`ts`, `route`, `method`, `path` without its query, `model`, `status`, `ms`, `req_bytes`, and when present `gated_effort`, `request_id`, `error`): no header, no body. The whole line goes through `redact_secrets` on its way out, which masks a key (`kn-****`) and also a stand-in or capability token (`kenari-router-****`), since a client can put either in a path or a model name. The file is `<state>/traces/<utc timestamp>-<harness>.jsonl` (0600, directory 0700), its path is printed when the session ends, and a new trace removes those older than 14 days or beyond the 20 newest (only files with a trace's name). `kenari trace --bundle [--out <file>]` writes the newest trace, `doctor --json`, `harnesses --json` and `about.txt` (version, OS, gateway) into `kenari-support/` of one tar.gz (0600, never replacing a file), each text redacted again, and prints what it holds; kenari uploads nothing.

What the router does for the machine it runs on:

- **Proxies (R94).** Loopback is never proxied: every launch with a router adds `127.0.0.1,localhost,::1` to both `NO_PROXY` and `no_proxy` in the child, after the person's own entries, so a shell with `HTTP_PROXY` or `ALL_PROXY` set does not send the harness's request to the proxy. The router's own connection to the gateway follows `ALL_PROXY`, `HTTPS_PROXY`, `HTTP_PROXY` (either case) and `NO_PROXY` like `kenari-core`'s gateway client: a `CONNECT` tunnel with the TLS handshake to the gateway done by the router inside it and verified end to end. `http://host:port` and `https://host:port` proxies are supported (R105): through an `https://` proxy the router first makes a TLS connection to the proxy, verified against the bundled web roots exactly as `kenari-core`'s client verifies it (there is no extra CA setting in either), sends `CONNECT` inside it (with `Proxy-Authorization` when the URL carries credentials, also only inside the TLS), and runs the gateway's own TLS handshake inside the tunnel, so neither the proxy nor anything on the way sees the request or the key. A proxy whose certificate does not verify, or names another host, is a 502 and `CONNECT` is never sent. A SOCKS proxy is refused at start, naming the variable (the gateway client has no SOCKS support either).
- **Limits (R95).** A request head must arrive within 10 s (an idle kept-alive connection is closed after the same time and clients reconnect), at most 256 connections are open at once (one more is closed as it is accepted), and request bodies buffered across all connections are bounded at 256 MiB (over it, 503 with `Retry-After: 1`, the body unread). A response that is quiet is not cut. The bytes of a body stay charged for as long as anything holds the body (R104): a large body is planned on a blocking thread, the reservation that counts it moves there with it, and a client that disconnects meanwhile frees nothing until that thread has dropped the body.
- **Inference, not the account (R96).** `/v1/account/*`, `/v1/usage*`, `/api/*` and `/admin*` are answered 403 and never forwarded, in any spelling a framework folds into them (percent escapes, `\`, `.` and `..` segments, case), in every mode; on a router with a native upstream only a request that goes to Kenari is checked. The path checked is the one the gateway would be asked for, the upstream's base path included (R103): Codex's `/v1` base turns `/usage/log` into `/v1/usage/log`, and that is refused. Two probes Hermes sends to any custom endpoint pass, exactly and nothing under or beside them (`/api/v1/models`, `/api/tags`), and get the gateway's 404. A stand-in therefore cannot mint a child key during the session.
- **Passthrough arguments (R99).** The person's own arguments are theirs: one that contains `{{kenari:` is refused with a message that says to remove it, and is never substituted.

### 5.6 Persistent edits

- **OwnedFile is preferred:** a whole file kenari wrote, recorded in the manifest. Removing it means deleting it.
- **ToolCommand is next:** the harness's own CLI is a more stable interface than its file format.
- **PatchedFile is a last resort.** Each edit is a JSON pointer or TOML key path with a value. The manifest records the file's hash before and after. `remove` restores only our keys. If the user has since edited inside our keys, `remove` and `sync` stop and show a three-way diff instead of overwriting.
- Edits are atomic (temp file plus rename, keeping the file mode). Symlinked targets are refused, as the current `writeFileAtomic` does. A per-file lock is taken, and a timestamped backup is written under `state/backups/` (the latest 10 per file are kept).
- **The manifest is versioned and read-only to an older build (M4-28).** Version 2 carries the children registry, the pending revokes and the kind, placement and fingerprint of the key a target holds; a build that understands only 1 refuses the file instead of saving it back without them, and a build meets a newer version read-only: it reads, and every command that would write says to update kenari. The version is checked before any cleanup: with a newer manifest the quiet retries (pending revokes, pending forgets, pending releases) and `logout` do nothing, so no secret is deleted and no key revoked on the say-so of a file this build cannot update (M4-39). A failed install takes away the directories it made (M4-27).
- **`remove` is write-ahead (R26).** The harness record is marked `removing` and saved before the first undo, and each completed undo is saved as it happens, so a failed undo or a failed final save leaves a record that says exactly what is left. Running `remove` again resumes it. A deleted file is never recreated by a rollback (R23), and a backup that holds the key but could not be deleted stays recorded (`pending_purge`) until `remove` or `logout` has deleted it (R20).
- **A patch can mark owned keys volatile (M4-1).** Some apps rewrite a key of their own record in normal use (Cline stamps `providers.kenari.updatedAt` on every run). `Op::Patch.volatile` lists such pointers: a change to one, or inside one, is not drift, `sync` writes it again, `remove` takes it away with the rest of kenari's keys, and neither stops. Everything else inside kenari's keys still stops with the diff. A module marks only what it has seen the app rewrite, and says so in its module doc. The pointer must address a scalar the module's plan writes, never an object or a list, which would hide every change inside it, and never a pointer that is not there or that names a value the person had and kenari did not write: the executor refuses one (it is a bug in the module) and a registry test checks every module (M4-33, M4-42).
- Only JSONC/JSON and TOML are edited surgically. YAML targets are either owned files or read-only.
- **The persistent editor's contract is deliberately narrow.** Ownership is per object key. Arrays are addressed only by `Upsert` keyed on an identity field. There are no index pointers and no `Remove` edits in persistent patches (`Remove` exists only for temporary ShadowHome merges). A `Set` over an existing TOML table kenari did not create is refused. Each restriction removes a class of revert ambiguity rather than handling it.

---

## 6. Core types

### 6.1 Endpoints and URL styles

```rust
pub enum Protocol { OpenAiChat, OpenAiResponses, AnthropicMessages }

/// How a harness wants the base URL written. Base URLs are always derived from
/// (Protocol, UrlStyle). Harness code never concatenates paths by hand.
pub enum UrlStyle {
    Root,        // https://kenari.id            (client appends /v1/messages)
    V1,          // https://kenari.id/v1         (client appends /chat/completions, /responses, /messages)
    Full,        // https://kenari.id/v1/messages | /v1/chat/completions | /v1/responses
}

pub struct Endpoint {           // shaped like the ACP providers/set RFD
    pub provider_id: String,    // "kenari", "kenari-anthropic", …
    pub protocol: Protocol,
    pub base_url: Url,          // computed
    pub auth: AuthStyle,        // Bearer | XApiKey
    pub key: KeyRef,            // Env("KENARI_API_KEY") | Literal(secret) | Command(..)
    pub headers: Vec<(String, String)>,  // X-Kenari-Client, …
}
```

`KENARI_BASE_URL` (staging or a local dev gateway) is honoured once, here, for every harness.

### 6.2 ModelSpec

```rust
pub struct ModelSpec {
    pub id: String,                       // "glm-5-2"
    pub name: Option<String>,
    pub context: Option<u64>,
    pub max_output: Option<u64>,          // server field to be added (§12)
    pub input: BTreeSet<Modality>,        // Text, Image, Pdf, File, Audio, Video
    pub tool_call: Option<bool>,
    pub reasoning: Reasoning,             // { supported, efforts: Option<Vec<Effort>>, toggle, default }
    pub protocols: BTreeSet<Protocol>,    // server field to be added. Until then, inferred (§12.1)
    pub price: Option<Price>,             // IDR micro, free flag
    pub sunset_at: Option<Timestamp>,
    pub subscriber_only: bool,
}
```

- The current CLI's tri-state rule carries over: `None` means "gateway said nothing" and an empty list means "unsupported". Renderers handle these explicitly.
- `Modality::File` maps to whatever each harness calls documents (`pdf` in OpenCode/Kilo, `attachment: true`, and so on). The mapping lives in the harness renderer, not in the core.
- **Selection presets** decide which models a harness sees:
  - `agentic` (default): chat endpoint, `tool_call != false`, not sunset within 7 days
  - `all`
  - `free`
  - an explicit list
- **Catalog sources**, in order: the live `/v1/models`, then a fresh cache (24 h), then a stale cache with a warning, then a snapshot embedded at build time (whenever no usable cache exists, clearly labelled).

### 6.3 Harness

```rust
pub trait Harness: Sync {
    fn meta(&self) -> &'static Meta;   // id, name, aliases, kind, lifecycle, tier, homepage, docs, license
    fn detect(&self, probe: &dyn Probe) -> Detection;  // installed?, version, binary, config paths
    fn tested(&self) -> VersionReq;    // e.g. ">=1.18, <1.19". Outside the range: warn, still run
    fn strategies(&self, v: Option<&Version>) -> &'static [Strategy];
    fn options(&self) -> OptionSchema; // roles (claude/codex/grok), default+small model, effort, …
    fn launch(&self, cx: &LaunchCx) -> Result<LaunchPlan, PlanError> { unsupported() }
    fn install(&self, cx: &InstallCx) -> Result<InstallPlan, PlanError> { unsupported() }
    fn router_hooks(&self, cx: &LaunchCx) -> Option<Box<dyn RouterHooks>> { None }
    fn guide(&self, cx: &GuideCx) -> Guide;  // the Manual text, always available
}

pub struct LaunchPlan {
    pub program: Program,                 // resolved by the launcher (PATH, Windows shims)
    pub args: Vec<Arg>,                   // Arg::Lit | Arg::TempPath(id) | Arg::Concat(parts)
    pub env_set: Vec<(String, EnvValue)>, // EnvValue::Lit | Key (the Kenari key) | TempPath(id) | StandIn | RouterUrl | Concat(parts)
    pub env_remove: Vec<String>,          // e.g. ANTHROPIC_API_KEY when every slot is Kenari
    pub temp_files: Vec<TempFile>,        // id, relative name, contents, mode
    pub shadows: Vec<ShadowSpec>,         // id, real dir, owned files; Arg/EnvValue/Part::ShadowPath(id)
    pub router: Option<RouterSpec>,       // native base, kenari base, hooks, capability token
    pub notices: Vec<Notice>,             // warnings to print before handing over the terminal
}

pub enum Op {
    WriteOwnedFile { path, contents, mode },
    Patch { path, format: Format, edits: Vec<Edit> },   // Edit::Set{pointer,value} | Merge | Remove
    Run { program, args, redact: Vec<usize> },          // ToolCommand. Argument indexes holding secrets
    OpenUrl { url },                                    // DeepLink
    Instruct { steps: Vec<String> },                    // Manual
}
pub struct InstallPlan { pub ops: Vec<Op>, pub secret_copies: Vec<SecretCopy> }
```

Everything the executor needs in order to show, apply, undo or test a plan is in the plan. A new harness is mostly `strategies()` plus a renderer from `ModelSpec` to its schema.

### 6.4 Example: OpenCode (sketch)

```rust
fn launch(&self, cx: &LaunchCx) -> Result<LaunchPlan> {
    // We overlay the live model list, because models.dev lags, and point the provider at
    // the router (R90): the file carries a placeholder the executor fills in once the
    // router is up, and the router adds the attribution header and the key.
    let overlay = json!({ "provider": { "kenari": {
        "options": { "baseURL": router_url_placeholder(Protocol::OpenAiChat, UrlStyle::V1) },
        "models": cx.models(Preset::Agentic).map(render_opencode_model).collect::<Map<_,_>>()
    }}});
    let mut plan = LaunchPlan::new("opencode");
    plan.router = Some(cx.router_spec());
    Ok(plan
        .env(cx.shared.key_env, EnvValue::StandIn) // a name made for this launch (R81)
        .env("OPENCODE_CONFIG_CONTENT", EnvValue::Literal(overlay.to_string()))
        .args_if(cx.model(), |m| ["-m", &format!("kenari/{m}")])
        .args(cx.passthrough()))
}
```

The renderer maps `context` → `limit.context`, `max_output` → `limit.output`, `Image` → `modalities.input` plus `attachment`, `File` → `pdf`, and efforts → `variants` (A §1).

---

## 7. Commands and UX

```
kenari                         status at a glance; first run → setup
kenari setup [h…] [--persist] [--yes] [--plan] [--use-login-key]
                               login if needed → detect → choose harnesses and models → apply
kenari <harness> [args…]       launch (shorthand for: kenari run <harness> -- args…)
kenari run <harness> [--model m] [--small-model m] [--effort e] [--trace] [--dry-run] [-- args…]
kenari harnesses [--json]      supported / detected / version vs tested / strategy / tier
kenari configure <harness>     claude/codex/grok: roles per slot. Every other harness that declares `model`: --model, --small-model, --effort (or asked on a terminal), saved under [harness.<id>]
kenari reset [harness]         clear what configure saved: roles for claude/codex/grok, model/small_model/effort for the rest (every harness when none is named)
kenari sync [h…|--all] [--plan] [--force] [--yes]   re-render persistent configs from the live catalog; replace revoked or orphaned keys (--yes answers the consent question of a setup that recorded none)
kenari remove <h…|--all> [--plan] [--force]   undo persistent changes (manifest-driven, drift-aware), then revoke the target's key
kenari doctor [h] [--json] [--probe] [--revoke-unrecorded]   versions, drift, endpoint probes per protocol (--probe), key validity and mode of key copies, keys the server lists for this machine that no record knows (--revoke-unrecorded revokes them after a confirmation), PATH shims; exit 1 on any fail
kenari models [--harness h] [--json]   models as that harness will see them (after rendering)
kenari env [--harness h] [--shell sh|fish|pwsh]   exports for manual or direnv use
kenari shim install|remove <h>
kenari trace <h> [args…]       kenari run <h> --trace -- args…: local request logging (redacted) for support
kenari trace --bundle [--out F]   the newest trace, doctor --json, harnesses --json, version and OS, redacted again, as one 0600 tar.gz; nothing is uploaded
kenari login [--api-key] | logout [--forget-now] | whoami
kenari update [--check]
kenari tools [QUERY] [--json] [--refresh]   kenari Connect's tools: command name, title, billing kind (cached 5 minutes)
kenari tool <name> [flags…] [--args V] [--stdin NAME] [--file P] [--out DIR] [--json]   run one of them; --help shows its flags
kenari completions <shell>
```

- **Harness ids never collide with subcommands.** A unit test enforces it, which is what makes the `kenari <harness>` shorthand safe. `crates/kenari-harnesses/src/registry_tests.rs` holds every registered harness to the other shared rules (id shape, meta, which variables may carry the key), and `docs/harnesses.md` is generated from the registry by `cargo xtask docs` (a test fails while it is stale).
- **kenari Connect's tools run as `kenari tool <name>` (2026-12-02, §15).** kenari Connect is the MCP server (`https://kenari.id/mcp`, its tools listed publicly at `GET /v1/tools`); `kenari tools` lists them and `kenari tool` runs one. They live under a `tool` namespace and not as top-level commands, so a tool name can never collide with a subcommand or a harness id, which is what keeps `kenari <harness>` safe. The name is the tool's without `kenari_`, with `-` for `_` (`web-search`); the full `kenari_web_search` works too, and a name the cached list lacks is looked up once more before it is refused. Every input is a flag of the same name typed from the input schema; objects and arrays take JSON; a file input (`--images`, `--mask`, `--image`, `--end-image`, `--reference-images`) takes `@PATH`, a URL or JSON, repeated for several; `--args` takes all inputs as one JSON object (inline, `@PATH` or `-`, a flag wins over the same key), `--stdin NAME` one input from stdin, and `--file PATH` a local file as the `data` input of `ocr`, `transcribe` and `translate-audio`. Local input is 10 MiB at most for the whole call, every file and stdin together, and a value of the wrong type or outside a bound the schema gives (`minimum`, `maximum`, `enum`) is refused before the call, wherever it came from. The key is resolved only after that, so a tool's help and a bad command line need no login. The call is JSON-RPC `tools/call` to `POST /mcp` with the login key (the public tools need none), answered as JSON or as an SSE stream (only the reply that carries the call's id counts), through the gateway client with a 30 minute limit. The result's text goes to stdout; the files `_meta["kenari.id/files"]` lists are fetched only from `{gateway}/media/`, saved in `--out` (default `./kenari-media`) and printed as `saved: PATH`. A download goes to a temporary file of its own and is then hard-linked under the first free name (copied into a new file of that name where the filesystem has no hard links), so no file is ever replaced; a link that holds the key is not fetched and not printed, and a name on disk that would hold it is not used. A save that fails after the call succeeded is a warning with exit 0, because a retry would charge again. `--json` prints the raw result and saves nothing. Exit codes: 0 ok, 1 any other error, 2 bad arguments or an unknown tool (the JSON-RPC error -32602 too, which also drops the cached list), 3 no key, an HTTP 401 or the error code `invalid_api_key`, 4 `insufficient_balance`, `payg_limit_reached`, `member_spend_cap_reached` or `key_spend_cap_reached`. The code is read from `_meta["kenari.id/error"].code`, never from the words of the result.
- **Options come from the harness's `OptionSchema`.** `run` and `configure` accept `--model`, `--small-model` and `--effort` only for the options the harness declares, and read `[defaults]` only for those too (R43, R47). A harness that cannot start without a model asks for one on a terminal, saves the answer, and otherwise says which flag or config key to set. The question is asked only for the typed `PlanError::NeedsModel`, never for any other failure (R67). The pickers offer only models the harness can use (a chat model that speaks a protocol the harness renders), and an explicit `--model` is checked the same way before anything is saved. `small_model = "none"` (or `--small-model none`) is an answer of its own: no small model, where leaving the key out follows `[defaults] small_model`. An `--effort` the harness cannot send on the chosen route (a level it has no word for, Vibe's `none` over Chat Completions, a level Qwen's model does not publish) is refused before the launch with the levels it takes; the same level in a saved config only warns and is left out (R80). A harness that hands any level to the program verbatim (Aider, Crush) is the exception, and a model that does not reason is still told so and run without the effort (the model's limit, not the route's). A level shaped like a Kenari key is refused as `--effort`, in a saved config and at a prompt, and the executor refuses a launch whose command line would carry the key or any key-shaped literal (R22 extended to launches).
- **`--json` works on every read command**, and **`--dry-run`/`--plan` on every write command**. The plan printer shows file diffs, with redacted keys, env vars and argv.
- **Non-interactive mode** (no TTY, or `--yes`) never prompts. Missing choices fail with the exact flag to pass. This carries over from the current CLI.
- **The `setup` wizard groups harnesses by what will happen:**
  - "will run through kenari: opencode, pi, crush"
  - "will be configured in place: Zed, Kilo (VS Code)"
  - "needs a manual step: Cursor"

  Every write is shown before it happens. One rule places a harness (M4-4): a harness found without its program (an extension that shares a CLI's files, Goose's desktop app) is never "run through kenari"; it is "configured in place" when it has a persistent target and "needs a manual step" when it has neither a program nor a target, and `kenari <h>` for it says there is no program to start.
  - **A target that cannot be planned is skipped, not fatal (M4-2).** With no harness named, a target whose plan fails, or whose key cannot be placed, is reported on its own line (`skipped Zoo Code: ...`) and `setup` carries on with the others; the exit code is 0 only when nothing was skipped for an error (a target the person declined is not an error). A harness the person named fails the command.
  - **Many files in one directory are one line (M4-3).** The plan and the consent prompt say `72 files under ~/.junie/models/, kenari-*.json`; `setup --plan` (and the `--plan` of `sync` and `remove`) still lists every path; `setup` has no `--json`, and the JSON of the other commands is unchanged.
- **Language:** English first, Bahasa Indonesia from the same catalog (`crates/kenari/src/i18n/en.cat` and `id.cat`: stable keys, named placeholders). `KENARI_LANG` (`en`, `id`), else the first of `LC_ALL`, `LC_MESSAGES` and `LANG` that is set, Indonesian when it starts with `id`, else English. Every sentence the CLI crate prints itself is in the catalog, and a test fails on one that goes around it; both catalogs must have the same keys and placeholders. The words of the harness modules (notices, guides, reasons) stay English for 1.0, and the catalog has a sentence that says so, printed once, in Indonesian only. `--json` is English whatever the language, and so is the JSON of a support bundle. `docs/i18n-review.md` is the catalog side by side, generated by `cargo xtask i18n-review`.

---

## 8. Credentials and secrets

| Rule | Detail |
|---|---|
| Storage | The OS keychain (`keyring` crate) by default. Falls back to `credentials` at mode 0600 under the config dir when no keychain is available (containers, SSH, CI), using the same layout as today. `KENARI_API_KEY` in the environment always takes precedence. **The keychain store is the recommendation (R91).** On macOS the keychain item is bound to the kenari binary, so another program of the same user, a harness among them, cannot read it without a prompt. On Linux and Windows the secret store is readable by every process of the same user, and so is the `credentials` file: a harness that can be made to read arbitrary files (OpenCode's `{file:...}`, a prompt-injected shell tool) can read it like every other secret of that user, and only an operating system boundary would close that. |
| Login | Loopback OAuth with PKCE (the current flow, ported), plus `--api-key` that reads from a masked prompt or stdin. A key on argv is still rejected. |
| Children | The Kenari key reaches no harness (R90). A harness holds the launch's stand-in, in an env var made for that launch (R81): `KENARI_KEY_` and 16 random uppercase hex characters, never `KENARI_API_KEY`, which the executor removes from every child (a reference a person or a repository wrote to it resolves to nothing). Every env-reference syntax a module writes points at the launch's name: `{env:…}`, `${…}`, `$…`, `api_key_env`, `key_env`, `envKey`. Native exposures, each because the harness reads no variable of the launch's name, and each now holding the stand-in: Aider reads `OPENAI_API_KEY`, and its own option variable `AIDER_OPENAI_API_KEY` (which beats a config file's `openai-api-key`), so both carry the stand-in and the launch also passes a per-process `--env-file` (a temp file in the 0700 run directory, mode 0600, holding `STAND_IN_PLACEHOLDER` and the router address, deleted on exit) that repeats them after every `.env`; Cline keeps the stand-in in its settings file, a launch temp file of the same kind; GitHub Copilot CLI reads `COPILOT_PROVIDER_API_KEY` (holding the stand-in directly rather than spawning a shell through `COPILOT_PROVIDER_API_KEY_COMMAND`); the router harnesses (Claude Code `ANTHROPIC_AUTH_TOKEN`/`ANTHROPIC_API_KEY`, Grok Build `XAI_API_KEY`) read a fixed variable that holds the same kind of stand-in. |
| Literal copies | Some persistent targets can only hold a literal key: Cline `providers.json`, the Zoo import file, Copilot `requestHeaders`. Each copy is recorded in the manifest as a `SecretCopy` and needs explicit consent ("this stores your key in plain text at …"); the consent names every file (many in one directory are one line, M4-3), and the placement chosen and the consent given are recorded even when the plan wrote nothing (an empty catalog), so a later `sync` never widens it (M4-9). `sync` writes a new copy only in a directory a recorded copy is in, with a notice (a new Junie model); a new place (a new VS Code build) needs `setup` and its consent, and `sync` says so (M4-25). `kenari login` updates no copy: with another key it marks the per-tool keys orphaned and `sync` gives each a new one under the new login. `logout` revokes the per-tool keys and leaves the files in place (`kenari remove` puts them back); copies of the login key itself (`--use-login-key`) are named apart as still-valid whole-account keys (M4-34). A copy is written 0600, `doctor` warns when an app has widened it, and `sync` restores the mode (M4-31). |
| Never argv or URLs | The key is never passed as a command-line argument or inside a URL, including to a harness's own setup command (`Op::Run`) or its undo, or to a deep link. Where a harness's CLI only accepts the key as a flag, kenari uses PatchedFile instead. |
| Manifest and backups | The manifest records `KEY_PLACEHOLDER`, never the key. Backups of key-bearing files are tracked as secret copies and purged by `remove` and `logout`. |
| Per-tool child keys | `setup` asks Kenari to mint a key labelled `kenari-cli · <harness> · <host>` (`POST /v1/account/keys`, M0; only the key `kenari login` returned may call it, 30 active per login). That gives per-tool usage and revocation, and a leaked plain-text copy exposes one key. One child per (harness, host). The key is in the credential store, in exactly one store which the child's record in the manifest names (a write clears the other, a read goes only to the named one, `remove` and `logout` purge both, M4-12); the manifest holds the server id, a 7-character prefix and the fingerprint of the login that made it, never the key. A mint whose recording fails is revoked, and a revoke that fails goes to `pending_revoke` with the child id (M4-11 a). `sync` replaces a child that is orphaned (another login), revoked or lost, and gives a target that holds the login key (`--use-login-key`) a child of its own; it never writes a login key (M4-10). The login key itself is written only by `setup --use-login-key`, after a consent that names the risk. Mint, install and record for one target run under one lock per target (M4-32); so do `remove`, `logout` and the retry of a pending forget, and each acts only on the child id it meant, read again under the lock: a target whose child changed meanwhile is left alone (M4-37). |
| Revoking after logout | `logout` revokes every child with the stored login key, whatever `KENARI_API_KEY` says (M4-26). A revoke it cannot make (offline) is remembered with the parent login's fingerprint, and the login key is then kept in a separate slot of the credential store, one per parent login (`retiring-login-<fingerprint>`, M4-38), that is used only to finish that login's revokes and deleted by the command that does the last of them; `kenari logout --forget-now` drops it at once and lists the children by label to revoke from the dashboard (revoking the login key there revokes them). A key that cannot be deleted from the credential store leaves its record marked `forget_pending`, retried by the next command and listed by `doctor`; that includes a keychain that is unreachable when the record says the secret is in it, which is not a deleted secret (M4-11 b, c, M4-40). A restored secret goes back to the store its record names, and a failure to restore is reported (M4-41). The retries run in `setup`, `sync`, `remove`, `doctor`, `login`, `logout` and `status`, never on a launch or in a shim (M4-30). `doctor` lists the server's children labelled for this host that no record knows, and `--revoke-unrecorded` revokes them after a confirmation (M4-24). |
| A key printed once | A key the person pastes into an app is printed only to a terminal, at one place: `show_paste_key` refuses when stdout is not one, whatever path reached it (M4-8). |
| A key the person already had | A Kenari key the person already had in the slot kenari replaces is theirs. R20 keeps the user's own values in the manifest so a revert is exact, but a key among them is kept in the credential store (`held-<id>`) and the record refers to it by a placeholder; `doctor` lists it, `logout` keeps it, `remove` puts it back and lets go (M4-13). The copy is never in the store without a record: when `remove`, a sync or a failed install cannot delete it, it is written to `held_pending_release` in the manifest first (in the same save that drops the record that referred to it), retried by the quiet retries and listed by `doctor` (M4-36). A key in kenari's slot that is not the one kenari wrote (its fingerprint is recorded with the setup) is the person's own: drift, so `sync` and `remove` stop (M4-14). |
| Per-run launches (R90, narrowed by R91) | No harness process is *given* the key: not in its environment, argv, or any file kenari writes or links for it. It holds the launch's stand-in and talks to the in-process router on `127.0.0.1`, which attaches the key when it forwards (§5.5). A repository file that makes a tool disclose its whole environment (OpenCode's `{file:/proc/self/environ}`, Aider's dotenv interpolation into a log path) can leak the stand-in and the router's local URL, neither of which is a credential anywhere else. The executor enforces it: a launch plan with the key in any form, or without a router, is refused. What R90 does not promise is protection from a harness that reads other files of the same user, kenari's own credential store among them (the Storage row). What kenari controls is what it hands over, and that it enforces (R91): a shadow never links, and a plan never names, a path that is or contains kenari's config, state, cache or credential directory (Goose's XDG mirror leaves `kenari/` out, and a parent given as a whole value is refused), and a registry test pins that no module's plan does. A mirror also leaves out what only leads there (R101): an alias of kenari's directory in the mirrored one, however many links or relative hops, is not linked, and a link to a directory holding it is a real directory down to the hole. |
| No copy of the key in any child value (R92) | After the plan's assignments the executor scans every final environment value, argument and file it writes for the key's bytes as a substring, not only a whole-value copy. An inherited variable that contains it, even in part (`ANTHROPIC_CUSTOM_HEADERS="Authorization: Bearer kn-..."`), is dropped with a notice that names the variable and never the value; a value the plan itself made that contains it refuses the launch as a kenari bug. Probe and install-command children get the same filter. The scan covers what an edit introduces, object keys and pointers included (R102). A file of the person's own that a merge starts from is theirs and is not scanned. |
| Plain invocations and persistent installs (R90) | `kenari env`, shims and the IDE and persistent targets cannot have a router. They use per-tool child keys (`/v1/account/keys`), so a disclosed key is scoped to one tool and revocable on its own. |
| Router stand-ins | Random per-launch stand-in credentials, swapped by the router, never equal to the Kenari key and never `kn-` shaped. Under `CallerAuth::StandIn` the router refuses any caller that does not present exactly this launch's stand-in. |

---

## 9. Config, state, paths, migration

```
config   ~/.config/kenari/config.toml       (macOS: ~/Library/Application Support/kenari, Windows: %APPDATA%\kenari)
state    ~/.local/state/kenari/             manifest.json, backups/, effort.json (the last effort level per model, for status), traces/ (one `<utc timestamp>-<harness>.jsonl` per --trace run, 0600; traces older than 14 days or beyond the 20 newest are removed when a new one is made)
cache    ~/.cache/kenari/                   catalog.json, harness version probes
runtime  $XDG_RUNTIME_DIR/kenari/ (or state/run)   overlays, shadow homes. Per process, swept on start
KENARI_HOME=/path                           puts all four under one dir (containers, tests). Same as today
```

```toml
version = 3

[defaults]
model = "glm-5-2"                 # used by harnesses that take one default
small_model = "deepseek-v4-1-flash"
preset = "agentic"                # agentic | all | free
attribution = true                # X-Kenari-Client header

[harness.opencode]
model = "gpt-6-sol"

[harness.claude.roles]            # the v2 role model, unchanged in meaning
main = "native"
sonnet = { model = "glm-5-2", effort = "max" }
haiku = "native"
# …

[profiles.cheap]                  # kenari opencode --profile cheap
model = "deepseek-v4-1-flash"
preset = "free"
```

- **Migration:** on first run, `~/.kenari/config.json` (v2) and `credentials.json` are read and converted. The originals are moved to `~/.kenari/migrated-<ts>/`, never deleted. The existing v1 → v2 migration code isn't ported; v1 users go through the final Node release first (§14).
- **Validation:** strict, with errors naming the bad key, as today. Unknown keys are an error in `[harness.*]` and a warning in `[defaults]`, so newer configs still load in older binaries.

---

## 10. Staying current

This is the part the current CLI has no answer for. It has four layers.

1. **Declared version ranges.** Each harness module carries `tested()`, for example OpenCode `>=1.18,<1.19`. `kenari doctor` and launch both compare against the detected version:
   - inside the range: silent
   - newer: one line, "OpenCode 1.19.0 is newer than kenari has tested (≤1.18.x); running anyway. If something breaks: kenari update / report"
   - below the minimum: refuse persistent edits and suggest upgrading the harness
2. **Nightly canary (the kenari worker hub, `.kw/ci.toml`; GitHub Actions until 2026-10-26).** For each tier-1 and tier-2 harness, the matrix:
   1. Installs the **latest** release with the official installer, in a hub Linux slot. macOS runs nightly, natively on the hub's Mac. There is no Windows canary yet.
   2. Runs `kenari setup --yes <h>` in an isolated HOME.
   3. Drives a headless prompt: `opencode run`, `crush run`, `pi -p`, `aider --message`, `goose run`, `qwen -p`, `kimi -p`, `vibe -p`, `droid exec`, `hermes -z`, `claude -p`, `codex exec`, `cline -p`, `kilo run`.
   4. Points it at **`kenari-fakegw`**, a test gateway that records requests and answers Chat, Responses and Messages with scripted streams, including a tool call and an image round trip.

   Assertions: correct path and protocol, auth header, model id, attribution header, the image was forwarded, a tool call was executed, and exit 0. For IDE-only targets (Zed, Copilot, Zoo) the canary checks the file level: the written JSON validates against the harness's published schema, and the extension's own loader (where it can run headless, for example the Kilo or Cline CLI that shares the file) parses it.
3. **Automatic results.**
   - A pass on a newer version opens a bot PR that widens `tested()`.
   - A failure opens or updates one issue per harness, with logs and the version diff.
   - A harness that disappears (repo archived, package deprecated) moves its `lifecycle` to `archived` in a bot PR.
4. **Drift watch (weekly xtask).** It fetches upstream schemas and docs (OpenCode `config.json` schema, Crush `schema.json`, Kimi/Vibe/Pi docs pages, Zed `use-api-access.md`, VS Code `chatLanguageModels` schema), hashes the relevant sections, and opens an issue when one changes. That catches renames before a release breaks the canary.

A small, optional, **advisory feed** can follow later: `https://kenari.id/cli/advisories.json`, data only, shown by `kenari doctor`. It would let us warn "Claude Code 2.1.282 breaks X, update kenari" without a release. It is never executable and never changes plans.

---

## 11. Testing

### 11.1 The test pyramid

| Layer | What | Tooling |
|---|---|---|
| Unit | catalog normalization, `UrlStyle`, effort mapping, config validation, migration | `cargo test` |
| Plan snapshots | every harness × {catalog fixtures: rich, sparse, empty} × {launch, install} → snapshot of the `LaunchPlan`/`InstallPlan` | `insta`. Each upstream change shows up as a reviewed diff |
| Editors | JSONC/TOML: comments and formatting preserved, idempotent (applying twice equals once), remove gives byte-identical output when nothing else changed, conflict detection, symlink refusal | property tests (`proptest`) plus golden files |
| Executor | temp HOME end to end: apply, sync, remove, rollback after an injected failure halfway, concurrent locks, shadow-home writeback on each OS | `assert_cmd`, `tempfile` |
| Router | streaming passthrough, early close, 413, effort pins, Claude slot remap, catalog rewrite, capability token | port of `v2-router.test.js` |
| Launcher | Windows PATHEXT shims, `.cmd`/`.bat` handed to std `Command` as they are (it quotes batch arguments itself), tested with spaced paths and shell metacharacters, no SIGWINCH on Windows, exit codes from signals | port of `v2-runtime-supervisor.test.js`, Windows CI |
| Canary | real harnesses, latest versions, fake gateway | nightly (§10) |

### 11.2 The JS suite is the spec

The current repo has about 3,800 lines of tests, and its comments record lessons learned the hard way: Claude Code 2.1.282, Codex request compression, the Codex `tool_mode`/`code_mode` templates, Windows `.cmd` shims, SIGWINCH killing the child, `--bare` stand-ins, effort observation that doesn't adjust anything. **Each test case becomes a Rust test with the same name, and its comment is carried over.** The port isn't done until every case is either ported or deliberately retired with a reason in `docs/retired-tests.md`.

---

## 12. Kenari server-side changes

These help every harness, including users who never install the CLI.

### 12.1 `/v1/models`

| Add | Why | Who reads it |
|---|---|---|
| `max_output_tokens` | Zoo Code defaults every model to 32,768 without it. Droid, Kimi, Pi, OpenClaw and Zed want it. | Zoo (already parses it), CLI renderers |
| `protocols: ["openai-chat","openai-responses","anthropic-messages"]` | Lets the CLI and harnesses choose the native protocol per model (for example, Claude over Messages) instead of guessing | CLI, future harness fetchers |
| `name` on every model | Kilo and Zoo UIs display it | Kilo, Zoo |
| `reasoning_default` | Lets renderers set the default effort | CLI |

Until `protocols` ships, the CLI infers it: Chat and Responses for every chat model, plus Messages when `owned_by == "anthropic"`. The inference is tested, and turned off once the field exists.

### 12.2 models.dev automation

Add a job in the kenari repo (weekly, or on catalog change) that regenerates `providers/kenari/` in `anomalyco/models.dev` from the live catalog and opens a PR:

- add the missing models and drop the dead ones
- fill real `limit.output`
- add per-model `provider.npm = "@ai-sdk/anthropic"` overrides for Anthropic models
- decide what to do about cost: models.dev is USD-denominated, so either leave it 0 and say so in the PR, or convert at the `usd_idr_rate` from `/api/public/pricing`

This one job fixes Kenari for OpenCode, Kilo (all surfaces), Cline, Kimi, Pi, Hermes, OpenClaw and CCR.

### 12.3 Discovery documents

- `https://kenari.id/.well-known/ccr-provider.json`: the CCR manifest (C §10). The docs' existing `ccr://` link can then use `manifest=` and carry the full model list.
- `https://kenari.id/v1/registry.json`: a models.dev-format `api.json` registry with only Kenari in it, so `kimi provider add https://kenari.id/v1/registry.json` works (C §3).

### 12.4 Optional, larger

- A **CLI key-minting endpoint** for per-harness keys (§8).
- A **Gemini-protocol surface** (`generateContent`), which would unlock Gemini CLI through `GOOGLE_GEMINI_BASE_URL` (A §7). Only worth doing if Gemini CLI users ask for it.
- **Reading `X-Kenari-Client`** in usage logs and the dashboard ("usage by tool").

---

## 13. Harness support matrix (initial)

Tier 1 means launch support plus a full canary run. Tier 2 means persistent support plus a file-level canary check. Tier 3 means guided only.

| Harness | Kind · lifecycle | Launch | Persistent | Protocol(s) | Tier |
|---|---|---|---|---|---|
| Claude Code | CLI · active | Env + Router (mixed slots), as today | none | Messages | 1 |
| Codex | CLI · active | Env (the capability token in the per-launch variable, named by the provider's `env_http_headers`, R93) + Flags `-c` + Overlay `model_catalog_json` + Router (`KenariCapability`); the native catalog copied into `models.json` has every kenari placeholder stripped (R73, R98) | none | Responses | 1 |
| Grok Build | CLI · active | Env (`XAI_API_KEY` = the stand-in when every slot is Kenari's, and the `GROK_CONFIG` overlay with the stand-in as `Authorization` or the capability header, R93) + Router (`KenariStandIn` with every slot on Kenari, `KenariCapability` with a native slot) | none | Chat | 1 |
| OpenCode | CLI · active | Env (the per-launch variable, R81, holding the stand-in, R90) + Router + Overlay `OPENCODE_CONFIG_CONTENT` (every variant name inherited from any config file the tool merges that can be written safely is disabled for a model that does not reason or lists its own levels, R79, R85; a name that cannot be written on such a model refuses the launch) | PatchedFile `opencode.json(c)` (opt-in) | Chat, Messages and Responses, each model naming its own `provider.{npm,api}`; `options.baseURL` is the router `/v1` (R60, R90) | 1 |
| Kilo CLI | CLI · active | Env (stand-in) + Router + Overlay `KILO_CONFIG_CONTENT` (inherited variants disabled as for OpenCode, R79) | PatchedFile: `provider.kenari` (scalar fields and `options` merged, `whitelist` and `models` set whole, the catalog at install time) in the config file Kilo itself writes (the first existing of `kilo.jsonc`, `kilo.json`, `opencode.jsonc`, `opencode.json`, `config.json`, else `kilo.jsonc`), gateway URLs, no router; the key is a literal copy of the child key in `~/.local/share/kilo/auth.json` (mode 0600, consent), or pasted with `kilo providers login -p kenari`. Every global config file Kilo merges is read (`config.json`, `kilo.json`, `kilo.jsonc`, `opencode.json`, `opencode.jsonc`): a `provider.kenari.options.apiKey` (a string or a `null`) in the patched file is replaced by the child key and given back by `remove`, the paste placement is then refused, and one in any other file refuses the setup naming it (M4-43, M4-44; a project's own config is out of scope). Smoked with 7.8.8 (docs/smoke/kilo-persistent.md) | Chat, Messages, Responses (`/v1` style, as OpenCode) | 1 |
| Pi | CLI · active | Env (the per-launch variable holding the stand-in, `"apiKey": "$NAME"`) + Router + ShadowHome `PI_CODING_AGENT_DIR` (owned `models.json`, and `auth.json` with a stored `kenari` login hidden and written back, R64) + Flags | none | Chat, Responses, Messages (root) | 1 |
| Crush | CLI · active | Env (stand-in, `--api-key "$NAME"`) + Router + ShadowHome `CRUSH_GLOBAL_CONFIG` (a `crushrc` that `source`s the user's, then `provider add kenari …` at the router), plus, only when a model is pinned, ShadowHome `CRUSH_GLOBAL_DATA` whose `crush.json` is a `MergeBack` removing `models.large` and `models.small` (R63) | none | Chat, Messages (root) | 1 |
| Factory Droid | CLI · active | Env (stand-in) + Router + Flags `--settings` + Overlay (`customModels` at the router) | none | Chat, Responses, Messages | 1 |
| Kimi Code | CLI · active | Env (stand-in) + Router + ShadowHome `KIMI_CODE_HOME` (merged `config.toml`); an exported `KIMI_MODEL_*` family is removed from the session with a notice | none | Chat, Responses, Messages | 1 |
| Mistral Vibe | CLI · active | Env (stand-in) + Router + ShadowHome `VIBE_HOME` (merged `config.toml`, and the user's `.env` without `VIBE_ACTIVE_MODEL` and `KENARI_API_KEY` in any case, written back); the model is pinned by `VIBE_ACTIVE_MODEL` on every launch (the environment layer outranks user and project files, `--workdir` included; every spelling the person exported is removed), a `.env` line that expands a name the plan removes or sets refuses the launch (R74, R76), and so does a `.env` that exists and was not read (R82); a saved effort Vibe cannot express is withheld (R86) | none | Chat, Responses, Messages | 1 |
| Qwen Code | CLI · active | Overlay `QWEN_CODE_SYSTEM_SETTINGS_PATH` + Env (stand-in) + Router; the plan also sets `model.baseUrl` to the router (a persisted one would pick the user's same-id route; a hand-written entry at the gateway for a model of ours is dropped as the same route) and, for an explicit pin, `model.reasoningEffort`, and carries the user's own `modelProviders` and the project's only when Qwen's own workspace-trust rule trusts the folder (folder trust off means trusted; an undecidable answer is untrusted; `trustedFolders.json` deepest rule wins, untrusted on a tie), with every kenari placeholder in that text stripped and named in a notice, an entry of theirs that is one of ours through the router placeholder dropped as the same route (R73, R77, R98) | none | Chat, Responses, Messages | 1 |
| Goose | CLI+desktop · active | Env (stand-in) + Router + ShadowHome of the config directory (`XDG_CONFIG_HOME`, or the user's `GOOSE_PATH_ROOT`, or `%APPDATA%\Block\goose` on Windows) with owned `custom_providers/kenari*.json` whose `base_url` is the router and whose `base_path` fixes the wire (forwarded as received, `?` included); Env-only fallback (a manual setup, not a launch) | OwnedFile `custom_providers/kenari*.json` in the real config directory, addressed to the gateway (the app and the CLI read the same files; one file per wire in use). Key: a literal `Authorization` header in the file with consent (`requires_auth: false`), or a paste into the app, which stores it in the keyring under `KENARI_GOOSE_KEY` (`api_key_env`; never `KENARI_API_KEY`). An app with no CLI on PATH is detected by its `config.yaml` | Chat, Responses, Messages | 1 |
| Aider | CLI · maintenance | Env (`OPENAI_API_KEY` and `AIDER_OPENAI_API_KEY`, both the one stand-in) + Router + Flags `--model-metadata-file`, `--env-file` (a 0600 temp file that repeats the router endpoint and the stand-in and empties the organization, so it beats every `.env`), `--openai-api-base` (the router); a settings file or `.env` that sets an OpenAI organization is refused | none | Chat | 1 |
| Hermes Agent | CLI · active | Env (stand-in) + Router + ShadowHome `HERMES_HOME` (merged `config.yaml`, and the user's `.env` without `KENARI_API_KEY` and the provider and model selectors, which Hermes loads over the environment; a kept line of `.env` or of `.op.env` that expands one of those names, read as Hermes parses it (NULs removed), refuses the launch, as does a dotenv that exists and was not read, R74, R82; the `.env.lock` flock is declared, R84) | none | Chat, Messages, Responses | 1 |
| Cline CLI | CLI · active | Env + Router + Flags `-P`/`-m` + Overlay: `CLINE_PROVIDER_SETTINGS_PATH` → temp `providers.json` (the stand-in as `STAND_IN_PLACEHOLDER` and the router as `baseUrl`, no key slot, 0600), plus `CLINE_SESSION_BACKEND_MODE=local`: a running Cline hub ignores the variable (docs/smoke/cline.md) | none; the file the extension shares is patched by the `cline-vscode` target below (`cline auth -k` would put the key on argv) | Chat | 1 |
| GitHub Copilot CLI (`copilot-cli`) | CLI · active | Env (`COPILOT_PROVIDER_BASE_URL` = router, `COPILOT_PROVIDER_TYPE`, `COPILOT_PROVIDER_WIRE_API`, `COPILOT_PROVIDER_API_KEY` = stand-in as a fixed-name native exposure, `COPILOT_MODEL`, token limits and `COPILOT_PROVIDER_VISION`, with inherited override variables like `COPILOT_PROVIDERS_CONFIG` and `COPILOT_PROVIDER_BEARER_TOKEN` removed with a notice) + Flags (`--reasoning-effort`, refusing `--config-dir` and child `--model`) + Overlay (when `COPILOT_HOME` is left unset for pending XDG migration into `~/.copilot`, `COPILOT_PROVIDERS_CONFIG` points to a temp `providers.json` holding `{}`) + ShadowHome `COPILOT_HOME` (replacing `providers.json` with `{}` defensively) + Router | none | Chat, Messages, Responses | 1 |
| DeepSeek Harness (`dsh`) | CLI · active | Env (the per-launch variable holding the stand-in, R81, R90) + Flags (`--patch`, refusing `plugin` and passing top-level help/version through) + Overlay (`kenari.patch.yml` patching `llm-pi-ai` providers with `apiKeyEnv`, `baseURL` at the router and `reasoningEfforts` mapping `off` to `none`, plus `agent-default-model`, with a session overlay notice) + Router | none | Chat, Messages, Responses | 1 |
| oh-my-pi (`omp`) | CLI · active | Env (per-launch variable holding the stand-in, named bare in `models.yml` via `$envExact`, R81, R90; sets `OMP_PROFILE=default` and removes inherited `PI_PROFILE`, `OMP_CODING_AGENT_DIR`, `OMP_AUTH_BROKER_*`, `PI_CONFIG_FILES`, and role-model variables with a notice) + Flags (`--config <overlay> --no-extensions --provider kenari --model <id> --thinking <level>` for exact efforts, passing top-level help/version through, refusing provider/model/key/cwd/profile/config/preset/role/advisor/models/plugin-dir/session-restore/extension overrides and hoisted admin subcommands) + Overlay (kenari-owned `--config` YAML pinning all 12 built-in chat/judge `modelRoles` to `kenari/<model>`, tombstoning the 4 non-chat built-in kind roles and every discovered custom role to `null`, clearing `retry.fallbackChains` via `null` tombstone, disabling `advisor`, `launch` daemon persistence, and `extensions`) + ShadowHome `PI_CODING_AGENT_DIR` (merged `models.yml` with `auth: apiKey` and pinned Chat `thinkingFormat: openai` plus identity `reasoningEffortMap`/`thinking.effortMap`; filtered `config.yml` owned without YAML write-back and with a warning only when `auth.broker` is present; filtered `.env` plus fail-closed checks for unparsed/backtick guarded lines and R82 checks on `<cwd>/.env*`, `<config-root>/.env`, and `~/.env`) + Router | none | Chat, Messages (root), Responses | 1 |
| Kilo Code (VS Code, JetBrains) | IDE · active | none | the same module and files as Kilo CLI (id `kilo`, one child key): detected through VS Code's `extensions.json` (`kilocode.kilo-code`) or Kilo's own files; with no `kilo` program `setup kilo` configures in place and `kenari kilo` says there is no CLI. Extensions not run on the host (file-level canary only) | as Kilo CLI | 2 |
| Cline (VS Code) | IDE · active | none | PatchedFile `~/.cline/data/settings/providers.json` (`CLINE_PROVIDER_SETTINGS_PATH`, `CLINE_DATA_DIR`, `CLINE_DIR` honoured), shared with the Cline CLI: `lastUsedProvider` set, `providers.kenari` merged (key as a literal child-key copy with consent, gateway `baseUrl`, the chosen model and its limits; the user's other settings of that entry stay); detected through VS Code's `extensions.json` (`saoudrizwan.claude-dev`), id `cline-vscode`. Cline re-stamps `updatedAt` on every run, so the plan marks `/providers/kenari/updatedAt` volatile (M4-1): `sync` and `remove` do not stop on it (docs/smoke/cline-vscode.md) | Chat | 2 |
| Zoo Code | IDE · active | none | OwnedFile `~/.config/zoo-code/kenari-import.json` (the export format, one profile `Kenari`, the child key a literal, mode 0600, `apiProvider: kenari` with the built-in address, or the OpenAI-compatible profile with a base URL for another gateway) + PatchedFile VS Code `settings.json` key `zoo-code.autoImportSettingsPath` (every editor that has the extension; a setting that already names the person's own file stops the setup). Zoo imports the file at every start into its secret storage, which `remove` cannot clean (a notice says so); import file checked with the extension's own schemas (docs/smoke/zoo-code.md) | first-class `kenari` provider | 2 |
| Zed | editor · active | none | PatchedFile `settings.json` `language_models.openai_compatible.kenari-zed` (+ `anthropic_compatible.kenari-zed-messages`); the provider id is also the name of the variable Zed reads before its keychain (`KENARI_ZED_API_KEY`), so it is never `kenari`, which would read the login key's variable. Key: pasted into the provider's page in Zed (its keychain; `settings.json` cannot hold a key and `custom_headers` cannot carry one). Read against 1.23, not run | Chat/Responses, Messages (root) | 2 |
| Copilot in VS Code (`copilot-vscode`) | IDE · active | none | PatchedFile `chatLanguageModels.json` of every VS Code build that has the Copilot Chat extension installed (listed in its `extensions.json` or shipped in the application; a leftover `chatLanguageModels.json` or `globalStorage` does not count, M4-45) (vendor `customendpoint`, a group `Kenari CLI` upserted by name (`Kenari` is what Kenari's docs tell a person to call their own, and an upsert would replace it), one full URL and `apiType` per model). Key: a literal `Authorization` header on each model with consent (offered first: a paste makes VS Code write an `apiKey` reference into the group, which `sync` then reports as an edit), or a paste via Update API Key. Read against 1.141, not run | Chat, Responses, Messages (full URL) | 2 |
| Junie CLI | CLI · active | none yet (`--model-location <dir>` exists, observed on 26.10.5; a router launch is not written) | OwnedFile `$JUNIE_HOME/models/kenari-<model>.json` (`JUNIE_HOME`, else `~/.junie`; Junie takes its default from the account database, not from `$HOME`). Key: literal in each profile with consent, or `${KENARI_JUNIE_KEY}` from the environment. Run against 26.10.5 | Chat, Responses, Messages (full URL) | 2 |
| OpenClaw | daemon · active | none (the env must reach the gateway daemon) | PatchedFile `openclaw.json` (`OPENCLAW_CONFIG_PATH`, `OPENCLAW_STATE_DIR`, `OPENCLAW_PROFILE`): one `models.providers.kenari = { "$include": "./kenari-provider.json" }` and an OwnedFile `kenari-provider.json` beside it holding the provider (a model on another wire carries its own `api` and `baseUrl`). A JSON5 file (unquoted keys) is refused, since the editor reads JSON with comments only, and so is a config whose own `models.providers.kenari` has keys next to the include (OpenClaw merges them over ours, which would send the key to their `baseUrl`). Key: literal in the provider file with consent, or `${KENARI_OPENCLAW_KEY}` from the environment or `~/.openclaw/.env`. Run against 2026.9.9 | Chat, Responses, Messages | 2 |
| Continue | IDE · archived | none | OwnedFile `~/.continue/models/kenari-cli.yaml` (`CONTINUE_GLOBAL_DIR` honoured): a local models block the extension injects into the selected assistant (`core/config/yaml/loadYaml.ts`), so `config.yaml` is never edited (YAML is not edited surgically, §5.6). One `provider: openai` entry per model of the preset with `apiBase`, the child key as a literal (mode 0600), `roles`, `capabilities` (`tool_use`, `image_input`: Continue cannot guess them for these names), limits (no attribution header, M4-5); the chosen model first. The Continue CLI `cn` (1.5.47) does not load the directory. Block checked with the extension's own `config-yaml` (docs/smoke/continue.md) | Chat | 2 (frozen) |
| Claude Code Router | desktop · active | none | DeepLink `ccr://provider?manifest=<gateway>/.well-known/ccr-provider.json` (the M0 well-known manifest; CCR fetches it itself: https and a public host only, so any other gateway is refused with the reason). One `OpenUrl` and two manual steps, nothing written (CCR keeps providers in its own `config.sqlite`); the child key is pasted into the provider in CCR, never in the link. `remove` revokes the key and says to delete the provider in CCR. Link and live manifest run through CCR's own parser and fetcher (docs/smoke/claude-code-router.md) | all | 3 |
| Cursor (`cursor`) | IDE · active | none | Manual. Settings > Models: turn on the OpenAI API key, paste it, turn on Override OpenAI Base URL (`<gateway>/v1`), + Add Custom Model. The override is not in Cursor's own page on API keys, only in its app and on its forum, and Agent mode is unreliable with it (steps read 2026-10-10 against Cursor 3.17; docs in the module). Cursor sends the key from its own servers, so a gateway it cannot reach (not https, local) is refused. Key: a child key made for Cursor, shown once on a terminal and pasted (M5 D1) | Chat | 3 |
| JetBrains AI Assistant (`jetbrains-ai`) | plugin · active | none | Manual. AI Chat > OpenAI-compatible, LM Studio, Ollama, or Settings \| Tools \| AI Assistant \| Providers & API keys: Provider OpenAI-compatible, Base URL (`<gateway>/v1`), Key, Model, Tool calling, Test Connection (help pages of July and August 2026, AI Assistant 2026.2). The IDE calls the gateway itself, so a local gateway works. Key: as Cursor | Chat | 3 |
| Warp (`warp`) | terminal · active | none | Manual. Settings, search `inference endpoint`: URL (`<gateway>/v1`), API key (kept in the system keychain), model ids (docs updated 2026-10-09). Chat Completions only, a public URL only (Warp's servers make the call), not for Cloud Agents or Auto models. Key: as Cursor | Chat | 3 |
| Amp (`amp`) | CLI · active | none | Manual. Account-side: Model Routing in the Amp account's settings, Add > Custom URL (or `amp config model-providers add-router custom-url ... --api-key-file -`, checked against the CLI): base URL and API format `chat-completions`, `responses` or `anthropic-messages`, the key, and a model mapping from Amp's ids to Kenari's (docs of 2026-10-02; not run, it needs an Amp account). Amp's servers make the call. Key: as Cursor | all | 3 |
| ZCode (`zcode`) | app · active | none | Manual. Settings > Model settings > Add provider > Custom endpoint: Name, API format (`Chat completions`, `Responses`, or `Anthropic messages`), Base URL (`<gateway>/v1`), API key (stored in plain text), and at least one model id plus Context window for unknown ids (source read 2026-12-02 against `zai-org/ZCode` v4.0.0, not verified in a running app; official releases ship macOS/Windows desktop installers only, CLI edition exists in source but is not officially distributed yet; `~/.zcode/v2/config.json` replaced by `~/.zcode/v2/provider_config.json`, which uses compound `(providerId, modelId)` rules in `manualProviderModelRules` and rewrites key order on read). ZCode calls the gateway from the user's machine, so a local gateway works. Key: as Cursor | Chat, Responses, Messages | 3 |
| Gemini CLI (`gemini`) | none | not possible: it speaks only Google's Gemini API | | | unsupported |
| Cursor CLI (`cursor-cli`) | none | not possible: Cursor account sign-in or a Cursor API key, no provider key of its own (2026-10-10) | | | unsupported |
| Windsurf / Devin Desktop (`windsurf`) | none | no custom endpoint. Suggest Kilo, Cline or Zoo from Open VSX | | | unsupported |
| Roo Code (`roo-code`) | none | shut down 2026-05. Suggest Zoo Code | | | unsupported |
| iFlow CLI (`iflow`) | none | shut down 2026-04. Suggest Qwen Code or OpenCode | | | unsupported |
| OpenHands CLI (`openhands`) | CLI · unmaintained | possible (`--override-with-envs`), not worth a slot now | | | unsupported |
| Auggie CLI (`auggie`) | CLI · active | not possible: Augment account sign-in (`auggie auth login`) or tenant token (`AUGMENT_SESSION_AUTH`), no custom provider endpoint (2026-12-02) | | | unsupported |
| Kiro CLI (`kiro-cli`) | CLI · active | not possible: Kiro managed inference (`kiro-cli login` or `KIRO_API_KEY`), no custom provider endpoint (2026-12-02) | | | unsupported |

**Tier 3 and the unsupported entries (M5 D1).** A manual target has the `Manual` strategy and no file operation: `setup <id>` on a terminal shows the plan (the steps, the key line), agrees, makes a child key for the tool alone, shows it once (M4-8) and records it like any other child, so `remove <id>` revokes it and `logout` revokes it with the rest. A plain `setup` prints the steps of an installed manual tool and makes no key; `doctor` says it cannot see inside the tool; `kenari <id>` says there is no program to start. An unsupported entry has no strategy: `kenari <id>`, `setup`, `shim`, `configure` and `env --harness` refuse it in one line naming the reason and the alternative, `harnesses` lists the line, and no key is ever made for it.

Items marked "to be verified" are the first canary run's job. They are not open questions for this design.

**Planned (not yet shipped).** Codewhale (`codewhale`, parked on branch `feat/codewhale-wip`) is deferred pending a redesign around `CODEWHALE_CONFIG_PATH`: the `CODEWHALE_HOME` shadow approach hit structural issues with top-level siblings Codewhale rejects as symlinks, session resume bypassing the router with the saved provider, and `CODEWHALE_HOME` hiding legacy `~/.deepseek` migration.

---

## 14. Rollout and the sunset of `kenarihq/cli`

| Milestone | Contents | Exit criteria |
|---|---|---|
| **M0 · server** (in parallel) | `/v1/models` fields (§12.1); models.dev automation; CCR manifest; key-minting endpoint for per-harness keys (§8); `X-Kenari-Client` recorded in usage logs | models.dev PR merged, with Kenari model count equal to live; a CLI OAuth grant can mint and revoke labelled keys |
| **M1 · foundation** | workspace and crates, core (paths, credentials with keychain, config v3 plus v2 migration, catalog → ModelSpec), editors, executor with dry-run and manifest, `login/logout/whoami/status/models/env/update/harnesses`, cargo-dist pipeline, npm wrapper, fake gateway | installs via curl, npm and brew on 3 OSes; v2 config migrates |
| **M2 · parity** | launcher and router port. Claude Code, Codex and Grok at **full parity**, with the JS tests ported (§11.2) | every JS test case ported or retired; beta published as `@kenarihq/kenari@1.0.0-beta` |
| **M3 · tier 1** | OpenCode, Kilo CLI, Pi, Crush, Droid, Kimi, Vibe, Qwen, Goose, Aider, Hermes, Cline CLI; ShadowHome; nightly canary | canary green for all 15 tier-1 harnesses for 7 days |
| **M4 · tier 2 and setup** | persistent strategies, `setup` wizard (mints a key per harness), `sync`, `remove`, `doctor`, `shim`, IDE targets | `setup` then `remove` restores byte-identical files on all canary HOMEs |
| **M5 · polish** | tier 3 guides, `trace`, Bahasa Indonesia strings, docs generation (`xtask docs` writes the integrations page in `kenarihq/docs` from the registry, so docs never drift) | 1.0.0 |

**Sunset steps for `@kenarihq/cli`:**

1. Release **0.7.0** of the Node CLI, which:
   - prints a one-line notice on every run
   - makes `kenari update` install `@kenarihq/kenari` and remove itself
   - keeps working unchanged otherwise
2. 30 days after 1.0.0: `npm deprecate @kenarihq/cli "moved to @kenarihq/kenari"`, archive `kenarihq/cli`, and point its README at the new repo.
3. Docs: `cli.md` is rewritten. `integrations.md` becomes the generated matrix plus the short manual recipes.

---

## 15. Decisions (operator, 2026-10-07)

1. **Rust single binary.** Decided (§3.2).
2. **Name: `kenari` everywhere.** Decided: repo `kenarihq/kenari`, crate `kenari`, npm `@kenarihq/kenari`, brew `kenarihq/tap/kenari`, command `kenari` (§3.1). Considered and rejected: "harness" (the generic term for these tools, taken on npm and crates.io, and Harness.io ships a `harness` CLI), "tengger", and keeping `kenarihq/cli`.
3. **Per-run launch by default, saved config opt-in for CLI harnesses.** Decided (§5.1). Saved config is the default only where launch isn't possible (IDEs).
4. **In scope, all four:**
   - server fields first, in M0 (§12.1)
   - models.dev automation (§12.2)
   - **per-harness keys**, moved from "optional" into the plan: the server endpoint lands in M0/M1, and `setup` mints keys from M4 (§8, §12.4)
   - attribution header on by default with opt-out (§10). No other telemetry.
5. **kenari Connect is the MCP server, and its tools run from the shell as `kenari tool` (operator, 2026-12-02).** kenari Connect means `https://kenari.id/mcp` and its tools (`GET /v1/tools`). The separate shell tool `kenari-connect` (`kenarihq/connect`) is retired: its tool commands fold into this CLI as `kenari tools` and `kenari tool <name>` (§7), so there is one CLI.
6. **The repository is `kenarihq/kenari-cli` (renamed from `kenarihq/kenari`, 2026-12-02).** Only the repository's name changed: the command stays `kenari`, and so do the crate `kenari`, the npm package `@kenarihq/kenari` and the Homebrew formula `kenarihq/tap/kenari`. Decision 2 above keeps the name it was decided with.

## 16. Open questions for the first canary run

These are factual checks, not design questions, and the canary settles them. The real-gateway check of 2026-10-11 (`docs/realgw/2026-10-11.md`) answered the effort and URL questions: `output_config.effort` (and Chat `reasoning_effort`, Responses `reasoning.effort`) is accepted and applied, every module forwards `/v1/...` paths the gateway serves, and paths without `/v1` are not served.

- The Anthropic base URL each harness actually wants against Kenari: Crush (root or `/v1`), Qwen, Goose `engine: anthropic`, Hermes `anthropic_messages`, Aider/litellm.
- ~~Whether Kenari's `/v1/messages` accepts both `x-api-key` and `Authorization: Bearer`~~ Resolved 2026-10-07: both return 200 against production (temporary key, free model, revoked after).
- Whether Copilot's Custom Endpoint accepts a provider whose `apiKey` is a placeholder when `requestHeaders.Authorization` is set.
- How Junie `--model-location` merges, and whether Hermes `--provider <custom>` accepts named custom providers.
- How the Crush client/server split behaves when a Crush server is already running with different env.
- Whether Pi, Kimi, Vibe, Crush and Hermes all tolerate symlinked entries in a ShadowHome, and which of them save atomically (which triggers writeback). Crush: resolved 2026-10-07 for both shadows (docs/smoke/crush.md): it reads through the links and saves `crush.json` atomically, which is why its data file is a `MergeBack`.
