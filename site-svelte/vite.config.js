import { sveltekit } from '@sveltejs/kit/vite';
import { defineConfig } from 'vite';
import site from './site.config.ts';

export default defineConfig({
  plugins: [sveltekit(site)],
});
