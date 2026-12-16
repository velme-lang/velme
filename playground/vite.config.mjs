import { svelte } from "@sveltejs/vite-plugin-svelte";
import { defineConfig } from "vite";

export default defineConfig({
  plugins: [svelte()],
  define: { __VELME__: process.env.VELME_RUNTIME ?? "null" },
  build: {
    modulePreload: false,
    assetsInlineLimit: 0,
    target: "es2022",
    rollupOptions: {
      output: { entryFileNames: "assets/controller-[hash].js" },
    },
  },
});
