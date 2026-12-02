# GitHub Copilot CLI smoke

`crates/kenari-harnesses/src/copilot_cli.rs`, targeting **GitHub Copilot CLI 1.0.118** (npm `@github/copilot`, binary `copilot`), exercised by the canary recipe in `xtask/src/canary/recipe.rs` against `kenari-fakegw`. Preamble and conventions: [README.md](README.md).

## Install

```sh
npm i --prefix "$P/copilot-cli" --no-audit --no-fund @github/copilot@1.0.118
"$P/copilot-cli/node_modules/.bin/copilot" --version
```

## Key design points verified

- **`providers.json` precedence:** GitHub's Copilot CLI configuration reference states that a `$COPILOT_HOME/providers.json` declaring any custom provider or model takes precedence over the legacy `COPILOT_PROVIDER_*` environment variables. Kenari shadows `COPILOT_HOME` and replaces `providers.json` with `{}` (`key_slots = 0`) while symlinking sessions, settings, and history.
- **Populated-home canary pre-step:** `xtask/src/canary/recipe.rs` writes `{home}/.copilot/providers.json` with a decoy provider pointing at `http://127.0.0.1:9/v1` for model `glm-5-2` before launching `kenari run copilot-cli --model glm-5-2 -- -p "say hi" --silent --no-auto-update --disable-client-telemetry`. Passing requires the request to reach the fake gateway with `"model": "glm-5-2"`, proving the shadowed `providers.json` neutralizes the decoy.
- **Guards:** `--config-dir` (both spellings) is refused under R61 because it redirects `COPILOT_HOME`. Child `--model` / `--model=...` is refused with a pointer to `kenari run copilot-cli --model <id>` because it outranks `COPILOT_MODEL` and can pair one model id with another model's wire protocol, token limits, and vision setting.
- **Credential boundary (R90):** `COPILOT_PROVIDER_API_KEY` holds only the per-launch stand-in (`EnvValue::StandIn`), chosen over `COPILOT_PROVIDER_API_KEY_COMMAND` to avoid spawning a per-fetch shell command when the child already holds only the stand-in. The canary enforces `StandInPolicy::EnvOnly(Fixed("COPILOT_PROVIDER_API_KEY"))` and fails on any stand-in in run-directory files, argv, captured output, or any other environment variable.
- **Tested range:** bounded by patch (`>=1.0.118, <1.0.119`) because GitHub treats `COPILOT_PROVIDER_*` as legacy.

## Canary run

Taken 2026-12-02 via `sh ci/canary.sh --harness copilot-cli,dsh,codewhale` (`20261202-115041-717e4c3d`, linux x86_64, 23 s):

| Step | Result | Detail |
|---|---|---|
| version | pass | `1.0.118`, inside `>=1.0.118, <1.0.119` |
| exit | pass | exited 0 |
| gateway | pass | 1 POST, 200, `kn-****`, `X-Kenari-Client: kenari/0.1.0 copilot-cli/1.0.118` |
| request-body | pass | `/model=glm-5-2` |
| stand-in | pass | held only in `COPILOT_PROVIDER_API_KEY` |
| env-argv | pass | 10 process(es) observed, none held the key or stand-in in argv |
| run-dir-files | pass | 18 run-directory file(s) read, none held the key or stand-in |
| output | pass | captured session output held no stand-in |
| world-files | pass | no file of the scratch world held the key |
| run-dir-cleaned | pass | run directory empty after the session |
