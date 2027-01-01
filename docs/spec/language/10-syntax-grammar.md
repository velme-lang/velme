# 10 — Syntax & Grammar

**Status:** v0.3 · **Area:** SYN
**Read when:** writing or changing the lexer or parser, adding syntax, reading a parse diagnostic, or adding golden parser tests.
**Depends on:** [SPEC](../SPEC.md), [92-decisions-questions](../reference/92-decisions-questions.md) (D-7, D-8, D-18, D-19, D-24, D-25, D-173, D-178, D-180, D-181, D-185, D-237)

## 1. Purpose & boundaries

Defines the characters, tokens, layout and grammar of a v0.1 `.velme` file. What a well-formed program *means* is in
[11-types](11-types.md), [12-goals-calls](12-goals-calls.md) and [13-check-dsl](13-check-dsl.md). Diagnostic rendering
is in [20-compiler-architecture](../compiler/20-compiler-architecture.md).

**R-SYN-01** A v0.1 program is exactly one UTF-8 file with extension `.velme` (D-18). A byte sequence that is not valid
UTF-8 is `VL0901 FileError`. A leading BOM is ignored, but spans still count its bytes, so every offset is a byte
offset into the file as saved (D-75).

**R-SYN-02** Line endings `\n` and `\r\n` are equivalent; a lone `\r` is `VL0101 UnexpectedToken`.

## 2. Lexical structure

### 2.1 Tokens

| Token | Form | Notes |
|---|---|---|
| `NAME` | ASCII letter or `_`, then letters, digits, `_` | ASCII only in v0.1; Unicode identifiers Future. Text and plans are full Unicode. A word with a non-ASCII letter is one `VL0101` (D-76). |
| `NUMBER` | `digits [ "." digits ]`, `_` allowed between digits | no exponent, no leading `.`, no sign (unary `-` is an operator). |
| `UNIT` | `ms` `s` `kb` `mb` written directly after a `NUMBER` (no space) | only valid inside `budget` (`language/12` §6). |
| `VERSION` | `digits "." digits` | only valid after `language: velme/` in the header (§4); compared as text, not decoded as a `Number` (R-SYN-21). |
| `TEXT` | `"` … `"` or `'` … `'` (R-SYN-31) on one line | single quotes only under `velme/0.6`. Escapes in §2.3. |
| `BLOCK_TEXT` | lines of a `plan: \|` block scalar | §3.2. |
| punctuation | `( ) [ ] < > , : . = - + * / ? \| ->` and `== != <= >=` | also `{ }` under `velme/0.6` (R-TYP-43). Longest match first. |
| `NEWLINE` `INDENT` `DEDENT` | produced by the layout pass | §3. |

**R-SYN-03** A `NUMBER` literal is converted exactly to a `Number` (D-36). A literal outside its range, or with more
than 28 fractional digits, is `VL0101` ("this number is too big" / "this number has too many decimal places").

**R-SYN-04** Comments start with `#` and run to end of line — except inside a `TEXT` literal or a `BLOCK_TEXT` plan,
where `#` is ordinary text.

### 2.2 Keywords and reserved words

| Kind | Words |
|---|---|
| Keywords (velme/0.3) | `language type goal call plan check examples budget effects for when choose otherwise where and or not if then every some in has is empty nothing true false result` |
| Contextual words | `value` binds the tested value in a domain condition; `one of` follows a domain's base type; `whole` follows `is` (optionally `not`); the capability names `clock random read fetch write` (also `send` from `velme/0.5`) follow `effects` (R-SYN-25); `given` follows an example's expected value (R-SYN-28). Under `velme/0.6`, `as` introduces a field’s JSON key (R-SYN-30). Elsewhere these remain names. |
| Reserved (D-24, D-87) | `pure import module fallback retry optional assume sample` |
| Built-in type names | `Number Text Boolean Nothing List` (and `Map` and `Date` from `velme/0.4`, D-221, D-237), and `Instant` under `velme/0.6` — ordinary names resolved by sema, not keywords; `Entry` remains free ([RFC 0003](../../../rfc/0003-maps-and-group.md)). Under `velme/0.3` neither `Map` nor `Date` is reserved: a 0.3 program's own `type Date:` keeps compiling ([RFC 0005](../../../rfc/0005-dates.md) §8) |

