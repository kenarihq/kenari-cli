// What Qwen Code 0.25.0 itself does with a project's modelProviders, by its own loadSettings.
// usage: HOME=<fake home> [QWEN_CODE_TRUSTED_FOLDERS_PATH=...] node qwen-native-trust.mjs <workspace>
const QWEN=process.env.QWEN||(process.env.P||'/tmp/m3d')+'/inst/qwen/node_modules/@qwen-code/qwen-code';
const m = await import(QWEN+'/chunks/chunk-WIGD7KNM.js');
const s = m.loadSettings(process.argv[2]);
const ids=[]; for (const l of Object.values(s.merged.modelProviders||{})) for (const e of l) ids.push(e.id);
console.log(JSON.stringify({isTrusted: s.isTrusted, workspaceModelProviders: Object.values(s.workspace.settings.modelProviders||{}).flat().map(e=>e.id), mergedModelProviderIds: ids}));
