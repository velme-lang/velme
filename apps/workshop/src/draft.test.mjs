import assert from "node:assert/strict";
import test from "node:test";
import {
  draftFromAnswers, emptyDraft, reviewEntries, stepProgress, validateDraftLengths,
} from "./draft.ts";

test("ac_emb_19 isolated drafts and code point boundaries", () => {
  const answers = emptyDraft();
  for (const [field, max] of Object.entries({ name: 80, team: 80, attendance: 20, kit: 20, grouping: 20 })) {
    const draft = draftFromAnswers(answers);
    draft[field] = "🌱".repeat(max);
    assert.deepEqual(validateDraftLengths(draft), { ok: true });
    draft[field] += "x";
    assert.deepEqual(validateDraftLengths(draft), { ok: false, field, max });
  }
  assert.deepEqual(answers, emptyDraft());
});

test("ac_emb_19 route progress and applicable answers", () => {
  for (const [attendance, pages] of [
    ["online", ["attendance", "team", "review"]],
    ["in_person", ["attendance", "equipment", "team", "review"]],
  ]) {
    pages.forEach((page, i) => {
      assert.deepEqual(stepProgress(page, attendance), { current: i + 1, total: pages.length });
    });
    for (const grouping of ["solo", "team"]) {
      const answers = { name: "<Ada>", attendance, kit: "own", grouping, team: "Blue" };
      const fields = ["name", "attendance"];
      if (attendance === "in_person") fields.push("kit");
      fields.push("grouping");
      if (grouping === "team") fields.push("team");
      assert.deepEqual(reviewEntries(answers), fields.map(field => ({ field, value: answers[field] })));
    }
  }
});
