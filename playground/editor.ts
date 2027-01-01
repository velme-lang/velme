import { Compartment, EditorState, StateEffect, StateField, RangeSet } from "@codemirror/state";
import { EditorView, Decoration, gutter, GutterMarker, highlightSpecialChars, keymap, lineNumbers } from "@codemirror/view";
import { defaultKeymap, history, historyKeymap, indentWithTab } from "@codemirror/commands";
import { StreamLanguage, syntaxHighlighting, HighlightStyle, type StringStream } from "@codemirror/language";
import { tags } from "@lezer/highlight";
// Text markers avoid the lint package's data-URL icons under img-src 'self'.
class Marker extends GutterMarker {
  toDOM() { return document.createTextNode("!"); }
}
const graphemes = new Intl.Segmenter(undefined, { granularity: "grapheme" });
type Cluster = { from: number; to: number; fallback: boolean };
const mark = StateEffect.define<Cluster[]>();
const marks = StateField.define<Cluster[]>({
  create: () => [],
  update(previous, transaction) {
    for (const effect of transaction.effects) if (effect.is(mark)) return effect.value;
    return transaction.docChanged ? [] : previous;
  },
  provide: field => EditorView.decorations.from(field, positions => Decoration.set(
    positions.map(({ from, to, fallback }) =>
      Decoration.mark({ class: fallback ? "problem zero-width" : "problem" }).range(from, to)), true)),
});
const problems = gutter({
  class: "issues",
  markers(view) {
    const lines = new Set(view.state.field(marks).map(({ from }) => view.state.doc.lineAt(from).from));
    return RangeSet.of([...lines].map(from => new Marker().range(from)), true);
  },
});
import type { PlacedRow } from "./selection";

// Exported for its Node test.
export const tokens = {
  // `plan` is the indent of an open `plan: |` line: the lines indented past it are prose, where a quote is just text.
  startState: (): { plan: number | null } => ({ plan: null }),
  token(stream: StringStream, state: { plan: number | null }): string | null {
    if (stream.sol()) {
      if (state.plan !== null && stream.string.trim() && stream.indentation() <= state.plan) state.plan = null;
      if (state.plan === null && /^\s*plan\s*:\s*\|\s*(#.*)?$/.test(stream.string)) state.plan = stream.indentation();
    }
    if (stream.eatSpace()) return null;
    if (stream.match(/^#.*/)) return "comment";
    if (state.plan === null && stream.match(/^(?:"(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*')/)) return "string";
    if (state.plan === null && stream.match(/^as(?=\s*['"])/)) return "keyword";
    if (stream.match(/^(language|goal|type|result|plan|examples|call|check|budget)\b/)) return "keyword";
    if (stream.match(/^\d+/)) return "number";
    if (stream.match(/^[A-Z]\w*/)) return "typeName";
    if (!stream.match(/^[a-z_]\w*/)) stream.next();
    return null;
  },
};
const velme = StreamLanguage.define(tokens);

export function create(parent: HTMLElement, source: string, edit: (text: string) => void) {
  const root = parent.shadowRoot ?? parent.attachShadow({ mode: "open" });
  const past = new Compartment();
  let replacing = false;
  const view = new EditorView({
    root, parent: root, doc: source, extensions: [
      highlightSpecialChars({
        specialChars: /[\x00-\x08\x0b-\x1f\x7f-\x9f\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]/g,
        render(code) {
          const span = document.createElement("span");
          span.textContent = "\\u" + code.toString(16).padStart(4, "0");
          span.className = "issues";
          return span;
        },
      }),
      lineNumbers(), past.of(history()), marks, problems, velme, EditorView.lineWrapping,
      EditorView.contentAttributes.of({ "aria-label": "Velme source", spellcheck: "false" }),
      EditorView.theme({
        "&": { height: "100%", color: "var(--ink)", backgroundColor: "var(--paper)" },
        ".cm-scroller": { fontFamily: "var(--font)", fontSize: "var(--size)", lineHeight: "1.55" },
        ".cm-gutters": { backgroundColor: "var(--paper)", color: "var(--muted)", border: "none" },
        ".cm-content": { caretColor: "var(--ink)", padding: "12px 0" },
        ".problem": { textDecoration: "underline wavy var(--error)" },
        ".zero-width::before": { content: '"◌"', color: "var(--error)" },
        ".issues": { color: "var(--error)", fontWeight: "bold" },
        ".cm-gutter": { paddingTop: "0" },
        "&.cm-focused": { outline: "2px solid var(--accent)", outlineOffset: "-2px" },
      }),
      syntaxHighlighting(HighlightStyle.define([
        { tag: tags.keyword, color: "var(--accent)", fontWeight: "bold" },
        { tag: tags.comment, color: "var(--muted)" },
        { tag: tags.string, color: "var(--green)" },
        { tag: [tags.typeName, tags.number], color: "var(--purple)" },
      ])),
      keymap.of([...defaultKeymap, ...historyKeymap, indentWithTab]),
      // Keep text insertions in the editor model. Native rich-text insertion may clone inline styles.
      EditorView.domEventHandlers({
        beforeinput(event, target) {
          if (event.inputType !== "insertText" || !event.data || !event.cancelable || event.isComposing) return false;
          target.dispatch({ ...target.state.replaceSelection(event.data), userEvent: "input.type", scrollIntoView: true });
          return true;
        },
      }),
      EditorView.updateListener.of(update => { if (update.docChanged && !replacing) edit(update.state.doc.toString()); }),
      EditorState.tabSize.of(4),
    ],
  });
  function position({ problem: { span } }: PlacedRow) {
    const doc = view.state.doc;
    const line = doc.line(Math.max(1, Math.min(doc.lines, span.line)));
    const column = Math.max(0, span.column - 1);
    return line.from + Array.from(line.text).slice(0, column).join("").length;
  }
  return {
    destroy: () => view.destroy(),
    focus: () => view.focus(),
    // Text the page wrote: `edit` isn't called for it, and it begins a new history, so no undo or redo goes back past it.
    replace(source: string) {
      replacing = true;
      try {
        view.dispatch({ changes: { from: 0, to: view.state.doc.length, insert: source }, effects: past.reconfigure([]) });
      } finally { replacing = false; }
      view.dispatch({ effects: past.reconfigure(history()) });
    },
    mark(rows: PlacedRow[]) {
      const doc = view.state.doc;
      const ranges: Cluster[] = [];
      for (const row of rows) {
        const pos = position(row);
        const line = doc.lineAt(pos);
        const segment = graphemes.segment(line.text).containing(Math.min(line.length - 1, pos - line.from));
        if (!segment) continue;
        const from = line.from + segment.index;
        const fallback = /^[\p{Mark}\p{Default_Ignorable_Code_Point}]+$/u.test(segment.segment);
        ranges.push({ from, to: from + segment.segment.length, fallback });
      }
      view.dispatch({ effects: mark.of(ranges) });
    },
    jump(row: PlacedRow) {
      view.dispatch({ selection: { anchor: position(row) }, scrollIntoView: true });
      view.focus();
    },
  };
}
