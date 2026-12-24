# 23 — Drafting

**Status:** v0.4 · **Area:** DRAFT
**Read when:** reading a program an assistant drafted, changing the draft rules or the item shape, writing a JSON value as a Velme literal, or assembling confirmed items into source.
**Depends on:** [SPEC](../SPEC.md), [22-spellbook-synthesis](22-spellbook-synthesis.md), [language/10](../language/10-syntax-grammar.md), [language/11](../language/11-types.md), [language/12](../language/12-goals-calls.md), [language/13](../language/13-check-dsl.md)

## 1. Purpose & boundaries

A person describes a chore and their assistant replies with Velme source. This file owns what happens to that reply:
finding the one program in it, checking it, splitting it into **items** a page can show and the user confirms one by
one, and assembling the confirmed items into source (D-322, D-377, D-381, D-382). It is the module `draft` of
`velme-synth`: portable, with no I/O.

A draft is untrusted text (INV-1). It is never locked, lowered to an artifact or run, and no goal of it runs while it
is read. Drafting is not synthesis: what the user confirms is ordinary source, and takes the ordinary path of
[22](22-spellbook-synthesis.md) from there.

It does not own the language a draft is written in, what `velme check` reports, or how a page looks.

## 2. Finding the program

**R-DRAFT-01** Measure the reply before anything else: over 128 KiB (R-SYNTH-87's cap) it is refused. The program is
the text of the reply's one fenced block, labelled `velme` or not at all, or, in a reply without a fence, everything
from its one line that starts with `language:` to the end. A fence is a line of three or more backticks, indented at
most three spaces; it ends at the next line of only backticks, as many or more. Two blocks, two `language:` lines
outside a block, or one of each, are refused, and so are an unclosed block and a block with another label. Other text
around the program is ignored. It never reaches an item or a message.

**R-DRAFT-02** The program's first line that is neither blank nor a comment is exactly `language: velme/0.4`. Spaces at
its end don't count. A missing header would mean 0.3 (R-SYN-15), so it is refused too.

**R-DRAFT-03** Nothing is repaired: not quotes, indentation, a fence or a header (P-3). CRLF line ends and a leading
BOM are read as they are in a file (AC-SYN-14, AC-SYN-15).

## 3. Accepting a draft

**R-DRAFT-04** A draft is accepted whole or not at all. It needs all of `velme check` without an error: analysis, the
domain passes (R-TYP-31, R-SYNTH-65) and the example consistency of R-CHK-17, which covers goals without `call:`
(R-DRAFT-15). It is the same code `velme check` runs, in the same order. Warnings don't refuse a draft; each is returned with the item it is about.

**R-DRAFT-05** A draft also keeps the **draft rules**. They are not `VL` codes: the program may be valid Velme that no
other command would report. The set is closed. An id never changes its meaning, and each has one fixed sentence:

| Rule | Refused | Sentence |
|---|---|---|
| `reply-too-long` | a reply over the cap (R-DRAFT-01) | The reply is longer than 128 KiB. Send a shorter program. |
| `no-program` | no block and no `language:` line, or a block with another label | The reply holds no Velme program. Send the whole program in one code block labelled `velme`. |
| `several-programs` | more than one block or program | The reply holds more than one code block or program. Send one program in one code block. |
| `unclosed-block` | a fence that never ends | The code block never ends. Close it with a line of three backticks. |
| `wrong-header` | R-DRAFT-02 | The program must start with the line `language: velme/0.4`. |
| `effects` | an `effects` line | A draft can't have an `effects` line. Take a file's contents or today's date as an input instead. |
| `budget` | a `budget` line | A draft can't have a `budget` line. Leave it out. |
| `conditional-call` | a `when` or `choose` block | A draft can't use `when` or `choose` in `call:`. Say the choice in a plan instead. |
| `given` | an example with `given:` | An example in a draft can't have `given:`. Leave it out. |
| `too-many-goals` | a fourth goal, wired ones included | A draft has at most 3 goals. One is best. |
| `no-example` | a goal without an example | Every goal needs at least one example. |
| `too-many-examples` | a ninth example of a goal | A goal in a draft has at most 8 examples. Keep the ones that settle a rule. |
| `too-many-checks` | a fifth check of a goal | A goal in a draft has at most 4 checks. Keep the ones that matter most. |
| `too-many-types` | a thirteenth type the draft declares | A draft has at most 12 types. Keep the ones the goals need. |
| `long-name` | a declared name over 64 characters: a goal, a type, a field, an input, a `call` line, the item of a `for`, or the variable of an `every` or `some` | A name in a draft has at most 64 characters. Choose a shorter one. |
| `unused-type` | a type no goal reaches (R-DRAFT-09) | No goal uses this type. Leave it out. |
| `one-main-goal` | no goal, or more than one goal that no other calls | The program needs one main goal that uses every other goal through its calls. |
| `signature` | R-DRAFT-07 | The main goal's line and its types must be exactly the ones that were asked for. |

A refusal is placed at the line, goal, type or entry the table names; for a goal, at its name. The others:

- `reply-too-long`: the start of the reply. `no-program`: there too, or the opening fence of a block with another label.
- `one-main-goal`: the second goal, in source order, that no other calls, or the header of a program without goals.
- `long-name`: where the name is declared: a goal's, input's or field's name, the start of the type's declaration, the
  start of the `call` line for its name and its `for` item, or the `every` or `some` of a variable.
- `signature`: each type that differs, and the main goal's name for its own line or for a missing type.

**R-DRAFT-06** Order and bounds. A refusal of §2 is reported alone. Otherwise analysis errors are reported alone, since
the draft rules need a checked program. Then the draft rules are read off the program, and a draft that breaks one is
refused before any condition or check is evaluated and any item is built. So the checks of at most 3 goals, 4 each, are
evaluated on at most 8 examples each, and the conditions of at most 12 types as `velme check` evaluates them (D-381,
D-382). Every evaluation has the ordinary system budget (R-CHK-11), and D-71 bounds the nesting. Everything recursive
needs the stack `velme check` needs, which the host provides. The bounds don't make reading fast: one heavy type can take
seconds. A host must run the reader under a time limit of its own: the page has R-WEB-08's, and a native runner needs
one too. Memory is mostly what `velme check` needs for the same source; in contrived replies near 128 KiB, reading added at
most 35 MiB to it. A condition on 29 nested optional lists there needs 182 MiB of WebAssembly memory for `velme check`
alone, over the page's 128 MiB. So a host treats a reader that ran out of memory as one that ran out of time.

**R-DRAFT-07** The host may fix the main goal's signature: type declarations and one goal line, without a header. The
draft's main goal must then have the same name, inputs in the same order, result and reachable types, and the draft must
declare every type of the signature unchanged. Comments and spacing don't count. A signature over the limits on types or
names is the host's own error, since no draft could match it.

**R-DRAFT-08** A refusal is a `VL` code or a draft rule, with the 1-based line and column in the reply as it was pasted,
counted as R-CLI-08 counts them. It holds nothing else: no name, value, message or quote from the reply, in any field or
debug output. Refusals are in source order, each once, and at most 16 are returned.

## 4. Items

**R-DRAFT-09** An accepted draft is a list of items of three kinds. All text in them is untrusted, and a host escapes it
where it is shown (R-CLI-17, R-WEB-02).

| Item | Holds |
|---|---|
| goal | its name, its plan, its inputs and result with their types, what is synthesized for it (R-GOAL-12), every type it reaches, its calls in order, and the goals to confirm first |
| check | its goal and its condition |
| example | its goal, its inputs by name and the expected value, each as JSON by the mapping of `language/11` §10 |

- A goal **reaches** a type through its inputs and result, the signatures of the goals it calls, the types its checks and
  call lines name, and the fields and conditions of the types already reached (R-ART-26). Each comes with its fields, its
  `one of` members or its `where` condition, stated once for the draft (R-DRAFT-17).
- A call has the name it makes, the goal it calls, one argument per parameter, and for a `for` line the item and the list.
- A prelude type such as `OutputFile` (R-TYP-34) is allowed and comes like any other, with `source: null`, since the
  draft doesn't declare it.
- Conditions, checks, call arguments and lists are **structured**: a tree of named inputs, calls, fields, values,
  operators and built-in functions with the type of each node, so that the host puts them into words and the user sees
  everything a confirmation accepts. The model's own words appear only in plans, names and text values.
- Each item has its source text without comments, its warnings and its marks. A goal's source is its declaration, calls
  and plan. The plan is written again from its decoded text, since a `#` inside a block plan is text (R-SYN-04).

**R-DRAFT-10** Ids and order. An item's id comes from its position at reading and nothing else: goals count from 0 in
source order, and so do the checks and the examples of each goal. They are written `g0`, `g0.check1`, `g0.example2`. An
edit or a rejection never changes an id. A new reply is a new draft. The same reply, signature and sample always give the
same items, so a host may read the reply again rather than keep them. Items are listed goal by goal, a goal after the ones it calls and
otherwise in source order; each goal is followed by its checks, then its examples. The draft names its main goal.

**R-DRAFT-11** Marks tell the user something and never refuse an item. Both look at the item's source text and at its
decoded values: the plan, every text, date and number, and, for a text that is itself JSON, the texts in it. An escape
such as `\n` or `\"` therefore hides nothing.

- `sample_lines`: the item holds a whole non-blank line of the host's sample, with the numbers of those lines. The line
  matches exactly, without a carriage return or the spaces around it, and not inside a longer word or number: `_`, and a
  `.` between two digits, join what stands beside them, so `42` is not in `42.5` and `snake` not in `snake_case`. A line
  without a letter or digit of any script, such as `[`, is never matched. In text written without spaces, a sample line
  inside a longer run of letters is therefore not marked (`東京` in `東京に行く`). The numbers let a host treat a header, which an
  invented file must repeat, differently from a row.
- `hidden_characters`: the item holds a character that shows as nothing: Unicode's default-ignorable characters,
  such as a zero-width space. The bidi controls among them are left to `VL0107` (R-SYN-22).

**R-DRAFT-17** The JSON of a draft, and of what assembling takes and gives, has these members and no others, beside the
`kind`, `t`, `mark` or `error` that says which row it is. One marked *?* is left out when there is nothing to say; one
marked *or null* is always there and can be `null`. No other member is `null`, but for the JSON values of an example or
an edit.

| Object | Members |
|---|---|
| draft | `root`, `items`, `types`, `declared` |
| type, `t` `Number`, `Text`, `Date`, `Boolean`, `Nothing` | |
| type, `t` `Optional`, `List` | `of` |
| type, `t` `Record`, `Domain` | `name` |
| declared type | `name`, `source` or null, `shape` |
| item | `id`, `source`, `warnings`, `marks`, `content` |
| content, `kind` `goal` | `name`, `goal_kind`, `plan` or null, `inputs`, `result`, `reaches`, `calls`, `after` |
| content, `kind` `check` | `goal`, `condition` |
| content, `kind` `example` | `goal`, `inputs`, `expected` |
| input or field | `name`, `type` |
| shape, `kind` `record` | `fields`, `where`? |
| shape, `kind` `one_of` | `members` |
| shape, `kind` `where` | `base`, `where` |
| call | `name`, `goal`, `callee`, `for`?, `args`, `source` |
| `for` of a call | `item`, `list` |
| argument or field value | `name`, `value` |
| mark, `mark` `sample_lines` | `lines` |
| mark, `mark` `hidden_characters` | |
| warning | `code`, `severity`, `message`, `notes`?, `help`? |
| assembled | `source`, `diagnostics` |
| diagnostic | those of a warning, `item` or null, `related`, `span` |
| related | `item`?, `message` |
| edit | `inputs`?, `expected`? |
| error, `error` `unknown_item`, `not_editable` | `item` |
| error, `error` `needs_goal` | `item`, `goal` |
| error, `error` `unknown_input` | `item`, `input` |
| error, `error` `value` | `item`, `input` or null, `problem` |
| error, `error` `internal` | |
| problem of a value | `code`, `path`, `message` |
| refusal | `code` or `rule`, `line`, `column` |
| expression, every `kind` | `type` |
| expression, `kind` `number` | `text` |
| expression, `kind` `text`, `date`, `boolean` | `value` |
| expression, `kind` `nothing`, `result`, `value` | |
| expression, `kind` `input`, `binding`, `item`, `variable` | `name` |
| expression, `kind` `builtin` | `name`, `args` |
| expression, `kind` `decode_json` | `text`, `target` |
| expression, `kind` `record` | `name`, `fields` |
| expression, `kind` `list` | `items` |
| expression, `kind` `field`, `each_field` | `of`, `name` |
| expression, `kind` `unary` | `op`, `of` |
| expression, `kind` `binary` | `op`, `left`, `right` |
| expression, `kind` `is_empty`, `is_whole` | `of`, `negated` |
| expression, `kind` `if` | `condition`, `then` |
| expression, `kind` `quantified` | `quantifier`, `variable`, `list`, `has` |

- Unary `op`: `neg`, `not`. Binary `op`: `or`, `and`, `eq`, `not_eq`, `lt`, `lt_eq`, `gt`, `gt_eq`, `add`, `sub`, `mul`, `div`.
  `quantifier`: `every`, `some`. `goal_kind`: `leaf`, `composite`, `wired`. A built-in's `name` is its name in
  `language/14`, and the `t` of a type is the IR's ([21](21-ir.md)). `root`, `goal`, `after` and `item` are ids, but the
  `item` of a `for` is its name.
- A host that doesn't know a `kind`, an `op`, a type or a built-in shows that item's `source` instead, and never leaves
  the item or the part out: the user would confirm something unseen.
- Every type is stated once. The draft's `types` are the distinct ones its items use, in order of first use, the parts of
  a type before it; everywhere else a type is its place in that list, counted from 0: every `type`, `result`, `base`,
  `target`, and the `of` of an `Optional` or `List`. A `Record` or `Domain` has the `name` of a `declared` type. The
  `value` in the condition of a record type is a `Record` with that type's name, which doesn't have the condition yet.
- The draft's `declared` are the types its goals reach, each once, in the order the goals first list them. A goal's
  `reaches` names its own, prelude types first and then in source order. Confirming the goal accepts all of them, so its
  card shows the shape of every type in `reaches`, and a host may not leave one out (D-377 (2), D-381 (3)).
- So the size of this JSON follows the size of the reply, not its types (D-382). Contrived replies near 128 KiB, with
  names of 64 characters, 29 lists nested in a type and conditions three goals reach, give under 3 MB; one whose 20,000
  texts each have a warning, repeated for three goals, gives 13 MB.
- JSON objects have no order. The goal's `inputs` give the order of an example's inputs, and the `fields` of a declared
  type that of a record's fields.
- Numbers in example values and edits are JSON numbers with every digit, up to 28 of them. A host reads and writes them
  by their source text, never through a double, and so passes this JSON between threads as text, not as parsed values.
- Texts of `message`, `notes`, `help` and `related` can quote the draft and are untrusted like the rest (R-DRAFT-09).
- This is a message between parts of one release, not a stored format: it has no version, and nothing keeps it.

## 5. Writing a value

**R-DRAFT-12** The literal writer turns a JSON value and the type it is for into a Velme literal. It is the inverse of
the mapping of `language/11` §10: reading the literal at that type gives the same value. It covers every type a goal's
input or result can have. Numbers keep every digit. In a text, `"`, `\`, a newline and a tab use their escapes, and every
other control character, the bidi controls, the line separators and the characters of `hidden_characters` are written
`\u{…}`, so that source shows them. A value that doesn't fit the type, or lies outside its domain, is an error with its
place in the value, never a guess. Maps have no literal: they can't be in a signature (D-213).

## 6. Assembling source

**R-DRAFT-13** Assembling takes a draft, the ids of the confirmed items and the user's edits, and gives source text and
its diagnostics. The host writes the header; it is not an item. The rest is the confirmed items' source: the types, then
the goals, each with its confirmed checks and examples, all in the order of the reply. Only the list of items puts a goal
after the ones it calls (R-DRAFT-10). A type enters with the first confirmed goal that reaches it. The text depends only
on the draft, the set of ids and the edits. Assembling every item without an edit gives a program with the same
`contract_key` for every goal (R-ART-23).

**R-DRAFT-14** These are errors, all reported, and give no source: an id the draft doesn't have, a goal confirmed before
a goal it calls, a check or an example confirmed without its goal, and an edit of anything but a confirmed example, of an
input its goal doesn't have, or with a value R-DRAFT-12 refuses.

**R-DRAFT-15** An edit replaces some inputs or the expected value of one example, given as JSON. The result is checked as
R-DRAFT-04 checks a draft. Each diagnostic names the item it is about, and in `related` every other place it points to:
the item there, if there is one, and what it says about it, such as why a check failed. When an edit makes two
examples clash, `item` is the later one in source order, not necessarily the edited one, and the other is in `related`;
a host shows the diagnostic on both. A type counts as the first
confirmed goal that reaches it.

An answer that contradicts a check or another example is `VL0506` on that example, with the check or the other example in
`related`, but only for a goal without `call:` (R-CHK-17). The examples of a goal with calls are compared with its checks
at its build at the earliest. Such a goal is the one whose `calls` aren't empty, and a host must not present "no
diagnostics" as "consistent" for it.

**R-DRAFT-16** A confirmed goal with no confirmed example gives valid source that can't be built yet: a goal needs one
confirmed example before the host offers to build it (D-377). Assembling nothing gives the header alone.

## 7. Acceptance criteria

| ID | Criterion |
|---|---|
| AC-DRAFT-01 | One program gives the same items from a block labelled `velme`, an unlabelled one, a longer fence, bare text, with prose around it, with CRLF line ends and after a BOM. |
| AC-DRAFT-02 | Each of `reply-too-long`, `no-program`, `several-programs` and `unclosed-block` is refused at its place, also when the program itself is good; the reply is measured with its prose. |
| AC-DRAFT-03 | A missing, indented, commented, 0.3 or 0.5 header is `wrong-header` and nothing else is reported. |
| AC-DRAFT-04 | Every draft rule of R-DRAFT-05 has a reply it alone refuses, at its place (`given` comes with `effects`, which it needs), and the largest drafts within the rules are accepted: 3 goals with 4 checks and 8 examples each, and 12 types beside a prelude type with 64 characters in every kind of name, each of which is refused at 65. |
| AC-DRAFT-05 | An error in one item refuses the whole reply, with its code and its place in the reply as pasted; a warning is returned with its item. |
| AC-DRAFT-06 | No refusal, as JSON or debug text, holds a name, value, plan, comment or prose planted in the reply; at most 16 are returned, in order. |
| AC-DRAFT-07 | A reply the reader accepts passes `velme check`, one `velme check` refuses is refused with the same codes, and a program that passes within the draft rules is accepted. |
| AC-DRAFT-08 | The JSON of a draft with a record, a closed set, a `where` type, a `for` call, checks and examples matches its golden file: structured conditions, calls and types, JSON values, and no comment. Every object of it has the members R-DRAFT-17 lists, and every `kind` and `op` listed there occurs. A number of 28 digits is in the text of the JSON, and in the source after an edit, digit for digit. |
| AC-DRAFT-09 | Ids follow source position, a goal is listed after the goals it calls, and renaming or rewording anything changes no id. |
| AC-DRAFT-10 | A copied sample line is marked in a plan, a value, a multi-line text and an escaped JSON text, with its number, and not inside a longer word or number (`42` in `42.5` or `0.42`, `snake` in `snake_case`); a line of signs alone marks nothing; a zero-width character is marked, written raw or escaped; a bidi control is `VL0107` and unmarked. |
| AC-DRAFT-11 | For generated types and values, the written literal reads back as the same value; each kind of misfit is an error with its place. |
| AC-DRAFT-12 | Assembling every item keeps every goal's `contract_key`; the same ids in any order give the same bytes; a type enters with the first goal that needs it. |
| AC-DRAFT-13 | Each error of R-DRAFT-14 is reported with its item, and several at once together. |
| AC-DRAFT-14 | An edited input and an edited answer, `nothing` included, are in the source as given; one that contradicts a check or another example is `VL0506` on that example (of two examples, the later in source order, edited or not; a host shows it on both), with the other item and the reason in `related`, for a goal without `call:`; for a goal with calls nothing is reported and its `calls` say so; a goal with no confirmed example passes `velme check`. |
| AC-DRAFT-15 | With a fixed signature, a draft that matches is accepted, and one with another goal name, input, order, result, field or condition, or without one of its types, is refused as `signature`. A signature of 12 types and 64-character names can be asked for, one over either limit can't. |
| AC-DRAFT-16 | A reply up to the largest size made of nesting, long chains, fences, or thousands of goals, types or errors, or of long names used thousands of times, ends in refusals, and a condition as deep as the parser accepts is read. None of these overflows `velme check`'s stack. The JSON of an accepted reply is under 24 times its size, so under 3 MiB, for thousands of uses of a type with a 64-character name, or with 29 nested lists, in a check or in the condition of a type three goals reach. |
