// Windows smoke test. Build only a debug helper with an ephemeral signing key.
import { generateKeyPairSync, createHash } from "node:crypto";
import { execFileSync } from "node:child_process";
import { join, resolve } from "node:path";
import { mkdirSync, mkdtempSync, readFileSync, writeFileSync, copyFileSync, existsSync } from "node:fs";
import assert from "node:assert/strict";
import { setTimeout as sleep } from "node:timers/promises";

const target = resolve("src-tauri/target");
const root = mkdtempSync(join(target, "update-smoke-"));
const { publicKey, privateKey } = generateKeyPairSync("ed25519");
const env = { ...process.env, KOTOBA_UPDATE_PUBLIC_KEY:
  Buffer.from(publicKey.export({format:"jwk"}).x, "base64url").toString("hex") };
const version = JSON.parse(readFileSync("src-tauri/tauri.conf.json")).version;
const channel = version.includes("-beta.") ? "beta" : "stable";
execFileSync("cargo", ["build","--locked","--bin","kotobalive"], {cwd:"src-tauri",env,stdio:"inherit"});
const fixture = join(root,"fixture.rs");
writeFileSync(fixture, `
fn main(){
  if std::env::args().any(|a|a=="--update-test"){
    if std::path::Path::new("fail").exists(){std::process::exit(1)}
    std::fs::write(".kotoba-update/healthy","ok").unwrap();
    std::thread::sleep(std::time::Duration::from_secs(1));
  } else {std::fs::write("restored","ok").unwrap();}
}`);
const exe = join(root,"kotobalive.exe");
execFileSync("rustc",[fixture,"-o",exe]);
const bytes = readFileSync(exe);
const file = {kind:"app",name:"kotobalive.exe",version,asset:"delta-kotobalive.exe",
  size:bytes.length,sha256:createHash("sha256").update(bytes).digest("hex")};
const payload = {channel,version,notes:"Smoke",sequence:1,files:[file],full:{...file,name:"full"}};
writeFileSync(join(root,"feed-payload.json"),JSON.stringify(payload));
execFileSync(process.execPath,[resolve("scripts/update-feed.mjs"),"sign"],{cwd:root,env:{
  ...env,KOTOBA_UPDATE_PRIVATE_KEY:privateKey.export({format:"pem",type:"pkcs8"}).toString()}});
const signed = JSON.parse(readFileSync(join(root,"feed.json")));
for(const scenario of ["success","fail","tamper","recover"]){
  const base = join(root,scenario);
  const dir = join(base,".kotoba-update");
  const portable = scenario==="success" || scenario==="recover";
  const data = portable ? join(base,"data") : join(root,"AppData",scenario);
  mkdirSync(dir,{recursive:true});
  mkdirSync(data,{recursive:true});
  writeFileSync(join(data,"config.json"),"preserve");
  writeFileSync(join(data,"updates.json"),JSON.stringify({channel,automatic:false,sequence:[1,1]}));
  if(portable)writeFileSync(join(base,"portable"),"");
  const helper = join(dir,"Updater.exe");
  copyFileSync(join(target,"debug/kotobalive.exe"),helper);
  const old = Buffer.concat([bytes,Buffer.from("old")]);
  const dest = join(base,file.name);
  writeFileSync(dest,old);
  if(scenario==="fail")writeFileSync(join(base,"fail"),"");
  const envelope = {...signed};
  if(scenario==="tamper")envelope.payload+=" ";
  const plan = {channel,from:version,names:[file.name],data,envelope};
  writeFileSync(join(dir,"pending.json"),JSON.stringify(plan));
  writeFileSync(join(dir,file.sha256+".bin"),bytes);
  if(scenario==="recover"){
    writeFileSync(join(dir,"0.bak"),old);
    writeFileSync(dest,bytes);
    writeFileSync(join(dir,"journal.json"),JSON.stringify({plan,existed:[true]}));
  }
  const pid = execFileSync(process.execPath,["-p","process.pid"]).toString().trim();
  execFileSync(helper,[scenario==="recover"?"--recover":"--apply",pid],{cwd:dir,timeout:15000});
  for(let i=0; scenario!=="success" && !existsSync(join(base,"restored")) && i<50; i++)await sleep(100);
  assert.equal(existsSync(join(base,"restored")),scenario!=="success");
  assert.equal(existsSync(join(base,"portable")),portable);
  assert.equal(readFileSync(dest).length,scenario==="success"?bytes.length:old.length);
  assert.equal(readFileSync(join(data,"config.json"),"utf8"),"preserve");
  assert.ok(!existsSync(join(dir,"journal.json")) && !existsSync(join(dir,"pending.json")));
  console.log("PASS",scenario);
}
