//! Reading a drafted program and assembling its confirmed items (`compiler/23`, D-381). The replies are the corpus in
//! `tests/golden/draft`.
// `clippy.toml` allows these in `#[test]` bodies only; the helpers below are test code too.
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing, clippy::unwrap_used)]

use std::collections::{BTreeMap, BTreeSet};

use proptest::prelude::*;
use serde_json::{Value as Json, json};
use velme_check::GoalChecks;
use velme_diagnostics::{Code, Diagnostic, Span};
use velme_ir::{contract_key, encode_value, extends_contract};
use velme_sema::hir::{GoalId, Type};
use velme_sema::{LanguageVersion, SourceFile, analyze};
use velme_synth::draft::{
    Added, AssembleError, Assembled, Content, Draft, DraftRule, Edit, ExcerptError, Finding, FixedSignature, HEADER,
    Item, ItemDiagnostic, ItemId, Literals, MAX_CHECKS, MAX_EXAMPLES, MAX_GOALS, MAX_NAME, MAX_REFUSALS, MAX_TYPES,
    Mark, PromptError, Reason, Refusal, assemble, excerpt, read,
};
use velme_synth::paste::MAX_REPLY;
use velme_test_support::{program, repo};

const DOUBLE: &str =
    "goal Double(n: Number) -> Number:\n    plan: \"Double n.\"\n    examples:\n        - Double(2) == 4\n";

/// The replies of `tests/golden/draft/<kind>`, by file name without its ending.
fn corpus(kind: &str) -> BTreeMap<String, String> {
    let found: BTreeMap<_, _> = std::fs::read_dir(repo("tests/golden/draft").join(kind))
        .expect("the corpus")
        .map(|entry| {
            let path = entry.expect("an entry").path();
            let name = path.file_stem().expect("a name").to_string_lossy().into_owned();
            (name, std::fs::read_to_string(path).expect("a reply"))
        })
        .collect();
    assert!(!found.is_empty(), "no {kind} replies");
    found
}

fn orders() -> String {
    corpus("accept").remove("orders").expect("the orders reply")
}

/// A reply of one block holding `body` under the header.
fn reply(body: &str) -> String {
    format!("Here it is.\n\n```velme\n{HEADER}\n\n{body}```\nDone.\n")
}

fn accepted(reply: &str) -> Draft {
    read(reply, None, None).unwrap_or_else(|refusals| panic!("{refusals:?}"))
}

fn refused(reply: &str) -> Vec<Refusal> {
    read(reply, None, None).expect_err("a refusal")
}

fn rules(refusals: &[Refusal]) -> Vec<(DraftRule, usize, usize)> {
    let rule = |r: &Refusal| match r.reason {
        Reason::Rule(rule) => (rule, r.line, r.column),
        Reason::Code(code) => panic!("{code:?}"),
    };
    refusals.iter().map(rule).collect()
}

fn id(text: &str) -> ItemId {
    text.parse().expect("an id")
}

fn ids(texts: &[&str]) -> BTreeSet<ItemId> {
    texts.iter().map(|text| id(text)).collect()
}

fn all(draft: &Draft) -> BTreeSet<ItemId> {
    draft.items.iter().map(|item| item.id).collect()
}

fn item<'d>(draft: &'d Draft, name: &str) -> &'d Item {
    let id = id(name);
    draft.items.iter().find(|item| item.id == id).expect("the item")
}

/// The other places `d` points to, and what it says about each.
fn related(d: &ItemDiagnostic) -> Vec<(Option<ItemId>, &str)> {
    d.related.iter().map(|r| (r.item, r.message.as_str())).collect()
}

fn assembled(draft: &Draft, confirmed: &[&str]) -> Assembled {
    assemble(draft, &ids(confirmed), &BTreeMap::new(), &[]).expect("assembled")
}

/// AC-DRAFT-01.
#[test]
fn ac_draft_01_one_program_reads_the_same_however_it_is_wrapped() {
    let program = format!(
        "{HEADER}\n\ntype Row:\n    name: Text\n\ngoal First(rows: List<Row>) -> Text:\n    plan: |\n        The first name.\n        Nothing else.\n    examples:\n        - First([Row(name: \"Ana\")]) == \"Ana\"\n"
    );
    let bare = accepted(&program);
    let expected = serde_json::to_value(&bare).expect("JSON");
    let wrapped = [
        format!("```velme\n{program}```\n"),
        format!("```\n{program}```"),
        format!("````velme\n{program}````\n"),
        format!("```velme\n{program}`````\n"),
        format!("  ```  velme \n{program}  ```  \n"),
        format!("Sure [1]! What about {{this}}?\n\n```velme\n{program}```\nThe ``` above ends it.\n"),
        format!("Use ```this``` one:\n{program}"),
        format!("# A comment first\n```velme\n\n# hi\n{program}```\n"),
        format!("\u{feff}{program}"),
        format!("\u{feff}```velme\n{program}```\n"),
    ];
    for reply in wrapped {
        for reply in [reply.replace('\n', "\r\n"), reply] {
            let draft = accepted(&reply);
            assert_eq!(serde_json::to_value(&draft).expect("JSON"), expected, "{reply}");
            assert_eq!(draft.source(), bare.source());
        }
    }
}

/// AC-DRAFT-02 to AC-DRAFT-05 share the reject corpus: each file's refusals are its snapshot.
#[test]
fn ac_draft_04_reject_corpus() {
    for (name, reply) in corpus("reject") {
        insta::assert_snapshot!(
            format!("draft_reject_{name}"),
            refused(&reply)
                .iter()
                .map(|r| serde_json::to_string(r).expect("JSON") + "\n")
                .collect::<String>()
        );
    }
}

/// The rules the reject file `name` breaks.
fn golden_rules(name: &str) -> Vec<(DraftRule, usize, usize)> {
    rules(&refused(&corpus("reject")[name]))
}

/// AC-DRAFT-02.
#[test]
fn ac_draft_02_a_reply_without_exactly_one_closed_block_is_refused() {
    use DraftRule::*;
    assert_eq!(golden_rules("no-program"), [(NoProgram, 1, 1)]);
    assert_eq!(golden_rules("no-program-label"), [(NoProgram, 1, 1)]);
    assert_eq!(golden_rules("several-programs"), [(SeveralPrograms, 12, 1)]);
    assert_eq!(golden_rules("several-programs-bare"), [(SeveralPrograms, 8, 1)]);
    assert_eq!(golden_rules("several-programs-mixed"), [(SeveralPrograms, 10, 1)]);
    assert_eq!(golden_rules("unclosed-block"), [(UnclosedBlock, 3, 1)]);
    assert_eq!(rules(&refused("")), [(NoProgram, 1, 1)]);

    // The cap counts the whole reply, prose included, and comes before everything else.
    let program = reply(DOUBLE);
    let fits = "x".repeat(MAX_REPLY - program.len() - 1) + "\n" + &program;
    assert_eq!(fits.len(), MAX_REPLY);
    accepted(&fits);
    assert_eq!(rules(&refused(&format!("x{fits}"))), [(ReplyTooLong, 1, 1)]);
}

/// AC-DRAFT-03.
#[test]
fn ac_draft_03_the_header_is_exactly_one_line() {
    use DraftRule::WrongHeader;
    assert_eq!(HEADER, format!("language: velme/{}", LanguageVersion::V04.as_str()));
    assert_eq!(golden_rules("wrong-header-missing"), [(WrongHeader, 2, 1)]);
    assert_eq!(golden_rules("wrong-header-version"), [(WrongHeader, 3, 1)]);
    assert_eq!(golden_rules("wrong-header-comment"), [(WrongHeader, 2, 1)]);
    assert_eq!(golden_rules("wrong-header-indented"), [(WrongHeader, 4, 1)]);
    // Whatever else is wrong isn't reported: the header decides what the rest means.
    for header in ["language: velme/0.3", "language:velme/0.4", " language: velme/0.4", ""] {
        let reply = format!("```velme\n{header}\ngoal ?\n```\n");
        assert!(matches!(rules(&refused(&reply))[..], [(WrongHeader, ..)]), "{header}");
    }
    accepted(&format!("```velme\n{HEADER}  \n\n{DOUBLE}```\n"));
}