**R-SYN-05** Except in R-SYN-29’s three field positions under `velme/0.6`, the following restrictions apply. Using a reserved word as a name, or as a block/modifier, is `VL0104 ReservedWord` with the message
"`optional` is coming in a later Velme version". Using a keyword as a name is `VL0101`. `effects`, `for`, `when`,
`choose` and `otherwise` left the reserved list in 0.3 and became keywords (D-185), so using one as a name is now
`VL0101`; it was already an error (`VL0104`), so no program breaks. `pure` stays reserved, with no meaning (D-8).
D-87 reserved `for` for example groups; it is now the call-loop keyword, so Q-26 needs a contextual `for` in
`examples:` or another word. `result` as a parameter, a field below `velme/0.6` or a quantifier variable is `VL0101` (D-4): unlike a truly reserved word, `result` is already meaningful in v0.1 (D-62), so misusing it
is an ordinary syntax error, not "coming in a later version" — `VL0104` stays reserved for the D-24 words.

**R-SYN-06** Subject to R-SYN-32, naming conventions — `PascalCase` for types and goals, `snake_case` for fields, parameters and bindings —
are lint warnings (`VL0107 LintWarning`, D-69), never errors (P-3 applies to meaning, not style).

### 2.3 Text literals

**R-SYN-07** Escapes (also `\'` under `velme/0.6` only, R-SYN-31): `\"` `\\` `\n` `\t` `\u{H…}` (1–6 hex digits, a Unicode scalar value). Any other escape, or a
surrogate code point, is `VL0101`. A line end before the closing quote is `VL0105 UnterminatedText`.

## 3. Layout

**R-SYN-08** Indentation uses spaces only. A tab anywhere in leading whitespace is `VL0103 TabIndentation` (D-19). This
governs the layout pass's own indentation (§3), not the content of a `BLOCK_TEXT` plan (§3.2): a tab appearing inside
the text a `plan: |` block carries is ordinary text and is preserved, never `VL0103` (R-SYN-12).

**R-SYN-09** The layout pass keeps a stack of indentation widths. A line indented deeper than the top emits `INDENT`
and pushes; a shallower line emits one `DEDENT` per popped width and must land exactly on a width in the stack,
otherwise `VL0102 InconsistentIndentation`; a line that lands between two widths stays in the inner block (D-76). Any
consistent width is accepted; 4 is recommended and used by the formatter.

**R-SYN-10** Blank lines and comment-only lines produce no tokens. Inside `( )` and `[ ]` (also `{ }` under `velme/0.6` only) newlines and indentation are
ignored (implicit line joining), so long parameter lists and literals may span lines.

**R-SYN-11** `INDENT` is legal only after a line ending in `:` that opens a block (`type`, `goal`, `call`, `check`,
`examples`, and in 0.3 `when`, `otherwise`, `choose` and `given`). An unexpected indent is `VL0102`. A `for` binding
(R-SYN-27) has its `:` mid-line and opens no block.

### 3.1 Inline plan

`plan: "Find the player with the highest jump."` — one `TEXT` token.

### 3.2 Block-scalar plan

**R-SYN-12** Only a goal’s `plan: |` followed by a newline starts a block scalar. Its content is every following line indented
deeper than the column of the `plan` keyword, including blank lines between them; it ends at the first non-blank line
indented at or below that column. The first content line's indentation is the content column: a later line indented
less than it, but deeper than `plan`, is `VL0102` (D-73). The lexer emits the content as one `BLOCK_TEXT` token,
normalized per D-21 (LF, trailing spaces and tabs trimmed, the content column removed). No escapes or comments are processed inside it. Trailing blank
lines, tabs, a comment after `|` and an empty block follow D-67.

