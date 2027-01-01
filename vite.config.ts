import { defineConfig } from "vite"
import react from "@vitejs/plugin-react"

export default defineConfig({
  plugins: [
    react(),
    {
      // Settings search and sync error filtering need the English keys
      // without loading every Chinese translation into the settings page.
      name: "message-keys",
      enforce: "pre",
      transform(source, id) {
        if (id.endsWith(".json?keys")) return JSON.stringify(Object.keys(JSON.parse(source)))
      },
    },
  ],
  server: { host: "127.0.0.1", port: 1420, strictPort: true, watch: { ignored: ["**/src-tauri/**"] } },
  build: {
    target: "es2022",
    rollupOptions: {
      output: {
        manualChunks(id) {
          if (id.includes("/node_modules/@xterm/")) return "xterm"
          if (/\/node_modules\/(react|react-dom|scheduler)\//.test(id)) return "react"
        },
      },
    },
  },
})