/// AC-DRAFT-04.
#[test]
fn ac_draft_04_each_draft_rule_is_refused_at_its_place() {
    use DraftRule::*;
    assert_eq!(golden_rules("effects"), [(Effects, 7, 5)]);
    // Stated at the system cap, where the checked program can't tell it from no line.
    assert_eq!(golden_rules("budget"), [(Budget, 9, 5)]);
    assert_eq!(golden_rules("conditional-call"), [(ConditionalCall, 13, 9)]);
    assert_eq!(golden_rules("given"), [(Effects, 7, 5), (Given, 11, 13)]);
    assert_eq!(golden_rules("too-many-goals"), [(TooManyGoals, 21, 6)]);
    assert_eq!(golden_rules("no-example"), [(NoExample, 6, 6)]);
    assert_eq!(golden_rules("too-many-examples"), [(TooManyExamples, 17, 11)]);
    assert_eq!(golden_rules("too-many-checks"), [(TooManyChecks, 13, 11)]);
    assert_eq!(golden_rules("unused-type"), [(UnusedType, 6, 1), (UnusedType, 9, 1)]);
    // P14a1 review F1: the thirteenth type, and every kind of name at 65 characters where it is declared. A `call` line
    // and its `for` item share one place.
    assert_eq!(golden_rules("too-many-types"), [(TooManyTypes, 40, 1)]);
    let long = [
        (4, 1),
        (4, 78),
        (5, 5),
        (6, 5),
        (8, 1),
        (11, 6),
        (11, 72),
        (13, 9),
        (16, 11),
        (20, 6),
        (20, 72),
    ];
    assert_eq!(
        golden_rules("long-name"),
        long.map(|(line, column)| (LongName, line, column))
    );
    assert_eq!(golden_rules("one-main-goal"), [(OneMainGoal, 11, 6)]);
    assert_eq!(golden_rules("one-main-goal-none"), [(OneMainGoal, 4, 1)]);
    // P14a1 review: a comment that quotes the header isn't the header. Line 2 of the program, under the fence.
    let commented = format!("```velme\n# {HEADER} below\n{HEADER}\n```\n");
    assert_eq!(rules(&refused(&commented)), [(OneMainGoal, 3, 1)]);

    // Every rule but the three with no file of their own (`given:` needs an effect) has a reply only it refuses.
    let alone: BTreeSet<DraftRule> = corpus("reject")
        .values()
        .map(|reply| refused(reply).iter().map(|r| r.reason).collect::<BTreeSet<_>>())
        .filter_map(|reasons| match reasons.into_iter().collect::<Vec<_>>()[..] {
            [Reason::Rule(rule)] => Some(rule),
            _ => None,
        })
        .collect();
    let missing: Vec<_> = DraftRule::ALL.iter().filter(|rule| !alone.contains(rule)).collect();
    assert_eq!(missing, [&ReplyTooLong, &Given, &Signature]);

    // The largest draft within the rules.
    let goal = |name: &str, call: &str| {
        let checks: String = (0..MAX_CHECKS)
            .map(|i| format!("        - result >= n - {i}\n"))
            .collect();
        let examples: String = (0..MAX_EXAMPLES)
            .map(|i| format!("        - {name}({i}) == {i}\n"))
            .collect();
        format!(
            "goal {name}(n: Number) -> Number:\n{call}    plan: \"n\"\n    check:\n{checks}    examples:\n{examples}\n"
        )
    };
    let largest =
        goal("A", "    call:\n        b = B(n)\n") + &goal("B", "    call:\n        c = C(n)\n") + &goal("C", "");
    let draft = accepted(&reply(&largest));
    assert_eq!(draft.items.len(), MAX_GOALS * (1 + MAX_CHECKS + MAX_EXAMPLES));
}

/// AC-DRAFT-04, P14a1 review F1: 12 types beside the prelude's and names of 64 characters are accepted, and each kind of
/// name is refused on its own at 65.
#[test]
fn ac_draft_04_every_kind_of_name_is_limited() {
    let limits = corpus("accept").remove("limits").expect("the limits reply");
    let draft = accepted(&limits);
    let written = draft.declared.iter().filter(|ty| ty.source.is_some()).count();
    assert_eq!((written, draft.declared.len()), (MAX_TYPES, MAX_TYPES + 1));

    let names: BTreeSet<&str> = limits
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .filter(|word| word.len() == MAX_NAME)
        .collect();
    // 12 types, 2 fields, 2 goals, 2 inputs, a call, its `for` item and 2 variables.
    assert_eq!(names.len(), 22);
    for name in names {
        let found = rules(&refused(&limits.replace(name, &format!("{name}x"))));
        assert!(matches!(found[..], [(DraftRule::LongName, ..)]), "{name}: {found:?}");
    }
}

/// AC-DRAFT-04: the ids and sentences of the spec are the code's, and the sentences state the real limits.
#[test]
fn ac_draft_04_the_rules_are_the_spec_s() {
    let spec = std::fs::read_to_string(repo("docs/spec/compiler/23-drafting.md")).expect("the spec");
    let rows: Vec<(String, String)> = spec
        .lines()
        .filter_map(|line| {
            let cells: Vec<_> = line.strip_prefix("| `")?.strip_suffix(" |")?.split(" | ").collect();
            let [rule, _, sentence] = cells[..] else { return None };
            Some((rule.trim_end_matches('`').to_owned(), sentence.to_owned()))
        })
        .collect();
    let ours = DraftRule::ALL
        .iter()
        .map(|r| (r.as_str().to_owned(), r.sentence().to_owned()));
    assert_eq!(rows, ours.collect::<Vec<_>>());
    let says = |rule: DraftRule, limit: String| assert!(rule.sentence().contains(&limit), "{rule:?}");
    says(DraftRule::ReplyTooLong, format!("{} KiB", MAX_REPLY / 1024));
    says(DraftRule::TooManyGoals, format!("at most {MAX_GOALS} goals"));
    says(DraftRule::TooManyExamples, format!("at most {MAX_EXAMPLES} examples"));
    says(DraftRule::TooManyChecks, format!("at most {MAX_CHECKS} checks"));
    says(DraftRule::TooManyTypes, format!("at most {MAX_TYPES} types"));
    says(DraftRule::LongName, format!("at most {MAX_NAME} characters"));
    says(DraftRule::WrongHeader, format!("`{HEADER}`"));
}

/// AC-DRAFT-05.
#[test]
fn ac_draft_05_one_error_refuses_the_whole_reply_and_a_warning_is_returned() {
    let codes = |name: &str| {
        let found = refused(&corpus("reject")[name]);
        found.iter().map(|r| (r.reason, r.line, r.column)).collect::<Vec<_>>()
    };
    assert_eq!(codes("code-type"), [(Reason::Code(Code::TypeMismatch), 9, 24)]);
    // The simple constraints pass; only the whole condition refuses 30 (R-TYP-31).
    assert_eq!(codes("code-domain"), [(Reason::Code(Code::TypeMismatch), 12, 16)]);
    assert_eq!(
        codes("code-contradiction"),
        [(Reason::Code(Code::ExampleContradictsCheck), 12, 11)]
    );
    assert_eq!(codes("code-scarce"), [(Reason::Code(Code::TooFewValidValues), 6, 1)]);
    assert_eq!(codes("code-syntax")[0], (Reason::Code(Code::UnterminatedText), 7, 11));

    // Columns count characters of the reply as pasted, after a CRLF and in a line that isn't ASCII.
    let text = "goal Say(n: Number) -> Text:\n    plan: \"n\"\n    examples:\n        - Say(1) == [\"žė\", 2]\n";
    let found = refused(&reply(text).replace('\n', "\r\n"));
    assert_eq!((found[0].line, found[0].column), (9, 28), "{found:?}");

    // A warning about a type is shown with every goal that reaches it, and one about a comment with nothing.
    let text = "type badge = Text one of \"Gold\"\n\n# \u{202e}nothing\ngoal Pick(n: Number) -> badge:\n    plan: \"n\"\n    check:\n        - result == \"Gold\"\n    examples:\n        - Pick(1) == \"Gold\"\n";
    let draft = accepted(&reply(text));
    let warned: Vec<_> = draft
        .items
        .iter()
        .map(|i| (i.id.to_string(), i.warnings.iter().map(|w| w.code).collect::<Vec<_>>()))
        .collect();
    assert_eq!(
        warned,
        [
            ("g0".to_owned(), vec![Code::LintWarning]),
            ("g0.check0".to_owned(), vec![]),
            ("g0.example0".to_owned(), vec![])
        ]
    );
}

