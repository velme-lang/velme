export const VALID_PAGES = Object.freeze(["attendance", "equipment", "team", "review"] as const);
export type PageName = (typeof VALID_PAGES)[number];

export type AnswerField = "name" | "attendance" | "kit" | "grouping" | "team";

export type DraftAnswers = {
  name: string;
  attendance: string;
  kit: string;
  grouping: string;
  team: string;
};

// Shared admission caps (count Unicode code points in both the page and the port;
// HTML maxlength counts UTF-16 code units, so we do not set maxlength on text inputs).
export const MAX_TEXT_CHARS = 80;
export const MAX_CHOICE_CHARS = 20;
export const MAX_STATE_BYTES = 4096;

export const FIELD_LIMITS: Readonly<Record<AnswerField, number>> = Object.freeze({
  name: MAX_TEXT_CHARS,
  attendance: MAX_CHOICE_CHARS,
  kit: MAX_CHOICE_CHARS,
  grouping: MAX_CHOICE_CHARS,
  team: MAX_TEXT_CHARS,
});

const ANSWER_FIELDS: readonly AnswerField[] = Object.freeze([
  "name",
  "attendance",
  "kit",
  "grouping",
  "team",
]);

const PAGE_SET: ReadonlySet<string> = new Set(VALID_PAGES);

export function isValidPage(page: string): page is PageName {
  return PAGE_SET.has(page);
}

export function codePointLength(text: string): number {
  let count = 0;
  for (const _ of text) count++;
  return count;
}

export type DraftLengthCheck =
  | { readonly ok: true }
  | { readonly ok: false; readonly field: AnswerField; readonly max: number };

export function validateDraftLengths(draft: Readonly<DraftAnswers>): DraftLengthCheck {
  for (const field of ANSWER_FIELDS) {
    const max = FIELD_LIMITS[field];
    if (codePointLength(draft[field]) > max) {
      return { ok: false, field, max };
    }
  }
  return { ok: true };
}

export function emptyDraft(): DraftAnswers {
  return { name: "", attendance: "", kit: "", grouping: "", team: "" };
}

export function draftFromAnswers(answers: Readonly<DraftAnswers>): DraftAnswers {
  return {
    name: answers.name,
    attendance: answers.attendance,
    kit: answers.kit,
    grouping: answers.grouping,
    team: answers.team,
  };
}

// "Step n of m" counts only the steps on the active route:
// online skips Equipment (3 steps); in-person includes it (4 steps).
export function stepProgress(page: PageName, attendance: string): { current: number; total: number } {
  const total = attendance === "online" ? 3 : 4;
  const current = { attendance: 1, equipment: 2, team: total - 1, review: total };
  return { current: current[page], total };
}

export type ReviewEntry = Readonly<{
  field: AnswerField;
  value: string;
}>;

// Review shows only the answers that apply on the committed route.
export function reviewEntries(answers: Readonly<DraftAnswers>): readonly ReviewEntry[] {
  const rows: ReviewEntry[] = [
    { field: "name", value: answers.name },
    { field: "attendance", value: answers.attendance },
  ];
  if (answers.attendance === "in_person") {
    rows.push({ field: "kit", value: answers.kit });
  }
  rows.push({ field: "grouping", value: answers.grouping });
  if (answers.grouping === "team") {
    rows.push({ field: "team", value: answers.team });
  }
  return rows;
}
