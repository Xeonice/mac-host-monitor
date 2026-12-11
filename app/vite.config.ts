import fs from 'node:fs';
import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';

const pkg = JSON.parse(fs.readFileSync(new URL('./package.json', import.meta.url), 'utf-8')) as {
  version?: string;
};

export default defineConfig({
  plugins: [react()],
  root: '.',
  define: {
    __APP_VERSION__: JSON.stringify(pkg.version || ''),
  },
  build: {
    outDir: 'dist/web',
    emptyOutDir: true,
  },
  server: {
    port: 5178,
    proxy: {
      '/api': 'http://127.0.0.1:8095',
      '/select': 'http://127.0.0.1:8095',
      '/beszel': 'http://127.0.0.1:8095',
    },
  },
});
