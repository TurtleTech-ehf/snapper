<script>
  import { onMount } from 'svelte';
  import '@turtletech/ui/colors/css/snapper.css';
  import '@turtletech/ui/colors/css/tokens.css';
  import '@turtletech/ui/styles/landing.css';
  let { children } = $props();

  // Let Svelte hydrate the paragraphs before the reader adds break markers.
  onMount(() => {
    const script = document.createElement('script');
    script.src = '/sembr.js';
    script.dataset.sembrEngine = 'wasm';
    document.head.appendChild(script);
  });
</script>

{@render children()}

<style>
  :global(footer .footer-sembr button.sembr-toggle) { color: var(--primary); opacity: 1; }
</style>
