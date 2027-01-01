import adapter from '@sveltejs/adapter-static';
import type { Config } from '@sveltejs/kit';

export default {
  adapter: adapter({
    pages: 'build',
    assets: 'build',
    fallback: undefined,
    precompress: false,
    strict: true,
  }),
  prerender: {
    handleHttpError: ({ path }) => {
      if (path.startsWith('/docs')) return;
      throw new Error(`404: ${path}`);
    },
  },
} satisfies Config;
