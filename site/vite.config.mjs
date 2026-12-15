import { defineConfig } from "vite";

export default defineConfig({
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
