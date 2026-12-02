# Codewhale smoke

`crates/kenari-harnesses/src/codewhale.rs`, verified against **Codewhale 0.10.4** (`codewhale-hq/Codewhale` commit `48669ad`, npm `codewhale@0.10.4`, binary `codewhale` / `codew`), exercised by the canary recipe in `xtask/src/canary/recipe.rs` against `kenari-fakegw`. Preamble and conventions: [README.md](README.md).

## Install

```sh
npm i --prefix "$P/codewhale" --no-audit --no-fund codewhale@0.10.4
"$P/codewhale/node_modules/.bin/codewhale" --version
```

## Key design points verified against 0.10.4 (`48669ad`) source

- **R61 guards (`crates/cli/src/lib.rs`, `crates/engine/src/runtime_options.rs`):** `--config` and `--profile` are long-only (`-c` is `--continue` and `-p` is `--prompt`, so neither short flag is guarded). `--provider`, `--api-key`, `--base-url`, and `--set` (TOML keyed guard on `provider`, `providers.*`, `base_url`, `api_key`, `auth_mode`, `profile`, `managed_config_path`) are refused. Child `--model` (both spellings) and `--set model=` / `--set default_text_model=` are refused with a pointer to `kenari run codewhale --model <id>`.
- **Override environment cleanup (`crates/paths/src/lib.rs`, `crates/config/src/env_overrides.rs`, `crates/config/src/telemetry.rs`, `crates/runtime/src/config.rs`, `crates/tui/src/lib.rs`):** Removes all 23 preferred and legacy override variables (`CODEWHALE_*` and `DEEPSEEK_*`, including `DEEPSEEK_CONFIG_PATH`, `CODEWHALE_MANAGED_CONFIG_PATH`, `DEEPSEEK_MANAGED_CONFIG_PATH`, `DEEPSEEK_PROFILE`, `DEEPSEEK_DEFAULT_TEXT_MODEL`, `DEEPSEEK_AUTH_MODE`, `CODEWHALE_API_KEY`, `DEEPSEEK_API_KEY`, `CODEWHALE_API_BASE`, `CODEWHALE_CLI_API_KEY`, `CODEWHALE_CLI_API_KEY_SOURCE`, and `DEEPSEEK_API_KEY_SOURCE`) with a notice. A fixed system managed config (`/etc/deepseek/managed_config.toml` on Unix) still outranks the shadow when present.
- **Shadow `config.toml` merge and credential stripping (`crates/runtime/src/config.rs`):** Removes top-level `profile`, `base_url`, `api_key`, `auth_mode`, and `managed_config_path`, strips literal `api_key` keys across top-level and nested tables via R82 `Depth::Full` inspection (other fields such as `http_headers` values, `sandbox_api_key`, and array entries are kept), and sets `route_preferences_version = 1` so legacy `settings.toml` `default_provider` cannot override the plan's provider via `apply_saved_selection`.
- **Symlink-checked siblings (`crates/config/src/config_store.rs:194`, `config_backup.rs:29-40`, `path_io.rs:125-133`, `config_document.rs:338-345`, `permissions.rs:219`, `crates/runtime/src/settings.rs:2410-2484`, `skill_state.rs:228-269`, `crates/engine/src/mcp.rs:7755-7793`):** `permissions.toml` and `mcp.json` are opened with symlink checks and owned as real files with write-back (`ShadowContent::MergeBack` with no edits). `config.toml.lock`, `settings.toml.lock`, `permissions.toml.lock`, and `skills_state.toml.lock` are opened with `O_NOFOLLOW` and owned as real empty files in the shadow home.
- **Reasoning effort:** Codewhale sets its own reasoning effort across routes, so kenari does not expose an `effort` option for Codewhale, refuses explicit `--effort` in one line, warns and omits a saved `[defaults] effort` (R80), and writes no `reasoning_effort`.
- **Project overlay protection (`crates/cli/src/lib.rs`, `crates/tui/src/lib.rs`):** Root `--model <id>` is placed before passthrough arguments on every non-help/version launch, setting `environment_model_applied = true` so `<workspace>/.codewhale/config.toml` and `.deepseek/config.toml` cannot override kenari's chosen model (R65).
- **Context limits (`crates/config/src/provider_toml.rs`):** `context_window` and `model_context_windows` are deserialized as `u32`. Values above `u32::MAX` are omitted with a warning notice.
- **Populated-home and request-body canary:** `xtask/src/canary/recipe.rs` pre-populates `{home}/.codewhale/config.toml` (with decoy top-level overrides and provider literal keys), `settings.toml` (`default_provider = "openai"`), `permissions.toml` (with one rule), `mcp.json`, `config.toml.lock`, `settings.toml.lock`, `permissions.toml.lock`, `skills_state.toml.lock`, and `{work}/.codewhale/config.toml` (`model = "wrong-project-model"`), then runs `kenari run codewhale --model claude-fable-5 -- exec --no-tools "say hi"`. Passing requires the fake gateway to record `/model = "claude-fable-5"` under `StandInPolicy::EnvOnly(LaunchVar)`.

## Canary run

Taken 2026-12-02 via `sh ci/canary.sh --harness copilot-cli,dsh,codewhale` (`20261202-115041-717e4c3d`, linux x86_64, 9 s):

| Step | Result | Detail |
|---|---|---|
| version | pass | `0.10.4`, inside `>=0.10.4, <0.11.0` |
| exit | pass | exited 0 |
| gateway | pass | 1 POST, 200, `kn-****`, `X-Kenari-Client: kenari/0.1.0 codewhale/0.10.4` |
| request-body | pass | `/model=claude-fable-5, /thinking/type=enabled` |
| stand-in | pass | held only in `KENARI_KEY_<hex>` |
| env-argv | pass | 7 process(es) observed, none held the key or stand-in in argv |
| run-dir-files | pass | 18 run-directory file(s) read, none held the key or stand-in |
| output | pass | captured session output held no stand-in |
| world-files | pass | no file of the scratch world held the key |
| run-dir-cleaned | pass | run directory empty after the session |
