import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// Tauri 开发模式通过 `vite dev` 提供前端；生产构建输出到 dist/（tauri.conf.json 引用）
export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
  },
  build: {
    target: "es2021",
    outDir: "dist",
  },
});
