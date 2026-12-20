import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import JavaScriptObfuscator from "javascript-obfuscator";

const host = process.env.TAURI_DEV_HOST;

export default defineConfig({
  plugins: [
    react(),
    {
      name: "obfuscate-release-bundle",
      apply: "build",
      enforce: "post",
      renderChunk: {
        order: "post",
        handler(code) {
          const obfuscated = JavaScriptObfuscator.obfuscate(code, {
            target: "browser-no-eval",
            compact: true,
            identifierNamesGenerator: "hexadecimal",
            renameGlobals: false,
            sourceMap: false,
            stringArray: true,
            stringArrayThreshold: 0.5,
          });
          return { code: obfuscated.getObfuscatedCode(), map: null };
        },
      },
    },
  ],
  clearScreen: false,
  build: {
    sourcemap: false,
    minify: "oxc",
  },
  server: {
    port: 1420,
    strictPort: true,
    host: host || false,
    hmr: host ? { protocol: "ws", host, port: 1421 } : undefined,
    watch: { ignored: ["**/src-tauri/**"] },
  },
});
