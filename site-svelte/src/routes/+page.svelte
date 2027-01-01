<script lang="ts">
  // Import from ttech-ui source (symlinked in node_modules)
  import HeroSection from '@turtletech/ui/src/lib/components/HeroSection/HeroSection.svelte';
  import SectionHeader from '@turtletech/ui/src/lib/components/SectionHeader/SectionHeader.svelte';
  import FeatureGrid from '@turtletech/ui/src/lib/components/FeatureGrid/FeatureGrid.svelte';
  import InstallCards from '@turtletech/ui/src/lib/components/InstallCards/InstallCards.svelte';
  import ProductFooter from '@turtletech/ui/src/lib/components/ProductFooter/ProductFooter.svelte';
  import SiteNav from '#lib/SiteNav.svelte';
  import NoiseTexture from '@turtletech/ui/src/lib/components/NoiseTexture/NoiseTexture.svelte';
  import ScrollReveal from '@turtletech/ui/src/lib/components/ScrollReveal/ScrollReveal.svelte';
  import DemoSection from '#lib/DemoSection.svelte';
  import { I18N } from '#lib/i18n.ts';

  let lang = $state('en');
  const t = $derived(I18N[lang] || I18N.en);

  // SVG icons for CTAs
  const githubIcon = `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M9 19c-5 1.5-5-2.5-7-3m14 6v-3.87a3.37 3.37 0 0 0-.94-2.61c3.14-.35 6.44-1.54 6.44-7A5.44 5.44 0 0 0 20 4.77 5.07 5.07 0 0 0 19.91 1S18.73.65 16 2.48a13.38 13.38 0 0 0-7 0C6.27.65 5.09 1 5.09 1A5.07 5.07 0 0 0 5 4.77a5.44 5.44 0 0 0-1.5 3.78c0 5.42 3.3 6.61 6.44 7A3.37 3.37 0 0 0 9 18.13V22"/></svg>`;
  const docsIcon = `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M2 3h6a4 4 0 0 1 4 4v14a3 3 0 0 0-3-3H2z"/><path d="M22 3h-6a4 4 0 0 0-4 4v14a3 3 0 0 1 3-3h7z"/></svg>`;

  // Feature icons (inline SVGs matching original)
  const featureIcons = [
    `<svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"/><path d="M14 2v6h6"/><path d="M16 13H8M16 17H8M10 9H8"/></svg>`,
    `<svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><circle cx="12" cy="12" r="10"/><path d="M12 6v6l4 2"/></svg>`,
    `<svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M9 19c-5 1.5-5-2.5-7-3m14 6v-3.87a3.37 3.37 0 0 0-.94-2.61c3.14-.35 6.44-1.54 6.44-7A5.44 5.44 0 0 0 20 4.77"/></svg>`,
    `<svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><rect x="2" y="3" width="20" height="14" rx="2"/><path d="M8 21h8M12 17v4"/></svg>`,
    `<svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M12 20h9M16.5 3.5a2.121 2.121 0 0 1 3 3L7 19l-4 1 1-4L16.5 3.5z"/></svg>`,
    `<svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><polyline points="16 18 22 12 16 6"/><polyline points="8 6 2 12 8 18"/></svg>`,
    `<svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M12 2a4 4 0 0 1 4 4c0 1.1-.5 2.1-1.3 2.8l-.7.6V12h-4V9.4l-.7-.6A4 4 0 0 1 12 2z"/><path d="M9 12h6M10 15h4M10 18h4"/></svg>`,
    `<svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M18 6L6 18M6 6l12 12"/></svg>`,
    `<svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M4 22h16a2 2 0 0 0 2-2V4a2 2 0 0 0-2-2H8a2 2 0 0 0-2 2v16a2 2 0 0 1-2 2zm0 0a2 2 0 0 1-2-2v-9c0-1.1.9-2 2-2h2"/></svg>`,
  ];

  const features = $derived(
    Array.from({ length: 9 }, (_, i) => ({
      icon: featureIcons[i],
      title: t[`feat${i + 1}_title`] || '',
      description: t[`feat${i + 1}_desc`] || '',
    })),
  );

  // Falls back to English for keys a translation has not caught up on.
  const tr = (key: string) => t[key] || I18N.en[key] || '';
  const heroTitle = $derived((t.hero_title || I18N.en.hero_title).replace(/<\/?accent>/g, ''));

  const integrations = [
    { name: 'Browser', key: 'int_web', href: 'https://app.snapper.turtletech.us/' },
    { name: 'VS Code', key: 'int_vscode', href: 'https://marketplace.visualstudio.com/items?itemName=TurtleTech.snapper' },
    { name: 'Android', key: 'int_android', href: 'https://play.google.com/store/apps/details?id=us.turtletech.snapper' },
    { name: 'Neovim', key: 'int_nvim', href: 'https://github.com/TurtleTech-ehf/snapper/tree/main/editors/nvim' },
    { name: 'Vim', key: 'int_vim', href: 'https://github.com/TurtleTech-ehf/snapper/tree/main/editors/vim' },
    { name: 'Obsidian', key: 'int_obsidian', href: 'https://github.com/TurtleTech-ehf/snapper/tree/main/editors/obsidian' },
    { name: 'Word', key: 'int_word', href: 'https://github.com/TurtleTech-ehf/snapper/tree/main/editors/word' },
  ];

  const installOptions = [
    {
      title: 'Cargo',
      lines: [
        { text: '# pre-built binary (fastest)', type: 'comment' as const },
        { text: 'cargo binstall snapper-fmt', type: 'cmd' as const },
        { text: '# or compile from source', type: 'comment' as const },
        { text: 'cargo install snapper-fmt', type: 'cmd' as const },
      ],
    },
    {
      title: 'Shell / Homebrew',
      lines: [
        { text: '# one-liner (Linux/macOS)', type: 'comment' as const },
        { text: 'curl -LsSf https://github.com/TurtleTech-ehf/snapper/releases/latest/download/snapper-fmt-installer.sh | sh', type: 'cmd' as const },
        { text: '# or Homebrew', type: 'comment' as const },
        { text: 'brew install TurtleTech-ehf/tap/snapper-fmt', type: 'cmd' as const },
      ],
    },
    {
      title: 'pip / Nix',
      lines: [
        { text: '# pip (with maturin wheels)', type: 'comment' as const },
        { text: 'pip install snapper-fmt', type: 'cmd' as const },
        { text: '# Nix', type: 'comment' as const },
        { text: 'nix build github:TurtleTech-ehf/snapper', type: 'cmd' as const },
      ],
    },
    {
      title: 'Pre-commit',
      lines: [
        { text: '# .pre-commit-config.yaml', type: 'comment' as const },
        { text: '- repo: https://github.com/TurtleTech-ehf/snapper', type: 'flag' as const },
        { text: '  rev: v0.15.0', type: 'flag' as const },
        { text: '  hooks:', type: 'flag' as const },
        { text: '    - id: snapper', type: 'flag' as const },
      ],
    },
  ];
