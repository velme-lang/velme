import { createHash } from "node:crypto";
import { sveltekit } from "@sveltejs/kit/vite";
import adapter from "@sveltejs/adapter-static";
import { mdsvex } from "mdsvex";
import { createHighlighter } from "shiki";
import { addLinks } from "./scripts/playground.mjs";
import grammar from "./src/lib/velme.tmLanguage.json" with { type: "json" };

const themes = { light: "github-light", dark: "github-dark" };
const highlighter = await createHighlighter({
  themes: Object.values(themes),
  langs: [grammar, "shellscript", "powershell", "json", "toml"]
});

function highlight(code, { lang, inline }) {
  if (inline) return null;
  return highlighter.codeToHtml(code, { lang: lang === "sh" ? "shellscript" : lang || "text", themes, tabindex: false });
}

// Read mdsvex's rendered heading IDs before Svelte compiles the page.
const contents = {
  name: "velme-contents",
  enforce: "pre",
  transform(source, id) {
    // Kit inserts the route announcer after hydration, outside the prerendered HTML.
    if (id.endsWith("/root.svelte")) {
      const style = /id="svelte-announcer"[^>]*\sstyle="([^"]+)"/.exec(source)?.[1];
      if (style) return { code: source.replace(`style="${style}"`, "") +
        `\n<style>#svelte-announcer { ${style} }</style>`, map: null };
    }
    if (!id.endsWith("+page.md")) return;
    // Shiki emits inline theme colours. Keep them in the page stylesheet even on client navigation.
    const styles = new Set();
    source = source.replace(/<(pre|span)([^>]*?) style="([^"]+)"/g, (_, tag, attrs, css) => {
      const id = createHash("sha256").update(css).digest("hex").slice(0, 12);
      styles.add(`:global([data-highlight="${id}"]) { ${css} }`);
      return `<${tag}${attrs} data-highlight="${id}"`;
    });
    if (styles.size) source += `
<style>${[...styles].join("\n")}</style>`;
    const links = [];
    for (const [, tag, anchor, title] of source.matchAll(/<(h[23]) id="([^"]+)">(.*?)<\/\1>/gs)) {
      links.push(`<a class="${tag}" href="#${anchor}">${title.replace(/<[^>]+>/g, "")}</a>`);
    }
    if (!links.length) return;
    const code = source + `<nav class="toc" aria-label="On this page" data-pagefind-ignore>
      <strong>On this page</strong>${links.join("")}</nav>`;
    return { code, map: null };
  }
};

export default {
  plugins: [
    // mdsvex also runs with order "pre". Insert links while fences still hold the original source.
    { name: "velme-playground", enforce: "pre", transform: { order: "pre", handler: addLinks } },
    mdsvex({ extensions: [".md"], heading_ids: true, highlight }),
    contents,
    sveltekit({ extensions: [".svelte", ".md"], adapter: adapter(),
      // Pages serves the same 404.html at any depth (D-320).
      paths: { relative: false }, csp: {
      mode: "hash",
      directives: { "script-src": ["self", "wasm-unsafe-eval"] }
    } })
  ]
};