/// AC-DRAFT-06.
#[test]
fn ac_draft_06_no_refusal_holds_text_from_the_reply() {
    const CANARY: &str = "zqcanary";
    let good = "goal Zqcanary(zqcanary: Number) -> Number:\n    plan: \"zqcanary\"\n    examples:\n        - Zqcanary(2) == 4\n";
    let changed = |from: &str, to: &str| {
        assert!(good.contains(from), "{from}");
        reply(&good.replace(from, to))
    };
    let replies = [
        "zqcanary?".to_owned(),
        "```zqcanary\nzqcanary\n```\n".to_owned(),
        "```\nzqcanary\n```\n```zqcanary\n```".to_owned(),
        "```\nzqcanary".to_owned(),
        "```\nlanguage: zqcanary/0.4\n```".to_owned(),
        changed("zqcanary: Number", "zqcanary: Zqcanaryt"),
        changed("\"zqcanary\"", "\"zqcanary"),
        changed("\"zqcanary\"", "\"\\zqcanary\""),
        changed("== 4", "== \"zqcanary\""),
        changed("== 4", "== zqcanary"),
        changed("(2)", "(2, \"zqcanary\")"),
        changed("- Zqcanary(2)", "- Zqcanaryx(2)"),
        changed("    plan", "    effects zqcanary\n    plan"),
        changed("    plan", "    effects clock # zqcanary\n    plan"),
        changed("    plan", "    call:\n        zqcanary = Zqcanary(zqcanary)\n    plan"),
        changed(
            "    examples",
            "    check:\n        - result.zqcanary == \"zqcanary\"\n    examples",
        ),
        changed(
            "    examples",
            "    check:\n        - result == zqcanary # zqcanary\n    examples",
        ),
        reply(&format!("{good}\n{good}")),
        reply(&format!("type Zqcanary2 = Text one of \"zqcanary\"\n\n{good}")),
        reply(&format!(
            "type Zqcanary2 = Text where value == \"zqcanary\"\n\n{}",
            good.replace("zqcanary: Number", "zqcanary: Zqcanary2")
                .replace("(2)", "(\"zqcanary\")")
        )),
        reply(
            "type Zqcanary2 = Text one of \"zqcanary\"\n\ngoal G(n: Number) -> Zqcanary2:\n    plan: \"n\"\n    examples:\n        - G(1) == \"zqcanaries\"\n",
        ),
        reply("type Zqcanary:\n    zqcanary: List<Zqcanary>\n"),
    ];
    let mut codes = BTreeSet::new();
    let mut quoted = 0;
    for reply in &replies {
        let found = refused(reply);
        for shown in [
            format!("{found:?}"),
            format!("{found:#?}"),
            serde_json::to_string(&found).expect("JSON"),
        ] {
            assert!(!shown.to_lowercase().contains(CANARY), "{shown}\n{reply}");
        }
        codes.extend(found.iter().map(|r| r.reason));
        // What `velme check` itself would say does quote it, so the screen is what keeps it out.
        let start = reply.find(HEADER).unwrap_or(0);
        let body = reply[start..].trim_end_matches("```\nDone.\n");
        let (_, diagnostics) = analyze(&SourceFile::new("draft.velme", body));
        quoted += usize::from(format!("{diagnostics:?}").to_lowercase().contains(CANARY));
    }
    assert!(codes.len() >= 14, "{codes:?}");
    assert!(quoted >= 10, "{quoted}");

    // At most 16, the first ones, each once.
    let many: String = (0..40).map(|i| format!("type T{i}:\n    x: Missing{i}\n\n")).collect();
    let found = refused(&reply(&many));
    assert_eq!(found.len(), MAX_REFUSALS);
    assert_eq!(
        found.iter().map(|r| r.line).collect::<Vec<_>>(),
        (0..16).map(|i| 7 + 3 * i).collect::<Vec<_>>()
    );
}

/// AC-DRAFT-08: the whole JSON a host gets.
#[test]
fn ac_draft_08_the_items_are_structured() {
    // One item or type a line, so a change shows where it is.
    fn lines<T: serde::Serialize>(entries: &[T]) -> String {
        let entries = entries.iter().map(|e| serde_json::to_string(e).expect("JSON") + "\n");
        entries.collect()
    }
    let show = |draft: &Draft| {
        let types = lines(&draft.types)
            .lines()
            .enumerate()
            .map(|(place, ty)| format!("{place} {ty}\n"))
            .collect::<String>();
        let (root, items, declared) = (draft.root, lines(&draft.items), lines(&draft.declared));
        format!("root {root}\n{items}types\n{types}declared\n{declared}")
    };
    let draft = accepted(&orders());
    let shown = show(&draft);
    for comment in [
        "nothing else",
        "as typed",
        "one per order",
        "always first",
        "due today",
        "Paste it",
        "Sure!",
    ] {
        assert!(orders().contains(comment) && !shown.contains(comment), "{comment}");
    }
    // A `#` in a plan or a text is no comment.
    assert!(shown.contains("then # and the price"));
    insta::assert_snapshot!("draft_orders", shown);
    insta::assert_snapshot!("draft_orders_source", draft.source());
    // A wired goal, a prelude type and the forms of conditions and arguments the first has none of.
    insta::assert_snapshot!("draft_files", show(&accepted(&corpus("accept")["files"])));
}

/// The members an object of the JSON can have by R-DRAFT-17's table: whether each can be left out, and be `null`.
type Members = BTreeMap<String, (bool, bool)>;

/// The table of R-DRAFT-17: each object, with its `kind` if it has one, and its members.
fn shapes() -> BTreeMap<String, Members> {
    let spec = std::fs::read_to_string(repo("docs/spec/compiler/23-drafting.md")).expect("the spec");
    let start = spec.find("**R-DRAFT-17**").expect("the rule");
    let table = &spec[start..start + spec[start..].find("## 5.").expect("the next section")];
    let mut found = BTreeMap::new();
    for line in table.lines().filter(|line| line.starts_with("| ")).skip(1) {
        let (object, members) = line[2..].split_once(" |").expect("two cells");
        let mut listed = Members::new();
        for member in members.trim_end_matches('|').split(", ").filter(|m| m.contains('`')) {
            let name = member.split('`').nth(1).expect("a name").to_owned();
            listed.insert(name, (member.trim().ends_with('?'), member.trim().ends_with("or null")));
        }
        match [", `kind` ", ", `t` ", ", `mark` ", ", `error` "]
            .iter()
            .find_map(|tag| object.split_once(tag))
        {
            Some((object, kinds)) => {
                for kind in kinds.split(", ") {
                    found.insert(format!("{object} {}", kind.trim_matches('`')), listed.clone());
                }
            }
            None => _ = found.insert(object.to_owned(), listed),
        }
    }
    found
}

/// Compares JSON with [`shapes`] and keeps what it met.
struct Shapes {
    table: BTreeMap<String, Members>,
    met: BTreeSet<String>,
    ops: BTreeSet<String>,
}

impl Shapes {
    /// Whether `value` has the members of the rows `rows` and no others, beside its `tag`.
    fn object(&mut self, rows: &[&str], tag: Option<&str>, value: &Json) {
        let mut members = Members::new();
        for row in rows {
            members.extend(
                self.table
                    .get(*row)
                    .unwrap_or_else(|| panic!("no row for {row}"))
                    .clone(),
            );
            self.met.insert((*row).to_owned());
        }
        let object = value.as_object().unwrap_or_else(|| panic!("{rows:?}: {value}"));
        for (name, value) in object.iter().filter(|(name, _)| Some(name.as_str()) != tag) {
            let (_, null) = members.get(name).unwrap_or_else(|| panic!("{rows:?} has no `{name}`"));
            let data = rows == ["content example"] || rows == ["edit"];
            assert!(!value.is_null() || *null || data, "{rows:?}: `{name}` is null");
        }
        for (name, (optional, _)) in &members {
            assert!(
                *optional || object.contains_key(name),
                "{rows:?} lacks `{name}`: {value}"
            );
        }
    }

    fn tagged(&mut self, what: &str, tag: &str, value: &Json) -> String {
        let kind = value[tag]
            .as_str()
            .unwrap_or_else(|| panic!("{what}: {value}"))
            .to_owned();
        self.object(&[&format!("{what} {kind}")], Some(tag), value);
        kind
    }

    fn expression(&mut self, e: &Json) {
        let kind = e["kind"].as_str().expect("a kind");
        let row = format!("expression {kind}");
        self.object(&[&row, "expression, every `kind`"], Some("kind"), e);
        self.ops.extend(e["op"].as_str().map(str::to_owned));
        for (name, value) in e.as_object().expect("an object") {
            match name.as_str() {
                "fields" => self.named(value),
                "items" | "args" => list(value).iter().for_each(|e| self.expression(e)),
                "type" | "target" => {}
                _ if value.is_object() => self.expression(value),
                _ => {}
            }
        }
    }

    fn named(&mut self, values: &Json) {
        for value in list(values) {
            self.object(&["argument or field value"], None, value);
            self.expression(&value["value"]);
        }
    }

    fn draft(&mut self, draft: &Json) {
        self.object(&["draft"], None, draft);
        for (place, ty) in list(&draft["types"]).iter().enumerate() {
            self.tagged("type", "t", ty);
            // A part comes before the whole.
            assert!(ty.get("of").is_none_or(|of| of.as_u64() < Some(place as u64)), "{ty}");
        }
        for ty in list(&draft["declared"]) {
            self.object(&["declared type"], None, ty);
            let shape = &ty["shape"];
            self.tagged("shape", "kind", shape);
            for field in shape["fields"].as_array().into_iter().flatten() {
                self.object(&["input or field"], None, field);
            }
            if let Some(condition) = shape.get("where") {
                self.expression(condition);
            }
        }
        for item in list(&draft["items"]) {
            self.object(&["item"], None, item);
            for warning in list(&item["warnings"]) {
                self.object(&["warning"], None, warning);
            }
            for mark in list(&item["marks"]) {
                self.tagged("mark", "mark", mark);
            }
            let content = &item["content"];
            match self.tagged("content", "kind", content).as_str() {
                "goal" => self.goal(content),
                "check" => self.expression(&content["condition"]),
                _ => {}
            }
        }
    }

    fn goal(&mut self, goal: &Json) {
        for input in list(&goal["inputs"]) {
            self.object(&["input or field"], None, input);
        }
        for call in list(&goal["calls"]) {
            self.object(&["call"], None, call);
            if let Some(each) = call.get("for") {
                self.object(&["`for` of a call"], None, each);
                self.expression(&each["list"]);
            }
            self.named(&call["args"]);
        }
    }
}

fn list(value: &Json) -> &[Json] {
    value.as_array().unwrap_or_else(|| panic!("a list: {value}"))
}

