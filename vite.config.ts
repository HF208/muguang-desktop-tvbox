// Vite 配置：仅 react 插件，前端零第三方运行时依赖；端口与 Tauri devUrl 对齐。
import { defineConfig } from 'vite'
import react from '@vitejs/plugin-react'

export default defineConfig({
  plugins: [react()],
  // Tauri 约定：dev server 端口固定，TAURI_ 前缀环境变量需注入前端
  envPrefix: ['VITE_', 'TAURI_'],
  clearScreen: false,
  server: {
    host: '127.0.0.1',
    port: 1420,
    strictPort: false,
  },
  build: {
    target: 'chrome110',
    outDir: 'dist',
    sourcemap: false,
    chunkSizeWarningLimit: 900,
  },
})
