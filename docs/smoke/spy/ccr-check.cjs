// Run kenari's ccr:// link through Claude Code Router's own code (docs/smoke/claude-code-router.md): the deep-link parser
// (`core/src/contracts/deep-link.ts`) and the manifest fetcher (`core/src/providers/manifest-service.ts`, https only, no
// local or private host, JSON, no content encoding, identity check), bundled from its source with esbuild.
// Usage: NODE_OPTIONS=--no-network-family-autoselection node ccr-check.cjs <ccr-app.cjs> <link>
// (the flag: CCR pins the resolved address with a single-address `lookup`, which Node 22's default address
// selection does not accept; Electron's Node does. It is the harness's Node, not kenari's link.)
const c=require(require("path").resolve(process.argv[2]));
(async()=>{
 const link=process.argv[3];
 const req=c.createProviderDeepLinkRequest(link);
 console.log("link ->", JSON.stringify(req.manifest ?? req.error));
 if (!req.manifest) process.exit(1);
 const r=await c.fetchProviderManifest({url:req.manifest.url});
 const p=r.provider;
 console.log("fetched", r.url, "name="+p.name, "base="+p.baseUrl, "protocol="+p.protocol, "models="+p.models.length, "apiKey="+p.apiKey);
 for (const u of ["https://localhost/x.json","https://gw.internal/x.json","https://192.168.1.2/x.json","https://127.0.0.1/x.json"]) {
   try { await c.fetchProviderManifest({url:u}); console.log(u,"fetched?!"); } catch(e){ console.log(u,"->",e.message); }
 }
})().catch(e=>{console.log("ERR",e.message);process.exit(1)});