/// AC-DRAFT-08, P14a1 review F5: the table of R-DRAFT-17 names every member, kind and operator of the JSON, and no more.
#[test]
fn ac_draft_08_the_shape_table_is_the_code_s() {
    let mut shapes = Shapes {
        table: shapes(),
        met: BTreeSet::new(),
        ops: BTreeSet::new(),
    };
    let every_operator = "goal Pick(a: Number, on: Date, yes: Boolean) -> Number:\n    plan: \"Read \u{200b}7.\"\n    check:\n        - a + 1 - 2 * 3 / 4 > 0 and a >= 0 or a != 1 and a < 9 or a <= 9 or -a == 3\n        - not (on == \"2026-01-01\" and yes == true)\n    examples:\n        - Pick(1, \"2026-01-02\", false) == 1\n";
    let warned = "type badge = Text one of \"Gold\"\n\ngoal Pick(n: Number) -> badge:\n    plan: \"n\"\n    examples:\n        - Pick(1) == \"Gold\"\n";
    let mut replies: Vec<String> = corpus("accept").into_values().collect();
    replies.extend([reply(every_operator), reply(warned)]);
    let json = |value: &dyn Fn() -> serde_json::Result<Json>| value().expect("JSON");
    for text in replies {
        let draft = read(&text, None, Some("7\n")).expect("a draft");
        shapes.draft(&json(&|| serde_json::to_value(&draft)));
    }

    let draft = accepted(&orders());
    let edit = |edits: Json| -> BTreeMap<ItemId, Edit> { serde_json::from_value(edits).expect("edits") };
    let confirmed = ids(&["g1", "g1.check0", "g1.example0"]);
    let wrong = edit(json!({"g1.example0": {"expected": "nobody"}}));
    let done = assemble(&draft, &confirmed, &wrong, &[]).expect("assembled");
    let done = json(&|| serde_json::to_value(&done));
    shapes.object(&["assembled"], None, &done);
    assert_eq!(list(&done["diagnostics"]).len(), 1);
    for diagnostic in list(&done["diagnostics"]) {
        shapes.object(&["diagnostic", "warning"], None, diagnostic);
        for related in list(&diagnostic["related"]) {
            shapes.object(&["related"], None, related);
        }
    }
    shapes.object(
        &["edit"],
        None,
        &json(&|| serde_json::to_value(&wrong[&id("g1.example0")])),
    );
    let edits = edit(json!({
        "g1": {},
        "g1.example0": {"inputs": {"x": 1, "today": 1}, "expected": 1},
        "g9": {},
    }));
    let errors = assemble(&draft, &ids(&["g0", "g1", "g1.example0"]), &edits, &[]).expect_err("errors");
    for error in errors.iter().chain([&AssembleError::Internal]) {
        let error = json(&|| serde_json::to_value(error));
        if shapes.tagged("error", "error", &error) == "value" {
            shapes.object(&["problem of a value"], None, &error["problem"]);
        }
    }
    // A-M8: what asking gives a host.
    shapes.object(&["excerpt"], None, &json(&|| serde_json::to_value(excerpt("a\n"))));
    for error in [ExcerptError::TooManyLines, ExcerptError::TooLong] {
        shapes.tagged("error", "error", &json(&|| serde_json::to_value(error)));
    }
    for error in [
        PromptError::BlankDescription,
        PromptError::LongDescription,
        PromptError::LongPrompt,
    ] {
        shapes.tagged("error", "error", &json(&|| serde_json::to_value(error)));
    }
    for (name, reason) in [("budget", "rule"), ("code-type", "code")] {
        let refusal = json(&|| serde_json::to_value(refused(&corpus("reject")[name])[0]));
        assert!(refusal.get(reason).is_some(), "{refusal}");
        // The table names both reasons in one member: `code` or `rule`.
        let mut refusal = refusal;
        let object = refusal.as_object_mut().expect("an object");
        let given = object.remove(reason).expect("the reason");
        object.insert("code".to_owned(), given);
        shapes.object(&["refusal"], None, &refusal);
    }

    assert_eq!(shapes.met, shapes.table.keys().cloned().collect());
    let spec = std::fs::read_to_string(repo("docs/spec/compiler/23-drafting.md")).expect("the spec");
    let ops = spec
        .lines()
        .find(|l| l.starts_with("- Unary `op`:"))
        .expect("the operators");
    let ops = ops.split('`').skip(3).step_by(2).filter(|op| *op != "op");
    assert_eq!(shapes.ops, ops.map(str::to_owned).collect());
}

/// AC-DRAFT-08, P14a1 review F6: a number keeps every digit in the JSON text of an item, and from an edit's text into the
/// source.
#[test]
fn ac_draft_08_numbers_keep_their_digits() {
    let (drafted, edited) = ("0.1234567890123456789012345678", "0.8765432109876543210987654321");
    let draft = accepted(&reply(&DOUBLE.replace("Double(2)", &format!("Double({drafted})"))));
    let shown = serde_json::to_string(&draft).expect("JSON");
    assert!(shown.contains(&format!("\"inputs\":{{\"n\":{drafted}}}")), "{shown}");
    let edits = format!("{{\"g0.example0\": {{\"inputs\": {{\"n\": {edited}}}, \"expected\": {edited}}}}}");
    let edits = serde_json::from_str(&edits).expect("edits");
    let source = assemble(&draft, &all(&draft), &edits, &[]).expect("assembled").source;
    assert!(
        source.contains(&format!("- Double({edited}) == {edited}\n")),
        "{source}"
    );
}

/// AC-DRAFT-09.
#[test]
fn ac_draft_09_ids_come_from_places_and_goals_follow_the_ones_they_call() {
    let listed = |draft: &Draft| draft.items.iter().map(|i| i.id.to_string()).collect::<Vec<_>>();
    let draft = accepted(&orders());
    let expected = [
        "g1",
        "g1.check0",
        "g1.check1",
        "g1.example0",
        "g1.example1",
        "g1.example2",
        "g2",
        "g2.check0",
        "g2.example0",
        "g2.example1",
        "g0",
        "g0.check0",
        "g0.check1",
        "g0.example0",
    ];
    assert_eq!(listed(&draft), expected);
    assert_eq!(draft.root, id("g0"));
    let Content::Goal(main) = &item(&draft, "g0").content else {
        panic!("a goal")
    };
    assert_eq!(main.after, [id("g1"), id("g2")]);

    let reworded = orders()
        .replace("OrderLine", "Renamed")
        .replace("Mara", "Zoe")
        .replace("Add start", "Sum up start")
        .replace("lines", "rows");
    assert_eq!(listed(&accepted(&reworded)), expected);

    for wrong in [
        "",
        "g",
        "g01",
        "g+1",
        "g0.",
        "g0.check",
        "g0.check01",
        "g0.plan0",
        "0",
        "g0.check1 ",
        "G0",
    ] {
        assert!(wrong.parse::<ItemId>().is_err(), "{wrong}");
    }
    let json = json!({"g0": {}, "g10.example3": {}});
    let edits: BTreeMap<ItemId, Edit> = serde_json::from_value(json.clone()).expect("ids as keys");
    assert_eq!(
        serde_json::to_value(edits.keys().collect::<Vec<_>>()).expect("JSON"),
        json!(["g0", "g10.example3"])
    );
}

