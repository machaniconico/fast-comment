import { existsSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { defineConfig } from "vite";
import { svelte } from "@sveltejs/vite-plugin-svelte";

// Tauri dev: fixed port, no auto-clear so Rust logs survive
const host = process.env.TAURI_DEV_HOST;

const framework = fileURLToPath(new URL("./vendor/live2d-framework/src", import.meta.url));
const available = existsSync(framework);
export default defineConfig({
  define: { __FC_LIVE2D_FRAMEWORK__: JSON.stringify(available) },
  resolve: {
    alias: available ? { "@cubism": framework } : [
      { find: /^@cubism\/.*$/, replacement: fileURLToPath(new URL("./src/mascot/live2d/stub.ts", import.meta.url)) },
    ],
  },
  plugins: [svelte()],
  clearScreen: false,
  build: {
    rollupOptions: {
      input: ['index.html', 'mascot.html'],
      output: {
        onlyExplicitManualChunks: true,
        manualChunks: {
          settings: [fileURLToPath(new URL('./src/lib/components/Settings.svelte', import.meta.url))],
        },
      },
    },
  },
  server: {
    port: 5173,
    strictPort: true,
    host: host || false,
    hmr: host ? { protocol: "ws", host, port: 5174 } : undefined,
    watch: { ignored: ["**/src-tauri/**"] },
  },
});
