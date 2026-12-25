import assert from "node:assert/strict";
import test from "node:test";
import { readFileSync } from "node:fs";
import { goalSources, goalWords, typeWords, words } from "./words.ts";

const types = [{ t: "Number" }, { t: "Boolean" }, { t: "Date" }, { t: "Text" }, { t: "List", of: 0 }, { t: "Record", name: "Order" },
  { t: "Optional", of: 2 }, { t: "Map", of: 0 }];
const e = (kind, rest = {}, type = 0) => ({ kind, type, ...rest });
const input = name => e("input", { name });
const [a, b, c] = ["a", "b", "c"].map(input);
const number = text => e("number", { text });
const binary = (op, left, right) => e("binary", { op, left, right }, 1);
const say = expr => words(expr, types);
const ops = ["or", "and", "eq", "not_eq", "lt", "lt_eq", "gt", "gt_eq", "add", "sub", "mul", "div"];

test("ac_web_20 every kind of expression has its words", () => {
  const list = e("input", { name: "orders" }, 4);
  for (const [expr, expected] of [
    [number("-3.50"), "-3.50"], [e("text", { value: 'say "no"\n' }, 3), '"say \\"no\\"\\n"'], [e("date", { value: "2026-01-31" }, 2), "2026-01-31"],
    [e("boolean", { value: false }, 1), "false"], [e("nothing"), "nothing"], [e("result"), "the result"], [e("value"), "the value"],
    [input("n"), "n"], [e("binding", { name: "line" }), "line"], [e("item", { name: "row" }), "row"], [e("variable", { name: "x" }), "x"],
    [e("list", { items: [] }, 4), "an empty list"], [e("list", { items: [a, binary("add", b, c)] }, 4), "[a, (b plus c)]"],
    [e("record", { name: "Order", fields: [{ name: "total", value: a }] }, 5), "a Order with total: a"],
    [e("field", { of: e("input", { name: "order" }, 5), name: "total" }), "order’s total"],
    [e("each_field", { of: list, name: "total" }, 4), "the total of each item in orders"],
    [e("builtin", { name: "sum", args: [list] }), "the sum of orders"],
    [e("decode_json", { text: e("input", { name: "raw" }, 3), target: 5 }, 5), "the JSON in raw read as Order, or nothing"],
    [e("unary", { op: "neg", of: a }), "the negative of a"], [e("unary", { op: "not", of: binary("eq", a, b) }, 1), "not (a is b)"],
    [binary("gt_eq", a, number("0")), "a is at least 0"],
    [binary("lt", e("input", { name: "d" }, 2), e("input", { name: "f" }, 6)), "d is before f"],
    [e("is_empty", { of: a, negated: false }, 1), "a is empty"], [e("is_empty", { of: a, negated: true }, 1), "a is not empty"],
    [e("is_whole", { of: a, negated: false }, 1), "a is a whole number"],
    [e("is_whole", { of: a, negated: true }, 1), "a is not a whole number"],
    [e("if", { condition: binary("gt", a, b), then: binary("eq", c, a) }, 1), "if (a is more than b), then (c is a)"],
    [e("quantified", { quantifier: "every", variable: "x", list, has: binary("gt", e("variable", { name: "x" }), a) }, 1),
      "for every x in orders: (x is more than a)"],
    [e("quantified", { quantifier: "some", variable: "x", list, has: e("is_empty", { of: a, negated: false }, 1) }, 1),
      "for at least one x in orders: (a is empty)"],
  ]) assert.equal(say(expr), expected, expr.kind);
});

test("ac_web_20 every operator has its words and no two groupings read the same", () => {
  for (const op of ops) assert.ok(say(binary(op, a, b))?.startsWith("a "), op);
  for (const outer of ops) {
    for (const inner of ops) {
      const [left, right] = [binary(outer, binary(inner, a, b), c), binary(outer, a, binary(inner, b, c))];
      assert.notEqual(say(left), say(right), outer + " " + inner);
      assert.notEqual(say(binary(outer, binary(inner, a, b), c)), say(binary(inner, a, binary(outer, b, c))), outer + " over " + inner);
    }
  }
  assert.equal(say(binary("and", binary("or", a, b), c)), "(a or b) and c");
  assert.equal(say(binary("or", a, binary("and", b, c))), "a or (b and c)");
  assert.equal(say(binary("sub", a, binary("sub", b, c))), "a minus (b minus c)");
  assert.equal(say(binary("sub", binary("sub", a, b), c)), "(a minus b) minus c");
  assert.equal(say(binary("add", binary("add", a, b), c)), "a plus b plus c");
  assert.equal(say(binary("eq", e("result"), binary("add", a, a))), "the result is a plus a");
  assert.equal(say(binary("eq", binary("eq", a, b), c)), "(a is b) is c");
  assert.equal(say(binary("and", binary("gt", a, number("0")), binary("lt", a, number("9")))), "a is more than 0 and a is less than 9");
});

test("ac_web_20 a phrase that could read into its neighbours is set apart", () => {
  const list = e("input", { name: "xs" }, 4);
  const length = e("builtin", { name: "length", args: [list] });
  const clamp = e("builtin", { name: "clamp", args: [a, b, c] });
  const holds = e("builtin", { name: "contains", args: [list, a] }, 1);
  assert.equal(say(binary("eq", length, a)), "the length of xs is a");
  assert.equal(say(binary("add", length, a)), "(the length of xs) plus a");
  assert.equal(say(binary("eq", clamp, a)), "(a kept between b and c) is a");
  assert.equal(say(binary("and", holds, a)), "(xs contains a) and a");
  assert.equal(say(binary("eq", holds, a)), "(xs contains a) is a");
  assert.equal(say(e("builtin", { name: "abs", args: [binary("sub", a, b)] })), "(a minus b) without its sign");
});