/// AC-DRAFT-10.
#[test]
fn ac_draft_10_a_copied_sample_line_and_hidden_characters_are_marked() {
    let sample = "name,score\r\nAna Li,42\r\n\r\n   \r\n{\"city\": \"Rīga\"}\r\n7\r\nHe said \"hi\"\r\n";
    let marks = |plan: &str, input: &str| {
        let text = format!(
            "goal Read(text: Text) -> Number:\n    plan: {plan}\n    check:\n        - result >= 0\n    examples:\n        - Read({input}) == 1\n"
        );
        let draft = read(&reply(&text), None, Some(sample)).expect("a draft");
        assert!(item(&draft, "g0.check0").marks.is_empty());
        (
            item(&draft, "g0").marks.clone(),
            item(&draft, "g0.example0").marks.clone(),
        )
    };
    let lines = |lines: &[usize]| vec![Mark::SampleLines { lines: lines.to_vec() }];
    let none: Vec<Mark> = Vec::new();
    assert_eq!(marks("\"Read it.\"", "\"Bo,3\""), (none.clone(), none.clone()));
    // In a plan, one line or a block, and in a value of several lines.
    assert_eq!(marks("\"Such as Ana Li,42.\"", "\"\""), (lines(&[2]), none.clone()));
    assert_eq!(
        marks("|\n        Such as\n        Ana Li,42", "\"\""),
        (lines(&[2]), none.clone())
    );
    assert_eq!(
        marks("\"Read.\"", "\"name,score\\nBo,3\\nAna Li,42\\n\""),
        (none.clone(), lines(&[1, 2]))
    );
    // Escaped once in the literal, and once more in JSON inside it.
    assert_eq!(
        marks("\"Read.\"", "\"x\\n{\\\"city\\\": \\\"Rīga\\\"}\""),
        (none.clone(), lines(&[5]))
    );
    assert_eq!(
        marks("\"Read.\"", "\"{\\\"a\\\": [\\\"He said \\\\\\\"hi\\\\\\\"\\\"]}\""),
        (none.clone(), lines(&[7]))
    );
    // Not inside a longer word or number.
    assert_eq!(
        marks("\"Read 47 or 71.\"", "\"Ana Li,421\""),
        (none.clone(), none.clone())
    );
    assert_eq!(marks("\"Read 77 7.\"", "\"xAna Li,42\""), (lines(&[6]), none.clone()));
    // P14a1 review F4: `_`, and `.` between digits, join too, and a line of signs alone says nothing.
    let sample = "42\nsnake\n[\n(\n---\n_\n\u{1f600}\nв\n";
    let marked = |plan: &str| {
        let text = reply(&DOUBLE.replace("Double n.", plan));
        let draft = read(&text, None, Some(sample)).expect("a draft");
        assert!(item(&draft, "g0.example0").marks.is_empty(), "{plan}");
        item(&draft, "g0").marks.clone()
    };
    for plan in [
        "42.5",
        "0.42",
        "1.42.5",
        "snake_case",
        "a_snake",
        "_snake",
        "[(--- _ \u{1f600}",
        "вы",
    ] {
        assert_eq!(marked(plan), none, "{plan}");
    }
    for (plan, line) in [
        ("It is 42.", 1),
        ("42.5 or 42", 1),
        (".42", 1),
        ("a.42", 1),
        ("snake.", 2),
        ("(snake)", 2),
        ("в", 8),
    ] {
        assert_eq!(marked(plan), lines(&[line]), "{plan}");
    }
    // P14a1 review: a combining mark belongs to the letter before it.
    for (line, longer) in [("हिन", "हिन्दी"), ("क", "क\u{94d}"), ("cafe", "cafe\u{301}")] {
        let text = reply(&DOUBLE.replace("Double n.", longer));
        let draft = read(&text, None, Some(line)).expect("a draft");
        assert!(item(&draft, "g0").marks.is_empty(), "{longer}");
        let text = reply(&DOUBLE.replace("Double n.", line));
        let draft = read(&text, None, Some(line)).expect("a draft");
        assert_eq!(item(&draft, "g0").marks, lines(&[1]), "{line}");
    }
    // Without a sample there is nothing to copy.
    let draft = accepted(&reply(&DOUBLE.replace("Double n.", "Ana Li,42")));
    assert!(draft.items.iter().all(|i| i.marks.is_empty()));

    let hidden = vec![Mark::HiddenCharacters];
    assert_eq!(
        marks("\"Read\u{200b} it.\"", "\"a\\u{200B}b\""),
        (hidden.clone(), hidden.clone())
    );
    assert_eq!(
        marks("|\n        One\u{2060}\n        two", "\"tag\u{e0041}\""),
        (hidden.clone(), hidden)
    );
    let text = reply(&DOUBLE.replace("Double n.", "Double \u{202e}n."));
    let bidi = accepted(&text);
    let goal = item(&bidi, "g0");
    assert_eq!(goal.marks, none);
    assert_eq!(
        goal.warnings.iter().map(|w| w.code).collect::<Vec<_>>(),
        [Code::LintWarning]
    );
}

/// AC-DRAFT-12.
#[test]
fn ac_draft_12_assembling_everything_means_the_same() {
    for (name, reply) in corpus("accept") {
        let draft = accepted(&reply);
        let start = reply.find(HEADER).expect("the header");
        let end = reply[start..].find("```").map_or(reply.len(), |end| start + end);
        let drafted = program(&reply[start..end]);
        let whole = assemble(&draft, &all(&draft), &BTreeMap::new(), &[]).expect("assembled");
        assert_eq!(whole.source, draft.source());
        assert!(whole.diagnostics.is_empty(), "{name}: {:?}", whole.diagnostics);
        let again = program(&whole.source);
        assert_eq!(drafted.goals.len(), again.goals.len());
        for goal in (0..drafted.goals.len()).map(GoalId) {
            assert_eq!(contract_key(&drafted, goal), contract_key(&again, goal), "{name}");
        }
        // Reading what was written changes nothing more.
        assert_eq!(accepted(&whole.source).source(), whole.source);
    }

    let draft = accepted(&orders());
    let names = ["g2", "g1.check1", "g1", "g2.example1"];
    let mut turned = names;
    turned.reverse();
    let some = assembled(&draft, &names);
    assert_eq!(some, assembled(&draft, &turned));
    assert!(some.diagnostics.is_empty(), "{:?}", some.diagnostics);
    insta::assert_snapshot!("draft_orders_some", some.source);
    // Types come with the first goal that needs them.
    let types = |confirmed: &[&str]| {
        let source = assembled(&draft, confirmed).source;
        let names = source
            .lines()
            .filter_map(|l| l.strip_prefix("type ")?.split([' ', ':']).next().map(str::to_owned));
        names.collect::<Vec<_>>()
    };
    assert_eq!(types(&["g1"]), ["Status", "Price", "Order"]);
    assert_eq!(types(&["g1", "g2"]), ["Status", "Price", "Order", "Range"]);
    assert_eq!(
        types(&["g0", "g1", "g2"]),
        ["Status", "Price", "Order", "Range", "Report"]
    );
}

/// AC-DRAFT-12, R-DRAFT-09: the plans a block can't hold, and the ones where rewriting could lose something.
#[test]
fn ac_draft_12_plans_survive_being_written_again() {
    for plan in [
        "\"  spaced  \"",
        "\"one\\ntwo\"",
        "\"one\\n\\n    two\\n\"",
        "\"\\n leading\"",
        "\"tab\\there \\\\ and \\\"quotes\\\"\"",
        "\"one \\ntwo\"",
        "\"\\tone\\ntwo\"",
        "\"one\\u{d}\\ntwo\"",
        "\"one\\u{2028}\\ntwo\"",
        "\"language: velme/0.5\\n```\"",
        "|\n        # no comment\n        \"unclosed\n\n          deeper\n        - item",
        "|\n                far\n                 in\n",
        "|   # a comment\n        a\ttab",
    ] {
        let text = reply(&DOUBLE.replace("\"Double n.\"", plan));
        let plan_of = |source: &str| program(source).goals[0].plan.clone();
        let body = &text[text.find(HEADER).unwrap()..text.rfind("```").unwrap()];
        assert_eq!(plan_of(accepted(&text).source()), plan_of(body), "{plan}");
    }
}

/// AC-DRAFT-13.
#[test]
fn ac_draft_13_what_cannot_be_assembled_is_reported_by_item() {
    let draft = accepted(&orders());
    let edits: BTreeMap<ItemId, Edit> = serde_json::from_value(json!({
        "g1": {},
        "g1.check0": {"expected": true},
        "g1.example9": {},
        "g1.example1": {},
        "g2.example0": {"inputs": {"start": "1", "stop": 2}, "expected": null},
        "g1.example0": {"inputs": {"order": {"customer": "A", "price": -1, "status": "open", "due": null}}},
    }))
    .expect("edits");
    let confirmed = ids(&["g0", "g1", "g1.example0", "g2.example0", "g3", "g1.check7"]);
    let errors = assemble(&draft, &confirmed, &edits, &[]).expect_err("errors");
    let shown: Vec<String> = errors.iter().map(ToString::to_string).collect();
    assert_eq!(
        shown,
        [
            "g0 needs g2 to be confirmed first",
            "the draft has no item g1.check7",
            "g2.example0 needs g2 to be confirmed first",
            "the draft has no item g3",
            "g1 isn't a confirmed example",
            "g1.check0 isn't a confirmed example",
            "g1.example0, input `order`: VL0204: this value isn't a `Price`: it must be at least 0",
            "g1.example1 isn't a confirmed example",
            "the draft has no item g1.example9",
            "g2.example0 has no input `stop`",
            "g2.example0, input `start`: VL0902: this value isn't Number",
            "g2.example0, expected value: VL0902: this value isn't Number",
        ]
    );
    let AssembleError::Value { problem, .. } = &errors[6] else {
        panic!("a value")
    };
    assert_eq!(serde_json::to_value(&problem.path).expect("JSON"), json!(["price"]));
}

fn added(examples: Json) -> Vec<Added> {
    serde_json::from_value(examples).expect("added examples")
}

/// AC-DRAFT-23. The examples come last, in the order given, so a locked goal extends its contract by them alone and a
/// build only rechecks it (R-ART-31).
#[test]
fn ac_draft_23_added_examples_are_written_last_and_extend_the_contract() {
    let body = format!(
        "{}\ngoal Main(n: Number) -> Number:\n    call:\n        result = Double(n)\n    examples:\n        - Main(3) == 6\n",
        DOUBLE.replace("== 4\n", "== 4\n        - Double(5) == 10\n")
    );
    let draft = accepted(&reply(&body));
    let before = assembled(&draft, &["g0", "g0.example0", "g1", "g1.example0"]);
    let extra = added(json!([
        {"goal": "g1", "inputs": {"n": 4}, "expected": 8},
        {"goal": "g0", "inputs": {"n": 0.5}, "expected": 1},
        {"goal": "g1", "inputs": {"n": 0}, "expected": 0},
    ]));
    let confirmed = ids(&["g0", "g0.example0", "g1", "g1.example0"]);
    let after = assemble(&draft, &confirmed, &BTreeMap::new(), &extra).expect("assembled");
    assert_eq!(after.diagnostics, []);
    assert_eq!(
        after.source,
        before
            .source
            .replace("Double(2) == 4\n", "Double(2) == 4\n        - Double(0.5) == 1\n")
            .replace(
                "Main(3) == 6\n",
                "Main(3) == 6\n        - Main(4) == 8\n        - Main(0) == 0\n"
            )
    );
    let (old, new) = (program(&before.source), program(&after.source));
    for goal in [GoalId(0), GoalId(1)] {
        let older = contract_key(&old, goal).expect("key");
        assert_ne!(contract_key(&new, goal).expect("key"), older);
        assert!(extends_contract(&new, goal, older).expect("a goal"), "{goal:?}");
    }
    // A goal without a confirmed example gets its list from the added one.
    let first = added(json!([{"goal": "g0", "inputs": {"n": 1}, "expected": 2}]));
    let only = assemble(&draft, &ids(&["g0"]), &BTreeMap::new(), &first).expect("assembled");
    assert!(
        only.source.ends_with("    examples:\n        - Double(1) == 2\n"),
        "{}",
        only.source
    );
}

