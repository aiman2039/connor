import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';

import { proxyAddsToken } from './src/api/devProxy.js';

// The backend requires its session token on /api (see apps/backend/src/routes/gate.rs).
// scripts/run_local.sh exports CONNOR_TOKEN for both processes; the proxy adds it to the
// UI's own requests only (see src/api/devProxy.ts).
const token = process.env.CONNOR_TOKEN;

export default defineConfig({
  plugins: [react()],
  server: {
    port: 5173,
    proxy: {
      '/api': {
        target: 'http://127.0.0.1:3001',
        configure: (proxy) => {
          proxy.on('proxyReq', (proxyReq, req) => {
            if (token && proxyAddsToken(req.headers)) proxyReq.setHeader('x-connor-token', token);
          });
        },
      },
    },
  },
});