**R-SYN-13** An empty inline or block plan is `VL0307 GoalHasNoBody` unless the goal is wired (D-4,
[12-goals-calls](12-goals-calls.md) §2).

**R-SYN-22** A Unicode bidi control character (U+061C, U+200E, U+200F, U+202A–U+202E, U+2066–U+2069) inside a `plan`
(inline or block), a `TEXT` literal or a comment is a lint warning, using the naming-convention mechanism of R-SYN-06 (`VL0107`, D-69): these
characters can make displayed and lexed order differ ("Trojan Source"), which matters most in text an LLM reads (D-43,
[compiler/22](../compiler/22-spellbook-synthesis.md) R-SYNTH-22).

## 4. Grammar (EBNF)

Terminals are quoted or upper-case tokens from §2. `{ x }` = zero or more, `[ x ]` = optional. Layout tokens come from §3.

```text
program        = [ header ] { declaration } EOF ;
header         = "language" ":" NAME "/" VERSION NEWLINE ;         (* NAME must be "velme" *)
declaration    = type_decl | goal_decl ;

(* ---- types ---- *)
type_decl      = record_decl | domain_decl ;
record_decl    = "type" NAME [ "where" expr ] ":" NEWLINE INDENT field_decl { field_decl } DEDENT ;
domain_decl    = "type" NAME "=" type_expr
                 ( "one" "of" [ literal { "," literal } [ "," ] ] | "where" expr ) NEWLINE ;
field_decl     = field_name [ "as" TEXT ] ":" type_expr NEWLINE ;
field_name     = NAME | keyword | reserved ;    (* §2.2, R-SYN-29 *)
keyword        = "language" | "type" | "goal" | "call" | "plan" | "check"
               | "examples" | "budget" | "effects" | "for" | "when" | "choose" | "otherwise" | "where" | "and" | "or"
               | "not" | "if" | "then" | "every" | "some" | "in" | "has" | "is"
               | "empty" | "nothing" | "true" | "false" | "result" ;
reserved       = "pure" | "import" | "module" | "fallback" | "retry" | "optional" | "assume" | "sample" ;
type_expr      = base_type [ "?" ] ;
base_type      = "List" "<" type_expr ">" | "Map" "<" type_expr "," type_expr ">" | NAME ;

(* ---- goals ---- *)
goal_decl      = "goal" NAME "(" [ param { "," param } [ "," ] ] ")" "->" type_expr ":"
                 NEWLINE INDENT goal_body DEDENT ;
param          = NAME ":" type_expr ;
goal_body      = [ effects_line ] [ budget_line ] [ call_block ] [ plan_block ] [ check_block ] [ examples_block ] ;

effects_line   = "effects" NAME { "," NAME } NEWLINE ;           (* NAME: a capability, R-SYN-25 *)

budget_line    = "budget" budget_item { budget_item } NEWLINE ;
budget_item    = NAME "=" NUMBER [ UNIT ] ;

call_block     = "call" ":" NEWLINE INDENT call_item { call_item } DEDENT ;
call_item      = binding | when_block | choose_block ;
binding        = ( NAME | "result" ) "=" ( goal_call | for_call ) NEWLINE ;
goal_call      = NAME "(" [ call_arg { "," call_arg } [ "," ] ] ")" ;
for_call       = "for" NAME "in" path ":" goal_call ;
call_arg       = path | literal ;
path           = NAME { "." field_name } ;

when_block     = when_arm [ otherwise_arm ] ;
choose_block   = "choose" ":" NEWLINE INDENT when_arm { when_arm } [ otherwise_arm ] DEDENT ;
when_arm       = "when" expr ":" NEWLINE INDENT binding { binding } DEDENT ;
otherwise_arm  = "otherwise" ":" NEWLINE INDENT binding { binding } DEDENT ;

plan_block     = "plan" ":" ( TEXT NEWLINE | "|" NEWLINE BLOCK_TEXT ) ;

check_block    = "check" ":" NEWLINE INDENT check_item { check_item } DEDENT ;
check_item     = "-" expr NEWLINE ;

examples_block = "examples" ":" NEWLINE INDENT example_item { example_item } DEDENT ;
example_item   = "-" NAME "(" [ literal { "," literal } [ "," ] ] ")" "==" literal ( NEWLINE | given_block ) ;
given_block    = "given" ":" NEWLINE INDENT given_stub { given_stub } DEDENT ;
given_stub     = NAME "(" [ literal { "," literal } [ "," ] ] ")" "==" literal NEWLINE ;   (* NAME: an operation *)

(* ---- literals (examples, call arguments) ---- *)
literal        = [ "-" ] NUMBER | TEXT | "true" | "false" | "nothing"
               | "[" [ literal { "," literal } [ "," ] ] "]"
               | NAME "(" [ field_name ":" literal { "," field_name ":" literal } [ "," ] ] ")"
               | "{" [ TEXT ":" literal { "," TEXT ":" literal } [ "," ] ] "}" ;

(* ---- expressions (checks) ---- *)
expr           = if_expr | quant_expr | or_expr ;
if_expr        = "if" or_expr "then" expr ;
quant_expr     = ( "every" | "some" ) NAME "in" postfix "has" expr ;
or_expr        = and_expr { "or" and_expr } ;
and_expr       = not_expr { "and" not_expr } ;
not_expr       = "not" not_expr | cmp_expr ;
cmp_expr       = add_expr [ cmp_op add_expr | "is" [ "not" ] ( "empty" | "whole" ) ] ;
cmp_op         = "==" | "!=" | "<" | "<=" | ">" | ">=" ;
add_expr       = mul_expr { ( "+" | "-" ) mul_expr } ;
mul_expr       = unary { ( "*" | "/" ) unary } ;
unary          = "-" unary | postfix ;
postfix        = primary { "." field_name } ;
primary        = NUMBER | TEXT | "true" | "false" | "nothing" | "result"
               | NAME [ "(" [ arg { "," arg } [ "," ] ] ")" ]
               | "[" [ expr { "," expr } [ "," ] ] "]"
               | "{" [ TEXT ":" expr { "," TEXT ":" expr } [ "," ] ] "}"
               | "(" expr ")" ;
arg            = [ field_name ":" ] expr ;          (* named ⇒ record literal; sema decides, §4.2 *)
```