test("ac_web_20 every built-in of the compiler has words, and none leaves an argument out", () => {
  const source = readFileSync(new URL("../crates/velme-builtins/src/lib.rs", import.meta.url), "utf8");
  const catalog = source.slice(source.indexOf("pub const CATALOG"));
  const names = kind => Array.from(catalog.matchAll(new RegExp("\\b" + kind + "\\(\\s*\"(\\w+)\"", "g")), match => match[1]);
  const values = names("value");
  // A primitive takes a lambda, which no source can write, so a draft never holds one.
  const primitives = names("primitive");
  assert.ok(values.length > 40 && primitives.includes("map"));
  for (const name of values) {
    let said = 0;
    for (let count = 1; count <= 3; count++) {
      const args = Array.from({ length: count }, (_, i) => input("arg" + i));
      const text = say(e("builtin", { name, args }));
      if (text === undefined) continue;
      said++;
      for (let i = 0; i < count; i++) assert.ok(text.includes("arg" + i), name + " leaves arg" + i + " out: " + text);
    }
    assert.ok(said, name + " has no words");
  }
  for (const name of primitives) assert.equal(say(e("builtin", { name, args: [a, b] })), undefined, name);
});

test("ac_web_20 an unknown kind, operator, quantifier, type or built-in gives no words at all", () => {
  for (const expr of [e("lambda"), binary("pow", a, b), e("unary", { op: "abs", of: a }),
    e("quantified", { quantifier: "most", variable: "x", list: a, has: a }, 1), e("builtin", { name: "fetch", args: [a] }),
    e("builtin", { name: "round", args: [a, b, c, a] }), e("input", { name: "n" }, 7), e("input", { name: "n" }, 99),
    binary("and", a, e("lambda")), e("list", { items: [e("lambda")] }, 4)]) {
    assert.equal(say(expr), undefined, JSON.stringify(expr));
  }
  assert.equal(typeWords(types, 7), undefined);
  assert.deepEqual([4, 6, 5].map(at => typeWords(types, at)), ["a list of a number", "a date or nothing", "Order"]);
});

test("ac_web_20 a goal's card says every input, call and reached type, or gives nothing", () => {
  const declared = [{ name: "Order", source: "type Order", shape: { kind: "record", fields: [{ name: "total", type: 0 }],
    where: binary("gt", e("field", { of: e("value", {}, 5), name: "total" }), number("0")) } },
  { name: "Size", source: null, shape: { kind: "one_of", members: ["S", "L"] } }];
  const goal = { inputs: [{ name: "o", type: 5 }], result: 0, reaches: ["Order", "Size"], calls: [{ name: "lines", callee: "Line",
    for: { item: "row", list: e("input", { name: "rows" }, 4) }, args: [{ name: "n", value: e("item", { name: "row" }) }] }] };
  assert.deepEqual(goalWords(goal, types, declared), { inputs: ["o: Order"], result: "a number",
    calls: ["lines: for each row in rows, ask Line with n: row"],
    types: [{ name: "Order", head: "a record with", lines: ["total: a number", "only when the value’s total is more than 0"],
      builtIn: false }, { name: "Size", head: "", lines: ['one of "S", "L"'], builtIn: true }] });
  assert.equal(goalWords({ ...goal, reaches: ["Missing"] }, types, declared), undefined);
  assert.equal(goalWords({ ...goal, result: 7 }, types, declared), undefined);
});

test("ac_web_20 a list of items that may be nothing reads unlike a list that may be", () => {
  const all = [{ t: "Date" }, { t: "Optional", of: 0 }, { t: "List", of: 1 }, { t: "List", of: 0 }, { t: "Optional", of: 3 }];
  assert.equal(typeWords(all, 2), "a list of (a date or nothing)");
  assert.equal(typeWords(all, 4), "a list of a date or nothing");
});

test("ac_web_20 the members of a closed set are told apart", () => {
  const said = members => goalWords({ inputs: [], result: 0, reaches: ["S"], calls: [] }, types,
    [{ name: "S", source: "", shape: { kind: "one_of", members } }]).types[0].lines[0];
  assert.notEqual(said(["a, b", "c"]), said(["a", "b, c"]));
  assert.equal(said(["a, b", "no value"]), 'one of "a, b", "no value"');
});

test("ac_web_20 at and slice say where a negative position counts from", () => {
  const list = e("input", { name: "xs" }, 4);
  for (const [name, args, expected] of [
    ["at", [list, number("-1")], "item -1 of xs, counting from 0, where a negative position counts from the end"],
    ["slice", [list, number("-2")], "the items of xs from position -2, counting from 0, where a negative position counts from the end"],
    ["slice", [list, number("1"), number("-1")], "the items of xs from position 1 up to but not including -1, counting " +
      "from 0, where a negative position counts from the end"],
  ]) assert.equal(say(e("builtin", { name, args })), expected);
});

test("ac_web_20 a goal with an unknown part shows the source of every type it reaches", () => {
  const where = { kind: "lambda", type: 1 };
  const declared = [{ name: "Order", source: "type Order where total > 0:", shape: { kind: "record", fields: [], where } },
    { name: "OutputFile", source: null, shape: { kind: "record", fields: [{ name: "name", type: 3 }, { name: "size", type: 99 }] } }];
  const goal = { inputs: [], result: 0, reaches: ["Order", "OutputFile"], calls: [] };
  assert.equal(goalWords(goal, types, declared), undefined);
  assert.deepEqual(goalSources("goal G", goal.reaches, types, declared),
    ["goal G", "type Order where total > 0:", "OutputFile\n    name: text\n    size: ?"]);
});
