import { defineConfig } from "vite";
export default defineConfig({
  build: {
    // The host's CSP forbids data: URIs, so nothing may be inlined.
    assetsInlineLimit: 0,
    // One file on purpose: the host embeds it, and it carries the Russian and English
    // catalogs so that both draw without a request (about 160 KB gzipped in all).
    chunkSizeWarningLimit: 700,
    rollupOptions: {
      output: {
        entryFileNames: "panel.js",
        // Fonts keep stable names: the Rust host embeds and serves them by path.
        assetFileNames: (asset) =>
          asset.names.some((name) => name.endsWith(".woff2"))
            ? "fonts/[name][extname]"
            : "panel.[ext]",
      },
    },
  },
});