**R-SYN-14** Goal body blocks appear at most once each and in the order `effects`, `budget`, `call`, `plan`, `check`,
`examples` (D-173). A block out of order or repeated is `VL0101` with a hint naming the expected order.

**R-SYN-15** `T??` is `VL0101`. A header naming another language or a version this compiler doesn't support is
`VL0106 UnsupportedLanguageVersion`, and so is a version written in another form, such as `velme/1`. The accepted
headers are `language: velme/0.3`, `language: velme/0.4`, `language: velme/0.5` and `language: velme/0.6` (D-237, D-274, D-400); no header means 0.3, recorded in the artifact
(INV-8). The header selects the language version's feature set through one `language_version` feature gate
(`language/11` R-TYP-35, D-237): `Date`, its builtins, `today()` and the `Map`/`Date` reservations are enabled under
`velme/0.4` through `velme/0.6`. Only explicit `velme/0.5` or `velme/0.6` enables the `send` capability (R-SYN-25). The header enters `contract_key` (R-ART-23), so moving a program from `velme/0.3` to `velme/0.4` re-keys
every goal and needs a rebuild. Every older known header, `velme/0.1` and `velme/0.2`, is `VL0106` with help "Change
the header to `language: velme/0.4` and rebuild the lock." (D-185, the D-160 pattern). That migration help applies only to older known versions; newer or unknown versions
retain the version diagnostic without advice to downgrade (P-6).

