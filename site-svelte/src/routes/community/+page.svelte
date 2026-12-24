<script lang="ts">
  import SiteNav from '$lib/SiteNav.svelte';
  import ProductFooter from '@turtletech/ui/src/lib/components/ProductFooter/ProductFooter.svelte';
  import type { PageProps } from './$types';
  let { data }: PageProps = $props();
  import submission from '../../../../.github/PULL_REQUEST_TEMPLATE/community.md?raw';
  import reader from '../../../../packages/sembr/package.json';

  const url = 'https://snapper.turtletech.us/community/';
  const title = 'Snapper community | Add a reader switch and badge';
  const description = 'Try one sentence per line, explore websites with Snapper reading tools, and add a free footer control or a turtle badge to your own site.';
  const repo = 'https://github.com/TurtleTech-ehf/snapper';
  const readerArchive = `${reader.name.replace(/^@/, '').replaceAll('/', '-')}-${reader.version}.tgz`;
  const image = 'https://snapper.turtletech.us/snapper-badge.svg';
  const button = `<button type="button" class="sembr-toggle" aria-pressed="false">
  One sentence per line <span class="sembr-state" aria-hidden="true">off</span>
</button>
<script defer src="https://snapper.turtletech.us/sembr.js"><\/script>`;
  const html = `<a href="${url}"><img src="${image}" width="172" height="36" alt="Read with Snapper"></a>`;
  const markdown = `[![Read with Snapper](${image})](${url})`;
  const sample = ['A turtle surfaces for air.', 'Small ripples spread across the pond.', 'The reeds settle back into place.'];
  const entry = '{"name":"Your site","url":"https://example.org/","description":"What readers find there"},';
  const structured = JSON.stringify({
    '@context': 'https://schema.org',
    '@type': 'WebPage',
    name: 'Snapper community',
    url,
    description,
    isPartOf: { '@type': 'WebSite', name: 'snapper', url: 'https://snapper.turtletech.us/' },
  });
  let split = $state(false);
  let format = $state('HTML');
  let status = $state('');

  let hide: ReturnType<typeof setTimeout>;
  async function copy(value: string, label: string) {
    clearTimeout(hide);
    try {
      await navigator.clipboard.writeText(value.trim());
      status = label + ' copied.';
    } catch {
      status = 'Select the text in the example and copy it manually.';
    }
    hide = setTimeout(() => status = '', 4000);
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

<a class="skip" href="#directory">Skip to examples</a>
<SiteNav current="community" />
<main>
  <header>
    <div>
      <span class="label">Reader community</span>
      <h1>One sentence<br />at a time.</h1>
      <p>Give readers a choice between a flowing paragraph and a fresh line for each sentence. Try the switch, then bring it to your site.</p>
      <div class="actions">
        <a class="primary" href="#install">Get the switch ↓</a>
        <a class="badge" href="#badge" aria-label="Get the Read with Snapper badge"><img src="/snapper-badge.svg" width="172" height="36" alt="Read with Snapper" /></a>
      </div>
    </div>
    <div class="sample no-sembr">
      <svg class="pond" viewBox="0 0 380 73" fill="none" aria-hidden="true">
        <g stroke="currentColor" stroke-linecap="round" stroke-width="1.7">
          <path opacity=".55" d="M1 51h80m27 0h86m20 0h135M20 63h30m51 3h54m150-5h53"/>
          <path d="M36 51q0-24-9-33m17 33q-1-18 10-28m251 28q0-18-9-28m22 28q0-26 13-38"/>
          <path stroke-width="6" d="m27 19-4-7m32 11 3-6m238 6-4-6m39-4 4-7"/>
          <ellipse cx="198" cy="50" rx="63" ry="7"/>
          <ellipse opacity=".5" cx="198" cy="51" rx="92" ry="14"/>
        </g>
        <g transform="translate(149 1) scale(2.15)" stroke="#073f36" stroke-linejoin="round" stroke-width="1.3">
          <path fill="#aceabd" d="m12 19-6-2q0 5 6 6l12-1 6 1 4-4c6 0 8-8 2-10q-4-1-6 4t-6 5z"/>
          <path fill="#fad65d" d="M10 21c1-8 5-12 11-12s10 5 10 12q-10 4-21 0Z"/>
          <path d="M16 14h8m-10 3h12m-12 3h7" stroke-linecap="round"/>
          <circle cx="35" cy="12.5" r="1.2" fill="#073f36" stroke="none"/>
          <path d="M36 16q1 1.5 3 .3"/>
        </g>
      </svg>
      <button class="switch" type="button" aria-pressed={split} aria-controls="sample" onclick={() => split = !split}>
        <span class="track" aria-hidden="true"></span> One sentence per line
      </button>
      <p id="sample" class:split>{#each sample as sentence, i}<span>{i ? ' ' : ''}{sentence}</span>{/each}</p>
    </div>
  </header>

  <section id="directory">
    <div class="pair">
      <h2>Snapper in the wild</h2>
      <a href="/community/sites/">Browse the directory →</a>
    </div>
    <ul>
      {#each data.examples as site (site.url)}
        <li><a href={site.url}>
          <strong>{site.name}</strong>
          <span>{site.description}</span>
          <span class="arrow" aria-hidden="true">↗</span>
        </a></li>
      {/each}
    </ul>
    <a class="submit" href="#join">Add your site ↓</a>
  </section>

  <section id="install">
    <h2>Add the reader switch</h2>
    <p>Paste this into your footer. Readers start with one sentence per line and can switch it off. Their browser remembers the choice on your site.</p>
    <pre role="group" aria-label="Reader switch HTML"><code>{button}</code></pre>
    <div class="pair">
      <button type="button" onclick={() => copy(button, 'Reader switch')}>Copy reader switch</button>
      <a href="https://www.npmjs.com/package/@turtletech/sembr">Install from npm</a>
      <a href="https://snapper.turtletech.us/{readerArchive}" download>Download .tgz</a>
      <a data-sveltekit-reload href="/docs/howto/web-reader-toggle">Read the setup guide →</a>
    </div>
  </section>

  <section id="badge">
    <div class="pair">
      <h2>Give the turtle a home</h2>
      <a class="badge" href="/snapper-badge.svg" download aria-label="Download the Read with Snapper badge as SVG"><img src="/snapper-badge.svg" width="172" height="36" alt="Read with Snapper" /></a>
    </div>
    <p>Put this optional badge in a footer or README. It links to this community page. The badge is a plain image and works without the script.</p>
    <div class="formats" role="group" aria-label="Badge format">
      {#each ['HTML', 'Markdown'] as kind}
        <button type="button" aria-pressed={format === kind} onclick={() => {format = kind; status = '';}}>{kind}</button>
      {/each}
    </div>
    <pre role="group" aria-label="Badge code"><code>{format === 'HTML' ? html : markdown}</code></pre>
    <button type="button" onclick={() => copy(format === 'HTML' ? html : markdown, format + ' badge')}>Copy {format} badge</button>
    <details>
      <summary>Badges for Antics, OokCite and Ridley</summary>
      <p>Use a badge only for a service that your site uses. Download the SVG and link it to <a href="https://antics.turtletech.us/">Antics</a>, <a href="https://ookcite.turtletech.us/">OokCite</a> or <a href="https://ridley.turtletech.us/">Ridley</a>.</p>
      <div class="pair">
        <a href="/antics-badge.svg" download aria-label="Download the Antics badge"><img src="/antics-badge.svg" width="172" height="36" alt="Stats by Antics" /></a>
        <a href="/ookcite-badge.svg" download aria-label="Download the OokCite badge"><img src="/ookcite-badge.svg" width="172" height="36" alt="Cite with OokCite" /></a>
        <a href="/ridley-badge.svg" download aria-label="Download the Ridley badge"><img src="/ridley-badge.svg" width="172" height="36" alt="Papers in Ridley" /></a>
      </div>
    </details>
  </section>

  <section id="join">
    <div class="pair">
      <h2>Add or remove a site</h2>
      <a href="/community/sites/">Check the directory →</a>
    </div>
    <p>The directory is one file on GitHub. Each site has one line in it.</p>
    <h3>Add a site</h3>
    <ol>
      <li>Put the <a href="#install">reader switch</a> or the <a href="#badge">badge</a> on a page that opens without an account.</li>
      <li>Open <a href={repo + '/edit/develop/site-svelte/src/lib/community.json'}>the list of sites on GitHub</a>. GitHub makes a copy of the file for you.</li>
      <li>
        Add this line at its place in the alphabet, with your name, address and description. The last line of the list has no comma.
        <pre role="group" aria-label="Entry for the directory"><code>{entry}</code></pre>
        <button type="button" onclick={() => copy(entry, 'Entry')}>Copy entry</button>
      </li>
      <li>Open a pull request against <strong>develop</strong> with the template below. Tell us where to try the switch. A check opens every address in the list, and a maintainer looks at the site.</li>
    </ol>
    <h3>Change or remove a site</h3>
    <p>Change or delete the line in the same file and open a pull request. If the site is yours, you can also <a href={repo + '/issues/new'}>open an issue</a> and ask us to do it. You need no reason to remove a site.</p>
    <details>
      <summary>Pull request template</summary>
      <pre role="group" aria-label="Pull request template"><code>{submission.trim()}</code></pre>
      <button type="button" onclick={() => copy(submission, 'Template')}>Copy template</button>
    </details>
  </section>
  <a class="submit" href="/">← Back to Snapper</a>
  <div class="status" role="status">{status}</div>
</main>
<ProductFooter analyticsBadge badgeOrigin="" sembr="external" license="MIT License" repoUrl={repo} />

<style>
  main { width: min(66rem, 90%); margin: auto; padding-bottom: 4rem; }
  .actions, .pair, .formats, .switch { display: flex; align-items: center; gap: .8rem 1rem; flex-wrap: wrap; }
  .actions { margin-top: 1.5rem; }
  a { color: var(--primary); text-underline-offset: .22em; text-decoration: underline; }
  .actions a, .submit, .pair a { display: inline-flex; align-items: center; min-height: 44px; font-weight: 650; }
  .primary { text-decoration: none; padding: .6rem 1.2rem; border-radius: 2rem; border: 1.5px solid var(--primary); }
  .primary:hover { color: var(--on-primary); background: var(--primary); }
  :is(a,button,summary,pre):focus-visible { outline: 3px solid var(--accent); outline-offset: 4px; }
  header { display: grid; grid-template-columns: 1fr 1fr; align-items: center; gap: 5%; padding: clamp(2rem, 5vw, 4rem) 0; }
  h1, h2 { color: var(--heading); line-height: 1.05; letter-spacing: -.04em; font-weight: 750; }
  h1 { font-size: clamp(3rem, 6vw, 5rem); margin: .7rem 0 1.3rem; }
  h2 { font-size: clamp(1.9rem, 4vw, 2.7rem); }
  h3 { color: var(--heading); font-size: 1.3rem; line-height: 1.3; margin: 1.8rem 0 .6rem; }
  ol { padding-left: 1.4rem; font-size: 1.1rem; line-height: 1.55; }
  ol > li { max-width: 64ch; padding: .3rem 0 .3rem .3rem; }
  ol > li:has(pre) { max-width: none; }
  ol a, section p a { font-weight: 650; }
  .label { font: 600 .8rem var(--mono, monospace); letter-spacing: .12em; color: var(--primary); text-transform: uppercase; }
  p { color: var(--text); max-width: 64ch; font-size: 1.15rem; line-height: 1.55; margin: 1rem 0; }
  .sample { padding: clamp(1.3rem, 3vw, 2.35rem); border-radius: 1rem 4rem 1rem 1rem; background: var(--surface-warm); }
  .pond { display: block; width: 100%; color: var(--heading); margin-bottom: 1rem; }
  .sample p { font: 1.28rem/1.55 Georgia, serif; margin: .75rem 0 0; }
  .split span { display: block; }
  button, summary { cursor: pointer; min-height: 44px; color: var(--primary); font: inherit; font-weight: 650; }
  button { border: 1.5px solid var(--primary); background: transparent; padding: .5em 1em; border-radius: 2rem; }
  button:hover, .formats [aria-pressed=true] { color: var(--on-primary); background: var(--primary); }
  button.switch { background: transparent; color: var(--primary); border: none; padding: .3em 0; text-align: left; gap: .6rem; }
  .track { display: inline-flex; width: 2.9rem; height: 1.65rem; border: 2px solid currentColor; padding: .17rem; border-radius: 2rem; align-items: center; }
  .track::after { content: ''; width: 1.08rem; height: 1.08rem; border-radius: 50%; background: currentColor; }
  [aria-pressed=true] .track { justify-content: flex-end; color: var(--on-primary); background: var(--primary); border-color: var(--primary); }
  section { border-top: 1px solid var(--text-muted); padding: 2.2rem 0; }
  .pair { justify-content: space-between; }
  ul { margin: 1.4rem 0 .45rem; display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: 0 2rem; list-style: none; }
  ul li { border-top: 1px solid color-mix(in srgb, var(--text) 20%, transparent); }
  ul a { display: grid; padding: 1rem 0; grid-template-columns: minmax(0, 1fr) auto; gap: .2rem .65rem; overflow-wrap: anywhere; text-decoration: none; color: var(--text-muted); }
  ul strong { color: var(--primary); font-size: 1.14rem; }
  ul a:hover strong { text-decoration: underline; }
  .arrow { grid-column: 2; grid-row: 1 / 3; align-self: center; color: var(--primary); font-size: 1.4rem; }
  pre { background: var(--code-bg); color: var(--code-text); border-radius: .6rem; margin: 1.25rem 0; padding: 1.3rem; font: .9rem/1.65 var(--mono, monospace); white-space: pre-wrap; overflow-wrap: anywhere; }
  code { font: inherit; }
  .badge { display: inline-flex; padding: .5rem 0; }
  .status:not(:empty) { position: fixed; bottom: 1rem; inset-inline: 5%; width: fit-content; max-width: 90%; margin: auto; padding: .65rem 1.4rem; background: var(--text); color: var(--bg); border-radius: 1rem; pointer-events: none; }
  @media (max-width: 52rem) {
    header, ul { grid-template-columns: 1fr; gap: 0; }
    .sample { margin-top: 1rem; }
  }
</style>
