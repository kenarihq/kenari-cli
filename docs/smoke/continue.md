# Continue persistent setup smoke (M4, branch `m4/targets-a`)

> M4-5 (`m4/integrate`): the persistent file no longer carries an `X-Kenari-Client` header, so the `x-kenari-client=` fields in the gateway transcripts below, recorded before that change, would now be empty for these requests; the child key's label (`kenari-cli · <tool> · <host>`) is what names the tool.

Continue (frozen: the repository is read-only since 2026-07) is a VS Code and JetBrains extension that cannot run on this headless host. Three checks stand in,
each against the real code:

1. the real `kenari` against the fake gateway writes the block;
2. the block is loaded the way the extension's core loads local blocks, with Continue's own `packages/config-yaml` built from the **v2.0.0-vscode** tag (the final
   stable release; `core/config` is unchanged at `main`, `5522c6f`);
3. the **Continue CLI 1.5.47** (`cn`, npm `@continuedev/cli`), pointed at the block with `--config`, makes a plain invocation that reaches the gateway with the child key.

- Date: 2026-10-10, Linux x86_64 (Debian 13), Node 22. The production gateway was never called (`kenari-fakegw` under a unique name).
- Drivers: [`m4a-continue.sh`](m4a-continue.sh) (`SCENARIO=existing|fresh|existing-own-kenari`), [`spy/continue-block-check.cjs`](spy/continue-block-check.cjs).

## Why an owned block and not an edit of `config.yaml`

The spec's table says "PatchedFile owned block in config.yaml". kenari's structural editor does not edit YAML (`kenari-edit`: "YAML and DotEnv are read and whole-file write
only") and DESIGN §5.6 says a YAML target is an owned file. Continue has the mechanism: `core/config/yaml/loadYaml.ts` collects every YAML file in `~/.continue/<type>/` for
every block type (`models`, `rules`, `mcpServers`, `context`, `docs`, `prompts`, `data`) and injects them into the selected assistant ("This is how we allow use of blocks
locally"). So `~/.continue/models/kenari-cli.yaml` adds the models and `config.yaml` is never touched. Decision recorded here and in DESIGN §13.

## The config-yaml package (building it)

```sh
git clone --depth 1 https://github.com/continuedev/continue && cd continue && git fetch --depth 1 origin tag v2.0.0-vscode
mkdir ../cfgyaml && cd ../cfgyaml && git -C ../continue archive v2.0.0-vscode packages/config-yaml | tar -x
npm init -y >/dev/null && npm i yaml@^2.8.2 zod@^3.25.76 @continuedev/config-types@^1.0.14 esbuild
./node_modules/.bin/esbuild packages/config-yaml/src/index.ts --bundle --platform=node --format=cjs --outfile=config-yaml.cjs
node ../kenari/docs/smoke/spy/continue-block-check.cjs config-yaml.cjs ~/.continue/config.yaml ~/.continue/models/kenari-cli.yaml
```

The checker follows `loadConfigYaml`: unroll the person's `config.yaml` with the block injected (`injectBlocks`, `renderSecrets: true`), `validateConfigYaml`, and a
report of every key of a model entry that `modelSchema` did not keep (zod strips unknown keys silently). Control: `capabilities` misspelled `capabilites` ->
`PROBLEMS - keys the schema dropped: capabilites`.

## Run (`existing` fixture: a `config.yaml` with an anchor, an alias and comments, two models of their own, a block of their own, a `.env`)

```
== setup continue --yes
will be configured in place: Continue 2.0.0
    1. Create .../home/.continue/models/kenari-cli.yaml
ok: made a key for Continue: kn-3f35… (kenari-cli · continue · smokehost)
-rw------- ... kenari-cli.yaml (27556 bytes: 72 models)
== the extension's own loader on the person's config.yaml plus the block
config "Local Assistant" has 74 models:
  "Llama 3.1 8B" provider=ollama ...                      <- theirs
  "Team gateway" provider=openai ... apiKey=sk-not-a-kenari-key   <- theirs
  "glm-5-2" provider=openai model=glm-5-2 apiBase=http://127.0.0.1:<port>/v1 apiKey=kn-<child key> roles=chat+edit+apply capabilities=tool_use+image_input
  ...
accepted
== Continue CLI 1.5.47 (cn) with the block as its config: a plain invocation
pong
== what the gateway recorded
POST /v1/chat/completions 200 key_id=key_00000001 model=glm-5-2 auth=kn-**** x-kenari-client=kenari/0.1.0 continue/2.0.0
== children on the server
key_00000001 kenari-cli · continue · smokehost True
== remove
IDENTICAL: sha256 of each of the 4 files that existed before
key-shaped strings left in HOME or kenari's directories (credentials aside): none
```

## Findings

- **The chosen model goes first.** Continue starts on the first chat model of its list; `kenari configure continue --model` moves it to the top.
- **`provider: openai` needs `capabilities`.** Continue detects tool support from a list of model names (`core/llm/toolSupport.ts`), so each entry says `tool_use` and, where the
  catalog does, `image_input`; `contextLength` and `maxTokens` come from the catalog too, since Continue does not read them from `/v1/models`.
- **Catalog text cannot reach a template.** A value may use `${{ secrets.NAME }}`, resolved from the person's `.env` and environment; the display name has `$` dropped
  (`inert_for`), tested with a name that spells one.
- **A block the person made by hand does not clash.** The file is `kenari-cli.yaml`, not `kenari.yaml`, which someone who followed the docs has probably made already
  (`existing-own-kenari`: both coexist, theirs untouched). An unmanaged file at the block's own path is never overwritten (the executor refuses; tested).
- **The CLI does not load the models directory** (1.5.47): with a `config.yaml` that names no model and the block in `~/.continue/models/`, `cn -p "say hi"` answers
  `{"status":"error","message":"No model specified in headless mode (and failed to load default model)"}`; with the same entry in `config.yaml` it answered `pong` through the
  gateway. So the module detects the extension, not `cn`, and a notice and the guide say the CLI needs the entry in `config.yaml` by hand.
- **An empty catalog writes a block with no model, no key and no copy** (nothing to protect); the plan warns.

## Not verified

- The extension itself (the editor's reload of the block, the model picker). The `~/.continue/models` injection is read from `loadYaml.ts` and exercised through the same
  unroll function; the file watcher that reloads on change is not exercised.
- JetBrains (the same core, a different host).
- Windows: `CONTINUE_GLOBAL_DIR` / `~/.continue` as in `core/util/paths.ts`.
