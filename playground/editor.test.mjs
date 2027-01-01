import assert from "node:assert/strict";
import test from "node:test";
import { StringStream } from "@codemirror/language";
import { tokens } from "./editor.ts";

// The quoted runs of `source`, as the editor colours them.
function strings(source, kind = "string") {
  const state = tokens.startState();
  const found = [];
  for (const line of source.split("\n")) {
    const stream = new StringStream(line, 4, 4);
    while (!stream.eol()) {
      stream.start = stream.pos;
      if (tokens.token(stream, state) === kind) found.push(stream.current());
    }
  }
  return found;
}

// P16c review A F6: apostrophes in the prose of a block plan are not a single-quoted text.
test("p16c_review_a_f6 a block plan's prose has no quoted text", () => {
  const source = `goal G() -> Text:
    plan: |
        Don't add tax. Use the buyer's country, or "none".

        It's done.
    check:
        - result != 'x'
    examples:
        - G() == "y"
`;
  assert.deepEqual(strings(source), ["'x'", '"y"']);
  assert.deepEqual(strings("goal G() -> Text:\n    plan: 'Echo.'"), ["'Echo.'"]);
});


test("review 5 only a whole as outside plan prose is a keyword", () => {
  assert.deepEqual(strings(`a as 'x': Text
- result has "x"
plan: |
    Mark it as "none"`, "keyword"), ["as", "result", "plan"]);
});
test("adjacent alias", () => assert.deepEqual(strings(`goal as"g": Text`, "keyword").filter(x => x === "as"), ["as"]));
