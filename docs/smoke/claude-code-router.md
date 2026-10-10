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

## M4-21: which Claude Code Router gets the link (`m4/fix-targ`, 2026-10-10)

What was checked on 2026-10-10, on disk under the smoke prefix, nothing global:

- **Which versions can take the link.** The git trees of the release tags (GitHub API): `v2.0.0` has no `deep-link` or manifest-service file; `v3.0.0`, `v3.0.1`, `v3.0.3`, `v3.0.5`, `v3.0.6`, `v3.0.7` have `src/main/deep-link.ts`, `src/main/provider-manifest-service.ts` and `src/shared/deep-link.ts`; from `v3.0.22` the same code sits in `packages/core/src/{contracts/deep-link,providers/manifest-service}.ts`. At `v3.0.0` `src/shared/deep-link.ts` parses `manifest` payloads (`parseProviderManifestDeepLinkPayload`) and `electron-builder.json` declares the `ccr` scheme under `protocols`. So 3.0.0 is the first release that handles `ccr://provider?manifest=...`.
- **What the npm package is.** `npm install --prefix ... @musistudio/claude-code-router@3.1.3` ("Local Claude Code Router gateway with CLI and web management UI", `bin.ccr = dist/main/cli.js`): no file of its `dist` mentions `ccr://` or registers a protocol, so it is not what opens the link; the desktop app is a separate download (the AppImage, `.exe`, `.dmg` assets of the GitHub release). `ccr --version` does not print a version: it loads its config and starts (`No available models. Configure at least one provider ...`), and it creates `~/.claude-code-router/config.sqlite`, the same database the desktop app uses, so a database alone does not say which one is there.
- **Where a version can be read.** The `package.json` of the package the `ccr` program belongs to (its real path is `<package>/dist/main/cli.js`; `"version": "3.1.3"` here), and the `Info.plist` of the macOS app bundle (`CFBundleShortVersionString`, `/Applications/Claude Code Router.app`). The Linux AppImage and the Windows installer can sit anywhere and keep no version file kenari can read.

So `detect` reads those two and a version of 3.0.0 or later gets the link and a key made for CCR; an older or unknown version gets a plan with a manual step (install the 3.x desktop app, import the link, paste a dashboard key) and no link and no key (`an_older_or_unknown_version_gets_a_manual_step_and_no_key`, `the_version_is_read_from_the_package_the_ccr_program_belongs_to`). The desktop app on Linux and Windows therefore usually takes the manual route until the app exposes a version; the plan says so in its notice.
