import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';
import tailwind from '@tailwindcss/vite';

export default defineConfig({
  // Bundle assets with relative URLs so the packaged Tauri WebView resolves them
  // through Tauri's custom protocol instead of a localhost development server.
  base: './',
  plugins: [react(), tailwind()],
  server: { host: '127.0.0.1', port: 1420, strictPort: true },
  clearScreen: false
});
