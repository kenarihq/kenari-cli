# Claude Code Router persistent setup smoke (M4, branch `m4/targets-a`)

Claude Code Router (CCR 3) is a desktop app with a local gateway, and cannot be driven headless through its UI here. What can be shown is that **the app's own code accepts the link
kenari builds and the document it points at**; the pieces that are the app's (the dialog, the database) are not.

- Date: 2026-10-10. Source: `musistudio/claude-code-router` `057abaa` (`package.json` 3.1.3, the same as npm `@musistudio/claude-code-router` 3.1.3, installed into a throwaway
  prefix for `ccr --help` and its database layout, deleted afterwards).
- Driver: [`m4a-ccr.sh`](m4a-ccr.sh), [`spy/ccr-check.cjs`](spy/ccr-check.cjs). One GET of the public document `https://kenari.id/.well-known/ccr-provider.json` (made by CCR's own
  fetcher); no request to the gateway's API, no key.

## The app's code

```sh
git clone --depth 1 https://github.com/musistudio/claude-code-router
mkdir ccr-validate && cd ccr-validate && npm init -y >/dev/null && npm i esbuild
C=$PWD/../claude-code-router/packages/core/src
printf 'export { createProviderDeepLinkRequest } from "%s/contracts/deep-link";\nexport { fetchProviderManifest } from "%s/providers/manifest-service";\n' $C $C > entry.ts
./node_modules/.bin/esbuild entry.ts --bundle --platform=node --format=cjs --outfile=ccr-app.cjs --alias:@ccr/core=$C
NODE_OPTIONS=--no-network-family-autoselection node ../kenari/docs/smoke/spy/ccr-check.cjs ccr-app.cjs 'ccr://provider?manifest=...'
```

The flag is the harness's: CCR pins the address it resolved with a single-address `lookup`, which Node 22's default address selection does not accept (Electron's Node does).

## Result

```
link in the plan: ccr://provider?manifest=https%3A%2F%2Fkenari.id%2F.well-known%2Fccr-provider.json
link -> {"url":"https://kenari.id/.well-known/ccr-provider.json"}                 <- createProviderDeepLinkRequest: a manifest request, no error
fetched https://kenari.id/.well-known/ccr-provider.json name=Kenari base=https://kenari.id/v1 protocol=anthropic_messages models=73 apiKey=undefined
https://localhost/x.json -> Provider manifest URL cannot target a local or internal host.
https://gw.internal/x.json -> Provider manifest URL cannot target a local or internal host.
https://192.168.1.2/x.json -> Remote manifest host resolved to a private or reserved address: 192.168.1.2
https://127.0.0.1/x.json -> Remote manifest host resolved to a private or reserved address: 127.0.0.1
```

`fetchProviderManifest` is the function behind the import dialog: it checked https, content type (`application/json`), no `content-encoding` for `accept-encoding: identity`, the size,
parsed the manifest with `parseProviderManifestPayload`, and ran `providerIdentitySafetyIssue` on name and base URL (none). The last four lines are the hosts the module refuses before
building a link (`importable` in the module, with a test per origin).

Controls on the parser: `ccr://provider?manifest=http%3A...` -> `Provider manifest URL must use https.`; a direct link with `api_key=` parses as a direct provider with the key (the reason a
link built by kenari has no `api_key`: a URL never carries the Kenari key).

## What the plan does with it

`kenari setup claude-code-router` (through the unit tests and `docs/smoke` only; the binary cannot reach a public https gateway from the fake one the e2e rig uses) opens the link when the
machine has a browser or desktop and otherwise prints it, mints a child key, and shows it once for the person to paste into the Kenari provider in CCR. Nothing is written
(`setup_changes_no_file_and_remove_leaves_none_behind_on_a_home_with_ccr`: the 64 KiB `config.sqlite` the real `ccr` 3.1.3 creates is byte-identical before and after). The
through-the-binary test pins the refusal for a gateway CCR could not import from (the rig's `http://127.0.0.1`).

## Not verified

- The import dialog and the key field in the app, and that the provider is usable afterwards. Tier 3 in DESIGN §13: guided, file-level canary only (there is no file).
- The key CCR stores after the person pastes it (CCR's own secret handling).
- `ccr` has no `--version`, so the module cannot compare the installed version with its tested range.
