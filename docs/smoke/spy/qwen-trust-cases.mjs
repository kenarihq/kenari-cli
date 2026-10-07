// Records cases for crates/kenari-harnesses/src/qwen/trust/cases.json from the real
// Qwen Code 0.25.0 `isWorkspaceTrusted` (R77). Run: node qwen-trust-cases.mjs <seed> <out.json>
// with Qwen installed under QWEN (below) and a scratch tree under ROOT (below); a different
// seed gives different random cases. The paths in a case are under /t, which stands for ROOT.
import fs from 'node:fs';
import path from 'node:path';
const QWEN=process.env.QWEN||(process.env.P||'/tmp/m3d')+'/inst/qwen/node_modules/@qwen-code/qwen-code';
const base=QWEN+'/chunks/';
const m = await import(base+'chunk-WCWHQ4LL.js');
const ROOT=process.env.ROOT||(process.env.P||'/tmp/m3d')+'/diff/fs';
fs.rmSync(ROOT,{recursive:true,force:true});
for (const d of ['real/proj/sub','real/proj/sub/deep','real/other','real/proj2','work/a/b','work/a/c','solo']) fs.mkdirSync(`${ROOT}/${d}`,{recursive:true});
fs.symlinkSync(`${ROOT}/real`,`${ROOT}/link`);
fs.symlinkSync(`${ROOT}/real/proj`,`${ROOT}/plink`);
fs.symlinkSync(`${ROOT}/work/a`,`${ROOT}/work/alink`);
const links={'/t/link':'/t/real','/t/plink':'/t/real/proj','/t/work/alink':'/t/work/a'};
const dirs=['/t','/t/real','/t/real/proj','/t/real/proj/sub','/t/real/proj/sub/deep','/t/real/other','/t/real/proj2','/t/link','/t/link/proj','/t/link/proj/sub','/t/plink','/t/plink/sub','/t/work','/t/work/a','/t/work/a/b','/t/work/a/c','/t/work/alink','/t/work/alink/b','/t/solo'];
const ghost=['/t/nowhere','/t/real/proj/missing','/t/real/pro','/t/work/a/b/ghost'];
let seed=Number(process.argv[2]||1); const rnd=()=>{seed=(seed*1664525+1013904223)%4294967296;return seed/4294967296};
const pick=a=>a[Math.floor(rnd()*a.length)];
const levels=['TRUST_FOLDER','TRUST_PARENT','DO_NOT_TRUST','TRUST_FOLDER','DO_NOT_TRUST','TRUST_PARENT','SOMETHING_ELSE'];
function rulePath(cwd){
  const k=rnd();
  if(k<0.6) return pick(dirs);
  if(k<0.7) return pick(ghost);
  if(k<0.78) return pick(dirs)+'/';
  if(k<0.86) return pick(dirs)+'/sub/..';
  if(k<0.93) return pick(['.','..','sub','../other','proj','b','../..']);
  return pick(dirs)+'/./';
}
function sub(p){ return p.startsWith('/t')?ROOT+p.slice(2):p }
function run(c){
  const rules={}; for(const [p,l] of Object.entries(c.rules)) rules[sub(p)]=l;
  process.chdir(sub(c.cwd));
  const settings = c.enabled ? {security:{folderTrust:{enabled:true}}} : {};
  m.resetTrustedFoldersForTesting?.();
  const r = m.isWorkspaceTrusted(settings, rules, sub(c.cwd));
  return r.isTrusted ?? false;
}
const cases=[];
const hand=[
 {enabled:false,rules:{},cwd:'/t/real/proj'},
 {enabled:true,rules:{},cwd:'/t/real/proj'},
 {enabled:true,rules:{'/t/real/proj':'TRUST_FOLDER'},cwd:'/t/real/proj'},
 {enabled:true,rules:{'/t/real/proj':'TRUST_FOLDER'},cwd:'/t/real/proj/sub/deep'},
 {enabled:true,rules:{'/t/real/proj':'TRUST_FOLDER'},cwd:'/t/real/proj2'},
 {enabled:true,rules:{'/t/real/pro':'TRUST_FOLDER'},cwd:'/t/real/proj'},
 {enabled:true,rules:{'/t/real/proj':'TRUST_PARENT'},cwd:'/t/real/other'},
 {enabled:true,rules:{'/t/real/proj':'TRUST_PARENT'},cwd:'/t/real'},
 {enabled:true,rules:{'/t/real/proj':'TRUST_PARENT'},cwd:'/t'},
 {enabled:true,rules:{'/t/real':'TRUST_FOLDER','/t/real/proj':'DO_NOT_TRUST'},cwd:'/t/real/proj/sub'},
 {enabled:true,rules:{'/t/real':'DO_NOT_TRUST','/t/real/proj':'TRUST_FOLDER'},cwd:'/t/real/proj/sub'},
 {enabled:true,rules:{'/t/real/proj':'DO_NOT_TRUST'},cwd:'/t/real/proj'},
 {enabled:true,rules:{'/t/real/proj':'TRUST_FOLDER','/t/real/proj/':'DO_NOT_TRUST'},cwd:'/t/real/proj'},
 {enabled:true,rules:{'/t/link':'TRUST_FOLDER'},cwd:'/t/real/proj'},
 {enabled:true,rules:{'/t/real':'TRUST_FOLDER'},cwd:'/t/link/proj'},
 {enabled:true,rules:{'/t/link':'TRUST_FOLDER','/t/real/proj':'DO_NOT_TRUST'},cwd:'/t/link/proj'},
 {enabled:true,rules:{'/t/plink':'DO_NOT_TRUST','/t/real':'TRUST_FOLDER'},cwd:'/t/real/proj/sub'},
 {enabled:true,rules:{'/t/real/other':'TRUST_PARENT'},cwd:'/t/real/proj'},
 {enabled:true,rules:{'/t/real/proj':'MAYBE'},cwd:'/t/real/proj'},
 {enabled:true,rules:{'sub':'TRUST_FOLDER'},cwd:'/t/real/proj'},
 {enabled:true,rules:{'..':'TRUST_FOLDER'},cwd:'/t/real/proj'},
 {enabled:true,rules:{'.':'DO_NOT_TRUST'},cwd:'/t/real/proj/sub'},
 {enabled:true,rules:{'/t/real/proj/sub/..':'TRUST_PARENT'},cwd:'/t/real/proj2'},
 {enabled:true,rules:{'/t/work/alink':'TRUST_PARENT'},cwd:'/t/work/a/b'},
 {enabled:true,rules:{'/t':'TRUST_FOLDER'},cwd:'/t/solo'},
];
for(const c of hand) cases.push(c);
while(cases.length<260){
  const cwd=pick(dirs);
  const n=Math.floor(rnd()*5);
  const rules={}; for(let i=0;i<n;i++) rules[rulePath(cwd)]=pick(levels);
  cases.push({enabled:rnd()<0.9,rules,cwd});
}
const out=cases.map(c=>({...c, links, expect: run(c)}));
fs.writeFileSync(process.argv[3]||'trust_cases.json', JSON.stringify(out,null,1));
const t=out.filter(c=>c.expect).length; console.log(out.length,'cases',t,'trusted');