/// AC-DRAFT-23.
#[test]
fn ac_draft_23_a_diagnostic_names_the_added_example() {
    let draft = accepted(&reply(DOUBLE));
    let extra = added(json!([
        {"goal": "g0", "inputs": {"n": 3}, "expected": 6},
        {"goal": "g0", "inputs": {"n": 2}, "expected": 5},
    ]));
    let done = assemble(&draft, &all(&draft), &BTreeMap::new(), &extra).expect("assembled");
    assert_eq!(done.diagnostics[0].item, Some(id("g0.added1")));
    assert_eq!(related(&done.diagnostics[0])[0].0, Some(id("g0.example0")));
}

/// AC-DRAFT-23.
#[test]
fn ac_draft_23_every_mistake_in_an_added_example_is_reported() {
    let draft = accepted(&orders());
    let extra = added(json!([
        {"goal": "g9", "inputs": {}, "expected": 1},
        {"goal": "g1.example0", "inputs": {}, "expected": 1},
        {"goal": "g1", "inputs": {"order": {"customer": "A", "price": -1, "status": "open", "due": null}}, "expected": 1},
        {"goal": "g2", "inputs": {"stop": 2}, "expected": null},
    ]));
    let errors = assemble(&draft, &ids(&["g1", "g1.added0"]), &BTreeMap::new(), &extra).expect_err("errors");
    let shown: Vec<String> = errors.iter().map(ToString::to_string).collect();
    assert_eq!(
        shown,
        [
            "the draft has no item g1.added0",
            "the draft has no item g9",
            "the draft has no item g1.example0",
            "g1.added0, input `order`: VL0204: this value isn't a `Price`: it must be at least 0",
            "g1.added0, expected value: VL0902: this value isn't Text",
            "g1.added0 has no value for the input `today`",
            "g2.added0 needs g2 to be confirmed first",
            "g2.added0 has no input `stop`",
            "g2.added0, expected value: VL0902: this value isn't Number",
            "g2.added0 has no value for the input `orders`",
            "g2.added0 has no value for the input `range`",
            "g2.added0 has no value for the input `start`",
        ]
    );
}

/// AC-DRAFT-14.
#[test]
fn ac_draft_14_an_edited_answer_is_written_and_checked() {
    let draft = accepted(&orders());
    let edit = |edits: Json, confirmed: &[&str]| {
        let edits = serde_json::from_value(edits).expect("edits");
        assemble(&draft, &ids(confirmed), &edits, &[]).expect("assembled")
    };
    // The drafted text of what isn't edited stays; `null` is a value.
    let order = json!({"customer": "Zoe\n", "price": 0.10, "status": "open", "due": null});
    let some = ["g1", "g1.check0", "g1.check1", "g1.example0", "g1.example1"];
    let edited = edit(
        json!({"g1.example0": {"inputs": {"order": order}, "expected": "Zoe\n # 0.1"}}),
        &some,
    );
    assert!(edited.diagnostics.is_empty(), "{:?}", edited.diagnostics);
    assert!(edited.source.contains(
        "- OrderLine(Order(customer: \"Zoe\\n\", price: 0.1, status: \"open\", due: nothing), \"2026-03-20\") == \"Zoe\\n # 0.1\"\n"
    ), "{}", edited.source);

    // The wrong answer contradicts the first check, by both ids and with the reason.
    let wrong = edit(json!({"g1.example1": {"expected": "nobody"}}), &some);
    let about: Vec<_> = wrong
        .diagnostics
        .iter()
        .map(|d| (d.finding.code, d.item, related(d)))
        .collect();
    assert_eq!(
        about,
        [(
            Code::ExampleContradictsCheck,
            Some(id("g1.example1")),
            vec![(Some(id("g1.check0")), "This check is false for the example.")]
        )]
    );
    // Two examples that now ask the same and answer differently.
    let draft_of_two = accepted(&reply(&DOUBLE.replace("== 4", "== 4\n        - Double(3) == 6")));
    let edits = serde_json::from_value(json!({"g0.example0": {"inputs": {"n": 3}}})).expect("edits");
    let twice = assemble(&draft_of_two, &all(&draft_of_two), &edits, &[]).expect("assembled");
    let about: Vec<_> = twice
        .diagnostics
        .iter()
        .map(|d| (d.finding.code, d.item, related(d)))
        .collect();
    assert_eq!(
        about,
        [(
            Code::ExampleContradictsCheck,
            Some(id("g0.example1")),
            vec![(Some(id("g0.example0")), "These inputs have a different answer here.")]
        )]
    );

    // P14a1 review F2: why the check couldn't pass is kept, and so are a diagnostic's notes.
    let text = DOUBLE.replace("    examples", "    check:\n        - result / n == 2\n    examples");
    let divided = accepted(&reply(&text));
    let edits = serde_json::from_value(json!({"g0.example0": {"inputs": {"n": 0}}})).expect("edits");
    let divided = assemble(&divided, &all(&divided), &edits, &[]).expect("assembled");
    let [failed] = &divided.diagnostics[..] else {
        panic!("{:?}", divided.diagnostics)
    };
    let [(Some(check), message)] = related(failed)[..] else {
        panic!("{failed:?}")
    };
    assert_eq!(check, id("g0.check0"));
    assert!(message.starts_with("This check failed for the example: "), "{message}");
    let noted = Diagnostic::new(Code::ExampleContradictsCheck, Span::default(), "m").with_note("cause: x");
    assert_eq!(Finding::from(&noted).notes, ["cause: x"]);

    // P14a1 review F3: a goal with calls isn't compared (R-CHK-17), as in `velme check`, and its `calls` tell a host so.
    let lines = json!({"lines": ["nobody's"], "total": 0});
    let mut confirmed = vec!["g0", "g0.check0", "g0.example0", "g2"];
    confirmed.extend(some);
    let unseen = edit(json!({"g0.example0": {"expected": lines}}), &confirmed);
    assert!(unseen.source.contains("lines: [\"nobody's\"]"), "{}", unseen.source);
    assert!(unseen.diagnostics.is_empty(), "{:?}", unseen.diagnostics);
    let compared = |name: &str| match &item(&draft, name).content {
        Content::Goal(goal) => goal.calls.is_empty(),
        _ => panic!("a goal"),
    };
    assert_eq!(["g0", "g1", "g2"].map(compared), [false, true, true]);

    // An optional answer edited to `nothing`, from JSON and back.
    let text = "goal Find(n: Number) -> Number?:\n    plan: \"n\"\n    examples:\n        - Find(1) == 1\n";
    let find = accepted(&reply(text));
    let edits: BTreeMap<ItemId, Edit> =
        serde_json::from_value(json!({"g0.example0": {"expected": null}})).expect("edits");
    assert_eq!(
        serde_json::to_value(&edits).expect("JSON")["g0.example0"]["expected"],
        Json::Null
    );
    let nothing = assemble(&find, &all(&find), &edits, &[]).expect("assembled").source;
    assert!(nothing.ends_with("- Find(1) == nothing\n"), "{nothing}");
    let kept = serde_json::from_value(json!({"g0.example0": {}})).expect("edits");
    assert!(
        assemble(&find, &all(&find), &kept, &[])
            .expect("assembled")
            .source
            .ends_with("- Find(1) == 1\n")
    );

    // Without an example the goal is valid source, only not ready to build; and nothing at all is the header.
    let bare = edit(json!({}), &["g1"]);
    assert!(
        bare.diagnostics.is_empty() && !bare.source.contains("examples:"),
        "{bare:?}"
    );
    assert_eq!(edit(json!({}), &[]).source, format!("{HEADER}\n"));
}

