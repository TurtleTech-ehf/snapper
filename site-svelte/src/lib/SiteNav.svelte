<script lang="ts">
  import DarkModeToggle from '@turtletech/ui/src/lib/components/DarkModeToggle/DarkModeToggle.svelte';
  import LangSelector from '@turtletech/ui/src/lib/components/LangSelector/LangSelector.svelte';
  import { I18N } from '$lib/i18n';

  let { current, lang = 'en', onlanguage }: {
    current: 'home' | 'community' | 'directory';
    lang?: string;
    onlanguage?: (code: string) => void;
  } = $props();
  const labels = $derived(I18N[lang] || I18N.en);
</script>

<header class="masthead">
  <nav aria-label="Snapper">
    <a class="brand" aria-current={current === 'home' ? 'page' : undefined} href="/">
      <img src="/apple-touch-icon.png" alt="" width="34" height="34" />Snapper
    </a>
    <div class="links">
      <a href="/community/" aria-current={current === 'community' ? 'page' : undefined}>{labels.reader_nav}</a>
      <a href="/community/sites/" aria-current={current === 'directory' ? 'page' : undefined}>{labels.reader_directory}</a>
      <a data-sveltekit-reload href="/docs/">{labels.reader_docs}</a>
    </div>
    <div class="settings">
      {#if onlanguage}
        <LangSelector languages={[{code: 'en', label: 'EN'}, {code: 'is', label: 'IS'}, {code: 'pl', label: 'PL'}]}
          storageKey="snapper-lang" onchange={onlanguage} />
      {/if}
      <DarkModeToggle storageKey="snapper-theme" />
    </div>
  </nav>
</header>

<style>
  .masthead { background: var(--bg); border-bottom: 1px solid color-mix(in srgb, var(--text) 17%, transparent); position: relative; z-index: 5; }
  nav, .links, .settings, a { display: flex; align-items: center; }
  nav { width: min(66rem, 92%); margin: auto; gap: clamp(1rem, 4vw, 3rem); padding: .8rem 0; }
  .links { gap: clamp(.8rem, 3.5vw, 2rem); }
  .settings { margin-left: auto; gap: .6rem; }
  .settings :global(:is(.lang-selector, .theme-toggle)) { position: static; }
  .settings :global(.theme-toggle) { width: 44px; height: 44px; }
  .settings :global(.theme-toggle:hover) { color: var(--on-primary); }
  .settings :global(.lang-btn.active) { background: var(--primary); color: var(--on-primary); }
  .settings :global(.lang-btn:focus-visible) { outline-offset: -4px; outline: 2px solid currentColor; }
  a { color: var(--text); font-weight: 600; min-height: 44px; }
  .brand { font-size: 1.36rem; letter-spacing: -.04em; font-weight: 800; gap: .55rem; color: var(--primary); }
  img { border-radius: 30%; }
  .links a[aria-current], a:hover { color: var(--primary); text-decoration: underline; text-decoration-thickness: 2px; text-underline-offset: .4em; }
  a:focus-visible { outline: 3px solid var(--accent); outline-offset: 3px; }
  @media (max-width: 46rem) {
    nav { flex-wrap: wrap; gap: .2rem; padding: .5rem 0 .1rem; }
    .links { order: 1; width: 100%; justify-content: space-between; gap: .3rem; flex-wrap: wrap; }
  }
  @media (max-width: 23rem) {
    .brand img { display: none; }
    .brand { font-size: 1.18rem; }
    .settings { gap: .25rem; }
  }
  @media (min-width: 46.01rem) and (min-height: 34rem) {
    .masthead { position: sticky; top: 0; }
    :global(html) { scroll-padding-top: 5.5rem; }
  }
  @media (prefers-reduced-motion: reduce) {
    :global(html) { scroll-behavior: auto; }
  }
</style>
