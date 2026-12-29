import { defineConfig } from "vite"
import react from "@vitejs/plugin-react"

export default defineConfig({
  plugins: [react()],
  server: { host: "127.0.0.1", port: 1420, strictPort: true, watch: { ignored: ["**/src-tauri/**"] } },
  build: {
    target: "es2022",
    rollupOptions: {
      output: {
        manualChunks(id) {
          if (id.includes("/src/i18n/") || id.endsWith("/src/zh.json")) return "translations"
          if (id.includes("/node_modules/@xterm/")) return "xterm"
          if (/\/node_modules\/(react|react-dom|scheduler)\//.test(id)) return "react"
        },
      },
    },
  },
})
