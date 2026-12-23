// Host-minted selectors for diagnostic rows (R-WEB-03, D-368). They pick only what is highlighted: nothing that starts,
// cancels, approves or publishes work reads this module (S1, S3, INV-4).
import { rowSelector, type Active, type Problem } from "./state.ts";

export type List = "check" | "run" | "preview" | "build";
type Placed = Problem & { span: NonNullable<Problem["span"]> };
export type PlacedRow = { problem: Placed; selector: string };
/** A problem with no place in the open file has no selector, so nothing can select it (D-111). */
export type Row = PlacedRow | { problem: Problem; selector?: undefined };
/** The Stage 0 fields that say which reports are current. */
type Current = { epoch: string; revision: string } & Record<List, string>;
type Range = { epoch: string; report: string; revision: string; first: bigint; count: number };
export type Place = { list: List; index: number; count: number; selector: string };

// D-111 writes "no place" as the span 0,0,1,1. Reports name the open file by its name beside the lock.
function placed(problem: Problem, project: string): problem is Placed {
  const { span, file } = problem;
  return !!span && !(span.start === 0 && span.end === 0 && span.line === 1 && span.column === 1) &&
    file === project.split("/").at(-1);
}

export function isPlaced(row: Row): row is PlacedRow {
  return row.selector !== undefined;
}

export function registry() {
  let next = 1n;
  const ranges = new Map<List, Range>();
  return {
    /** Called once when a report is stored, never while drawing. Replaces the list's previous range. */
    mint(list: List, { epoch, requestId: report, revision }: Pick<Active, "epoch" | "requestId" | "revision">,
      project: string, problems: Problem[]): Row[] {
      const first = next;
      const rows = problems.map((problem): Row => placed(problem, project) ? { problem, selector: "s" + next++ } : { problem });
      ranges.set(list, { epoch, report, revision, first, count: Number(next - first) });
      return rows;
    },
    /** Where a live selector points. Stage 0 alone retires one, in the dispatch that stops naming its report. */
    find(selector: string, current: Current): Place | undefined {
      if (!rowSelector(selector)) return;
      const id = BigInt(selector.slice(1));
      for (const [list, { epoch, report, revision, first, count }] of ranges) {
        if (id < first || id >= first + BigInt(count)) continue;
        if (epoch !== current.epoch || revision !== current.revision || report !== current[list]) return;
        return { list, index: Number(id - first), count, selector };
      }
    },
  };
}

/** The row F8 goes to: it wraps around, and with no row to go on from it starts at the first, or the last when going back. */
export function step(count: number, from: number | undefined, back: boolean) {
  if (from === undefined) return back ? count - 1 : 0;
  return (from + (back ? count - 1 : 1)) % count;
}

/** Shows control and direction characters as escapes (those R-CLI-17 lists). */
export const safe = (value: string) => value.replace(/[\x00-\x08\x0b-\x1f\x7f-\x9f\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]/g,
  c => "\\u" + c.charCodeAt(0).toString(16).padStart(4, "0"));

const graphemes = new Intl.Segmenter(undefined, { granularity: "grapheme" });

/** One status line. The host's own words come first, then the escaped message, at most 200 characters with the ellipsis.
 * It cuts between visible characters, so it splits neither one of them nor an escape. */
export function announce({ index, count }: Place, message: string) {
  const prefix = `Problem ${index + 1} of ${count}: `;
  let text = "";
  let short = "";
  let length = 0;
  for (const { segment } of graphemes.segment(message.replace(/\s+/g, " ").trim())) {
    const shown = safe(segment);
    length += Array.from(shown).length;
    if (length > 200) return prefix + short + "…";
    text += shown;
    if (length < 200) short = text;
  }
  return prefix + text;
}
