# M4 platform: what a persistent target implements

Status: 2026-10-10, written by the `m4/platform` branch for the agents of `m4/targets-a` and
`m4/targets-b`. The spec is `docs/m4-spec.md`; this page is the contract between it and the
code. Read the three fake targets in `crates/kenari-harnesses/src/fake_target.rs` and their
tests in `crates/kenari-harnesses/src/fake_target/tests.rs` first: they are the worked
example of everything below, and their tests are the template for yours.

A target module does **not** touch keys, children, consent, prompts, the manifest, backups,
drift, `remove` or `doctor`. It answers four questions, as pure functions of its inputs:

1. `detect`: is the app here, and which version?
2. `key_placements`: where can it hold a Kenari key?
3. `install`: given the catalog, this machine and the placement the person agreed to, which
   file edits and manual steps make Kenari a provider?
4. `guide`: what would a person do by hand?

Everything else is the platform's, and the platform guarantees the properties the exit
criterion needs (`setup` then `remove` restores every file byte for byte).

## 1. The module

Implement `kenari_plan::Harness` (`crates/kenari-plan/src/harness.rs`) for a unit struct, and
register it in `builtin()` in `crates/kenari-harnesses/src/lib.rs`. Nothing else needs to know
about it: `harnesses`, `setup`, `sync`, `remove`, `doctor`, `status`, `env` and the registry
tests find it through `kenari_harnesses::all()`.

