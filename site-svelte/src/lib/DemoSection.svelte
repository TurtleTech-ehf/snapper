<script lang="ts">
  interface Props {
    t: Record<string, string>;
  }

  let { t }: Props = $props();
  let activeTab = $state('split');
  const tabs = $derived([
    { id: 'split', label: t.tab_before_after },
    { id: 'diff', label: t.tab_diff },
    { id: 'sdiff', label: t.tab_sdiff },
  ]);

  function move(event: KeyboardEvent, at: number) {
    const next = { ArrowRight: at + 1, ArrowLeft: at - 1, Home: 0, End: tabs.length - 1 }[event.key];
    if (next === undefined) return;
    event.preventDefault();
    const tab = tabs[(next + tabs.length) % tabs.length];
    activeTab = tab.id;
    document.getElementById(`example-tab-${tab.id}`)?.focus();
  }
</script>

<div class="demo-wrapper">
  <div class="demo-tabs" role="tablist" aria-label={t.demo_label}>
    {#each tabs as tab, at}
      <button type="button" role="tab" class="demo-tab" id="example-tab-{tab.id}" aria-controls="example-{tab.id}"
        aria-selected={activeTab === tab.id} tabindex={activeTab === tab.id ? 0 : -1}
        onclick={() => activeTab = tab.id} onkeydown={event => move(event, at)}>{tab.label}</button>
    {/each}
  </div>

  <div class="demo-panel" role="tabpanel" id="example-split" aria-labelledby="example-tab-split" class:active={activeTab === 'split'}>
    <div class="split-view">
      <div class="split-pane pane-before">
        <span class="split-pane-label">{t.pane_before}</span>
We present a method for formatting prose documents with semantic line breaks, where each sentence occupies its own line. This approach dramatically reduces noise in version control diffs when multiple authors collaborate on a manuscript. Our tool handles LaTeX, Org-mode, Markdown, and plaintext with format-aware parsing that preserves structural elements.</div>
      <div class="split-pane pane-after">
        <span class="split-pane-label">{t.pane_after}</span>
        <span class="sentence">We present a method for formatting prose documents with semantic line breaks, where each sentence occupies its own line.</span>
        <span class="sentence">This approach dramatically reduces noise in version control diffs when multiple authors collaborate on a manuscript.</span>
        <span class="sentence">Our tool handles LaTeX, Org-mode, Markdown, and plaintext with format-aware parsing that preserves structural elements.</span>
      </div>
    </div>
  </div>

  <div class="demo-panel" role="tabpanel" id="example-diff" aria-labelledby="example-tab-diff" class:active={activeTab === 'diff'}>
    <div class="diff-view">
      <div class="diff-scenario">
        <span class="scenario-label">Without snapper: change one word, diff shows entire paragraph</span>
        <span class="diff-file">--- a/paper.org</span>
        <span class="diff-file">+++ b/paper.org</span>
        <span class="diff-hunk">@@ -1,3 +1,3 @@</span>
<span class="diff-rm">-We present a method for formatting prose documents with semantic line breaks, where each sentence occupies its own line. This approach dramatically reduces noise in version control diffs when multiple authors collaborate on a manuscript. Our tool handles LaTeX, Org-mode, Markdown, and plaintext with format-aware parsing that preserves structural elements.</span>
<span class="diff-add">+We present a method for formatting prose documents with semantic line breaks, where each sentence occupies its own line. This approach <span class="diff-highlight">significantly</span> reduces noise in version control diffs when multiple authors collaborate on a manuscript. Our tool handles LaTeX, Org-mode, Markdown, and plaintext with format-aware parsing that preserves structural elements.</span>
      </div>
      <div class="diff-scenario">
        <span class="scenario-label">With snapper: same change, diff shows one line</span>
        <span class="diff-file">--- a/paper.org</span>
        <span class="diff-file">+++ b/paper.org</span>
        <span class="diff-hunk">@@ -1,3 +1,3 @@</span>
<span class="diff-ctx"> We present a method for formatting prose documents with semantic line breaks, where each sentence occupies its own line.</span>
<span class="diff-rm">-This approach dramatically reduces noise in version control diffs when multiple authors collaborate on a manuscript.</span>
<span class="diff-add">+This approach <span class="diff-highlight">significantly</span> reduces noise in version control diffs when multiple authors collaborate on a manuscript.</span>
<span class="diff-ctx"> Our tool handles LaTeX, Org-mode, Markdown, and plaintext with format-aware parsing that preserves structural elements.</span>
      </div>
    </div>
  </div>

  <div class="demo-panel" role="tabpanel" id="example-sdiff" aria-labelledby="example-tab-sdiff" class:active={activeTab === 'sdiff'}>
    <div class="diff-view">
      <div class="diff-header">{t.sdiff_header}</div>
      <div class="diff-scenario">
        <span class="scenario-label">{t.sdiff_scenario}</span>
        <span class="diff-file">$ snapper sdiff paper_v1.org paper_v2.org</span>
        <span class="diff-hunk">@@ -1,3 +1,3 @@</span>
<span class="diff-ctx"> We present a method for formatting prose documents with semantic line breaks, where each sentence occupies its own line.</span>
<span class="diff-rm">-This approach dramatically reduces noise in version control diffs when multiple authors collaborate on a manuscript.</span>
<span class="diff-add">+This approach <span class="diff-highlight">significantly</span> reduces noise in version control diffs when multiple authors collaborate on a manuscript.</span>
<span class="diff-ctx"> Our tool handles LaTeX, Org-mode, Markdown, and plaintext with format-aware parsing that preserves structural elements.</span>
      </div>
      <div class="diff-scenario">
        <span class="scenario-label">{t.sdiff_reflow}</span>
        <span class="diff-file">$ snapper sdiff wrapped_at_80.org semantic_breaks.org</span>
        <span class="diff-ctx diff-none">No sentence-level differences.</span>
      </div>
    </div>
  </div>
</div>

<style>
  .demo-tabs { display: flex; flex-wrap: wrap; }

  .demo-tab {
    flex: 1;
    padding: 0.75rem 1.5rem;
    font-family: var(--sans);
    font-size: 0.85rem;
    font-weight: 600;
    background: transparent;
    border: 2px solid var(--primary);
    border-right: none;
    color: var(--primary);
    cursor: pointer;
    transition: background 0.2s, color 0.2s;
  }
  .demo-tab:first-child { border-radius: 8px 0 0 0; }
  .demo-tab:last-child { border-right: 2px solid var(--primary); border-radius: 0 8px 0 0; }
  .demo-tab[aria-selected=true] { background: var(--primary); color: var(--on-primary); }
  .demo-tab[aria-selected=false]:hover { background: rgba(45,90,61,0.08); }
  /* The panel below covers the lower half of a ring around the tab. */
  .demo-tab:focus-visible { outline: 3px solid currentColor; outline-offset: -7px; }

  .demo-panel {
    display: none;
    border: 2px solid var(--primary);
    border-top: none;
    border-radius: 0 0 12px 12px;
    overflow: hidden;
  }
  .demo-panel.active { display: block; }

  .split-view { display: grid; grid-template-columns: 1fr 1fr; }
  .split-pane {
    padding: 1.5rem;
    font-size: 0.9rem;
    line-height: 1.7;
    overflow-wrap: anywhere;
    font-family: var(--mono);
  }
  .pane-before {
    background: var(--bg);
    border-right: 2px solid var(--primary);
    color: var(--text);
  }
  .pane-after { background: var(--surface-warm-light); }
  .split-pane-label {
    display: block;
    font-family: var(--sans);
    font-size: 0.7rem;
    font-weight: 700;
    text-transform: uppercase;
    letter-spacing: 0.1em;
    margin-bottom: 1rem;
    color: var(--text-muted);
  }
  .pane-after .split-pane-label { color: var(--heading-mid); }

  .sentence {
    display: block;
    margin-bottom: 0.5rem;
    border-left: 3px solid transparent;
    padding: 0.25rem 0 0.25rem 0.75rem;
  }
  .sentence:nth-child(even) { border-left-color: var(--heading-light); }
  .sentence:nth-child(odd) { border-left-color: var(--accent); }

  .diff-view {
    background: var(--code-bg);
    color: #d4d4d4;
    font-family: var(--mono);
    font-size: 0.8rem;
    line-height: 1.7;
    padding: 1.25rem;
    overflow-x: auto;
  }
  .diff-header {
    color: inherit;
    font-family: var(--sans);
    font-size: 0.85rem;
    margin-bottom: 1.25rem;
    padding-bottom: 0.75rem;
    border-bottom: 1px solid rgba(255,255,255,0.06);
  }
  .diff-scenario { margin-bottom: 1.5rem; }
  .diff-scenario:last-child { margin-bottom: 0; }
  .scenario-label {
    display: block;
    color: var(--highlight);
    font-family: var(--sans);
    font-size: 0.75rem;
    font-weight: 600;
    margin-bottom: 0.5rem;
  }
  .diff-file { display: block; color: #888; }
  .diff-hunk { display: block; color: #9cdcfe; margin: 0.25rem 0; }
  .diff-add { display: block; color: var(--diff-add-strong, #a8e6a0); background: var(--diff-add, #d4f5d0); background: rgba(107,175,91,0.1); padding: 0.1rem 0.5rem; white-space: pre-wrap; }
  .diff-rm { display: block; color: var(--diff-rm-strong, #f8b0b0); background: rgba(255,101,93,0.1); padding: 0.1rem 0.5rem; white-space: pre-wrap; }
  .diff-ctx { display: block; padding: 0.1rem 0.5rem; white-space: pre-wrap; }
  .diff-none { color: var(--diff-add-strong, #a8e6a0); font-style: italic; }
  .diff-highlight { background: rgba(255,101,93,0.25); padding: 0.1rem 0.2rem; border-radius: 2px; }


  @media (max-width: 768px) {
    .split-view { grid-template-columns: 1fr; }
    .pane-before { border-right: none; border-bottom: 2px solid var(--primary); }
  }
</style>
