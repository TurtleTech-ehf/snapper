<script>
  import '@turtletech/ui/colors/css/snapper.css';
  import '@turtletech/ui/colors/css/tokens.css';
  import '@turtletech/ui/styles/landing.css';
  let { children } = $props();
</script>

{@render children()}

<style>
  :global(footer .footer-sembr button.sembr-toggle) { color: var(--primary); opacity: 1; }
</style>
