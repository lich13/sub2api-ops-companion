import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
export default defineConfig({
  plugins: [react()],
  build: {
    target: ["chrome98"],
    rolldownOptions: {
      output: {
        codeSplitting: {
          groups: [
            {
              name: "react-vendor",
              test: /node_modules[\\/](react|react-dom|scheduler)[\\/]/,
              priority: 30,
            },
            {
              name: "tauri-vendor",
              test: /node_modules[\\/]@tauri-apps[\\/]/,
              priority: 25,
            },
            {
              name: "icons",
              test: /node_modules[\\/]lucide-react[\\/]/,
              priority: 20,
            },
            {
              name: "lazy-shared",
              test: /desktop[\\/]src[\\/](DiagnosticText|ProxyOptions|FingerprintBankStatus|dialogs\.css|settings\.css)/,
              includeDependenciesRecursively: false,
              priority: 10,
            },
            {
              // The entry imports this chunk before its own body runs, so nothing here may import from the entry.
              name: "app-shared",
              test: /desktop[\\/]src[\\/](bridge|protocol|pollBackoff|bridgeError|dialogFocus|priorities|types|Sheet|ConfirmDiscardDialog|useDocumentVisible|useCursorFeed|mobile)\.|vite[\\/]preload-helper/,
              includeDependenciesRecursively: false,
              priority: 5,
            },
          ],
        },
      },
    },
  },
  server: { port: 1420, strictPort: true },
  clearScreen: false,
});
