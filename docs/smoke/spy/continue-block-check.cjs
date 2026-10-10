// Load a Continue local models block the way the extension's core does (docs/smoke/continue.md).
//
// `core/config/yaml/loadYaml.ts` (v2.0.0-vscode) unrolls the person's config.yaml with every YAML file
// of `~/.continue/models/` (and the other block types) injected as local blocks, renders secrets with
// the local platform client, and validates the result with `validateConfigYaml`. This does the same
// with `packages/config-yaml` built from that tag (a stub platform client resolves no secret), then
// prints what Continue would have, and reports every key of a model entry the schema did not keep
// (zod strips unknown keys without a word: a misspelled field would otherwise pass).
// Usage: node continue-block-check.cjs <config-yaml.cjs> <config.yaml> <block.yaml>...
const fs = require("fs");
const path = require("path");
const YAML = require(path.join(path.dirname(path.resolve(process.argv[2])), "node_modules", "yaml"));
const c = require(path.resolve(process.argv[2]));
const configPath = path.resolve(process.argv[3]);
const blocks = process.argv.slice(4).map((f) => path.resolve(f));
(async () => {
  const problems = [];
  const platformClient = { resolveFQSNs: async (fqsns) => fqsns.map(() => undefined) };
  const registry = new c.RegistryClient({ rootPath: path.dirname(configPath) });
  const result = await c.unrollAssistantFromContent(
    { uriType: "file", fileUri: configPath },
    fs.readFileSync(configPath, "utf8"),
    registry,
    {
      renderSecrets: true,
      currentUserSlug: "",
      platformClient,
      injectBlocks: blocks.map((f) => ({ uriType: "file", fileUri: f, content: fs.readFileSync(f, "utf8") })),
    },
  );
  for (const e of result.errors ?? []) problems.push("unroll: " + (e.message ?? JSON.stringify(e)));
  const config = result.config;
  if (!config) problems.push("no config came back");
  else {
    for (const e of c.validateConfigYaml(config)) problems.push("validate: " + (e.message ?? JSON.stringify(e)));
    console.log(`config "${config.name}" has ${config.models?.length ?? 0} models:`);
    for (const m of config.models ?? []) {
      const caps = (m.capabilities ?? []).join("+");
      const key = typeof m.apiKey === "string" ? m.apiKey.replace(/kn-[0-9a-f]{8,}/, "kn-<child key>") : m.apiKey;
      console.log(`  ${JSON.stringify(m.name)} provider=${m.provider} model=${m.model} apiBase=${m.apiBase ?? "-"} apiKey=${key} roles=${(m.roles ?? []).join("+")} capabilities=${caps || "-"}`);
    }
  }
  // Keys of the block's own entries that the schema drops.
  for (const f of blocks) {
    const doc = YAML.parse(fs.readFileSync(f, "utf8"));
    for (const entry of doc.models ?? []) {
      const r = c.modelSchema.safeParse(entry);
      if (!r.success) problems.push(`${path.basename(f)}: model ${entry.model}: ${r.error.issues.map((i) => i.path.join(".") + ": " + i.message).join(", ")}`);
      else {
        const dropped = [];
        const walk = (a, b, at) => {
          for (const k of Object.keys(a ?? {})) {
            if (!b || !(k in b)) dropped.push(at + k);
            else if (a[k] && typeof a[k] === "object" && !Array.isArray(a[k])) walk(a[k], b[k], at + k + ".");
          }
        };
        walk(entry, r.data, "");
        if (dropped.length) problems.push(`${path.basename(f)}: model ${entry.model}: keys the schema dropped: ${dropped.join(", ")}`);
      }
    }
  }
  console.log(problems.length ? "PROBLEMS" : "accepted");
  for (const p of problems) console.log("  - " + p);
  process.exit(problems.length ? 1 : 0);
})();
