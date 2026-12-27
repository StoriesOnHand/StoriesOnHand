import tailwindcss from '@tailwindcss/vite';
import { defineConfig } from 'vite';

export default defineConfig({
  base: '/assets/hub/',
  plugins: [tailwindcss()],
  build: { assetsDir: 'static' },
});
