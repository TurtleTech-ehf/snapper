<script>
  import { onMount } from 'svelte';
  import { afterNavigate } from '$app/navigation';
  import '@turtletech/ui/colors/css/snapper.css';
  import '@turtletech/ui/colors/css/tokens.css';
  import '@turtletech/ui/styles/fonts.css';
  import '@turtletech/ui/styles/landing.css';
  let { children } = $props();

  // The reader makes the text above a section longer after a jump to it. Hold
  // the section in place until the visitor does something.
  let release = () => {};
  afterNavigate(() => {
    release();
    const target = location.hash && document.getElementById(decodeURIComponent(location.hash.slice(1)));
    if (!target) return;
    const observer = new ResizeObserver(() => target.scrollIntoView());
    const done = new AbortController();
    release = () => { done.abort(); observer.disconnect(); };
    for (const name of ['wheel', 'touchstart', 'pointerdown', 'keydown']) {
      addEventListener(name, () => release(), { passive: true, signal: done.signal });
    }
    observer.observe(document.body);
    setTimeout(() => { if (!done.signal.aborted) release(); }, 4000);
  });

  // Let Svelte hydrate the paragraphs before the reader adds break markers.
  onMount(() => {
    const script = document.createElement('script');
    script.src = '/sembr.js';
    document.head.appendChild(script);
  });
</script>

{@render children()}

<style>
  :global(:root) { color-scheme: light; }
  :global([data-theme="dark"]) { color-scheme: dark; }
  @media (prefers-color-scheme: dark) {
    :global(:root:not([data-theme="light"])) { color-scheme: dark; }
  }
  :global(main:focus:not(:focus-visible)) { outline: none; }
  :global(main:focus-visible) { outline: 3px solid var(--focus-ring, var(--primary)); outline-offset: 2px; }
  :global(a.skip) { position: absolute; top: -10rem; left: 1rem; z-index: 20; background: var(--bg); padding: 1rem; font-weight: 650; text-decoration: underline; }
  :global(a.skip:focus) { top: .5rem; }
  :global(footer .footer-sembr button.sembr-toggle) { color: var(--primary); opacity: 1; }
</style>
