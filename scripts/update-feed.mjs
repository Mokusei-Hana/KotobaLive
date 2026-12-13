// Run after package.py app. The private key is only needed by the publishing job.
import { createHash, createPrivateKey, createPublicKey, sign, verify } from "node:crypto";
import { createReadStream, copyFileSync, existsSync, readFileSync, readdirSync, statSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const dir = "src-tauri/target/packages";
const env = process.env;
const read = path => readFileSync(path, "utf8").trim();
if (process.argv[2] === "sign") {
  const payload = read("feed-payload.json");
  const key = createPrivateKey(env.KOTOBA_UPDATE_PRIVATE_KEY);
  const pub = createPublicKey(key);
  if (key.asymmetricKeyType !== "ed25519" ||
      Buffer.from(pub.export({ format: "jwk" }).x, "base64url").toString("hex") !== env.KOTOBA_UPDATE_PUBLIC_KEY)
    throw Error("Ed25519 key pair mismatch");
  function writeSigned(path, payload) {
    const signature = sign(null, Buffer.from(payload), key);
    if (!verify(null, Buffer.from(payload), pub, signature)) throw Error("Signature failed");
    writeFileSync(path, JSON.stringify({ payload, signature: signature.toString("hex") }));
  }
  writeSigned("feed.json", payload);
  // Old clients only know the source repo. Offer just the core update there.
  const legacy = JSON.parse(payload);
  legacy.files = legacy.files.filter(f => f.kind === "app" || f.kind === "resource");
  writeSigned("legacy-feed.json", JSON.stringify(legacy));
} else {
  const { version } = JSON.parse(read("src-tauri/tauri.conf.json"));
  const channel = version.includes("-beta.") ? "beta" : "stable";
  async function describe(kind, name, asset, revision = version) {
    const path = join(dir, asset);
    const hash = createHash("sha256");
    for await (const data of createReadStream(path)) hash.update(data);
    const sha256 = hash.digest("hex");
    return { kind, name, asset, sha256, size: statSync(path).size,
      version: kind === "resource" ? "0.0.0+" + sha256.slice(0, 16) : revision };
  }
  const files = [];
  const vc = "src-tauri/vc-runtime";
  for (const [kind, path] of [
    ["app", "src-tauri/target/release/kotobalive.exe"],
    ...readdirSync(vc).filter(f => f.endsWith(".dll")).sort().map(f => ["app", join(vc, f)]),
    ...["LICENSE","README.md","README_ZH.md","src-tauri/resources/BUILTIN_DICT_LICENSE.md"].map(f => ["resource", f])
  ]) {
    const name = path.split(/[\\/]/).pop();
    const asset = "delta-" + name;
    copyFileSync(path, join(dir, asset));
    files.push(await describe(kind, name, asset));
  }
  const cuda = read("src-tauri/cuda-version.txt");
  files.push(await describe("cuda", "cuda", `KotobaLive_CUDA_${cuda}_x64.tar.xz`, cuda));
  // Optional preset model revisions can reference existing immutable release assets.
  for (const model of JSON.parse(read("scripts/update-models.json"))) {
    if (!/^ggml-[\w.-]+\.bin$/.test(model.name) || !/^[a-f0-9]{64}$/.test(model.sha256)
        || !Number.isSafeInteger(model.size) || model.size <= 0 || !/^(?:asr-[a-z0-9-]+-)?v[\w.-]+$/.test(model.tag))
      throw Error("Invalid model metadata");
    const { name, version, tag, size, sha256 } = model;
    files.push({ name, version, tag, size, sha256, kind: "model", asset: name });
  }
  const full = await describe("app", "full", `KotobaLive_${version}_x64-portable.zip`);
  const log = `releases/${version}.md`;
  const notes = existsSync(log) ? read(log) : env.RELEASE_NOTES || "KotobaLive " + version;
  const sequence = Number(env.GITHUB_RUN_NUMBER || 1);
  const delta_tag = `delta-v${version}`;
  writeFileSync(join(dir, "feed-payload.json"), JSON.stringify({channel, version, sequence, notes, delta_tag, files, full}));
}
