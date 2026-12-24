import assert from "node:assert/strict";
import test from "node:test";
import { change, csv, empty, fileText, form, pick, put, read, reader, refusals, rowLimit, stand, table, today, token } from "./form.ts";
import { session } from "./state.ts";

const signature = {
  goals: [["Main", [["n", "Number"], ["name", "Text"], ["ok", "Boolean"], ["day", "Date"], ["color", ["ref", "Color"]],
    ["note", ["optional", "Text"]], ["order", ["ref", "Order"]], ["tags", ["list", "Text"]],
    ["deep", ["list", ["list", "Number"]]], ["qty", ["ref", "Small"]]], "Number", true], ["Zero", [], "Number", true]],
  types: [
    ["Color", "oneOf", ["red", "green"]],
    ["Inner", "record", [["more", ["ref", "Order"]]]],
    ["Line", "record", [["sku", "Text"], ["qty", "Number"], ["gift", ["optional", "Text"]], ["paid", "Boolean"]]],
    ["Order", "record", [["id", "Number"], ["lines", ["list", ["ref", "Line"]]], ["inner", ["optional", ["ref", "Inner"]]]]],
    ["Small", "where", "Number", "value < 10"],
  ],
};
const shown = text => form(text, signature, "Main");
const at = (made, ...path) => path.reduce((list, step, i) => {
  const found = list.find(field => field.path.at(-1) === step);
  return i === path.length - 1 ? found : found.children;
}, made.fields);

test("ac_web_16 each type has its control, in source order", () => {
  const made = shown("");
  assert.deepEqual(made.fields.map(field => [field.name, field.kind, field.optional, field.state]), [
    ["n", "number", false, "unset"], ["name", "text", false, "unset"], ["ok", "boolean", false, "unset"],
    ["day", "date", false, "unset"], ["color", "choice", false, "unset"], ["note", "text", true, "unset"],
    ["order", "record", false, "unset"], ["tags", "list", false, "unset"], ["deep", "json", false, "unset"],
    ["qty", "number", false, "unset"]]);
  assert.deepEqual(at(made, "color").members, ["red", "green"]);
  assert.deepEqual(at(made, "qty").conditions, ["value < 10"]);
  assert.equal(at(made, "order", "lines").item, "record");
  // A record two deep is a group, and a third level is one JSON field.
  assert.equal(at(made, "order", "inner").kind, "record");
  assert.equal(at(made, "order", "inner", "more").kind, "json");
  assert.deepEqual(form("{}", signature, "Zero").fields, []);
});