/// AC-DRAFT-15.
#[test]
fn ac_draft_15_a_fixed_signature_must_match() {
    const TYPES: &str = "type Age = Number where value >= 0\n\ntype Row:\n    name: Text\n    age: Age\n";
    const GOAL: &str = "goal Oldest(rows: List<Row>, today: Date) -> Text:";
    let wanted = FixedSignature::parse(&format!("# asked for\n{TYPES}\n{GOAL}\n")).expect("a signature");
    let body = "\n    plan: \"The oldest.\"\n    examples:\n        - Oldest([Row(name: \"A\", age: 3)], \"2026-01-01\") == \"A\"\n";
    let good = format!("{TYPES}\n{GOAL}{body}");
    let found = |text: &str| read(&reply(text), Some(&wanted), None).map_err(|refusals| rules(&refusals));
    found(&good).expect("it matches");
    let spaced = good
        .replace("Age = Number", "Age  =  Number")
        .replace("name: Text\n", "name: Text  # full\n\n");
    found(&spaced).expect("spacing and comments don't count");
    // A helper goal and a type of its own are free.
    let helped = good.replace(
        "    plan: \"The oldest.\"",
        "    call:\n        x = Help(\"a\")\n    plan: \"The oldest.\"",
    ) + "\ntype Word = Text where value.length < 9\n\ngoal Help(w: Word) -> Text:\n    plan: \"w\"\n    examples:\n        - Help(\"a\") == \"a\"\n";
    found(&helped).expect("a helper is free");

    let rule = DraftRule::Signature;
    let changed = |from: &str, to: &str| {
        let text = good.replace(from, to);
        assert_ne!(text, good, "{from}");
        found(&text).expect_err("a difference")
    };
    let goal = 12;
    assert_eq!(changed("Oldest(", "Eldest("), [(rule, goal, 6)]);
    assert_eq!(changed("rows: List", "row: List"), [(rule, goal, 6)]);
    assert_eq!(
        changed("rows: List<Row>, today: Date", "rows: List<Row>, today: Text"),
        [(rule, goal, 6)]
    );
    assert_eq!(changed("-> Text", "-> Text?"), [(rule, goal, 6)]);
    assert_eq!(changed("value >= 0", "value >= 1"), [(rule, 6, 1), (rule, goal, 6)]);
    let extra = good
        .replace("    age: Age\n", "    age: Age\n    x: Number\n")
        .replace("age: 3", "age: 3, x: 1");
    assert_eq!(
        found(&extra).expect_err("a field more"),
        [(rule, 8, 1), (rule, goal + 1, 6)]
    );
    let order = good
        .replace("rows: List<Row>, today: Date", "today: Date, rows: List<Row>")
        .replace(
            "Oldest([Row(name: \"A\", age: 3)], \"2026-01-01\")",
            "Oldest(\"2026-01-01\", [Row(name: \"A\", age: 3)])",
        );
    assert_eq!(found(&order).expect_err("another order"), [(rule, goal, 6)]);

    // A type of the signature that its goal line doesn't reach is asked for all the same.
    let wanted = FixedSignature::parse(&format!("type Extra:\n    x: Number\n\n{TYPES}\n{GOAL}")).expect("a signature");
    let without = read(&reply(&good), Some(&wanted), None).expect_err("a type is missing");
    assert_eq!(rules(&without), [(rule, goal, 6)]);

    let signature = |types: usize, field: usize| {
        let field = "x".repeat(field);
        let types = (0..types).map(|i| format!("type T{i}:\n    {field}: Number\n"));
        types.collect::<String>() + "goal G(a: T0) -> Text:"
    };
    FixedSignature::parse(&signature(MAX_TYPES, MAX_NAME)).expect("a signature at the limits");
    let (over_types, long_field) = (signature(MAX_TYPES + 1, 1), signature(1, MAX_NAME + 1));
    let long_goal = format!("goal {}(a: Text) -> Text:", "G".repeat(MAX_NAME + 1));
    for (wrong, line) in [
        ("type A:\n    x: Missing\n\ngoal G(a: A) -> Text:", 2),
        ("goal G(a: Text) -> Text:\n    effects clock", 0),
        ("goal G(a: Text) -> Text:\n    budget calls=10000", 0),
        // P14a1 review F9: no draft could keep these and the limits.
        (over_types.as_str(), 25),
        (long_field.as_str(), 2),
        (long_goal.as_str(), 1),
        (
            "goal G(a: Text) -> Text:\n    call:\n        result = H(a)\n\ngoal H(a: Text) -> Text:",
            0,
        ),
        ("type A:\n    x: Text\n", 0),
        ("", 0),
    ] {
        let errors = FixedSignature::parse(wrong).expect_err("not a signature");
        if line > 0 {
            let at = errors[0].span.start;
            assert_eq!(wrong[..at].matches('\n').count() + 1, line, "{errors:?}");
        }
    }
}

/// AC-DRAFT-16. On the stack `velme check` has.
#[test]
fn ac_draft_16_a_hostile_reply_ends_in_refusals() {
    let fill = |unit: &str| unit.repeat((MAX_REPLY - 400) / unit.len());
    let numbered = |unit: &dyn Fn(usize) -> String| {
        let mut text = String::new();
        for i in 0.. {
            let next = unit(i);
            if text.len() + next.len() > MAX_REPLY - 400 {
                return text;
            }
            text += &next;
        }
        text
    };
    let goal = |check: String| DOUBLE.replace("    examples", &format!("    check:\n        - {check}\n    examples"));
    // Valid but for the number of types, so that the rules see it too. A quarter of the size: analysis takes 10 s on the
    // longest chain in a debug build.
    let chain = (0..1500)
        .map(|i| format!("type T{i}:\n    x: T{}?\n", i + 1))
        .collect::<String>()
        + "type T1500:\n    x: Number\ngoal G(t: T0) -> Number:\n    plan: \"t\"\n    examples:\n        - G(T0(x: nothing)) == 1\n";
    let hostile = [
        fill("("),
        fill("["),
        fill("```\n"),
        fill("language: velme/0.4\n"),
        goal(fill("(")),
        goal(fill("not ")),
        goal(format!("n{}", fill(" + n"))),
        goal(format!("n{}", fill(".x"))),
        DOUBLE.replace(
            "Double(2)",
            &format!("Double({}2{})", "[".repeat(60_000), "]".repeat(60_000)),
        ),
        DOUBLE.replace("n: Number", &format!("n: {}Number", fill("List<"))),
        numbered(&|i| format!("goal G{i}(n: Number) -> Number:\n    plan: \"n\"\n")),
        numbered(&|i| {
            format!(
                "goal G{i}(n: Number) -> Number:\n    call:\n        result = G{}(n)\n",
                i + 1
            )
        }),
        numbered(&|i| format!("type T{i}:\n    x: Number\n")),
        fill("\u{202e}"),
        fill("\"\\u{0}"),
        format!("goal G(n: Number) -> Number:\n    plan: |\n{}", fill("        x\n")),
    ];
    let work = move || {
        for text in &hostile {
            for reply in [reply(text), text.clone()] {
                assert!(reply.len() <= MAX_REPLY);
                assert!(!refused(&reply).is_empty());
            }
        }
        assert_eq!(rules(&refused(&reply(&chain))), [(DraftRule::TooManyTypes, 30, 1)]);

        // P14a1 review F1: a name used thousands of times. 66 KB gave 40 MB of items.
        let values = |n: usize| format!("[v{}].length > 0", ", v".repeat(n));
        let long = "N".repeat(30_000);
        let named = format!(
            "type {long}:\n    x: Number\n\ngoal G(v: List<{long}>) -> Number:\n    plan: \"v\"\n    check:\n        - {}\n    examples:\n        - G([]) == 1\n",
            values(2_000)
        );
        assert_eq!(rules(&refused(&reply(&named))), [(DraftRule::LongName, 6, 1)]);
        // Within the rules, as deep and as large as they allow.
        let deep = goal(format!("(result{}) == result", "\n + 0".repeat(250)));
        assert!(serde_json::to_string(&accepted(&reply(&deep))).expect("JSON").len() > 20_000);
        let long = DOUBLE.replace("Double n.", &fill("x")[..100_000]);
        accepted(&reply(&long));
    };
    let stack = 64 * 1024 * 1024;
    let worker = std::thread::Builder::new()
        .stack_size(stack)
        .spawn(work)
        .expect("a thread");
    worker.join().expect("no reply overflows or panics");
}

/// AC-DRAFT-16, P14a1 review F9: the JSON of an accepted draft grows with the reply and not with its types, however long
/// their names, however deep they nest and however many goals reach them. It was 8, 23, 39 and 232 MB for these at 120 KB.
#[test]
fn ac_draft_16_the_items_stay_small() {
    let name = "N".repeat(MAX_NAME);
    let listed = |uses: usize| format!("[v{}].length > 0", ",v".repeat(uses));
    let checked = |ty: &str| {
        let listed = listed(62_000);
        format!(
            "type {name}:\n    x: Number\n\ngoal G(v: {ty}) -> Number:\n    plan: \"v\"\n    check:\n        - {listed}\n    examples:\n        - G([]) == 1\n"
        )
    };
    // A type's condition, with three goals that reach it. Its first half is always true, so that the domain passes don't
    // evaluate the long half: that alone takes 15 s in a debug build.
    let goal = |name: &str, call: &str| {
        format!(
            "goal {name}(w: List<W>) -> Number:\n{call}    plan: \"w\"\n    examples:\n        - {name}([]) == 1\n\n"
        )
    };
    let shared = |ty: &str, uses: usize| {
        let listed = listed(uses);
        format!(
            "type {name}:\n    x: Number\n\ntype W where value.f.length >= 0 or (every v in value.f has {listed}):\n    f: List<{ty}>\n\n{}{}{}",
            goal("A", "    call:\n        b = B(w)\n"),
            goal("B", "    call:\n        c = C(w)\n"),
            goal("C", ""),
        )
    };
    let nested = |close: &str| format!("{}{name}{}", "List<".repeat(29), close.repeat(29));
    let replies = [
        checked(&format!("List<{name}>")),
        shared(&name, 62_000),
        checked(&nested(">")),
        // A quarter of the size: `velme check` and the contract keys take 20 s on the whole in a debug build.
        shared(&nested(">?"), 15_500),
    ];
    std::thread::scope(|threads| {
        for text in &replies {
            threads.spawn(move || {
                let reply = reply(text);
                let size = serde_json::to_string(&accepted(&reply)).expect("JSON").len();
                // At most 3 MiB for the largest reply.
                assert!((10..24).contains(&(size / reply.len())), "{size} for {}", reply.len());
            });
        }
    });
}

