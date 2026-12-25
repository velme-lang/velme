<script>
  import { page } from "$app/state";
  import { playground } from "../lib/playground.js";
  import Search from "../lib/Search.svelte";
  import "./site.css";

  let { children } = $props();
  const sections = [
    { title: "Get started", pages: [
      { title: "Install", href: "/install/" },
      { title: "Quickstart", href: "/quickstart/" }
    ] },
    { title: "Guide", pages: [
      { title: "From a chore to a shared app", href: "/guide/describe/" },
      { title: "Goals", href: "/guide/goals/" },
      { title: "Checks", href: "/guide/checks/" },
      { title: "Input domains", href: "/guide/input-domains/" },
      { title: "Effects", href: "/guide/effects/" },
      { title: "Secrets", href: "/guide/secrets/" },
      { title: "Send", href: "/guide/send/" },
      { title: "Locks and offline builds", href: "/guide/locks/" }
    ] },
    { title: "Examples", pages: [
      { title: "The playground runs on Velme", href: "/playground-source/" },
      { title: "Pricing", href: "/examples/pricing/" },
      { title: "Eligibility", href: "/examples/eligibility/" },
      { title: "CSV report", href: "/examples/csv_report/" }
    ] },
    { title: "Reference", pages: [
      { title: "Builtins", href: "/reference/builtins/" },
      { title: "Diagnostics", href: "/reference/diagnostics/" }
    ] }
  ];
  const pages = [{ title: "Home", href: "/" }, ...sections.flatMap(section => section.pages)];
  const index = $derived(pages.findIndex(item => item.href === page.url.pathname));
</script>

<svelte:head><title>{pages[index]?.title ?? "Page not found"} · Velme</title></svelte:head>
<a class="skip" href="#main">Skip to content</a>
<header>
  <a class="brand" href="/">Velme</a>
  <nav aria-label="Main">
    <a href="/install/">Docs</a>
    <a href={playground}>Playground</a>
    <a href="https://github.com/velme-lang/velme">GitHub</a>
  </nav>
  {#key page.url.pathname}<Search />{/key}
</header>

{#snippet sidebar()}
  <nav aria-label="Documentation">
    {#each sections as section}
      <strong>{section.title}</strong>
      {#each section.pages as item}
        <a href={item.href} aria-current={page.url.pathname === item.href ? "page" : undefined}>{item.title}</a>
      {/each}
    {/each}
  </nav>
{/snippet}

<div class="frame" class:home={index === 0}>
  {#if index !== 0}
    <aside>{@render sidebar()}</aside>
    {#key page.url.pathname}
      <details><summary>Documentation</summary>{@render sidebar()}</details>
    {/key}
  {/if}
  <main id="main">
    <article data-pagefind-body={index >= 0 ? "" : undefined} data-pagefind-ignore={index < 0 ? "" : undefined}>{@render children()}</article>
    {#if index > 0}
      <nav class="pager" aria-label="Page navigation">
        <a href={pages[index-1].href}>← Previous · {pages[index-1].title}</a>
        {#if pages[index+1]}<a href={pages[index+1].href}>Next · {pages[index+1].title} →</a>{/if}
      </nav>
    {/if}
  </main>
</div>
<footer>Velme · Code MIT OR Apache-2.0 · Documentation CC BY 4.0 · Velme™ and the Velme logo are trademarks and not licensed by these.</footer>
