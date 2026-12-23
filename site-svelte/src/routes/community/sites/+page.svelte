<script lang="ts">
  import { onMount } from 'svelte';
  import { page } from '$app/state';
  import { goto } from '$app/navigation';
  import ProductFooter from '@turtletech/ui/src/lib/components/ProductFooter/ProductFooter.svelte';
  import SiteNav from '$lib/SiteNav.svelte';
  import sites from '$lib/community.json';

  const url = 'https://snapper.turtletech.us/community/sites/';
  const title = 'Sites using Snapper | Community directory';
  const description = 'Find blogs, research groups and documentation that let you read one sentence per line with Snapper. Try the switch in each site’s footer.';
  const size = 6;
  const structured = JSON.stringify({
    '@context': 'https://schema.org',
    '@type': 'CollectionPage',
    name: 'Sites using Snapper',
    url,
    description,
    isPartOf: { '@type': 'WebSite', name: 'snapper', url: 'https://snapper.turtletech.us/' },
    mainEntity: {
      '@type': 'ItemList',
      itemListElement: sites.map((site, i) => ({ '@type': 'ListItem', position: i + 1, name: site.name, url: site.url })),
    },
  }).replaceAll('<', '\\u003c');
  let interactive = $state(false);
  let input: HTMLInputElement;
  onMount(() => { interactive = true; });

  // Render the complete directory for readers without JavaScript.
  const query = $derived(interactive ? page.url.searchParams.get('q') ?? '' : '');
  const term = $derived(query.trim().toLowerCase());
  const matches = $derived(sites.filter(site =>
    [site.name, site.description, site.url].some(field => field.toLowerCase().includes(term))
  ));
  const pages = $derived(Math.ceil(matches.length / size));
  const requested = $derived(interactive ? Number(page.url.searchParams.get('page')) : 1);
  const number = $derived(Number.isInteger(requested) ? Math.max(1, Math.min(requested, pages)) : 1);
  const start = $derived((number - 1) * size);
  const visible = $derived(interactive ? matches.slice(start, start + size) : matches);

  function locationFor(value: string, n: number) {
    const params = new URLSearchParams();
    if (value) params.set('q', value);
    if (n > 1) params.set('page', String(n));
    return '/community/sites/' + (params.size ? '?' + params : '');
  }

  function search(value: string) {
    void goto(locationFor(value, 1), { replaceState: true, noScroll: true, keepFocus: true });
  }
</script>

<svelte:head>
  <title>{title}</title>
  <meta name="description" content={description} />
  <link rel="canonical" href={url} />
  <meta property="og:url" content={url} />
  <meta property="og:title" content={title} />
  <meta property="og:description" content={description} />
  <meta name="twitter:title" content={title} />
  <meta name="twitter:description" content={description} />
  {@html `<script type="application/ld+json">${structured}<${'/'}script>`}
</svelte:head>