| Method | What to return |
|---|---|
| `meta()` | `id` (lowercase, `[a-z0-9-]`, at most 40 characters, not a kenari subcommand, and it is also the child key's `tool`), `name`, `aliases`, `kind` (`Extension` for IDE extensions, `App` for apps), `tier: Tier::Two` for the tier-2 rows, `lifecycle`, `homepage`, `provider_docs` (both `https://`). |
| `strategies(version)` | In preference order, which is enum order: `OwnedFile`, `ToolCommand`, `PatchedFile`, `DeepLink`, then `Manual`. Listed once each, and the registry test checks it. A target with no launch strategy is a persistent-only target; `can_launch()` is false, `can_persist()` is true when any of the first four is listed. |
| `tested()` | A `VersionReq` bounded below the next minor of the release you smoked (`>=1.2.0, <1.3.0`). `doctor` warns outside it. |
| `protocols()` | The wire protocols the module can render (`OpenAiChat`, `OpenAiResponses`, `AnthropicMessages`). Never empty. |
| `detect(probe, depth)` | `Detection { installed, binary, version, version_raw, config_paths, .. }`. Read only through the `Probe` (never `std::fs` directly): `probe.home()`, `probe.exists`, `probe.read_to_string`, `probe.run`. A GUI app has `binary: None`; its presence is a directory or a file. It must say `installed: false` on an empty machine (a registry test checks it). |
| `key_placements()` | The ways it can hold a key, **most preferred first**. See section 3. |
| `install(cx)` | The `InstallPlan` (section 2). `cx.placement` is the one the person agreed to, one of your own `key_placements()`; refuse any other with `PlanError::Invalid`. |
| `guide(shared)` | Manual steps and at least one link. Used for the "needs a manual step" group and by `doctor`. |
| `launch(..)` | Not implemented for a persistent-only target (the default returns `LaunchUnsupported`). |

`InstallCx` carries `shared` (the catalog as `shared.models()`, `shared.gateway`, `shared.home`,
`shared.cwd`, `shared.os`, `shared.env`, the saved `choices`, `shared.attribution`),
`detection` (what your own `detect` returned, at quick depth) and `placement`.

A target whose model list is static renders the catalog into the file at install time. `sync`
calls `install` again with the live catalog and the same placement and applies the difference,
so a plan must be a pure function of its inputs: same inputs, same bytes. Use
`shared.models()` (the catalog filtered by the saved preset) and keep the order stable.

Rules the executor enforces and you must not fight:

- Edits are structural: `Edit::Set | Merge | Upsert` by JSON pointer over `Format::{Json, Jsonc, Toml, Yaml, DotEnv}`.
  Comments and formatting outside the edited values are kept byte for byte. A `Merge` into an object records only the keys you set, so `remove` takes away those and nothing else. `Remove` edits are refused.
- `WriteOwnedFile` refuses to overwrite a file that exists and is not in the manifest.
- The key is never in a command line, a URL, a log or a manifest. `KEY_PLACEHOLDER` (`{{kenari:api-key}}`) is accepted only inside `WriteOwnedFile` contents and `Patch` values, and only when the plan declares a `SecretCopy` for that path; `Op::Run` args and `Op::OpenUrl` refuse it.
- A file with a copy of the key is written with mode 0600 and gets its old mode back on `remove`.
- Directories kenari created are removed again, directories that were there stay.
- Do not edit shell profiles, and do not write outside the target's own files.
- A key the app itself rewrites in normal use (Cline's `providers.kenari.updatedAt`, re-stamped on every run) is listed in the `Patch`'s `volatile` pointers (M4-1): a change to it is not drift, `sync` writes it again and `remove` takes it away with the rest of kenari's keys. List only what the app was seen to rewrite; say in the module doc what is marked, or that nothing is. Each pointer must exist in what your own edits write (applied to an empty file) and be a scalar there: a pointer to an object, to a list, to nothing, or to a value the person had and you did not write is refused as a bug in the module (M4-33, M4-42).

## 2. The install plan

```rust
InstallPlan {
    ops: Vec<Op>,                  // WriteOwnedFile | Patch | Run | OpenUrl | Instruct
    secret_copies: Vec<SecretCopy>,// one per file that will hold the key in plain text
    notices: Vec<Notice>,          // shown with the plan (an empty catalog, a version caveat)
    paste: Option<PasteKey>,       // KeyPlacement::Paste: where in the UI the person pastes it
    env_key: Option<EnvKey>,       // KeyPlacement::Env: the variable the files refer to
}
```

Exactly one of `secret_copies`, `paste`, `env_key` is set for a target that needs a key, and
none for one that does not (a `DeepLink` the app answers with its own prompt): the platform
reads `plan.delivery()` and refuses a plan that declares two (`delivery_is_ambiguous`).

- **Literal:** put `KEY_PLACEHOLDER` where the key goes and declare
  `SecretCopy { path, description }` for every file that gets it. The description is shown to
  the person ("the Kenari key for Fake Literal, in its settings").
- **Paste:** write no key anywhere. Add an `Op::Instruct` step ("Paste the Kenari key into: ...")
  and `paste: Some(PasteKey { into })` with the place in the app in words, for example
  `Zed > Settings > Language Models > Kenari > API key`.
- **Env:** the files refer to the variable (`api_key_env = "ZED_KENARI_KEY"`); set
  `env_key: Some(EnvKey { variable })`. Only for programs started from a shell; a GUI app does
  not see a shell's exports.

For every placement the file edits that do not hold the key are identical, so the plans differ
only in the key slot. Verify each variable or secret store claim against the current release
and say which in the module doc and on the smoke page (`docs/smoke/<id>.md`).

## 3. Key placements and what the CLI does with them

`kenari setup <id>` (or `--persist` for a launch-capable CLI) walks `key_placements()` in the
module's order and takes the first it may use:

| Placement | Needs | What the person sees |
|---|---|---|
| `Literal` | consent for this target: a terminal answer to "Store it there?" naming every file, or `--yes` | the plan with a diff, the consent sentence, then the files written 0600 |
| `Paste` | a terminal (the key is printed once, raw, and never to a pipe or log) | "Paste this key for X into: <where>" once; nothing is written |
| `Env(var)` | nothing | "X reads its key from VAR. To export it: eval \"$(kenari env --harness id)\"" |

A person who declines the copy falls through to the next placement (a target that offers
`[Literal, Paste]` is therefore usable without ever storing a plain-text copy). A setup with no
usable placement stops before any key is made and says why per placement.

What gets stored is a **child key** minted for `(id, host)` (`POST /v1/account/keys`),
`--use-login-key` stores the login key instead (`Literal` only, consent names the risk).
The module never sees which. The key is passed to the executor, which fills the placeholder.
`sync` re-renders with the placement recorded in the manifest (`placement`, `key_kind`), so a
target does not change how it holds the key behind the person's back; a revoked, orphaned or
lost child is replaced and every copy rewritten. The placement is recorded even when the plan
wrote nothing (an empty catalog), so a person who declined a plain-text copy is not asked
again and never gets one from `sync`. A setup that recorded none (older) is asked on a terminal,
and otherwise stops with `kenari sync <id> --yes`. A new copy is written by `sync` only in a
directory a recorded copy is in (one more Junie model), with a notice; a copy anywhere else (a new
VS Code build) is left out until `kenari setup <id>`. A key is printed (Paste) only to a terminal.

## 4. Canary fixtures

Layout, under `crates/kenari-harnesses/fixtures/canary/`:

```
<id>/<scenario>/home/...      # a copy of this tree is the HOME the test runs against
```

Scenarios every real target ships (named like the fakes'):

- `existing`: the app is installed and the user already has their own content in exactly the
  files you will edit: their own providers (one with an `sk-` key that must survive), comments,
  trailing commas, odd indentation, settings outside your keys. Take the shape from
  `research/B-ide.md` / `research/C-other.md` and the current release's own output; where the
  app can be installed headless, generate the file with the app and check the plan against it.
- `fresh`: the app directory exists with nothing of the user's in the files you edit.
- Programmatic `Canary::empty()`: no app directory at all (the app was never started). Setup then
  creates directories, and `remove` takes the ones it made away again.

Add a second `existing-*` scenario for every format quirk worth keeping (a JSONC file with a
BOM, a YAML file with anchors). Fixtures are data: no keys that look like Kenari keys (`kn-`
followed by 8 or more characters), nothing machine specific. The one exception is the key of the
person's own that a target's `existing` scenario holds where kenari writes (Cline's own Kenari
provider): it has to be key-shaped, because that is what makes kenari keep it in the credential
store and not in the manifest (M4-13).

## 5. The helpers

`kenari-exec` with the `targetkit` feature (a dev-dependency of your crate):

```rust
use kenari_exec::targetkit::{self, Canary, Snapshot};

let c = Canary::from_fixture(&fixture("zed", "existing"));      // temp HOME + kenari dirs beside it
let plan = World::new(catalog("rich")).at_home(&c.home).install(&ZED, KeyPlacement::Literal)?;
targetkit::assert_roundtrip(&c, "zed", &plan, KEY);             // the whole contract, below
```

`assert_roundtrip` runs the exit criterion for one plan on one HOME:

1. `install` through the real executor; the key is then in **no file but the declared copies**
   (`assert_key_only_in_declared_copies`), and each copy is mode 0600;
2. `sync` of the same plan changes nothing and rewrites no file;
3. `remove` restores every entry of HOME byte for byte, content, mode and links
   (`Snapshot::diff`), leaves the key nowhere (backups included), and no record of the target.

Other helpers: `targetkit::install / sync / remove` (drive one step), `Canary::{at, read,
write, snapshot, manifest, files_holding}`, `Snapshot::of(path).diff(&other)` (one line per
difference: added, removed, changed with the byte counts or the mode), `opts_for(&plan)`.
`kenari_harnesses::testkit` has `World` (catalog fixtures `rich`, `sparse`, `empty`, `live`;
`World::install`, `at_home`, `detection`), `FakeProbe` for `detect`, and `catalog(name)`.

## 6. What every target's tests contain

Copy `fake_target/tests.rs` and adapt:

1. `detect` on a `FakeProbe` with the app present (installed, version, config paths) and absent.
2. A plan snapshot (`insta`) per placement over the `rich`, `sparse` and `empty` catalogs, with
   the HOME path replaced by `<home>`. The empty catalog installs an empty list and carries a
   warning notice.
3. `assert_roundtrip` on `existing` (with the user's providers and comments), on `fresh`, on
   `Canary::empty()`, and on the empty catalog, for **each** placement.
4. The user's own content is still there while Kenari is set up (assert the comments, the
   other provider, the `sk-` key).
5. Drift both ways with `install::sync` / `install::remove`: an edit **inside** kenari's keys
   stops with the three-way diff (`before kenari:`, `kenari wrote:`, `now:` and the pointer) and
   writes nothing; an edit **outside** them is kept by `sync`.
6. A placement the module does not offer is refused by `install`; `Literal` declares exactly
   the files that hold `KEY_PLACEHOLDER`; `Paste` and `Env` write no key and declare no copy.
7. Catalog text is inert: a model name with quotes, newlines or `${...}` reaches the file only
   as data (the registry test `catalog_text_reaches_every_harnesss_config_as_inert_text` covers
   launch plans; add the same for your plan).
8. Smoke (where the app runs headless on Linux: Kilo CLI, Junie CLI, OpenClaw, Goose CLI): after
   `kenari setup --persist <id> --yes` on a throwaway HOME, a plain invocation reaches
   `kenari-fakegw` with the child key (`Recorded.key_id` is the child's id). Evidence goes in
   `docs/smoke/<id>.md`. GUI-only targets get the file-level canary only.

The registry tests (`crates/kenari-harnesses/src/registry_tests.rs`) hold every registered
harness to the ids, meta, detection and tested-range properties, and only the launch-capable
ones to the launch-plan properties (`launchers()`), so a persistent-only target needs none of
the launch declarations (no guard, no stand-in, no router). To run them against the fakes as
a check of the harness itself: `KENARI_FAKE_TARGETS=1 cargo test -p kenari-harnesses
--features fake-target`.

## 7. End to end through the binary

`crates/kenari/tests/common/persist.rs` is the rig: a HOME, kenari's directories beside it,
the fake gateway with its account endpoints, and the real binary with the fakes registered
(`KENARI_FAKE_TARGETS=1`). A real target registered in `builtin()` needs no switch. Use
`Rig::use_fixture(id, scenario)` to copy a canary fixture into HOME, `Rig::kenari(&[...])` to
run the binary, `rig.gw.children()` for the server-side child lifecycle (`id`, `label`,
`active`, `key`, `parent`), `rig.manifest()`, `rig.stored_children()`, `rig.files_holding(key)`,
`rig.snapshot()`. `common/pty.rs` runs the binary on a pseudo-terminal and types answers, for
consent and paste flows (`tests/interactive.rs`). The persistent tests in `tests/persist.rs`
are the model: `setup --yes`, `setup` then `remove` byte for byte, `sync`, drift, the child
lifecycle, `logout`.

`kenari-fakegw` (also a binary: copy it to a unique file name before running it):
`POST|GET /v1/account/keys`, `DELETE /v1/account/keys/:id` with the server's rules (login key
from `cli-login` only, 30 active children, label `kenari-cli · <tool> · <host>`, 404 for
foreign ids), `GET /v1/account/balance|quota`, and a flag to start the login key as a
dashboard key. It records `key_id` for requests made with a child key.

## 8. What the platform did to the shared crates

For reviewers of the target branches (nothing here needs to change in a target):

- `kenari-core`: `childkeys` (`mint`, `list`, `revoke`, `ChildSecrets` (one store per secret, named by
  the record's `store`), `fingerprint`, `host_name`, typed `ChildKeyError`), `credentials::stored_key`,
  `Paths::shim_dir`.
- `kenari-plan`: `KeyPlacement`, `KeyDelivery`, `PasteKey`, `EnvKey`, `InstallPlan::{paste,
  env_key, delivery}`, `Harness::{key_placements, can_launch, can_persist}`, `InstallCx::placement`.
- `kenari-exec`: `children` (the registry in the manifest), `inspect::check_target`, `shim`,
  `targetkit`, `InstallOpts::{key_kind, placement}`, `HarnessRecord::{key_kind, placement}`,
  `Manifest::{children, pending_revoke}` (version 2, read-only when newer), `HarnessRecord::{key_fp,
  held}` and `install::{Held, HeldStore}` (the user's own keys kept in the credential store),
  `children::lock_target` (one kenari at a time per target; `children::{with_current, forget_child,
  retry_forgets}` act on a child only if the record read under that lock still names its id, M4-37),
  `Manifest::held_pending_release` and `install::retry_held_releases` (a held key that could not be
  deleted stays tracked, M4-36), the launcher's shim guard and PATH exclusion.
- `kenari-harnesses`: `fake_target` (feature `fake-target`, enabled at run time by
  `KENARI_FAKE_TARGETS=1`): `fake-literal`, `fake-paste`, `fake-env`, `fake-manual`.
- `kenari`: `setup`, `sync` (`--yes`), `remove`, `doctor` (`--revoke-unrecorded`), `logout`
  (`--forget-now`), `shim`, `env --harness`, bare `kenari`.

## 9. Not done by the platform

- No real target, in the platform branch. The persistent targets are the modules of
  `m4/targets-a` and `m4/targets-b` (Kilo included: `kenari setup --persist kilo` configures
  `provider.kenari` in Kilo's own config, M4-7); only the fakes are the platform's.
- The Windows shim (a `.cmd`, M4-29) is generated and unit tested; nothing ran it.
- `doctor --probe` sends `Authorization: Bearer` on the Anthropic route as well; if the
  production gateway only accepts `x-api-key` there, the third protocol line will fail until
  that is changed (one line in `probe_protocol`).