**R-SYN-21** The header's `VERSION` is compared to the compiler's supported versions as text, never decoded as a
`Number`: `velme/0.30` and `velme/0.3` are different versions even though `0.30 == 0.3` numerically. A version the
compiler doesn't support is `VL0106` (R-SYN-15).

**R-SYN-23** Domains are named declarations, never inline field, parameter or output constraints (D-151). Examples:

```text
type Risk = Text one of "DECLINE", "HIGH", "VERY LOW"
type Age = Number where value >= 18 and value <= 120 and value is whole
type Label = Text where value.length >= 1 and value.length <= 40
type Offer where value.discount <= value.price:
  price: Number
  discount: Number
```

The record condition precedes its colon and is checked after its fields are known. `one of` accepts only Text
members on base `Text`; the grammar admits other literals and an empty list so sema can report `VL0209` rather than
a syntax error (R-TYP-29). Parenthesized multi-line `one of (…)` is not accepted in 0.2 (`VL0101`);
that syntax is deferred as Q-34. A bare `type X = Text` is not an unchecked alias and is `VL0101`.

**R-SYN-24** `where` is a keyword everywhere (`VL0101` as a name except under R-SYN-29). `value`, `one`, `of` and `whole` remain legal
parameter, field and binding names outside their contextual positions (§2.2); `value.value` can read a record field
named `value`. `is whole` has comparison precedence and cannot chain, just like `is empty`.

**R-SYN-25** The `effects` line is the first line of a goal's body, before `budget` (R-SYN-14): `effects` followed by
one or more capability names separated by commas, e.g. `effects fetch, write`. `effects` is a keyword; the capability
names `clock`, `random`, `read`, `fetch`, `write` and `send` are contextual and remain legal names elsewhere.
Only an explicit `velme/0.5` or `velme/0.6` header enables `send` in an effects line (RFC 0007). An unknown or
repeated capability name is `VL0310 InvalidEffects` (`language/12` R-GOAL-24).

**R-SYN-26** A `call` block may hold conditional blocks between its bindings (D-180):

```text
    call:
        total = Subtotal(order.items)
        when order.member:
            price = MemberPrice(total)
        otherwise:
            price = ListPrice(total)
        choose:
            when total > 500:
                gift = BigGift(order)
            when total > 100:
                gift = SmallGift(order)
        result = Receipt(price, gift)
```

A `when` block is one `when <condition>:` arm, optionally followed at the same indentation by an `otherwise:` arm. A
`choose:` block holds one or more `when` arms and an optional `otherwise:` arm. A condition is a check expression
(`expr`, `language/13` R-CHK-16). An arm holds bindings, `for` bindings included; blocks don't nest in 0.3, so a
`when` or `choose` inside an arm is `VL0101`, and so is an `otherwise:` that doesn't follow a `when` arm.

**R-SYN-27** A `for` binding calls a goal once per item of a list (D-181): `result = for c in cities: CityReport(c)`,
on one line. `for` lines don't nest: the part after `:` is one goal call, so a second `for` there is `VL0101`.

**R-SYN-28** An example item may end in `given:` instead of a newline, opening a block of stubs, one per line (D-178):

```text
    examples:
        - FetchWeather("Paris") == "{\"t\": 21}" given:
            fetch_text("https://api.example.com/v1/weather?city=Paris") == "{\"t\": 21}"
```

Each stub is `op(literals) == literal`, where `op` names an effect operation (`language/14` §6). `given` is contextual
and remains a legal name elsewhere. What a stub means is `language/12` R-GOAL-31.

