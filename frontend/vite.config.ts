import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';
import pkg from './package.json' with { type: 'json' };

const apiTarget = process.env.VITE_API_TARGET || 'http://127.0.0.1:8095';

export default defineConfig({
  plugins: [react()],
  define: {
    __APP_VERSION__: JSON.stringify(pkg.version || ''),
  },
  build: {
    outDir: 'dist',
    emptyOutDir: true,
  },
  server: {
    port: 5178,
    proxy: {
      '/api': apiTarget,
      '/select': apiTarget,
      '/beszel': apiTarget,
    },
  },
});