</script>

<svelte:head>
  <title>snapper | Semantic line breaks for academic writing</title>
  <meta name="description" content="Format-aware semantic line break formatter for Org-mode, LaTeX, Markdown, RST, Typst, AsciiDoc, and plaintext. Clean git diffs for collaborative writing.">
  <meta name="keywords" content="semantic line breaks, formatter, LaTeX, Org-mode, Markdown, git diff, academic writing, sentence splitting, pre-commit">
  <link rel="canonical" href="https://snapper.turtletech.us/">
  <meta property="og:url" content="https://snapper.turtletech.us/">
  <meta property="og:title" content="snapper | Semantic line breaks for academic writing">
  <meta property="og:description" content="A fast, format-aware semantic line break formatter. Produces clean git diffs for collaborative academic writing.">
  <meta name="twitter:title" content="snapper | Semantic line breaks for academic writing">
  <meta name="twitter:description" content="Format prose so each sentence occupies its own line. Clean git diffs for collaborative writing.">
</svelte:head>

<NoiseTexture />
<a class="skip" href="#content">Skip to content</a>
<SiteNav current="home" {lang} onlanguage={(l) => (lang = l)} />

<main id="content" tabindex="-1">
{#key lang}
<HeroSection
  logoSrc="/snapper_logo.webp"
  logoAlt="Snapper, a green turtle"
  title={heroTitle}
  accentWord="diff-friendly"
  tagline={t.hero_tagline}
  primaryCta={{ text: t.cta_github, href: 'https://github.com/TurtleTech-ehf/snapper', icon: githubIcon }}
  secondaryCta={{ text: t.cta_docs, href: '/docs/', icon: docsIcon, reload: true }}
/>

<section class="demo-section">
  <div class="container">
    <ScrollReveal>
      <SectionHeader label={t.demo_label} title={t.demo_title} subtitle={t.demo_subtitle} />
    </ScrollReveal>
    <ScrollReveal>
      <DemoSection {t} />
    </ScrollReveal>
  </div>
</section>

<section class="features-section">
  <div class="container">
    <ScrollReveal>
      <SectionHeader label={t.features_label} title={t.features_title} subtitle={t.features_subtitle} />
    </ScrollReveal>
    <ScrollReveal>
      <FeatureGrid {features} />
    </ScrollReveal>
  </div>
</section>

<section class="integrations-section">
  <div class="container">
    <ScrollReveal>
      <SectionHeader label={tr('int_label')} title={tr('int_title')} subtitle={tr('int_subtitle')} />
    </ScrollReveal>
    <ScrollReveal>
      <ul class="integrations">
        {#each integrations as item}
          <li>
            <a href={item.href}>
              <span class="integration-name">{item.name}</span>
              <span class="integration-desc">{tr(item.key)}</span>
            </a>
          </li>
        {/each}
      </ul>
    </ScrollReveal>
  </div>
</section>

<section class="install-section">
  <div class="container">
    <ScrollReveal>
      <SectionHeader label={t.install_label} title={t.install_title} />
    </ScrollReveal>
    <ScrollReveal>
      <InstallCards options={installOptions} />
    </ScrollReveal>
  </div>
</section>

<section class="reader" aria-labelledby="reader-title">
  <div class="container">
    <div>
      <h2 id="reader-title">{tr('reader_title')}</h2>
      <p>{tr('reader_copy')}</p>
      <a href="/community/sites/">{tr('reader_link')} →</a>
    </div>
    <a class="badge" href="/community/#badge" aria-label={tr('reader_badge')}>
      <img src="/snapper-badge.svg" alt="" width="172" height="36" />
    </a>
  </div>
</section>

{/key}
</main>

<ProductFooter analyticsBadge badgeOrigin="" sembr="external"
  links={[{ text: tr('reader_nav'), href: '/community/' }]}
  feedbackProduct="snapper"
  feedbackLabel={tr('footer_feedback')}
  license="MIT License"
  repoUrl="https://github.com/TurtleTech-ehf/snapper"
/>

<style>
  .reader { padding: 3rem 0; background: var(--surface-warm); }
  .reader .container { display: flex; align-items: center; flex-wrap: wrap; gap: 1.5rem; }
  .reader .container div { flex: 1 1 28rem; }
  .reader h2 { color: var(--heading); font-size: clamp(1.7rem, 3vw, 2.2rem); line-height: 1.2; }
  .reader p { max-width: 62ch; font-size: 1.1rem; margin: .65rem 0; }
  .reader a { color: var(--primary); text-decoration: underline; text-underline-offset: .2em; font-weight: 650; }
  .reader a:focus-visible { outline: 3px solid var(--accent); outline-offset: 4px; }
  .reader .badge { display: inline-flex; padding: .5rem 0; }
  .demo-section {
    background: linear-gradient(180deg, var(--bg) 0%, var(--surface-warm-light) 100%);
  }
  .features-section {
    background: var(--surface-warm-light);
    border-top: 1px solid transparent;
    background-clip: padding-box;
    border-image: linear-gradient(90deg, transparent, rgba(0,77,64,0.15), transparent) 1;
  }
  .integrations-section {
    background: var(--bg);
  }
  .integrations {
    list-style: none;
    margin: 0;
    padding: 0;
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(15rem, 1fr));
    gap: 1rem;
  }
  .integrations a {
    display: flex;
    flex-direction: column;
    gap: 0.35rem;
    height: 100%;
    padding: 1.25rem 1.5rem;
    border: 1px solid rgba(0,77,64,0.15);
    border-radius: 8px;
    background: var(--surface-warm-light);
    color: var(--text);
    text-decoration: none;
    transition: border-color 0.18s ease;
  }
  .integrations a:hover,
  .integrations a:focus-visible {
    border-color: var(--primary);
  }
  .integration-name {
    font-weight: 600;
    color: var(--primary);
  }
  .integration-desc {
    font-size: 0.9rem;
    color: var(--text-muted);
  }
  .install-section :global(pre.install-code) { white-space: pre-wrap; overflow-wrap: anywhere; }
  .install-section {
    background: var(--bg);
  }
</style>
