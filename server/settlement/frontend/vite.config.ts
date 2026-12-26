import { constants, brotliCompressSync, gzipSync } from "node:zlib";
import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { defineConfig, type Plugin } from "vite";
import react from "@vitejs/plugin-react";
import pkg from "./package.json" with { type: "json" };

function precompressAssets(): Plugin {
  let outDir = "dist";
  return {
    name: "precompress-assets",
    apply: "build",
    configResolved(config) {
      outDir = resolve(config.root, config.build.outDir);
    },
    closeBundle() {
      const assetsDir = join(outDir, "assets");
      let entries: string[];
      try {
        entries = readdirSync(assetsDir);
      } catch {
        return;
      }
      for (const name of entries) {
        if (!/\.(js|css|svg)$/.test(name)) continue;
        const full = join(assetsDir, name);
        const raw = readFileSync(full);
        if (raw.byteLength < 512) continue;
        const br = brotliCompressSync(raw, {
          params: {
            [constants.BROTLI_PARAM_QUALITY]: 11,
            [constants.BROTLI_PARAM_SIZE_HINT]: raw.byteLength,
          },
        });
        if (br.byteLength < raw.byteLength) {
          writeFileSync(`${full}.br`, br);
        }
        const gz = gzipSync(raw, { level: 9 });
        if (gz.byteLength < raw.byteLength) {
          writeFileSync(`${full}.gz`, gz);
        }
      }
    },
  };
}

export default defineConfig({
  base: "/settlement/",
  define: {
    __APP_VERSION__: JSON.stringify(pkg.version),
  },
  plugins: [react(), precompressAssets()],
  build: {
    rolldownOptions: {
      output: {
        codeSplitting: {
          groups: [
            {
              name: "vendor",
              test: /[\\/]node_modules[\\/](react|react-dom|scheduler)[\\/]/,
            },
          ],
        },
      },
    },
  },
  server: {
    proxy: {
      "/settlement/api": "http://127.0.0.1:18082",
      "/settlement/sso": "http://127.0.0.1:18082",
    },
  },
});
