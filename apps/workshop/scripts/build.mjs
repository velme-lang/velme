import { createHash } from "node:crypto";
import { mkdir, readFile, readdir, stat, writeFile } from "node:fs/promises";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { build } from "vite";
import { svelte } from "@sveltejs/vite-plugin-svelte";

const root = fileURLToPath(new URL("../", import.meta.url));
const project = resolve(root, "../../examples/workshop");
const stage = resolve(process.argv[2] ?? join(root, "../../target/browser-release"));
const outDir = resolve(process.argv[3] ?? join(root, "dist"));
const runtime = ["index.mjs", "generated.mjs", "runtime.mjs", "pure-worker.mjs", "velme_web.js", "velme_web_bg.wasm"];
const digest = bytes => createHash("sha256").update(bytes).digest("hex");

for (const file of runtime) {
  if (!(await stat(join(stage, file)).catch(() => null))?.isFile()) {
    console.error(`Missing staged runtime file ${file}. Run cargo xtask verify at the workspace root or use npm run build -- <staged-runtime-directory>.`);
    process.exit(1);
  }
}

const read = file => readFile(join(project, file), "utf8");
const path = "registration.velme";
const artifacts = [];
for (const file of (await readdir(join(project, ".velme/artifacts"))).sort()) {
  if (file.endsWith(".json")) {
    artifacts.push([file.slice(0, -5).replace("-", ":"), await read(join(".velme/artifacts", file))]);
  }
}
const snapshot = JSON.stringify({
  path, source: await read(path), lock: await read("velme.lock"), artifacts,
  policy: JSON.parse(await read("policy.json")),
});
// Only content-addressed worker dependencies may be reused without revalidation.
const assets = new Map();
for (const file of runtime) assets.set(file, await readFile(join(stage, file)));
const hashes = [...assets.values()].map(digest);
const runtimeDir = "runtime/" + digest(hashes.join(""));
const integrity = {
  wasmUrl: `/${runtimeDir}/velme_web_bg.wasm`,
  snapshotSha256: digest(snapshot),
  wasmSha256: digest(assets.get("velme_web_bg.wasm")),
};

// Keep the worker and both public entry points beside the same runtime.mjs.
const external = new Map([
  ["@velme/runtime", `/${runtimeDir}/index.mjs`],
  ["@velme/runtime/generated", `/${runtimeDir}/generated.mjs`],
  ["../../../examples/workshop/generated/bindings.mjs", "/program/bindings.mjs"],
]);
await build({
  root, configFile: false, publicDir: false, logLevel: "warn",
  plugins: [svelte(), {
    name: "workshop-externals",
    enforce: "pre",
    resolveId(id) {
      if (external.has(id)) return { id: external.get(id), external: "absolute" };
    },
  }],
  define: { __WORKSHOP_INTEGRITY__: JSON.stringify(integrity) },
  build: {
    outDir, emptyOutDir: outDir === join(root, "dist"), modulePreload: false,
    rolldownOptions: {
      output: { entryFileNames: "app.js", assetFileNames: "app[extname]" },
    },
  },
});
await mkdir(join(outDir, runtimeDir), { recursive: true });
await mkdir(join(outDir, "program"), { recursive: true });
for (const [file, bytes] of assets) await writeFile(join(outDir, runtimeDir, file), bytes);
const bindings = await read("generated/bindings.mjs");
await writeFile(join(outDir, "program/bindings.mjs"),
  bindings.replace("@velme/runtime/generated", external.get("@velme/runtime/generated")));
await writeFile(join(outDir, "program/snapshot.json"), snapshot);
const headers = await readFile(join(root, "_headers"), "utf8");
await writeFile(join(outDir, "_headers"), headers.replaceAll("{runtimeDir}", runtimeDir));

// The manifest and the hosting rules are metadata, never served.
const manifest = {};
for (const file of (await readdir(outDir, { recursive: true })).sort()) {
  const name = file.replaceAll("\\", "/");
  if (["_headers", "manifest.json"].includes(name) || !(await stat(join(outDir, file))).isFile()) continue;
  const bytes = await readFile(join(outDir, file));
  manifest[name] = { sha256: digest(bytes), size: bytes.length };
}
await writeFile(join(outDir, "manifest.json"), JSON.stringify(manifest, null, 2) + "\n");
console.log("Workshop built with the staged runtime.");