test("ac_web_16 JSON the form can't show keeps its reason", () => {
  for (const [text, reason] of [["{", /isn't valid JSON/], ["[1]", /isn't a JSON object/], ['{"n": 1, "n": 2}', /`n` appears twice/],
    ['{"zz": 1}', /`zz` isn't a parameter of `Main`/], ['{"order": {"zz": 1}}', /`order\.zz` isn't a field/],
    ['{"n": true}', /`n` isn't a Number/], ['{"n": null}', /`n` isn't a Number/], ['{"name": 1}', /`name` isn't a Text/],
    ['{"ok": "yes"}', /`ok` isn't a Boolean/], ['{"day": "2026-02-30"}', /`day` isn't a Date/],
    ['{"color": "blue"}', /`color` isn't one of its choices/], ['{"order": []}', /`order` isn't a record/],
    ['{"tags": {}}', /`tags` isn't a list/], ['{"tags": [null]}', /`tags\[0\]` isn't a value of the list/],
    ['{"order": {"lines": [1]}}', /`order\.lines\[0\]` isn't a record/],
    ['{"deep": [{"a": 1, "a": 2}]}', /appears twice/], ["[".repeat(200) + "]".repeat(200), /nested too deeply/]]) {
    assert.match(shown(text).reason, reason, text);
  }
  assert.match(form("{}", signature, "Other").reason, /no goal `Other`/);
  // A row past the limit is checked too.
  const rows = Array.from({ length: rowLimit }, () => '"a"');
  assert.match(shown('{"tags": [' + [...rows, "1"].join() + "]}").reason, /isn't a Text/);
  const long = at(shown('{"tags": [' + [...rows, '"b"'].join() + "]}"), "tags");
  assert.deepEqual([long.children.length, long.hidden], [rowLimit, 1]);
});

test("ac_web_16 a Number shows its exact token, or its text", () => {
  for (const text of ["12345678901234567890.123400", "-0", "1e400"]) {
    assert.equal(at(shown('{"n": ' + text + "}"), "n").value, text);
  }
  assert.equal(at(shown('{"n": "abc"}'), "n").value, "abc");
  const field = at(shown("{}"), "n");
  assert.equal(token(field, "1.50"), "1.50");
  assert.equal(token(field, "abc"), '"abc"');
  assert.equal(token(field, "01"), '"01"');
  assert.equal(token(field, ""), undefined);
  assert.equal(token({ ...field, path: ["tags", 0] }, ""), '""');
});

test("ac_web_16 an edit changes one value and no other byte", () => {
  const text = '{ "n":1.50 , "name" : "a\\u0041",\n  "order": {"id": 10000000000000000001, "lines": [ ]} }';
  assert.equal(put(text, ["name"], '"b"'), text.replace('"a\\u0041"', '"b"'));
  assert.equal(put(text, ["ok"], "true"), text.replace("[ ]} }", '[ ]}, "ok": true }'));
  assert.equal(put(text, ["order", "lines", 0], "{}"), text.replace("[ ]", "[{} ]"));
  assert.equal(put(text, ["order", "inner", "more", "id"], "2"),
    text.replace("[ ]}", '[ ], "inner": {"more": {"id": 2}}}'));
  assert.equal(put("", ["order", "lines", 0, "sku"], '"x"'), '{"order": {"lines": [{"sku": "x"}]}}');
  assert.equal(put("  ", ["n"], "1"), '{"n": 1}');
  // Removing takes the member and its comma, wherever it stands.
  const three = '{"a": 1, "b": 2, "c": 3}';
  assert.equal(put(three, ["a"]), '{"b": 2, "c": 3}');
  assert.equal(put(three, ["b"]), '{"a": 1, "c": 3}');
  assert.equal(put(three, ["c"]), '{"a": 1, "b": 2}');
  assert.equal(put('{"a": 1}', ["a"]), "{}");
  assert.equal(put(three, ["z"]), three);
  assert.equal(put('{"a": [1, 2]}', ["a", 0]), '{"a": [2]}');
  assert.equal(put('{"order": null}', ["order", "id"], "1"), '{"order": {"id": 1}}');
});

test("ac_web_16 null, an empty Text and no value stay apart", () => {
  const note = text => at(shown(text), "note");
  assert.deepEqual([note("{}").state, note('{"note": null}').state, note('{"note": ""}').state], ["unset", "null", "value"]);
  assert.equal(at(shown('{"ok": false}'), "ok").value, "false");
  assert.equal(at(shown('{"color": "green"}'), "color").value, "m1");
  assert.equal(token(at(shown("{}"), "color"), "m1"), '"green"');
});

test("ac_web_16 a value no field can hold keeps its JSON", () => {
  const crlf = at(shown('{"name": "a\\r\\nb"}'), "name");
  assert.deepEqual([crlf.kind, crlf.value], ["json", '"a\\r\\nb"']);
  assert.equal(at(shown('{"n": "1\\n2"}'), "n").kind, "json");
  const deep = at(shown('{"deep": [[1.10]]}'), "deep");
  assert.equal(deep.value, "[[1.10]]");
  assert.equal(token(deep, "[[2]]"), "[[2]]");
  // Text that isn't JSON yet is sent as a string, which the decoder refuses, and shows as typed.
  assert.equal(token(deep, "[["), '"[["');
  assert.equal(token(deep, '[{"a":1,"a":2}]'), JSON.stringify('[{"a":1,"a":2}]'));
  assert.equal(at(shown('{"deep": "[["}'), "deep").value, "[[");
  assert.equal(token(deep, " "), undefined);
});

test("ac_web_16 a refusal goes to the deepest field its path names", () => {
  const made = shown('{"order": {"lines": [{}]}}');
  const problem = (message, ...input) => ({ code: "VL0902", severity: "error", message, file: "a", input });
  const refused = refusals(made.fields, [problem("row", "order", "lines", 0, "qty"), problem("deep", "deep", 0, 1), problem("gone", "order", "zz"),
    { code: "VL0902", severity: "error", message: "whole", file: "a" }]);
  assert.deepEqual(refused, { [at(made, "order", "lines", 0, "qty").id]: ["VL0902 row"], [at(made, "deep").id]: ["VL0902 deep"],
    [at(made, "order").id]: ["VL0902 gone"] });
});

test("ac_web_16 CSV reads quotes, CRLF and a byte-order mark", () => {
  assert.deepEqual(csv('\ufeffa,b\r\n"x ""y""","1\n2"\r\n,\n').map(row => row.map(cell => cell.value)),
    [["a", "b"], ['x "y"', "1\n2"], ["", ""]]);
  assert.deepEqual(csv("a,").map(row => row.map(cell => cell.value)), [["a", ""]]);
  for (const bad of ['a"b', '"a"b', '"a', "a\rb", '"' + "a".repeat(100_000)]) assert.throws(() => csv(bad), /quote/, bad.slice(0, 9));
});

test("ac_web_16 CSV fills a table by column name", () => {
  const made = shown("{}");
  const lines = at(made, "order", "lines");
  const filled = text => table(lines, signature, "Main", text);
  assert.equal(filled('paid,qty,sku,gift\r\nyes,1.50,a,\r\nFalse,x,,""\n'),
    '[{"sku": "a", "qty": 1.50, "gift": null, "paid": true}, {"sku": "", "qty": "x", "gift": "", "paid": false}]');
  assert.equal(filled("sku,qty,gift,paid"), "[]");
  assert.equal(filled("sku,qty,gift,paid\n,,,"), '[{"sku": "", "gift": null}]');
  for (const [text, error] of [["sku,qty,gift,paid,zz", /Unknown column `zz`/], ["sku,qty,gift", /Missing column `paid`/],
    ["sku,sku,qty,gift,paid", /Column `sku` appears twice/], ["sku,qty,gift,paid\na,1", /Row 1 has 2 values/],
    ["sku,qty,gift,paid\na,1,,maybe", /Row 1 has a value column `paid`/], ["", /empty/]]) {
    assert.throws(() => filled(text), error, text);
  }
});

test("ac_web_16 a file is read under the input cap and only as UTF-8", async () => {
  assert.equal(await fileText(new Blob(["vēlme"])), "vēlme");
  await assert.rejects(fileText(new Blob([new Uint8Array([0xc3])])), /UTF-8/);
  let opened = false;
  await assert.rejects(fileText({ size: 16 * 1024 * 1024 + 1, arrayBuffer: () => opened = true }), /too big/);
  assert.equal(opened, false);
});

test("ac_web_16 Today is the local date", () => {
  assert.equal(today(new Date(2026, 0, 5, 23, 59)), "2026-01-05");
  assert.equal(read('{"a": 1}').repeated, undefined);
});

test("ac_web_16 only a picked gallery card gets one check, and a repeated open starts no second", () => {
  const open = check => ({ kind: "open", shared: false, hint: false, check, eventId: "1" });
  const picked = session();
  let state;
  picked.subscribe(value => state = value);
  picked.dispatch({ kind: "reserve" });
  const first = { ...open(true), epoch: state.epoch };
  assert(picked.dispatch(first));
  assert.equal(state.active, undefined);
  picked.dispatch({ kind: "release" });
  assert.deepEqual([state.active.kind, state.active.automatic], ["Check", true]);
  const request = state.active.requestId;
  assert.equal(picked.dispatch(first), false, "a redelivered open is dropped");
  assert.equal(state.active.requestId, request);
  for (const check of [false, undefined]) {
    const other = session();
    let idle;
    other.subscribe(value => idle = value);
    other.dispatch(check === undefined ? { kind: "open", shared: true, hint: false } : open(check));
    assert.deepEqual([idle.active, idle.pendingCheck], [undefined, undefined]);
  }
});

// Review finding 1: a long list built a control for every item, and every state change read the input again.
test("ac_web_16 a long list builds only the rows it shows, and is read once for each input", () => {
  const text = '{"tags": [' + '"a",'.repeat(9999) + '"a"]}';
  const tally = { fields: 0 };
  const made = form(text, signature, "Main", tally);
  assert.equal(at(made, "tags").hidden, 10000 - rowLimit);
  const bare = { fields: 0 };
  form("{}", signature, "Main", bare);
  assert.equal(tally.fields, bare.fields + rowLimit);
  let reads = 0;
  const once = reader((...args) => (reads++, form(...args)));
  assert.equal(once(text, signature, "Main"), once(text, signature, "Main"));
  assert.equal(reads, 1);
  once("{}", signature, "Main");
  once("{}", { ...signature }, "Main");
  once("{}", signature, "Zero");
  assert.equal(reads, 4);
  assert.equal(put('{"a": [1, 2, 3]}', ["a", 2]), '{"a": [1, 2]}');
});

// Review finding 2: an unfinished draft of a CRLF Text was sent as a Text holding its JSON source.
test("ac_web_16 a JSON field standing in for a scalar writes only a finished value", () => {
  const made = shown('{"name": "a\\r\\nb", "n": "1\\n2"}');
  assert.deepEqual([at(made, "name").stands, at(made, "n").stands, at(shown("{}"), "name").stands], ["text", "number", undefined]);
  for (const draft of ['"a\\r\\nb\\"', '"a', "5", "[1]", "", "null"]) assert.equal(stand("text", draft), undefined, draft);
  assert.equal(stand("text", '"a\\nb"'), '"a\\nb"');
  assert.equal(stand("number", "5"), "5");
  assert.equal(stand("number", "abc"), undefined);
});

// Review finding 3: a remembered choice outlived the member it named.
test("ac_web_16 a remembered choice is used only while the list has it", () => {
  assert.equal(pick(["a", "b"], "b"), "b");
  assert.equal(pick(["blue", "green"], "red"), "blue");
  assert.equal(pick(["a"], undefined), "a");
});

// Review finding 5: millions of escapes overflowed the regexp stack, so valid JSON was reported as invalid.
test("ac_web_16 a string or a CSV cell with millions of escapes is still read", () => {
  const long = "\\n".repeat(4_000_000);
  const text = '{"name": "' + long + '"}';
  assert.equal(shown(text).reason, undefined);
  assert.equal(at(shown(text), "name").value.length, 4_000_000);
  assert.equal(put(text, ["n"], "1").length, text.length + 8);
  assert.equal(csv('"' + '""'.repeat(4_000_000) + '"\n')[0][0].value.length, 4_000_000);
});

// Review finding 7: an optional field the form created was left out, which the decoder refuses.
test("ac_web_16 a record or row the form creates holds each optional field as null", () => {
  const made = shown("{}");
  assert.equal(at(made, "order", "lines").itemBlank, '{"gift": null}');
  assert.equal(at(made, "order").blank, '{"inner": null}');
  assert.equal(change("{}", made.fields, ["order", "id"], "1"), '{"order": {"inner": null, "id": 1}}');
  assert.equal(change("{}", made.fields, ["order", "inner", "more", "id"], "2"), '{"order": {"inner": {"more": {"id": 2}}}}');
  const optional = { ...signature, types: [["Pair", "record", [["a", ["optional", "Number"]], ["b", ["optional", ["ref", "Sub"]]],
    ["c", "Text"]]], ["Sub", "record", [["d", ["optional", "Date"]]]]],
    goals: [["Main", [["p", ["ref", "Pair"]], ["q", ["optional", ["ref", "Pair"]]]], "Number", true]] };
  const pair = form("{}", optional, "Main");
  assert.equal(change("{}", pair.fields, ["p", "c"], '"x"'), '{"p": {"a": null, "b": null, "c": "x"}}');
  assert.equal(change("", pair.fields, ["p", "b", "d"], '"2026-01-01"'), '{"p": {"a": null, "b": {"d": "2026-01-01"}}}');
  assert.equal(empty(at(pair, "q"), false), '{"a": null, "b": null}');
  // What JSON already lacks stays lacking.
  const kept = '{"p": {"c": "x"}}';
  assert.equal(change(kept, form(kept, optional, "Main").fields, ["p", "c"], '"y"'), '{"p": {"c": "y"}}');
  for (const [name, type] of [["day", "Date"], ["n", "Number"], ["color", ["ref", "Color"]]]) {
    const one = { ...signature, goals: [["Main", [[name, ["optional", type]]], "Number", true]] };
    const field = form("{}", one, "Main").fields[0];
    assert.equal(token(field, ""), "null", name);
    assert.equal(empty(field, false), "null", name);
    assert.equal(token({ ...field, path: [name, 0] }, ""), "null", name);
  }
});
