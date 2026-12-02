# GitHub Copilot CLI smoke

`crates/kenari-harnesses/src/copilot_cli.rs`, targeting **GitHub Copilot CLI 1.0.119** (npm `@github/copilot`, binary `copilot`), exercised by the canary recipe in `xtask/src/canary/recipe.rs` against `kenari-fakegw`. Preamble and conventions: [README.md](README.md).

## Install

```sh
npm i --prefix "$P/copilot-cli" --no-audit --no-fund @github/copilot@1.0.119
"$P/copilot-cli/node_modules/.bin/copilot" --version
```

## Key design points verified

- **`providers.json` precedence and XDG migration (`copilot help providers-env`, `copilot help environment`):** Per `copilot help providers-env` (1.0.119), `COPILOT_PROVIDER_*` takes precedence over `$COPILOT_HOME/providers.json` while a file named by `COPILOT_PROVIDERS_CONFIG` outranks `COPILOT_PROVIDER_*`. In headless `-p --silent` runs against 1.0.119, a colliding `$COPILOT_HOME/providers.json` entry (`decoy/glm-5-2` pointing at `http://127.0.0.1:9/v1`) lost to `COPILOT_PROVIDER_*`, whereas passing the same file via `COPILOT_PROVIDERS_CONFIG` routed to the decoy and passing `{}` via `COPILOT_PROVIDERS_CONFIG` fell back to `COPILOT_PROVIDER_*`; an invalid `$COPILOT_HOME/providers.json` still failed startup even when `COPILOT_PROVIDER_*` was set. Kenari shadows `COPILOT_HOME` and replaces `providers.json` with `{}` (`key_slots = 0`) while symlinking sessions, settings, and history. When `COPILOT_HOME` is unset and legacy `$XDG_CONFIG_HOME/.copilot` or `$XDG_STATE_HOME/.copilot` data exists without `~/.copilot`, kenari leaves `COPILOT_HOME` unset so Copilot completes its XDG migration and sets `COPILOT_PROVIDERS_CONFIG` to a kenari temp file holding `{}` (`key_slots = 0`) so any unshadowed `providers.json` is still bypassed.
- **Populated-home canary pre-step and control run:** `xtask/src/canary/recipe.rs` writes `{home}/.copilot/providers.json` declaring provider `decoy` (`http://127.0.0.1:9/v1`) and model `glm-5-2` (registered by Copilot CLI as `decoy/glm-5-2`) before launching `kenari run copilot-cli --model glm-5-2 -- -p "say hi" --silent --no-auto-update --disable-client-telemetry`. After the judged run, `precedence-control` runs `copilot` directly without the shadow using `COPILOT_MODEL=decoy/glm-5-2` (colliding with the decoy entry) and fails if 0 POSTs reach the fake gateway.
- **Guards:** `--config-dir` (both spellings) is refused under R61 because it redirects `COPILOT_HOME`. Child `--model` / `--model=...` is refused with a pointer to `kenari run copilot-cli --model <id>` because it outranks `COPILOT_MODEL` and can pair one model id with another model's wire protocol, token limits, and vision setting.
- **Credential boundary (R90):** `COPILOT_PROVIDER_API_KEY` holds only the per-launch stand-in (`EnvValue::StandIn`), chosen over `COPILOT_PROVIDER_API_KEY_COMMAND` to avoid spawning a per-fetch shell command when the child already holds only the stand-in. The canary enforces `StandInPolicy::EnvOnly(Fixed("COPILOT_PROVIDER_API_KEY"))` and fails on any stand-in in run-directory files, argv, captured output, or any other environment variable.
- **Tested range:** bounded by patch (`>=1.0.118, <1.0.120`) because GitHub treats `COPILOT_PROVIDER_*` as legacy.

## Canary run

Taken 2026-12-02 via `sh ci/canary.sh --harness copilot-cli,dsh` (`20261202-153717-123c6f5d`, linux x86_64, 47 s):

| Step | Result | Detail |
|---|---|---|
| version | pass | `1.0.119`, inside `>=1.0.118, <1.0.120` |
| exit | pass | exited 0 |
| gateway | pass | 1 POST, 200, `kn-****`, `X-Kenari-Client: kenari/0.1.0 copilot-cli/1.0.119` |
| request-body | pass | `/model=glm-5-2` |
| stand-in | pass | held only in `COPILOT_PROVIDER_API_KEY` |
| env-argv | pass | 10 process(es) observed, none held the key or stand-in in argv |
| run-dir-files | pass | 17 run-directory file(s) read, none held the key or stand-in |
| output | pass | captured session output held no stand-in |
| world-files | pass | no file of the scratch world held the key or stand-in |
| run-dir-cleaned | pass | run directory empty after the session |
| precedence-control | pass | without shadow (exit 0), `COPILOT_PROVIDER_*` beat colliding `providers.json` (`decoy/glm-5-2`), 1 POST reached the gateway |
