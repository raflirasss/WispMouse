import { defineConfig } from "vite";

export default defineConfig({
  clearScreen: false,
  // the Rust side is rebuilt by the Tauri CLI; Vite must not watch its build folder (files there are locked while compiling)
  server: { port: 5173, strictPort: true, watch: { ignored: ["**/src-tauri/**"] } },
  build: { outDir: "dist", target: "es2022", emptyOutDir: true },
});