**R-SYN-29** Under `velme/0.6` only (D-390), every §2.2 word, including `result`, can be a `field_name`
in a field declaration, immediately after `.` (including checks, conditions and call paths) or immediately
before `:` in a record literal. `a.is empty` reads field `is` then fails on `empty` (`VL0101`). No other
position gains a name. Only a recognised `language: velme/0.6` header selects the new lexer, grammar and recovery
(D-412). Older, headerless, misplaced, malformed and unknown headers retain the previous syntax and every
diagnostic, including its order and span. Only add help to an existing diagnostic without help, and never
suggest switching if a broken header already names 0.6. Only the first token line outside brackets is a candidate, including for this suppression. Its tokens
must match exactly and it must have no error, including a lone carriage return on that line even if already
reported elsewhere. Warnings and an unexpected indent on the next line do not invalidate a 0.6 header.
Choose help by the same field and literal positions that 0.6 accepts. A positional call, goal parameter
or indentation under a scalar domain does not declare a field. A diagnostic beginning at the opening
single quote can include more than that one character.
The version token must be exactly `0.6`. For a keyword or reserved field use “fields can be
called `type` from `language: velme/0.6`” for `type`, substituting the word. At a single quote use “single
quotes need `language: velme/0.6`”. At `as` immediately after a field name in a record declaration use “a JSON key needs `language: velme/0.6`”.

**R-SYN-30** Under `velme/0.6` only (D-391), `first_name as "First name": Text` declares field `first_name`
with JSON key `First name`. Without `as` the key is the name. Any Text, including `""`, is a key. Within a
record, duplicate effective keys (including implied ones) are `VL0203`. Explicitly repeating the field’s own
name as its key is a lint (`VL0107`). Source, checks, constructors and model references use the name.
R-TYP-23 uses the key. An explicit key enters the signature and IR (R-ART-26, R-IR-43).

**R-SYN-31** Under `velme/0.6` only (D-392), `'…'` is one `TEXT` token with the same single-line and escape
rules as `"…"`, including `\'` alongside `\"`. The other quote can be written unescaped. The decoded value
alone enters AST meaning and keys.

**R-SYN-32** Under `velme/0.6` only, a lower camel case field (`createdAt`) is exempt from R-SYN-06.
Parameters and bindings keep their lints.

### 4.1 Precedence (lowest → highest)

| Level | Forms | Associativity |
|---|---|---|
| 1 | `if A then B`, `every x in xs has P`, `some x in xs has P` | right side extends as far as possible |
| 2 | `or` | left |
| 3 | `and` | left |
| 4 | `not` | prefix |
| 5 | `== != < <= > >=`, `is empty`, `is not empty` | non-associative (`a < b < c` is `VL0101`) |
| 6 | `+ -` | left |
| 7 | `* /` | left |
| 8 | unary `-` | prefix |
| 9 | `.field`, call `f(…)` | postfix |

An `if` or quantifier inside an `and`/`or` operand needs parentheses.

### 4.2 Call vs record literal

**R-SYN-16** `Name(…)` in an expression is parsed uniformly; sema resolves it: a type name ⇒ record literal (all args
must be named), a built-in ⇒ built-in call (all args positional). Mixing named and positional args is `VL0101`.
Goals are never called from checks ([13-check-dsl](13-check-dsl.md) R-CHK-03).

## 5. Error recovery

**R-SYN-17** The parser recovers at `NEWLINE` / `DEDENT` boundaries and at the next `type`/`goal` declaration, and reports
every syntax error in the file (default cap 20, then "…and N more"), one per root cause (D-76). A declaration that
failed to parse, or holds any other error (a lexer error, a reserved word), is excluded from sema; diagnostics that would only follow from it (e.g. `VL0301` for a goal whose declaration failed) are suppressed.

Only under `velme/0.6`, recovery and the search for an unclosed bracket’s end treat `type` or `goal` as a declaration
only as the first token on a line outside brackets, followed on that line by a name. A column-zero declaration
can end an unclosed bracket. The word `as` followed by a quoted field key introduces an alias, while `goal as()`
and `type as:` name declarations. A block scalar opens only at a goal body’s statement-initial `plan: |`, never at a field or expression suffix.
Dedenting from a nested goal restores the enclosing record. Field words are operands for the nesting
and chain limits (D-71), including `where` before a field’s type. A goal after a type keeps its block
plan even when misindented. Other files retain the previous recovery at a column-zero `type` or `goal` (D-412).