<a class="skip" href="#results">Skip to sites</a>
<SiteNav current="directory" />
<main>
  <div class="intro">
    <div>
      <a href="/community/#directory">← Community</a>
      <h1>Sites using Snapper</h1>
    </div>
    <a class="join" href="/community/#join">Add your site <span aria-hidden="true">→</span></a>
  </div>
  <p>Open an article or guide, then try the reading switch in its footer.</p>
  {#if interactive}
    <div class="search" role="search">
      <svg width="22" height="22" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true">
        <circle cx="10" cy="10" r="7"/><path d="m15 15 6 6"/>
      </svg>
      <input bind:this={input} type="search" aria-label="Search sites" placeholder="Name, topic or domain"
        value={query} oninput={event => search(event.currentTarget.value)} />
      {#if query}
        <button type="button" onclick={() => { search(''); input.focus(); }}>Clear</button>
      {/if}
    </div>
  {/if}
  <section id="results" tabindex="-1" aria-label="Sites">
    <p role="status" aria-atomic="true">
      {#if matches.length}
        {start + 1}–{start + visible.length} of {matches.length} {matches.length === 1 ? 'site' : 'sites'}
      {:else}
        No sites match your search. Try another word or clear the search.
      {/if}
    </p>
    <ul>
      {#each visible as site (site.url)}
        <li>
          <a href={site.url}>
            <strong>{site.name}</strong>
            <span>{site.description}</span>
            <small>{new URL(site.url).hostname}</small>
            <span class="arrow" aria-hidden="true">↗</span>
          </a>
        </li>
      {/each}
    </ul>
  </section>
  {#if interactive && pages > 1}
    <nav aria-label="Directory pages">
      {#if number > 1}
        <a rel="prev" href={locationFor(query, number - 1) + '#results'}>← Previous</a>
      {:else}
        <span aria-disabled="true">← Previous</span>
      {/if}
      <span>Page {number} of {pages}</span>
      {#if number < pages}
        <a rel="next" href={locationFor(query, number + 1) + '#results'}>Next →</a>
      {:else}
        <span aria-disabled="true">Next →</span>
      {/if}
    </nav>
  {/if}
  <aside aria-label="Use Snapper">
    <a href="/community/#install">Get the reader switch</a>
    <a href="/community/#badge"><img src="/snapper-badge.svg" width="172" height="36" alt="Get the Read with Snapper badge" /></a>
  </aside>
</main>
<ProductFooter analyticsBadge badgeOrigin="" sembr="external" license="MIT License" repoUrl="https://github.com/TurtleTech-ehf/snapper" />

<style>
  main { width: min(60rem, 90%); margin: clamp(1.6rem, 4vw, 3.2rem) auto; }
  a, button { display: inline-flex; align-items: center; gap: .55rem; min-height: 44px; font: inherit; font-weight: 650; color: var(--primary); }
  a:hover, button:hover { text-decoration: underline; text-underline-offset: .22em; }
  :is(a,button):focus-visible, .search:focus-within { outline: 3px solid var(--accent); outline-offset: 3px; }
  .intro, nav, aside { display: flex; justify-content: space-between; align-items: center; gap: .6rem; flex-wrap: wrap; }
  .intro { align-items: flex-end; }
  h1 { font-size: clamp(2.4rem, 6vw, 4rem); line-height: 1.06; letter-spacing: -.045em; color: var(--heading); }
  .join { background: var(--primary); color: var(--on-primary); padding: .6rem 1.3rem; border-radius: 2rem; }
  p { font-size: 1.1rem; margin: .8rem 0 1.5rem; }
  .search { display: flex; gap: .7rem; align-items: center; border: 1px solid var(--text-muted); padding: .3rem .9rem; border-radius: .6rem; color: var(--primary); }
  input, button { background: transparent; border: 0; font: inherit; }
  input { flex: 1; min-width: 0; min-height: 44px; color: var(--text); outline: none; }
  input::placeholder { color: var(--text-muted); opacity: 1; }
  button { cursor: pointer; }
  #results { padding: 0; outline: none; scroll-margin-top: 1rem; }
  #results p { color: var(--text-muted); margin: 1.2rem 0 .6rem; font-size: 1rem; }
  ul { list-style: none; }
  li { border-top: 1px solid color-mix(in srgb, var(--text) 20%, transparent); }
  li a { display: grid; grid-template-columns: 1fr 1.25fr 1fr auto; width: 100%; gap: 1rem; padding: 1.05rem 0; font-weight: 400; overflow-wrap: anywhere; }
  li a:hover { text-decoration: none; }
  li a:hover strong, li a:focus-visible strong { text-decoration: underline; text-underline-offset: .2em; }
  li strong { font-size: 1.15rem; }
  li span { color: var(--text); }
  small { font-size: .92rem; color: var(--text-muted); }
  .arrow { color: var(--primary); font-size: 1.4rem; }
  nav, aside { border-top: 1px solid var(--text-muted); padding: .85rem 0; }
  [aria-disabled] { color: var(--text-muted); }
  @media (max-width: 46rem) {
    li a { grid-template-columns: minmax(0, 1fr) auto; gap: .15rem; }
    .arrow { grid-area: 1 / 2 / 4 / 3; }
    .search { gap: .35rem; padding-inline: .5rem; }
    nav { font-size: .95rem; }
  }
</style>
