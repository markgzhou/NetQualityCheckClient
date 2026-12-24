import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";

// Tauri 开发端口固定 1420（tech-spec §3.2.1），strictPort 避免静默换端口。
export default defineConfig({
  plugins: [react(), tailwindcss()],
  server: {
    port: 1420,
    strictPort: true,
    clearScreen: false,
    // src-tauri 下的 target 是 cargo 编译产物，vite 去 watch 会撞上正在写的 .dll，
    // 抛 EBUSY 把整个 dev 进程带崩（实测发生过一次）。Rust 侧的热重建由 tauri CLI
    // 自己的 watcher 负责，这里直接忽略整个 src-tauri。
    watch: { ignored: ["**/src-tauri/**"] },
  },
});
