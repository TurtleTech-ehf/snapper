<script lang="ts">
  import DarkModeToggle from '@turtletech/ui/src/lib/components/DarkModeToggle/DarkModeToggle.svelte';
  import ProductFooter from '@turtletech/ui/src/lib/components/ProductFooter/ProductFooter.svelte';
  import sites from '$lib/community.json';
  import submission from '../../../../.github/PULL_REQUEST_TEMPLATE/community.md?raw';

  const url = 'https://snapper.turtletech.us/community/';
  const title = 'Sites using Snapper | Reader community';
  const description = 'Try one sentence per line, explore websites with Snapper reading tools, and add a free footer control or a turtle badge to your own site.';
  const repo = 'https://github.com/TurtleTech-ehf/snapper';
  const image = 'https://snapper.turtletech.us/snapper-badge.svg';
  const button = `<button type="button" class="sembr-toggle" aria-pressed="false">
  One sentence per line <span class="sembr-state" aria-hidden="true">off</span>
</button>
<script defer src="https://snapper.turtletech.us/sembr.js"><\/script>`;
  const html = `<a href="${url}"><img src="${image}" width="172" height="36" alt="Read with Snapper"></a>`;
  const markdown = `[![Read with Snapper](${image})](${url})`;
  const sample = ['A turtle surfaces for air.', 'Small ripples spread across the pond.', 'The reeds settle back into place.'];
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
</svelte:head>