/// The declarations and names the generated types use.
const TYPES: &str = "type Level = Text one of \"low\", \"very high\", \"a \\\"b\\\" \\\\ \\u{0}\"\n\ntype Age = Number where value >= 0 and value <= 150 and value is whole\n\ntype Inner:\n    n: Number\n    t: Text?\n\ntype Span where value.low <= value.high:\n    low: Number\n    high: Number\n    inner: List<Inner>\n";

fn number() -> impl Strategy<Value = Json> {
    let digits = (any::<bool>(), "[1-9][0-9]{0,12}|0", "([0-9]{0,14}[1-9])?");
    digits.prop_map(|(negative, whole, fraction)| {
        let point = if fraction.is_empty() { "" } else { "." };
        let zero = whole == "0" && fraction.is_empty();
        let sign = if negative && !zero { "-" } else { "" };
        serde_json::from_str(&format!("{sign}{whole}{point}{fraction}")).expect("a number")
    })
}

fn text() -> impl Strategy<Value = Json> {
    let special = prop::sample::select(vec![
        '"',
        '\\',
        '\n',
        '\r',
        '\t',
        '\0',
        '\u{7f}',
        '\u{85}',
        '\u{200b}',
        '\u{202e}',
        '\u{2028}',
        '\u{feff}',
        '#',
        '{',
        '}',
        'ž',
        '日',
        '\u{1f600}',
        '\u{e0041}',
        '`',
    ]);
    prop::collection::vec(prop_oneof![special, any::<char>()], 0..12)
        .prop_map(|chars| Json::String(chars.into_iter().collect()))
}

/// A type as Velme writes it, and values of it as JSON.
fn typed() -> impl Strategy<Value = (String, Json)> {
    let optional = |inner: BoxedStrategy<Json>| prop_oneof![1 => Just(Json::Null), 3 => inner].boxed();
    let inner = (number(), optional(text().boxed()))
        .prop_map(|(n, t)| json!({"n": n, "t": t}))
        .boxed();
    let span = (number(), prop::collection::vec(inner.clone(), 0..3))
        .prop_map(|(n, inner)| json!({"low": n, "high": n, "inner": inner}));
    let date = (1i32..=9999, 1u32..=12, 1u32..=28).prop_map(|(y, m, d)| json!(format!("{y:04}-{m:02}-{d:02}")));
    let bases: Vec<(&str, BoxedStrategy<Json>)> = vec![
        ("Number", number().boxed()),
        ("Text", text().boxed()),
        ("Date", date.boxed()),
        ("Boolean", any::<bool>().prop_map(Json::Bool).boxed()),
        (
            "Level",
            prop::sample::select(vec![json!("low"), json!("very high"), json!("a \"b\" \\ \0")]).boxed(),
        ),
        ("Age", (0u32..=150).prop_map(|n| json!(n)).boxed()),
        ("Inner", inner),
        ("Span", span.boxed()),
    ];
    (0..bases.len(), 0..6usize).prop_flat_map(move |(base, shape)| {
        let (name, value) = bases[base].clone();
        let list = |of: BoxedStrategy<Json>| prop::collection::vec(of, 0..4).prop_map(Json::Array).boxed();
        let (ty, value) = match shape {
            0 => (name.to_owned(), value),
            1 => (format!("{name}?"), optional(value)),
            2 => (format!("List<{name}>"), list(value)),
            3 => (format!("List<{name}?>"), list(optional(value))),
            4 => (format!("List<{name}>?"), optional(list(value))),
            _ => (format!("List<List<{name}>>"), list(list(value))),
        };
        value.prop_map(move |value| (ty.clone(), value))
    })
}

/// The program whose goal takes and gives a `ty`, with an example of `literal`.
fn echo(ty: &str, literal: &str) -> String {
    format!(
        "{HEADER}\n\n{TYPES}\ngoal Echo(v: {ty}) -> {ty}:\n    plan: \"Give v back.\"\n    examples:\n        - Echo({literal}) == {literal}\n"
    )
}

/// `value`, a JSON value of `ty`, written as a literal of it.
fn literal(ty: &str, value: &Json) -> Result<String, velme_synth::draft::LiteralError> {
    let source = echo(ty, "x").replace("    examples:\n        - Echo(x) == x\n", "");
    let program = program(&source);
    let ty: &Type = &program.goals[0].output;
    Literals::new(&program, &program.goals[0], &source)
        .expect("literals")
        .write(ty, value)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// AC-DRAFT-11: value → literal → parse and check → the same value.
    #[test]
    fn ac_draft_11_a_written_literal_reads_back((ty, value) in typed()) {
        let written = literal(&ty, &value).expect("a literal");
        let source = echo(&ty, &written);
        let (program, diagnostics) = analyze(&SourceFile::new("echo.velme", source.as_str()));
        prop_assert!(diagnostics.iter().all(|d| d.code == Code::LintWarning), "{:?}\n{}", diagnostics, source);
        let program = program.expect("a program");
        prop_assert!(velme_synth::domain_passes(&program, &source).is_empty());
        let checks = GoalChecks::new(&program, GoalId(0), &source).expect("the example");
        let case = &checks.examples()[0];
        for read in [&case.args[0], &case.expected] {
            let read: Json = serde_json::from_str(&encode_value(read).expect("JSON")).expect("JSON");
            prop_assert_eq!(&read, &value);
        }
    }
}

/// AC-DRAFT-11: the property above on fixed values, the exact spellings, and every kind of misfit.
#[test]
fn ac_draft_11_a_value_becomes_its_literal_or_an_error() {
    let exact = |text: &str| serde_json::from_str::<Json>(text).expect("JSON");
    for (ty, value, written) in [
        (
            "Number",
            exact("0.1234567890123456789012345678"),
            "0.1234567890123456789012345678",
        ),
        (
            "Number",
            exact("-79228162514264337593543950335"),
            "-79228162514264337593543950335",
        ),
        ("Number", exact("-0"), "0"),
        ("Number", exact("1.5e3"), "1500"),
        ("Number", exact("2.50"), "2.5"),
        (
            "Text",
            json!("a\r\n\t\"\\\u{202e}\u{200b}\u{1f600}"),
            "\"a\\u{d}\\n\\t\\\"\\\\\\u{202e}\\u{200b}\u{1f600}\"",
        ),
        ("Date?", json!("0001-01-01"), "\"0001-01-01\""),
        ("Date?", json!(null), "nothing"),
        (
            "List<Inner?>",
            json!([null, {"t": null, "n": 1}]),
            "[nothing, Inner(n: 1, t: nothing)]",
        ),
        ("List<List<Text>>", json!([[], [""]]), "[[], [\"\"]]"),
        (
            "Span",
            json!({"low": 1, "high": 1, "inner": []}),
            "Span(low: 1, high: 1, inner: [])",
        ),
        ("Level", json!("very high"), "\"very high\""),
    ] {
        assert_eq!(literal(ty, &value).expect("a literal"), written, "{ty}");
    }
    for (ty, value, code, path) in [
        ("Number", json!("3"), Code::InvalidInput, json!([])),
        ("Text", json!(3), Code::InvalidInput, json!([])),
        ("Text", json!(null), Code::InvalidInput, json!([])),
        ("Boolean", json!("true"), Code::InvalidInput, json!([])),
        ("Number", exact("1e40"), Code::InvalidInput, json!([])),
        (
            "Number",
            exact("0.12345678901234567890123456789"),
            Code::InvalidInput,
            json!([]),
        ),
        ("Date", json!("2026-02-30"), Code::InvalidInput, json!([])),
        ("List<Number>", json!([1, "2"]), Code::InvalidInput, json!([1])),
        ("Inner", json!({"n": 1}), Code::InvalidInput, json!([])),
        (
            "Inner",
            json!({"n": 1, "t": null, "u": 1}),
            Code::InvalidInput,
            json!(["u"]),
        ),
        ("Level", json!("Low"), Code::TypeMismatch, json!([])),
        ("List<Age>", json!([1, 1.5]), Code::TypeMismatch, json!([1])),
        (
            "Span?",
            json!({"low": 2, "high": 1, "inner": []}),
            Code::TypeMismatch,
            json!([]),
        ),
        (
            "List<Span>",
            json!([{"low": 1, "high": 1, "inner": [{"n": true, "t": null}]}]),
            Code::InvalidInput,
            json!([0, "inner", 0, "n"]),
        ),
    ] {
        let error = literal(ty, &value).expect_err("a misfit");
        assert_eq!(
            (error.code, serde_json::to_value(&error.path).expect("JSON")),
            (code, path),
            "{ty} {value}: {error}"
        );
    }
}
