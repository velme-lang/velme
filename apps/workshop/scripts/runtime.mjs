import { createHash } from "node:crypto";
import { readFile } from "node:fs/promises";
import { join } from "node:path";

const modules = ["index.mjs", "generated.mjs", "runtime.mjs", "pure-worker.mjs"];
const wasm = "velme_web_bg.wasm";
const stageCommand = "cargo test --locked -p xtask --test browser_gates ac_emb_20_workshop_browser_gate";
export const digest = bytes => createHash("sha256").update(bytes).digest("hex");

export async function stagedRuntime(stage, dist) {
  const assets = new Map();
  const hashes = [];
  let file = "manifest.json";
  try {
    const { sha256, release_id } = JSON.parse(await readFile(join(stage, file), "utf8"));
    for (file of [...modules, "velme_web.js", wasm]) {
      const bytes = await readFile(join(stage, file));
      const hash = digest(bytes);
      if (modules.includes(file)) {
        const source = new URL("../../../crates/velme-web/" + file, import.meta.url);
        if (!bytes.equals(await readFile(source))) throw new Error("source mismatch");
      } else if (hash !== sha256[file] || (file === wasm && hash !== release_id)) {
        throw new Error("digest mismatch");
      }
      hashes.push(hash);
      assets.set(file, bytes);
    }
    const runtimeDir = "runtime/" + digest(hashes.join(""));
    if (dist) {
      file = "manifest.json";
      const manifest = JSON.parse(await readFile(join(dist, file), "utf8"));
      const served = new Set(Object.keys(manifest).filter(name => name.startsWith("runtime/")));
      for (const [name, bytes] of assets) {
        file = runtimeDir + "/" + name;
        if (!served.delete(file) || !bytes.equals(await readFile(join(dist, file)))) throw new Error("build mismatch");
      }
      if (served.size) {
        file = served.values().next().value;
        throw new Error("unexpected runtime file");
      }
    }
    return { assets, runtimeDir };
  } catch (cause) {
    throw new Error(`Missing or stale workshop runtime (${file}). Run ${stageCommand} at the workspace root and rebuild.`, { cause });
  }
}
