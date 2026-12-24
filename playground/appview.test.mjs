// The app view's words and result layouts (R-WEB-18).
import assert from "node:assert/strict";
import test from "node:test";
import { capped, layout, otherRelease, rowLimit, stage, statement } from "./appview.ts";
import { appRefusal, parseExact } from "./project.ts";

const signature = {
  goals: [["Main", [], "Text", true], ["Rows", [], ["list", ["ref", "Line"]], true], ["One", [], ["ref", "Line"], true],
    ["Count", [], "Number", true], ["Deep", [], ["list", ["list", "Number"]], true], ["Maybe", [], ["optional", "Text"], true],
    ["Send", [], "Number", false], ["Orders", [], ["list", ["ref", "Order"]], true]],
  types: [["Line", "record", [["sku", "Text"], ["qty", "Number"], ["note", ["optional", "Text"]]]],
    ["Order", "record", [["id", "Number"], ["lines", ["list", ["ref", "Line"]]]]]],
};
const report = { status: "ok", diagnostics: [], results: [], signature, locked: ["Main", "Rows"] };

test("ac_web_17 the frame's sentences are fixed and hold no program text", () => {
  assert.equal(statement, "This app runs in your browser. Nothing you enter is sent. Velme didn't write it.");
  assert.equal(otherRelease, "This app was made with another version of Velme and needs to be built again.");
  const hostile = "Evil\u202egoal";
  const cases = [[hostile, report, "goal"], ["Send", report, "effects"], ["One", report, "build"],
    ["Main", { ...report, status: "error" }, "problems"], ["Main", { ...report, signature: null }, "big"],
    ["Main", undefined, "unchecked"]];
  const said = cases.map(([goal, given]) => {
    const shown = stage(goal, given, false, false);
    assert.equal(shown.report, undefined);
    assert.doesNotMatch(shown.refusal, /Evil|Send|One|Main/);
    assert.equal(shown.retry, !given);
    // Another release's link says the one sentence for any refusal.
    assert.equal(stage(goal, given, false, true).refusal, otherRelease);
    return shown.refusal;
  });
  assert.equal(new Set(said).size, said.length);
});

test("ac_web_17 a form only for a checked, pure and locked goal, and checking only until the check ends", () => {
  assert.deepEqual(stage("Main", report, false, false), { report });
  // An other-release link that checks fine just runs, and a Run's own preflight keeps the form.
  assert.deepEqual(stage("Main", report, true, true), { report });
  assert.deepEqual(stage("Main", undefined, true, true), {});
  assert.equal(appRefusal("Send", report), "Send, or a goal it calls, has effects.");
  assert.equal(appRefusal("Main", report), "");
});

test("ac_web_17 a result is laid out by its type, and a number keeps its token", () => {
  const of = (goal, text) => layout(parseExact(text), signature, goal);
  const table = of("Rows", '[{"qty": 9007199254740993, "sku": "a\u202e", "note": null}]');
  assert.deepEqual(table, { kind: "table", columns: ["sku", "qty", "note"], hidden: 0,
    rows: [["a\\u202e", "9007199254740993", "No value"]] });
  const many = of("Rows", JSON.stringify(Array.from({ length: rowLimit + 5 }, () => ({ sku: "s", qty: 1, note: "n" }))));
  assert.equal(many.rows.length, rowLimit);
  assert.equal(many.hidden, 5);
  assert.deepEqual(of("One", '{"sku": "s", "qty": 1.50, "note": "n"}'),
    { kind: "record", entries: [["sku", "s"], ["qty", "1.50"], ["note", "n"]] });
  // The download keeps every character; what is shown doesn't.
  assert.deepEqual(of("Main", '"a\\u202e\\n<b>"'), { kind: "text", value: "a\u202e\n<b>", text: "a\\u202e\n<b>", hidden: 0 });
  assert.deepEqual(of("Count", "9007199254740993"), { kind: "scalar", value: "9007199254740993" });
  assert.deepEqual(of("Maybe", "null"), { kind: "scalar", value: "No value" });
  // P13 gate finding L2: only a list of flat records is a table (R-WEB-18); a record that holds a list makes it JSON.
  assert.equal(of("Orders", '[{"id": 1, "lines": [{"sku": "a", "qty": 2, "note": null}]}]').kind, "json");
  assert.deepEqual(of("Deep", "[[9007199254740993]]"),
    { kind: "json", text: "[\n  [\n    9007199254740993\n  ]\n]", hidden: 0 });
  assert.deepEqual(capped("x\n".repeat(rowLimit + 3)).hidden, 4);
});
