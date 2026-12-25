import { defineConfig, type ProxyOptions } from 'vite';
import react from '@vitejs/plugin-react';
import pkg from './package.json' with { type: 'json' };

const apiTarget = process.env.VITE_API_TARGET || 'http://127.0.0.1:8095';
const apiOrigin = new URL(apiTarget).origin;

const apiProxy: ProxyOptions = {
  target: apiTarget,
  changeOrigin: true,
  configure: (proxy) => {
    proxy.on('proxyReq', (proxyReq) => {
      if (proxyReq.getHeader('origin')) {
        proxyReq.setHeader('origin', apiOrigin);
      }
    });
  },
};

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
      '/api': apiProxy,
      '/select': apiProxy,
    },
  },
});
