// Run a Zoo Code import file through the extension's own schemas (docs/smoke/zoo-code.md).
//
// Zoo's `importSettingsFromPath` (src/core/config/importExport.ts, 3.88.0) parses the file with a
// lenient schema, sanitises each profile (an unknown apiProvider is dropped), validates it with
// `providerSettingsWithIdSchema` and skips the profile on an error. zod strips unknown keys without
// a word, so this also reports every key of a profile that the schema did not keep: a misspelled
// field name would otherwise pass. The schemas come from `packages/types` built with esbuild
// (recipe in the page); usage: node zoo-import-check.cjs <types.cjs> <import.json>...
const path = require("path");
const fs = require("fs");
const t = require(path.resolve(process.argv[2]));
let bad = 0;
for (const file of process.argv.slice(3)) {
  const raw = JSON.parse(fs.readFileSync(file, "utf8"));
  const pp = raw.providerProfiles;
  const problems = [];
  if (typeof pp?.currentApiConfigName !== "string") problems.push("currentApiConfigName is not a string");
  if (typeof pp?.apiConfigs !== "object" || pp.apiConfigs === null) problems.push("apiConfigs is not a record");
  const kept = [];
  for (const [name, cfg] of Object.entries(pp?.apiConfigs ?? {})) {
    if (cfg.apiProvider !== undefined && !t.isProviderName(cfg.apiProvider)) {
      problems.push(`profile ${name}: apiProvider ${cfg.apiProvider} is not a provider of this release`);
      continue;
    }
    const r = t.providerSettingsWithIdSchema.safeParse(cfg);
    if (!r.success) {
      problems.push(`profile ${name} would be skipped: ${r.error.issues.map((i) => i.path.join(".") + ": " + i.message).join(", ")}`);
      continue;
    }
    const dropped = Object.keys(cfg).filter((k) => !(k in r.data));
    if (dropped.length) problems.push(`profile ${name}: keys the schema dropped: ${dropped.join(", ")}`);
    if (!(pp.currentApiConfigName in pp.apiConfigs)) problems.push("currentApiConfigName names no profile");
    kept.push({ name, apiProvider: r.data.apiProvider, id: r.data.id, keys: Object.keys(r.data).sort() });
  }
  const gs = raw.globalSettings ?? {};
  for (const k of Object.keys(gs)) if (!(k in t.globalSettingsSchema.shape)) problems.push(`globalSettings.${k} is unknown`);
  console.log(`${path.basename(file)}: ${problems.length ? "PROBLEMS" : "accepted"}`);
  for (const k of kept) console.log(`  profile ${JSON.stringify(k.name)} provider=${k.apiProvider} id=${k.id} fields=${k.keys.join(",")}`);
  for (const p of problems) console.log("  - " + p);
  if (problems.length) bad++;
}
process.exit(bad ? 1 : 0);
