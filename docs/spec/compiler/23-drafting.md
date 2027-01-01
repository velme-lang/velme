# 23 — Drafting

**Status:** v0.4 · **Area:** DRAFT
**Read when:** asking an assistant for a program or asking again after a refusal, reading the program it drafted, changing the draft rules or the item shape, writing a JSON value as a Velme literal, or assembling confirmed items into source.
**Depends on:** [SPEC](../SPEC.md), [22-spellbook-synthesis](22-spellbook-synthesis.md), [language/10](../language/10-syntax-grammar.md), [language/11](../language/11-types.md), [language/12](../language/12-goals-calls.md), [language/13](../language/13-check-dsl.md)

## 1. Purpose & boundaries

A person describes a chore and their assistant replies with Velme source. This file owns the text that asks for it
(§7), what happens to the reply, and the text that asks again when the reply is refused (§8). A reply is read by finding
the one program in it, checking it and splitting it into **items** a page can show and the user confirms one by one; the
confirmed items are then assembled into source (D-322, D-377, D-381, D-382). It is the module `draft` of `velme-synth`:
portable, with no I/O. It makes and reads texts; the host shows them, copies them or sends them.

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
its end don't count. For a JSON sample only, the draft may instead declare `language: velme/0.6`.
Only then may it use the 0.6 language forms, including word fields, JSON keys, either Text delimiter,
map types and literals, `Instant` and the new checks. Retain that header through assembly. A missing header would mean 0.3 (R-SYN-15), so it is refused too.
Only under `velme/0.6` carry the header in the draft's `language_version` (R-DRAFT-17).
Absence of this JSON member identifies a 0.4 draft. It does not waive the source header requirement.
For a JSON sample only, the `wrong-header` sentence (§3's table) ends "`language: velme/0.4` or `language: velme/0.6`."; every other
request keeps the table's bytes.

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

**R-DRAFT-17** The JSON of a draft, of what assembling takes and gives, and of an excerpt and the errors of asking (§7)
has these members and no others, beside the `kind`, `t`, `mark` or `error` that says which row it is. One marked *?* is
left out when there is nothing to say; one marked *or null* is always there and can be `null`. No other member is
`null`, but for the JSON values of an example or an edit.

Only under `velme/0.6` these join the table below (D-409; the slice that implements them moves them into it):

- draft: also `language_version`, always `"0.6"`, left out for 0.4;
- type, `t` `Instant`: no members; type, `t` `Map`: `key` and `value`;
- a field (never an input): also `json_key`, left out unless declared;
- expression, `kind` `instant`: `value`; expression, `kind` `map`: `entries`.

A Map's `key` and `value` are indices into `types`.
Include `json_key` only for an explicit field key, even when empty. An Instant's `value` is a
string in R-TYP-45 output form. A map's `entries` are `[key, expression]` pairs in source order,
with the decoded JSON key string (R-TYP-40). Preserve these through assembly, including in
confirmed declarations and sample values.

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
| error, `error` `too_many_lines`, `too_long` | |
| error, `error` `blank_description`, `long_description`, `long_prompt` | |
| excerpt | `text`, `cut`, `line_end` |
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
- The `line_end` of an excerpt is `none`, `lf`, `crlf` or `mixed`. `too_many_lines` and `too_long` are about an edited
  excerpt, the errors after them about a prompt.
- A host that doesn't know a `kind`, an `op`, a type or a built-in shows that item's `source` instead, and never leaves
  the item or the part out: the user would confirm something unseen.
- Every type is stated once. The draft's `types` are the distinct ones its items use, in order of first use, the parts of
  a type before it; everywhere else a type is its place in that list, counted from 0: every `type`, `result`, `base`,
  `target`, and the `of` of an `Optional` or `List`. Only under `velme/0.6` also index the `key` and `value` of a
  `Map`. A `Record` or `Domain` has the `name` of a `declared` type. The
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
place in the value, never a guess. Before `velme/0.6` maps have no source literal (D-213).
Only under `velme/0.6` render completed map values in key order, Instants as R-TYP-45 strings and record
literals with field names, mapping from the sample's effective JSON keys.

## 6. Assembling source

**R-DRAFT-13** Assembling takes a draft, the ids of the confirmed items and the user's edits, and gives source text and
its diagnostics. The host writes the header; it is not an item. The rest is the confirmed items' source: the types, then
the goals, each with its confirmed checks and examples, all in the order of the reply, and last in each goal's list the
examples the user added (R-DRAFT-23). Only the list of items puts a goal
after the ones it calls (R-DRAFT-10). A type enters with the first confirmed goal that reaches it. The text depends only
on the draft, the set of ids, the edits and the added examples. Assembling every item without an edit gives a program with the same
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

**R-DRAFT-23** Assembling also takes a list of added examples, empty when left out: each names a goal by its id and has a
value for every input and the expected value, as JSON (D-385). They are written by R-DRAFT-12, last in their goal's
examples and in the order given, so a locked goal is only rechecked when they are all that changed (runtime/32 R-ART-31).
The goal must be confirmed. An added example is an item with an id of its own, `g0.added0` for the first of `g0`, and a
diagnostic about it names that id. No reply can hold one, and it is neither confirmed nor edited. These are errors as in
R-DRAFT-14, all reported and giving no source: a goal the draft doesn't have or that isn't confirmed, an input its goal
doesn't have, an input left out, and a value R-DRAFT-12 refuses.

## 7. Asking for a draft

**R-DRAFT-18** The **excerpt** is the start of the user's sample file: its first 20 lines, a header included, and at
most 4 KiB (D-377, D-381). A leading BOM is left out, and nothing else is changed. It ends at a line end, or at a
character boundary when the first line alone is over 4 KiB. A line ends at a newline; a carriage return before it
belongs to the line end. With its text come two facts about the whole file: whether it goes on after the excerpt, and
whether its lines end in a newline, in a carriage return and a newline, in some of each, or not at all. The user sees
the excerpt and can edit it before it is sent. An edited excerpt keeps the two facts. Over 20 lines or 4 KiB it is
refused with the limit it breaks, never cut.

**R-DRAFT-19** The **prompt** is made of these parts, in this order, and nothing else (as R-SYNTH-08): the fixed text;
the fixed signature, if the host has one (R-DRAFT-07); the description; the excerpt, unless there is none or it is
blank; and one closing line. It never has the file's name or an existing project's source. The signature, the
description and the excerpt each have a line of the host's before them and are fenced as R-SYNTH-22 says, without their
last line end, so no text in them ends its block. The signature is sent without its comments. The fence isn't relied on:
a draft that follows an instruction in them is still untrusted, checked and confirmed (INV-1). The line before the
signature says that the main goal's line and its types must be exactly these. When the signature reaches a prelude type
(`language/11` R-TYP-34), that line also names it with its fields, says that it is built in, and asks never to declare
it, since a draft that does is `VL0203`; those words come from the compiler's own definition. The line before the
excerpt says whether the file goes on and how its lines end, since a chat may show a carriage return as nothing and the
program will get it. When a line ends in one, it also asks for that in the plan and in one example, since the step that
writes the code sees only those. The closing line asks for a reply as the fixed text says, not for a program, so that
declining stays possible.

There is no prompt, and the host gets the reason, when the description is blank or over 8 KiB, or the whole prompt is
over 20 KiB (D-381). Nothing is cut to fit. The caps leave about 3.2 KB for a signature.

**R-DRAFT-20** The **fixed text** comes first and is the same bytes in every prompt, so that a host can cache it
(`draft::fixed_text`). It is 4,550 bytes, about 1,350 tokens; with every label at its longest, the prelude types'
included, and the closing line it stays within 5,000 bytes (D-381). It names no vendor. It has the instructions, one
sample program, and the syntax a draft needs beyond the sample.

- It asks for one goal, 3 to 6 examples a goal, one on each side of each limit and one for an empty input. It states
  the reader's own limits on goals, types, examples, checks and names, and that there is one main goal and no unused
  type (R-DRAFT-05). Every example must pass every check. The empty input is asked for only where an input is a text
  or a list.
- It asks for a file's contents and today's date as inputs, and for a file to save as a `Text` result.
- It asks for the ordinary reading of an open choice, shown in an example, and no question; for the part of a chore
  that fits, or one sentence and no program; for the description's language in plans and texts; and for invented
  values.
- It asks for a record type and a goal of its own to read an input text that holds JSON objects, since a body decodes
  them only into a record its goal reaches, matching members by name (`language/14` R-BLT-13), and a type no goal
  reaches is `unused-type`. So the fields have the JSON's own names, also where Velme's style is another: `VL0107` is a
  warning.
- It says that code is tried on any value its input types allow (`compiler/22` R-SYNTH-18, R-SYNTH-62), 0.5 for a
  `Number`, and asks for a narrower type for an input or field that can only be whole or has limits. A rule `where`
  isn't for, such as one on a date, stays in the plan.
- It says that a `call:` line has one of the two forms it shows, and that any other step goes in the plan.
- Only what the reader accepts is in it: the sample program, the `call:` form and each type, literal, operator, helper
  and escape it names. The helpers are the few a check commonly needs, not all of `language/14`.
- It says what an assistant would guess wrong: the likely names that are Velme words, that order is for numbers and
  dates, what `is empty` is for, and that `if`, `every` and `some` need parentheses inside another form.

## 8. Asking again

**R-DRAFT-21** The **retry message** is for the same chat, which still has the prompt. It is made from the refusals
(R-DRAFT-08) and the number of the reply's line the program starts on, so nothing of the reply is in it. It has the
code or draft rule of each of at most 16 refusals, its place, and one fixed sentence that says how to fix it. A
sentence is said once, with all the places it is for. It ends by asking for these to be fixed, the rest to be checked
against the first request, and the whole program in one code block.

A place is a line and a column. Lines count from the program's `language:` line as line 1, and the message says so:
the assistant can't know how much around the program the person copied. The same program gives the same message from a
block, from bare text and after prose. A refusal has no place when no one program with its header was found in the
reply (§2), or when it lies before that line. A `Refusal` itself keeps its place in the reply as pasted (R-DRAFT-08).

The sentence of a draft rule is that of R-DRAFT-05. Each `VL` code the reader can return has one too, written for an
assistant that knows Velme from the prompt alone. It covers the likely mistakes behind the code, since the message can't
say which was made. That of `VL0203` also names the prelude types (`language/11` R-TYP-34), from the compiler's own
list, as examples and not as every name that is taken, and says to leave the declaration of a built-in type out, or to
choose another name if the draft's type differs, since nothing sent may have told the fields of the built-in one. These
sentences are not the messages of `reference/90`: they quote nothing, and no person is meant to read them alone. Codes
the reader never returns share one that says no more, and a new code doesn't compile until someone decides which it is.

An assistant that declines, as the prompt lets it, gives a reply without a program, which reads as `no-program`. For
that rule a host first says that the assistant may have declined and that its reason is in the chat, and offers the
retry message second.

**R-DRAFT-22** Drafting has its own version, `draft-1:` and a hash of everything that shapes what it sends: prompts
with every label and a retry message as they are sent, every sentence, and every limit it works with. It names what
was asked, for a report or a comparison. It is in no synthesis key, `prompt_version` or input version (INV-8): a goal
is built from the source the user confirmed, and changing the drafting texts rebuilds nothing.

## 9. Acceptance criteria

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
| AC-DRAFT-17 | An excerpt of a file with a BOM, with CRLF or mixed line ends, without a last newline, empty, of 20 and 21 lines, of 4 KiB and over it, and with one line cut beside a multi-byte character or its line end, has the text, the cut and the line ends R-DRAFT-18 says. An edited one is taken whole at each cap and refused one over. |
| AC-DRAFT-18 | The prompt with every part and with the description alone matches its golden files and starts with the same fixed text. A blank description is refused; each cap holds at its limit and one byte over is refused, also with every part at its cap. The fixed text is within 5,000 bytes with all its labels, each at its longest, and R-DRAFT-20 states its size. A signature's comments aren't in it. The line before a signature names each prelude type it reaches, through a list, a field or another prelude type too, with its fields, and is unchanged without one. |
| AC-DRAFT-19 | The sample program and the `call:` form, cut out of the prompt, are accepted by the reader, and so is each type, literal, operator, helper and escape the prompt names. The limits it states are the reader's. A draft that reads JSON as it advises is accepted, with and without a fixed signature and with member names not in Velme's style. Generated inputs hold 0.5 for a `Number` field and no value outside a narrower type. Each word it keeps from being a name, each order or `is empty` on a type it leaves out, and each `if`, `every` or `some` inside another form without parentheses is refused. |
| AC-DRAFT-20 | A description or an excerpt with fences, `language:` lines, instructions and placeholders is in its own block, whole, and ends no block. |
| AC-DRAFT-21 | Every draft rule and every code the reader returns has a sentence that says what to do in the retry message, with its place, and no other code has one. A program for each likely mistake gets a sentence that names its fix. The same program gives the same message however it is wrapped, with lines counted from its `language:` line; a reply refused as a whole gives no place. A code at several places has its sentence once with every place, and 16 refusals are all told. Nothing planted in the reply is in the message. |
| AC-DRAFT-22 | The version matches its golden file, `prompt_version` is what it was, and no synthesis key holds the drafting version. |
| AC-DRAFT-23 | Added examples are written after the confirmed ones of their goal, in the order given and with every digit, and each such goal's contract extends the one it had (R-ART-31). A diagnostic about one names its id. A goal the draft doesn't have or that isn't confirmed, an unknown input, one left out and a refused value are all reported, with no source. |
| AC-DRAFT-24 | From a JSON sample accept a `language: velme/0.6` draft with `type` as a field, an aliased key, a map and an Instant. Round-trip the confirmed example and declarations through assembly and checking. Keep rejecting a missing header (R-DRAFT-02, R-DRAFT-12, R-DRAFT-17). Check the exact R-DRAFT-17 members, including `"language_version":"0.6"`, `t` tags `Instant` and `Map` with indices for both map types, explicit `json_key` including `""`, `kind` `instant` with UTC `value` and `kind` `map` with `entries` in source order (`z` before `a`). Render the corresponding completed example value in key order (`a` before `z`). Omit `language_version` for 0.4. |