<DarkModeToggle storageKey="snapper-theme" />
<a class="skip" href="#directory">Skip to the directory</a>
<main>
  <nav aria-label="Community">
    <a class="brand" href="/">← Snapper</a>
    <a href="#directory">Sites</a>
    <a href="#badge">Badge</a>
    <a href="#join">Join</a>
  </nav>

  <header>
    <div>
      <span class="label">Reader community</span>
      <h1>One sentence<br />at a time.</h1>
      <p>Some readers like a flowing paragraph. Others find it easier to follow a line that starts with a new sentence. A small switch in the footer gives them the choice.</p>
    </div>
    <div class="sample no-sembr">
      <button class="switch" type="button" aria-pressed={split} aria-controls="sample" onclick={() => split = !split}>
        <span class="track" aria-hidden="true"></span> One sentence per line
      </button>
      <p id="sample" class:split>{#each sample as sentence, i}<span>{i ? ' ' : ''}{sentence}</span>{/each}</p>
    </div>
  </header>

  <section id="directory">
    <div class="pair">
      <h2>Find Snapper in the wild</h2>
      <a href="#join">Add your site ↓</a>
    </div>
    <p>Look for the reading switch in the footer of these {sites.length} sites. Try it on an article or a guide.</p>
    <ul>
      {#each sites as site (site.url)}
        <li><a href={site.url}>
          <strong>{site.name}</strong>
          <span>{site.description}</span>
          <span class="arrow" aria-hidden="true">↗</span>
        </a></li>
      {/each}
    </ul>
  </section>

  <section id="install">
    <h2>Give your readers the switch</h2>
    <p>Paste this into your footer. The script looks for paragraphs in articles and main content. It saves the reader’s choice in their browser for this site.</p>
    <pre role="group" aria-label="Reader switch HTML"><code>{button}</code></pre>
    <div class="pair">
      <button type="button" onclick={() => copy(button, 'Reader switch')}>Copy reader switch</button>
      <a data-sveltekit-reload href="/docs/howto/web-reader-toggle">Read the setup guide →</a>
    </div>
  </section>

  <section id="badge">
    <div class="pair">
      <h2>Give the turtle a home</h2>
      <a class="badge" href="/snapper-badge.svg" download aria-label="Download the Read with Snapper badge as SVG"><img src="/snapper-badge.svg" width="172" height="36" alt="Read with Snapper" /></a>
    </div>
    <p>Put this optional badge in a footer or README. It links to the directory. The badge is a plain image and works without the script.</p>
    <div class="formats" role="group" aria-label="Badge format">
      {#each ['HTML', 'Markdown'] as kind}
        <button type="button" aria-pressed={format === kind} onclick={() => {format = kind; status = '';}}>{kind}</button>
      {/each}
    </div>
    <pre role="group" aria-label="Badge code"><code>{format === 'HTML' ? html : markdown}</code></pre>
    <button type="button" onclick={() => copy(format === 'HTML' ? html : markdown, format + ' badge')}>Copy {format} badge</button>
  </section>

  <section id="join">
    <h2>Add your site</h2>
    <p>Does your site use Snapper? With the site owner’s permission, <a href={repo + '/edit/develop/site-svelte/src/lib/community.json'}>edit the directory on GitHub</a>. Add the site name, its public HTTPS address and a short description in alphabetical order.</p>
    <p>Open a pull request against <strong>develop</strong> with the template below. Tell us where to try the switch. Maintainers check each entry before publication. Use the same process to change or remove a listing.</p>
    <details>
      <summary>Pull request template</summary>
      <pre role="group" aria-label="Pull request template"><code>{submission.trim()}</code></pre>
      <button type="button" onclick={() => copy(submission, 'Template')}>Copy template</button>
    </details>
  </section>
  <div class="status" role="status">{status}</div>
</main>
<ProductFooter license="MIT License" repoUrl={repo} />

<style>
  main { width: min(66rem, 90%); margin: auto; padding-bottom: 4rem; }
  nav, .pair, .formats, .switch { display: flex; align-items: center; gap: 1rem; flex-wrap: wrap; }
  nav { padding: 1.65rem 3.25rem 1.65rem 0; border-bottom: 1px solid var(--text-muted); }
  nav .brand { margin-right: auto; font-weight: 750; }
  a { color: var(--primary); text-underline-offset: .22em; text-decoration: underline; }
  nav a { display: inline-flex; align-items: center; min-height: 44px; }
  .skip { position: absolute; left: 1rem; top: -10rem; background: var(--bg); padding: 1rem; z-index: 20; }
  .skip:focus { top: .5rem; }
  :is(a,button,summary,pre):focus-visible { outline: 3px solid var(--accent); outline-offset: 4px; }
  header { display: grid; grid-template-columns: 1fr 1fr; align-items: center; gap: 5%; padding: clamp(2.5rem, 7vw, 5rem) 0; }
  h1, h2 { color: var(--heading); line-height: 1.05; letter-spacing: -.04em; font-weight: 750; }
  h1 { font-size: clamp(3rem, 6vw, 5rem); margin: .7rem 0 1.3rem; }
  h2 { font-size: clamp(1.9rem, 4vw, 2.7rem); }
  .label { font: 600 .8rem var(--mono, monospace); letter-spacing: .12em; color: var(--primary); text-transform: uppercase; }
  p { color: var(--text); max-width: 64ch; font-size: 1.15rem; line-height: 1.55; margin: 1rem 0; }
  .sample { padding: clamp(1.3rem, 3vw, 2.35rem); border-radius: 1rem 4rem 1rem 1rem; background: var(--surface-warm); }
  .sample p { font: 1.32rem/1.6 Georgia, serif; margin: 1rem 0 0; min-height: 7em; }
  .split span { display: block; }
  button, summary { cursor: pointer; min-height: 44px; color: var(--primary); font: inherit; font-weight: 650; }
  button { border: 1.5px solid var(--primary); background: transparent; padding: .5em 1em; border-radius: 2rem; }
  button:hover, .formats [aria-pressed=true] { color: var(--on-primary); background: var(--primary); }
  button.switch { background: transparent; color: var(--primary); border: none; padding: .3em 0; text-align: left; gap: .6rem; }
  .track { display: inline-flex; width: 2.9rem; height: 1.65rem; border: 2px solid currentColor; padding: .17rem; border-radius: 2rem; align-items: center; }
  .track::after { content: ''; width: 1.08rem; height: 1.08rem; border-radius: 50%; background: currentColor; }
  [aria-pressed=true] .track { justify-content: flex-end; color: var(--on-primary); background: var(--primary); border-color: var(--primary); }
  section { border-top: 1px solid var(--text-muted); padding: 3rem 0; }
  .pair { justify-content: space-between; }
  ul { margin-top: 2rem; display: grid; grid-template-columns: 1fr 1fr; gap: 0 3rem; list-style: none; }
  li { border-top: 1px solid color-mix(in srgb, var(--text) 20%, transparent); }
  li a { display: grid; padding: 1rem 0; grid-template-columns: 1fr auto; text-decoration: none; color: var(--text-muted); }
  strong { color: var(--primary); font-size: 1.14rem; }
  li a:hover strong { text-decoration: underline; }
  .arrow { grid-column: 2; grid-row: 1 / 3; align-self: center; color: var(--primary); font-size: 1.4rem; }
  pre { background: var(--code-bg); color: var(--code-text); border-radius: .6rem; margin: 1.25rem 0; padding: 1.3rem; font: .9rem/1.65 var(--mono, monospace); white-space: pre-wrap; overflow-wrap: anywhere; }
  code { font: inherit; }
  .badge { display: inline-flex; padding: .5rem 0; }
  .status:not(:empty) { position: fixed; bottom: 1rem; inset-inline: 5%; width: fit-content; max-width: 90%; margin: auto; padding: .65rem 1.4rem; background: var(--text); color: var(--bg); border-radius: 1rem; pointer-events: none; }
  @media (max-width: 23rem) {
    nav .brand { width: 100%; }
  }
  @media (max-width: 48rem) {
    header, ul { grid-template-columns: 1fr; gap: 0; }
    nav { gap: .7rem; }
    .sample { margin-top: 1rem; }
  }
</style>
