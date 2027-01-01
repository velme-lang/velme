import { createHighlighter } from "shiki";
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import grammar from "../src/lib/velme.tmLanguage.json" with { type: "json" };

const read = path => readFileSync(new URL(path, import.meta.url), "utf8");

test("landing page quotes the shipped greeting verbatim", () => {
  const page = read("../src/routes/+page.md");
  assert.equal(page.split("```velme\n")[1].split("```")[0], read("../../examples/beginner/hello.velme"));
});

test("Velme token patterns distinguish prose, escapes, types and operators", () => {
  const token = value => grammar.patterns.find(rule =>
    rule.match && new RegExp("^(?:" + rule.match + ")$").test(value))?.name;
  for (const [value, scope] of [
    ["goal", "keyword.control"], ["retry", "keyword.other.reserved"], ["Map", "support.type"],
    ["SayHello", "entity.name.type"], ["1_000.2ms", "constant.numeric"],
    ["# note", "comment.line.number-sign"], ["->", "keyword.operator"]
  ]) assert.equal(token(value), scope + ".velme");
  const block = grammar.patterns.find(rule => rule.contentName);
  const [, indent] = new RegExp(block.begin).exec("    plan: |");
  const end = new RegExp(block.end.replace("\\1", indent));
  assert.equal(end.test("        # prose"), false);
  assert.equal(end.test(""), false);
  assert.equal(end.test("    examples:"), true);
  const quoted = grammar.patterns.find(rule => rule.name === "string.quoted.double.velme");
  const escape = new RegExp(quoted.patterns[0].match);
  assert.match("\\u{1234}", escape);
  assert.match('\\"', escape);
  assert.doesNotMatch("\\x", escape);
});


const highlighter = await createHighlighter({ themes: ["github-light"], langs: [grammar] });
function scopes(code) {
  return highlighter.codeToTokensBase(code, {
    lang: "velme", theme: "github-light", includeExplanation: true
  }).map(line => line.flatMap(token => token.explanation.flatMap(part => part.scopes.map(s => s.scopeName))));
}

test("spaced plan colon keeps block prose out of comment and keyword scopes", () => {
  for (const plan of ["plan : |", "plan\t:\t|"]) {
    const [, prose, next] = scopes(`    ${plan}\n        # goal\n    check:`);
    assert(prose.includes("string.unquoted.block.velme"));
    assert(!prose.includes("comment.line.number-sign.velme"));
    assert(next.includes("keyword.control.velme"));
  }
});

test("Unicode escape scope excludes surrogates and values above U+10FFFF", () => {
  const valid = hex => scopes(`"\\u{${hex}}"`)[0].includes("constant.character.escape.velme");
  for (const hex of ["0", "d7ff", "E000", "00D7FF", "FFFFF", "10ffff"]) assert(valid(hex), hex);
  for (const hex of ["D800", "dfff", "0DABC", "00d800", "110000", "FFFFFF"]) assert(!valid(hex), hex);
});

test("an alias can touch its quoted key", () => {
  assert(scopes('goal as"g"')[0].includes("keyword.operator.velme"));
});
