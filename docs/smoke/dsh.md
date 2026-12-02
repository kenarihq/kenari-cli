# DeepSeek Harness (`dsh`) smoke

`crates/kenari-harnesses/src/dsh.rs`, verified against **DeepSeek Harness 0.2.2-rc.5** (npm `@deepseek-ai/dsh@0.2.2-rc.5`, `@deepseek-ai/dsh-llm-pi-ai@0.2.2-rc.5`, `@deepseek-ai/dsh-app-boot@0.2.2-rc.5`, `@deepseek-ai/dsh-agent-default-model@0.2.2-rc.5`, `@deepseek-ai/dsh-config-editor@0.2.2-rc.5`, binary `dsh`), exercised by the canary recipe in `xtask/src/canary/recipe.rs` against `kenari-fakegw`. Preamble and conventions: [README.md](README.md).

## Install

```sh
npm i --prefix "$P/dsh" --no-audit --no-fund @deepseek-ai/dsh@0.2.2-rc.5
"$P/dsh/node_modules/.bin/dsh" --version
```

## Key design points verified against 0.2.2-rc.5 source

- **Launcher flags (`@deepseek-ai/dsh@0.2.2-rc.5/src/args.ts:170`):** `--patch <path>` is long-only (there is no `-p` short flag, and `-p` passes through to profile apps under `allowUnknownOption()` and `passThroughOptions()`). `kenari dsh plugin ...` is refused clearly because `plugin` forwards to `pnpm` without accepting `--patch`. Top-level `--help`, `-h`, `--version`, and `-V` pass through untouched without prepending `web --patch`.
- **Effort mapping (`@deepseek-ai/dsh-llm-pi-ai@0.2.2-rc.5/src/catalog.ts:720-774`, `src/adapter.ts:584-595`):** `reasoningEfforts` maps DSH selector keys to wire `reasoning_effort` values (`off: "none"` for Kenari's spelling), omits the dict when only `off` remains (DSH throws if no level beyond `off` is declared), filters catalog efforts through R59 `efforts(spec)`, and validates `agent-default-model.reasoningEffort` against the rendered dict keys under R80 so DSH never throws `UNSUPPORTED_REASONING_EFFORT`.
- **Overlay scope (`@deepseek-ai/cordis-plugin-include@1.1.0/src/patch.ts`, `@deepseek-ai/dsh-config-editor@0.2.2-rc.5/src/index.ts:134-141`):** `--patch` replaces the whole `llm-pi-ai` plugin config for the session, and `dsh` still initializes `$DSH_HOME/profiles/<profile>/`. `ConfigEditor.edit` rejects UI writes to `agent-default-model` that differ from the `--patch` overlay, but saving a matching Kenari default still writes `provider: kenari*` into `cordis.patch.yml`. A launch info notice and the guide document this scope.
- **Context window (`@deepseek-ai/dsh-llm-pi-ai@0.2.2-rc.5/src/catalog.ts:931`, `src/config.ts:78`):** Every model with a published `context` sets `contextWindow` per entry. `defaultContextWindow` is intentionally left unset so models where the gateway is silent keep DSH's own `1,000,000` default rather than an invented limit (DESIGN.md §6.2).
- **Credential boundary (R81, R90):** Every provider route names `apiKeyEnv: <KENARI_KEY_hex>` (`key_slots = 0`). The canary enforces `StandInPolicy::EnvOnly(LaunchVar)` and fails if a stand-in appears in `kenari.patch.yml`, argv, captured output, or any other environment variable.
- **Tested range:** `>=0.2.2-rc.5, <0.3.0` covers `0.2.2-rc.5`, later `0.2.2` RCs, and stable `0.2.x` releases while rejecting prereleases on later patches (`0.2.3-rc.1`) until the canary verifies them.

## Canary run

Run via `sh ci/canary.sh --harness dsh`.
