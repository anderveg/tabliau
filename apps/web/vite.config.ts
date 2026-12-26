import fs from 'node:fs';
import path from 'node:path';
import { defineConfig } from 'vite';
import { svelte } from '@sveltejs/vite-plugin-svelte';

function versionedSwPlugin() {
  return {
    name: 'tabliau-versioned-sw',
    closeBundle() {
      const swPath = path.resolve('dist/sw.js');
      if (fs.existsSync(swPath)) {
        const buildId = Date.now().toString(36);
        const content = fs.readFileSync(swPath, 'utf8').replaceAll('__BUILD_ID__', buildId);
        fs.writeFileSync(swPath, content, 'utf8');
      }
    },
  };
}

export default defineConfig(({ command }) => ({
  plugins: [svelte({ emitCss: command === 'build' }), versionedSwPlugin()],
  build: {
    rollupOptions: {
      output: {
        manualChunks(id) {
          if (id.includes('@tiptap') || id.includes('prosemirror')) {
            return 'editor';
          }
          if (id.includes('marked') || id.includes('turndown')) {
            return 'markdown';
          }
          return undefined;
        },
      },
    },
  },
  server: {
    port: 5173,
    strictPort: true,
    proxy: {
      '/api': 'http://127.0.0.1:3030',
    },
  },
}));