**R-SYN-18** Every syntax diagnostic has a code, a primary span, a learner-friendly message and, where one exists, a
hint ("did you mean `check:`?"). Messages never mention tokens by internal name (`INDENT`, `NAME`).

**R-SYN-19** Parsing is deterministic and total: any input terminates with an AST or diagnostics, never a panic (fuzzed,
[51-testing-quality](../delivery/51-testing-quality.md)). Nesting on one line is capped so that parsing can't overflow
the stack (D-71).

## 6. Golden corpus

**R-SYN-20** Every syntax rule has at least one accepting file in `tests/golden/parser/accept/` and one rejecting file
in `tests/golden/parser/reject/`. Each file's `insta` snapshot (`delivery/51` R-QA-03) is its AST as JSON, with byte
spans on every node, or its diagnostics as JSON (D-70). A later Tree-sitter grammar must give the same accept/reject
outcome on the whole corpus (D-25).

## 7. Acceptance criteria

| ID | Criterion |
|---|---|
| AC-SYN-01 | The complete program in [12-goals-calls](12-goals-calls.md) §8.1 parses with no diagnostics and its AST matches the golden file. |
| AC-SYN-02 | A tab in leading whitespace yields `VL0103` at that line; the rest of the file is still parsed. |
| AC-SYN-03 | A dedent to a width not on the stack yields `VL0102`. |
| AC-SYN-04 | `plan: \|` content keeps internal blank lines and `#` characters, strips common indentation, and ends at the first line at or below the `plan` column. |
| AC-SYN-05 | `goal A(optional: Number) -> Number:` yields `VL0104` whose message says the word is coming in a later version. |
| AC-SYN-06 | `"abc` followed by a newline yields `VL0105`; `"\q"` yields `VL0101`. |
| AC-SYN-07 | A file with three unrelated syntax errors reports all three, in source order, and no cascaded `VL0301`. |
| AC-SYN-08 | `language: velme/0.3` and no header both compile as 0.3, and `language: velme/0.4` compiles as 0.4; `language: velme/0.1` and `language: velme/0.2` each yield `VL0106` with help to change the header to `velme/0.4` and rebuild the lock; newer unsupported headers (`velme/0.5`) do not receive that migration help (P4b, amended P6d1a). |
| AC-SYN-09 | `a < b < c` in a check yields `VL0101`; `not a and b` parses as `(not a) and b`; `a or b and c` as `a or (b and c)`. |
| AC-SYN-10 | `if a then b or c` parses as `if a then (b or c)`; `every x in xs has x > 0 and x < 9` quantifies the whole conjunction. |
| AC-SYN-11 | A parameter list split across lines inside `( )` parses as if written on one line. |
| AC-SYN-12 | `check:` placed before `plan:` yields `VL0101` with a hint listing the block order. |
| AC-SYN-13 | The parser terminates without panic on every input in the fuzz corpus. |
| AC-SYN-14 | A file with a UTF-8 BOM followed by valid source compiles with no diagnostics; a byte sequence that isn't valid UTF-8 yields `VL0901`. |
| AC-SYN-15 | A file containing a lone `\r` not followed by `\n` yields `VL0101`; a file using only `\r\n` line endings parses identically to the same source with `\n`. |
| AC-SYN-16 | A `NUMBER` literal with 29 fractional digits yields `VL0101` ("too many decimal places"); one whose coefficient exceeds `2^96` yields `VL0101` ("too big"). |
| AC-SYN-17 | `Player??` yields `VL0101`; `language: velme/0.30` yields `VL0106` while `language: velme/0.3` compiles (R-SYN-21, P4b). |
| AC-SYN-18 | `Player(name: "A", 3)` (mixed named and positional arguments) yields `VL0101`; `sum(1, 2)` in a check parses as a built-in call and `Player(name: "A", jump_height: 3, score: 1)` as a record literal. |
| AC-SYN-19 | The four R-SYN-23 forms parse, including a multiword Text member and a record condition reading two fields; an inline `age: Number where …` is `VL0101` (D2). Parenthesized multi-line `one of (…)` is rejected with `VL0101` (Q-34, D2). |
| AC-SYN-20 | `where` as a parameter is `VL0101`; parameters named `value`, `one`, `of`, `whole` and a field accessed as `value.value` are accepted; `x is whole` groups at comparison precedence and `x is whole == true` cannot chain (D2). |
| AC-SYN-21 | `effects fetch, write` as the first line of a goal body parses; an `effects` line written after `budget` yields `VL0101` with a hint listing the block order (R-SYN-14, R-SYN-25). |
| AC-SYN-22 | `effects`, `for`, `when`, `choose` and `otherwise` used as a parameter name each yield `VL0101`, not `VL0104`; parameters named `clock`, `random`, `read`, `fetch`, `write` and `given` are accepted (R-SYN-05, R-SYN-25, R-SYN-28). |
| AC-SYN-23 | The R-SYN-26 example parses, and its AST holds a `when` block with an `otherwise` arm and a `choose` block with two `when` arms, matching the golden file. |
| AC-SYN-24 | A `when` block inside a `when` arm yields `VL0101`; an `otherwise:` with no `when` arm before it yields `VL0101` (R-SYN-26). |
| AC-SYN-25 | `reports = for c in cities: CityReport(c)` parses as a `for` binding; `x = for a in xs: for b in ys: F(b)` yields `VL0101` (R-SYN-27). |
| AC-SYN-26 | The R-SYN-28 example parses with one stub; a stub whose argument is a path instead of a literal yields `VL0101`. |
| AC-SYN-27 | The same goal under `velme/0.3` and under `velme/0.4` gets different `contract_key`s; a headerless program and the same program with `language: velme/0.3` get the same key (R-SYN-15, D-237, P6d1a). |
| AC-SYN-28 | `language: velme/0.6` selects 0.6 including `send`. No header selects 0.3, `velme/0.60` gives `VL0106` and 0.3–0.5 retain their gates (R-SYN-15). |
| AC-SYN-29 | Under `velme/0.6` declare, construct and read every keyword and reserved field, including `event.type` as a call argument and `result.result` in checks. Reject `a.is empty` at `empty` and parameter `type` with `VL0101`. Under each older header reject fields `type`/`optional` with `VL0101`/`VL0104` and 0.6 help where the original diagnostic has none. Check field words at both limits, a header warning, a repeated lone CR, and help on grouped quote errors but not positional arguments. Preserve diagnostics on malformed and misplaced headers (R-SYN-05, R-SYN-29, D-412). |
| AC-SYN-30 | Under `velme/0.6`, in an unclosed constructor skip line-initial `type:`, `goal:` and a `goal` alone on its line after `.`, recover at the next declaration (`goal Good` after `a.` included, with no `VL0301` for its callers), and never start a scalar at a `plan` field, including after a nested goal or at the end of a condition (R-SYN-17). |
| AC-SYN-31 | Under `velme/0.6` accept `as` as a name and `likes as "+1": Number`, allow an empty key, reject an explicit/implied key collision with `VL0203` and lint `x as "x"` with `VL0107`. Lint `createdAt` as parameter or binding only (R-SYN-06, R-SYN-30, R-SYN-32). |
| AC-SYN-32 | Under `velme/0.6` `'{"type":"#"}'` preserves the hash and quotes, `\'` and `\"` work in either style, a bad escape is `VL0101` and an unclosed line `VL0105` naming its opening quote. Pin both messages and preserve the older double-quote message byte for byte. Older files keep their original errors and recovery for quotes and aliases, adding only R-SYN-29 help (R-SYN-07, R-SYN-31, D-412). |
| AC-SYN-33 | Under `velme/0.6` parse multiline nested `Map<Date, Map<Text, Number>>` values with joined lines inside braces and `{}` in each literal position. Older files reject the new syntax (R-SYN-10, R-TYP-43). |
