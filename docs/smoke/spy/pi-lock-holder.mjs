// usage: pi-lock-holder.mjs save|hold <pi-coding-agent dir> <auth.json> <login name> [hold ms]
// Uses Pi's own FileAuthStorageBackend, so the lock directory, its mtime updates and the
// read-modify-write are exactly Pi's (proper-lockfile, realpath off, stale 30 s).
import { writeFileSync } from "node:fs";
const [mode, root, path, name, ms] = process.argv.slice(2);
const { FileAuthStorageBackend } = await import(`${root}/dist/core/auth-storage.js`);
const backend = new FileAuthStorageBackend(path);
const add = (current) => ({ ...JSON.parse(current ?? "{}"), [name]: { type: "api_key", key: `sk-${name}` } });
if (mode === "save") {
  backend.withLock((current) => ({ result: undefined, next: JSON.stringify(add(current)) }));
} else {
  await backend.withLockAsync(async (current) => {
    if (process.env.LOCKED) writeFileSync(process.env.LOCKED, "");
    await new Promise((r) => setTimeout(r, Number(ms)));
    // NOWRITE: a refresh that found nothing to change, which leaves the file as it was.
    return { result: undefined, next: process.env.NOWRITE ? undefined : JSON.stringify(add(current)) };
  });
}
