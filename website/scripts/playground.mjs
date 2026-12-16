import { fragment, payload } from "../../playground/project.ts";
import { playground } from "../src/lib/playground.js";
import released from "../released.json" with { type: "json" };

// The playground identifies a release by the SHA-256 of velme_web_bg.wasm.
// Pin the current browser build so a clean docs checkout needs no local WASM build.
// The WASM bytes differ by build host, so this is the Linux x86_64 build, the platform release.yml publishes from.
export const pinnedRelease = "75a0567ba5b29150b3332802c7a739a3d3a1a3911084ecdca56f04410f431ac0";

// P8e passes the deployed playground release ID when building the site.
export function resolveRelease(value = pinnedRelease) {
  if (!/^[0-9a-f]{64}$/.test(value)) throw new Error("VELME_PLAYGROUND_RELEASE must be 64 lowercase hex digits");
  return value;
}
export const release = resolveRelease(process.env.VELME_PLAYGROUND_RELEASE);
export const pendingExamples = JSON.parse(process.env.VELME_PLAYGROUND_PENDING ?? "[]");
export const pendingMessage = "This example arrives in the playground with the next release.";

const languageHeader = /^language: velme\/(\d+\.\d+)$/m;

export async function openLink(source) {
  const language = languageHeader.exec(source)?.[1] ?? "0.3";
  const project = { id: "untitled.velme", source, lock: `version = 1\nlanguage = "${language}"\n` };
  return playground + "/" + await fragment(payload(project, release));
}

// Only accept the guide's plain, unindented fences. Reject other Markdown forms before mdsvex
// can turn a skipped example into a code block without a checked program and a share link.
export function programs(markdown) {
  const snippets = [];
  let opening;
  for (const match of markdown.matchAll(/^.*(?:`{3,}|~{3,}).*$/gm)) {
    const line = match[0];
    if (!opening && /^```(velme|sh|text|toml)$/.test(line)) {
      opening = match;
    } else if (opening && line === "```") {
      if (opening[0] === "```velme") {
        const start = opening.index + opening[0].length;
        snippets.push({ source: markdown.slice(start, match.index).replace(/^\r?\n/, ""), end: match.index + line.length });
      }
      opening = undefined;
    } else {
      throw new Error("unsupported fence in guide or quickstart: " + line);
    }
  }
  if (opening) throw new Error("unclosed fence: " + opening[0]);
  return snippets;
}

function newer(version, base) {
  const [major, minor] = version.split(".").map(Number);
  const [a, b] = base.split(".").map(Number);
  return major > a || (major === a && minor > b);
}

export async function addLinks(source, id, { pending = pendingExamples } = {}) {
  const route = /\/routes\/(?:quickstart|guide\/[^/]+|examples\/([^/]+))\/\+page\.md$/.exec(id);
  if (!route) return;
  const example = route[1] && `examples/professional/${route[1]}.velme`;
  let required = released.language.split("/")[1];
  const fields = /^---\r?\n([\s\S]*?)\r?\n---(?:\r?\n|$)/.exec(source)?.[1];
  const feature = fields && /^requires:[ \t]*["']?(\d+\.\d+)["']?[ \t]*\r?$/m.exec(fields)?.[1];
  if (feature && newer(feature, required)) required = feature;
  let code = "";
  let offset = 0;
  for (const snippet of programs(source)) {
    code += source.slice(offset, snippet.end);
    offset = snippet.end;
    const version = languageHeader.exec(snippet.source)?.[1];
    if (version && newer(version, required)) required = version;
    if (example && pending.includes(example)) {
      code += "\n\n" + pendingMessage;
    } else {
      const href = example ? `${playground}/#gallery=${encodeURIComponent(example)}` : await openLink(snippet.source);
      code += `\n\n[Open in playground](${href})`;
    }
  }
  code += source.slice(offset);
  if (`velme/${required}` !== released.language) {
    const note = `Needs Velme ${required}, not released yet. [Install from source](/install/#build-from-source) meanwhile.`;
    code = code.replace(/^# .+$/m, `$&\n\n${note}`);
  }
  return { code, map: null };
}
