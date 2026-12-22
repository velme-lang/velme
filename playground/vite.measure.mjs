// Stage 1 incremental bytes (D-305, D-309). The Stage 1 binding and the demo pane ship inside the controller, so the
// release gate builds them alone here, minified like the controller and with Svelte left out, to measure the bytes
// Stage 1 adds. This build is never deployed.
import { svelte } from "@sveltejs/vite-plugin-svelte";
import { defineConfig } from "vite";

export default defineConfig({
  plugins: [svelte()],
  define: { __VELME__: "null" },
  build: {
    modulePreload: false,
    assetsInlineLimit: 0,
    target: "es2022",
    rollupOptions: {
      input: process.env.VELME_MEASURE === "shell" ? { shell: "adapter.ts" } : { stage1: "stage1.ts", Demo: "Demo.svelte" },
      external: id => id === "svelte" || id.startsWith("svelte/"),
      preserveEntrySignatures: "strict",
      output: { entryFileNames: "[name].js", chunkFileNames: "[name].js" },
    },
  },
});
