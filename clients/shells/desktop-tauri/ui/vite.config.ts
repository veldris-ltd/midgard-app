import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';
import { fileURLToPath, URL } from 'node:url';

// The app's own page, at the root of the app's UI; the consoles sit beside it in
// <product>/ (tools: ../build-ui.sh). Relative base, as the consoles have. [FR-C-1] [RF-CL-5]
const r = (p: string) => fileURLToPath(new URL(p, import.meta.url));

export default defineConfig({
  base: './',
  plugins: [react()],
  resolve: {
    alias: {
      '@midgard/design-system/tokens.css': r('../../../../ui/design-system/src/tokens/styles.css'),
      '@midgard/design-system': r('../../../../ui/design-system/src/index.ts'),
      '@midgard/sdk/core': r('../../../../sdk/ts/src/core/index.ts'),
      '@midgard/sdk': r('../../../../sdk/ts/src/index.ts'),
    },
  },
});
