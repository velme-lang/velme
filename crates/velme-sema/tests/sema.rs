//! Semantic analysis: the golden HIR corpus (R-CMP-12) and the criteria of `language/11..13` it owns. Rejecting golden
//! files are snapshotted as `velme check --json` in the CLI tests (AC-CMP-04).
// `clippy.toml` allows these in `#[test]` bodies only; the helpers below are test code too.
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use velme_builtins::limits;
use velme_diagnostics::{Code, Diagnostic};
use velme_sema::analyze;
use velme_sema::hir::{Budget, GoalKind, Program, Type};
use velme_syntax::SourceFile;

fn analyze_str(text: &str) -> (Option<Program>, Vec<Diagnostic>) {
    analyze(&SourceFile::new("test.velme", text))
}

/// The codes `text` produces, in order.
fn codes(text: &str) -> Vec<Code> {
    analyze_str(text).1.iter().map(|d| d.code).collect()
}

/// The diagnostic `text` produces, which must be exactly one.
fn only(text: &str) -> Diagnostic {
    let (_, mut diags) = analyze_str(text);
    assert_eq!(diags.len(), 1, "{diags:#?}");
    diags.remove(0)
}

fn program(text: &str) -> Program {
    let (program, diags) = analyze_str(text);
    assert!(diags.is_empty(), "{diags:#?}");
    program.expect("a program without errors")
}

#[test]
fn ac_typ_33_prelude_records_are_visible_and_their_names_are_reserved() {
    let p = program(
        "goal Save() -> OutputFile:\n    plan: \"Write a file.\"\n    check:\n        - result == OutputFile(path: \"out/a.txt\", text: \"x\")\n",
    );
    assert!(p.types.iter().any(|t| t.name == "OutputFile"));
    for name in ["OutputFile", "HttpResponse", "HttpHeader"] {
        let d = only(&format!("type {name}:\n    x: Text\n"));
        assert_eq!(d.code, Code::DuplicateDeclaration);
        assert!(d.help.as_deref().unwrap_or_default().contains("different name"));
    }
    program(
        "goal Response() -> HttpResponse:\n    plan: \"Make a response.\"\n    check:\n        - result == HttpResponse(status: 200, headers: [HttpHeader(name: \"x\", value: \"y\")], body: \"\")\n",
    );
}

#[test]
fn golden_accept() {
    insta::glob!("../../../tests/golden/sema/accept", "*.velme", |path| {
        let bytes = std::fs::read(path).expect("golden file is readable");
        let file = SourceFile::from_bytes(path.display().to_string(), bytes).expect("golden file is UTF-8");
        let (program, diags) = analyze(&file);
        assert!(diags.is_empty(), "{}: {diags:#?}", path.display());
        insta::assert_json_snapshot!(program.expect("a program without errors"));
    });
}

#[test]
fn records_resolve_to_nominal_types() {
    let p = program(
        "type Stats:\n    height: Number\n\ntype Player:\n    stats: List<Stats?>\n\n\
         goal Best(players: List<Player>) -> Player?:\n    plan: \"Pick one.\"\n",
    );
    let player = &p.types[1];
    assert_eq!(p.type_name(&player.fields[0].ty), "List<Stats?>");
    assert_eq!(
        p.goals[0].output,
        Type::Optional(Box::new(Type::Record(velme_sema::hir::TypeId(1))))
    );
}

#[test]
fn ac_typ_05_recursive_type_names_the_cycle() {
    let d = only("type Node:\n    value: Number\n    next: Node?\n");
    assert_eq!(d.code, Code::RecursiveType);
    assert_eq!(d.notes, ["Node → Node"]);
    let d = only("type A:\n    b: List<B>\n\ntype B:\n    a: A?\n");
    assert_eq!(d.notes, ["A → B → A"]);
}

#[test]
fn ac_typ_17_nothing_is_not_a_field_type() {
    assert_eq!(
        codes("type Bad:\n    value: Nothing\n    maybe: Nothing?\n"),
        [Code::TypeMismatch, Code::TypeMismatch]
    );
}

#[test]
fn ac_typ_18_duplicate_fields() {
    let d = only("type P:\n    x: Number\n    x: Number\n");
    assert_eq!(d.code, Code::DuplicateDeclaration);
    assert_eq!(d.message, "`x` is already defined on line 2.");
}

#[test]
fn ac_typ_19_builtin_type_name_and_unknown_type() {
    assert_eq!(codes("type Number:\n    x: Text\n"), [Code::DuplicateDeclaration]);
    let d = only("goal G(x: Unknown) -> Number:\n    plan: \"Use x.\"\n");
    assert_eq!(d.code, Code::UnknownType);
    assert_eq!(d.message, "I don't know a type called `Unknown`.");
}

#[test]
fn unknown_type_suggests_a_close_name() {
    let d = only("type Player:\n    name: Text\n\ngoal G(p: Plyer) -> Number:\n    plan: \"Use p.\"\n");
    assert_eq!(d.help.as_deref(), Some("did you mean `Player`?"));
}

#[test]
fn ac_goal_15_duplicate_goals_and_parameters() {
    let two_goals =
        "goal Score(x: Number) -> Number:\n    plan: \"x\"\n\ngoal Score(y: Number) -> Number:\n    plan: \"y\"\n";
    assert_eq!(codes(two_goals), [Code::DuplicateDeclaration]);
    assert_eq!(
        codes("goal G(x: Number, x: Text) -> Number:\n    plan: \"x\"\n"),
        [Code::DuplicateDeclaration]
    );
}

/// D-64: a declaration named like a built-in function gets one warning, the naming one, and the program is returned.
#[test]
fn builtin_function_name_is_one_warning() {
    let (program, diags) = analyze_str("goal sum(x: Number) -> Number:\n    plan: \"x\"\n");
    assert!(program.is_some());
    assert_eq!(diags.len(), 1, "{diags:#?}");
    assert_eq!(diags[0].message, "`sum` works, but Velme style writes it `Sum`.");
}

/// CC-ERR-04: a declaration whose name is taken is still checked.
#[test]
fn duplicate_declaration_body_is_still_checked() {
    assert_eq!(
        codes("type Score:\n    x: Number\n\ntype Score:\n    rank: Nubmer\n"),
        [Code::DuplicateDeclaration, Code::UnknownType]
    );
}

/// R-SYN-17: a type that failed to parse isn't reported again where it's used.
#[test]
fn failed_declaration_is_not_reported_again() {
    assert_eq!(
        codes("type Player:\n    name Text\n\ngoal Rank(p: Player) -> Number:\n    plan: \"Rank p.\"\n"),
        [Code::UnexpectedToken]
    );
}

/// A goal `G(inputs) -> output` with one check item.
fn check_item(inputs: &str, output: &str, item: &str) -> String {
    format!(
        "type Player:\n    name: Text\n    score: Number\n\ntype Summary:\n    name: Text\n    score: Number\n\n\
         goal G({inputs}) -> {output}:\n    plan: \"Do it.\"\n    check:\n        - {item}\n"
    )
}

/// Goals taking `Number?`, `Player?`, `Number` and `List<Number?>`, and a goal `G(x: Number, maybe: Number?, xs:
/// List<Number>)` whose call block is `lines`.
fn optional_calls(lines: &str) -> String {
    format!(
        "type Player:\n    name: Text\n\n\
         goal Bump(n: Number?) -> Number:\n    plan: \"x\"\n\ngoal Greet(p: Player?) -> Text:\n    plan: \"x\"\n\n\
         goal Exact(n: Number) -> Number:\n    plan: \"x\"\n\ngoal Sum(xs: List<Number?>) -> Number:\n    plan: \"x\"\n\n\
         goal G(x: Number, maybe: Number?, xs: List<Number>) -> Number:\n    call:\n{lines}    plan: \"x\"\n"
    )
}

/// The call-argument half of AC-TYP-02: an argument may be wider-assigned into an optional input, never the reverse.
#[test]
fn ac_typ_02_call_arguments_assign_into_optional_inputs() {
    program(&optional_calls(
        "        a = Bump(x)\n        b = Bump(4)\n        c = Greet(nothing)\n",
    ));
    let d = only(&optional_calls("        a = Exact(maybe)\n"));
    assert_eq!(d.code, Code::TypeMismatch);
    assert_eq!(d.message, "Expected Number, but got Number?.");
}

/// `List` is invariant in a call too (R-TYP-13).
#[test]
fn ac_typ_03_list_is_invariant_in_a_call() {
    let d = only(&optional_calls("        s = Sum(xs)\n"));
    assert_eq!(d.code, Code::TypeMismatch);
    assert_eq!(d.message, "Expected List<Number?>, but got List<Number>.");
}

/// Only a path narrows (R-TYP-22), so the text for a call suggests forms that check, not `is not empty` (P12e).
#[test]
fn a_call_that_might_be_empty_gets_advice_that_works() {
    let d = only(&check_item("xs: List<Number>", "Number", "result <= maximum(xs)"));
    assert_eq!(d.code, Code::NullableAccess);
    assert_eq!(
        d.message,
        "`maximum(xs)` might be empty, and `is not empty` can't rule that out for a value without a name."
    );
    assert_eq!(
        d.help.as_deref(),
        Some("compare it with `==`, or test each item: `every x in xs has …`")
    );
    let narrowed = "maximum(xs) is not empty and result <= maximum(xs)";
    assert_eq!(
        codes(&check_item("xs: List<Number>", "Number", narrowed)),
        [Code::NullableAccess]
    );
    for item in ["result == maximum(xs)", "every x in xs has result <= x"] {
        assert_eq!(codes(&check_item("xs: List<Number>", "Number", item)), [], "{item}");
    }
}

#[test]
fn ac_typ_04_field_of_optional_needs_narrowing() {
    let d = only(&check_item("p: Player", "Player?", "result.score > 0"));
    assert_eq!(d.code, Code::NullableAccess);
    assert_eq!(d.message, "`result` might be empty — check `is not empty` first.");
    program(&check_item(
        "p: Player",
        "Player?",
        "result is not empty and result.score > 0",
    ));
}

#[test]
fn ac_typ_09_text_ordering_and_plus() {
    assert_eq!(
        only(&check_item("t: Text", "Number", "\"b\" < \"a\"")).code,
        Code::InvalidOperandType
    );
    let d = only(&check_item("t: Text", "Number", "\"a\" + \"b\" == t"));
    assert_eq!(d.code, Code::InvalidOperandType);
    assert_eq!(d.help.as_deref(), Some("use `concat(a, b)` to join text"));
}

#[test]
fn ac_typ_10_records_of_different_types_are_not_comparable() {
    let d = only(&check_item("a: Player, b: Summary", "Number", "a == b"));
    assert_eq!(d.message, "`==` can't be used with Player and Summary.");
    program(&check_item("a: Player, b: Player", "Number", "a == b"));
}

#[test]
fn ac_typ_12_record_literal_missing_a_nullable_field() {
    let text = "type P:\n    name: Text\n    nick: Text?\n\ngoal G(p: P) -> Text:\n    plan: \"Name.\"\n    \
                examples:\n        - G(P(name: \"Ada\")) == \"Ada\"\n";
    let d = only(text);
    assert_eq!(d.code, Code::TypeMismatch);
    assert_eq!(d.message, "This `P` is missing `nick`.");
}

#[test]
fn ac_typ_13_projection_and_length() {
    let p = program(&check_item(
        "players: List<Player>",
        "Number",
        "players.score == [1] and players.length == 1",
    ));
    let velme_sema::hir::ExprKind::Binary { lhs, rhs, .. } = &p.goals[0].checks[0].kind else {
        panic!("an `and`");
    };
    let velme_sema::hir::ExprKind::Binary { lhs: projection, .. } = &lhs.kind else {
        panic!("an `==`");
    };
    assert_eq!(p.type_name(&projection.ty), "List<Number>");
    let velme_sema::hir::ExprKind::Binary { lhs: length, .. } = &rhs.kind else {
        panic!("an `==`");
    };
    assert!(matches!(
        length.kind,
        velme_sema::hir::ExprKind::Builtin { name: "length", .. }
    ));
}

#[test]
fn ac_typ_18_unknown_field() {
    let d = only(&check_item("p: Player", "Number", "p.scor > 0"));
    assert_eq!(d.code, Code::UnknownField);
    assert_eq!(d.message, "A `Player` doesn't have a field called `scor`.");
    assert_eq!(d.help.as_deref(), Some("did you mean `score`?"));
}

/// The static half of AC-TYP-20: both narrowings of a compound condition apply (R-TYP-27).
#[test]
fn ac_typ_20_compound_narrowing() {
    for item in [
        "if a is not empty and b is not empty then result == a.score + b.score",
        "a is empty or b is empty or result == a.score + b.score",
        "if not (a is empty or b is empty) then result == a.score + b.score",
    ] {
        program(&check_item("a: Player?, b: Player?", "Number", item));
    }
    assert_eq!(
        codes(&check_item(
            "a: Player?, b: Player?",
            "Number",
            "a is empty and b.score > 0"
        )),
        [Code::NullableAccess]
    );
}

/// Narrowing doesn't cross check items or flow out of built-in calls (R-TYP-22).
#[test]
fn narrowing_stays_in_its_item_and_skips_builtins() {
    let text = check_item("p: Player?", "Number", "p is not empty\n        - p.score > 0");
    assert_eq!(codes(&text), [Code::NullableAccess]);
    let d = only(&check_item("xs: List<Number>", "Number", "maximum(xs) > 0"));
    assert_eq!(d.code, Code::NullableAccess);
}

#[test]
fn ac_typ_21_optional_list_narrows_to_list() {
    program(&check_item(
        "xs: List<Number>?",
        "Number",
        "xs is not empty and sum(xs) > 0",
    ));
    program(&check_item("t: Text?", "Number", "t is empty or t.length > 0"));
}

#[test]
fn list_literals_take_the_common_type() {
    program(&check_item(
        "xs: List<Number?>",
        "Number",
        "xs == [1, nothing] and [nothing, 2] == xs",
    ));
    assert_eq!(
        codes(&check_item("p: Player", "Number", "[1, \"a\"] == []")),
        [Code::TypeMismatch]
    );
    let d = only(&check_item("p: Player", "Number", "[] == []"));
    assert_eq!(d.message, "I can't tell what kind of list this is.");
}

#[test]
fn ac_chk_01_check_item_is_boolean() {
    let d = only(&check_item("x: Number", "Number", "result + 1"));
    assert_eq!(d.code, Code::TypeMismatch);
    assert_eq!(d.message, "Expected Boolean, but got Number.");
}

#[test]
fn ac_chk_02_bindings_are_visible_and_unknown_names_are_not() {
    let text = "goal Score(x: Number) -> Number:\n    plan: \"x\"\n\n\
                goal Main(x: Number) -> Number:\n    call:\n        score = Score(x)\n    plan: \"Use score.\"\n    \
                check:\n        - result == score\n        - result == scor\n";
    let d = only(text);
    assert_eq!(d.code, Code::UnknownName);
    assert_eq!(d.message, "I don't know what `scor` is here.");
    assert_eq!(d.help.as_deref(), Some("did you mean `score`?"));
}

#[test]
fn ac_chk_03_goal_called_in_a_check() {
    let d = only(&check_item("p: Player", "Number", "G(p) > 0"));
    assert_eq!(d.code, Code::InvalidCall);
    assert_eq!(d.message, "`G` can only be used after it's listed in `call:`.");
}

#[test]
fn ac_chk_12_quantifier_variable_repeats_an_input() {
    let d = only(&check_item(
        "player: Player",
        "Number",
        "every player in [player] has player.score > 0",
    ));
    assert_eq!(d.code, Code::DuplicateBinding);
    assert_eq!(d.message, "`player` is already used in this goal.");
}

#[test]
fn ac_goal_11_example_calls_its_own_goal() {
    let text = "goal Double(x: Number) -> Number:\n    plan: \"Twice x.\"\n    examples:\n        - Half(2) == 1\n        \
                - Double(2, 3) == 4\n        - Double(\"2\") == 4\n";
    assert_eq!(
        codes(text),
        [Code::InvalidCall, Code::CallArityMismatch, Code::TypeMismatch]
    );
}

/// A misspelled goal name in an example gets a "did you mean" help, not advice about `call:`.
#[test]
fn example_with_a_misspelled_goal_name_suggests_the_goal() {
    let d = only("goal Score(x: Number) -> Number:\n    plan: \"x\"\n    examples:\n        - Scroe(2) == 1\n");
    assert_eq!(d.code, Code::InvalidCall);
    assert_eq!(d.help.as_deref(), Some("did you mean `Score`?"));
}

/// Examples follow R-TYP-20: a `Number` or `nothing` for a `T?` input (AC-TYP-02, static half).
#[test]
fn examples_assign_to_optional_inputs() {
    let p = program(
        "type P:\n    x: Number\n\ngoal G(n: Number?, p: P?) -> Number:\n    plan: \"x\"\n    examples:\n        \
         - G(3, nothing) == 3\n        - G(nothing, P(x: 1)) == 1\n",
    );
    assert_eq!(p.goals[0].examples.len(), 2);
}

#[test]
fn ac_blt_08_ir_primitive_in_a_check() {
    let d = only(&check_item("xs: List<Number>", "Number", "map(xs) == xs"));
    assert_eq!(d.code, Code::UnknownName);
}

#[test]
fn ac_blt_14_builtin_call_ignores_an_input_of_the_same_name() {
    program(&check_item("sum: Number, xs: List<Number>", "Number", "sum(xs) > sum"));
    program(&check_item("pow: Number, x: Number", "Number", "pow(x, 2) > pow"));
}

#[test]
fn ac_blt_26_decode_and_encode_json_type_check_in_a_check() {
    program(&check_item("t: Text", "Number", "decode_json(t, Player) == nothing"));
    program(&check_item("t: Text", "Number", "decode_json(t, Number) == 3"));
    program(&check_item(
        "t: Text",
        "Number",
        "decode_json(t, Text) == nothing and decode_json(t, Boolean) == nothing",
    ));
    program(&check_item(
        "t: Text",
        "Player",
        "decode_json(encode_json(result), Player) == result",
    ));
    program(&check_item("t: Text", "Player", "encode_json(result) == t"));
    // The first argument is a Text; the second is a type name, and a Domain is `VL0204`.
    let d = only(&check_item("n: Number", "Number", "decode_json(n, Player) == nothing"));
    assert_eq!(d.code, Code::TypeMismatch);
    assert_eq!(d.message, "Expected Text, but got Number.");
    // A scalar domain has no dedent. The following goal’s check is not a field.
    let domain = "type Age = Number where value >= 0\n\n\
                  goal G(t: Text) -> Number:\n    plan: \"x\"\n    check:\n        - decode_json(t, Age) == nothing\n";
    let d = only(domain);
    assert_eq!(d.code, Code::TypeMismatch);
    assert!(d.message.contains("Age"), "{}", d.message);
    // `List<Player>` and `Player?` can't be written there, and a value isn't a type.
    for second in ["List<Player>", "Player?", "3", "t", "List", "Nothing"] {
        let diagnostics = analyze_str(&check_item(
            "t: Text",
            "Number",
            &format!("decode_json(t, {second}) == nothing"),
        ))
        .1;
        assert!(!diagnostics.is_empty(), "{second}");
    }
    assert_eq!(
        codes(&check_item("t: Text", "Number", "decode_json(t, Missing) == nothing")),
        [Code::UnknownType]
    );
    assert_eq!(
        codes(&check_item("t: Text", "Number", "decode_json(t) == nothing")),
        [Code::CallArityMismatch]
    );
}

/// Review finding: `header(player, 123)` blames its first argument (a `Player`, not an `HttpResponse`), and a type whose
/// declaration failed isn't reported again by `decode_json`, whose suggestions are types it can read.
#[test]
fn review_header_blames_the_record_argument_and_decode_json_skips_failed_types() {
    let d = only(&check_item(
        "player: Player",
        "Number",
        "header(player, \"x\") == nothing",
    ));
    assert_eq!(d.code, Code::TypeMismatch);
    assert_eq!(d.message, "Expected HttpResponse, but got Player.");
    let d = only(&check_item(
        "player: Player",
        "Number",
        "header(player, 123) == nothing",
    ));
    assert_eq!(d.message, "Expected HttpResponse, but got Player.");
    let failed = "type Foo:\n    a: Missing\n\ngoal G(t: Text) -> Number:\n    plan: \"x\"\n    check:\n        - decode_json(t, Foo) == nothing\n";
    assert_eq!(codes(failed), [Code::UnknownType]);
    let d = only(&check_item("t: Text", "Number", "decode_json(t, Numbr) == nothing"));
    assert_eq!(d.help.as_deref(), Some("did you mean `Number`?"));
}

#[test]
fn builtin_arguments_are_checked_against_the_signature() {
    let d = only(&check_item("t: Text", "Number", "sum(t) > 0"));
    assert_eq!(d.message, "Expected List<Number>, but got Text.");
    let d = only(&check_item("t: Number", "Number", "t.length > 0"));
    assert_eq!(d.code, Code::UnknownField);
    assert_eq!(
        codes(&check_item(
            "xs: List<Number>",
            "Number",
            "contains(xs, \"a\") and clamp(1, 2) > 0"
        )),
        [Code::TypeMismatch, Code::CallArityMismatch]
    );
    program(&check_item(
        "xs: List<Number?>",
        "Number",
        "contains(xs, nothing) and contains(xs, 3)",
    ));
}

/// R-CMP-10: an error inside an expression isn't reported again by what contains it.
#[test]
fn errors_do_not_cascade() {
    assert_eq!(
        codes(&check_item(
            "t: Text",
            "Number",
            "t + \"!\" == \"a\" and missing.score > 0"
        )),
        [Code::InvalidOperandType, Code::UnknownName]
    );
}

/// AC-BLT-14, second half: a goal named like a built-in doesn't hide the built-in from checks (D-64).
#[test]
fn ac_blt_14_goal_named_like_a_builtin_keeps_the_builtin_in_checks() {
    let text = "goal sum(x: Number) -> Number:\n    plan: \"x\"\n\ngoal G(xs: List<Number>) -> Number:\n    \
                plan: \"x\"\n    check:\n        - sum(xs) >= 0\n";
    let (program, diags) = analyze_str(text);
    assert!(program.is_some(), "{diags:#?}");
    assert_eq!(codes(text), [Code::LintWarning]);

    let text_pow = "goal pow(x: Number) -> Number:\n    plan: \"x\"\n\ngoal G(x: Number) -> Number:\n    \
                    plan: \"x\"\n    check:\n        - pow(x, 2) >= 0\n";
    let (program_pow, diags_pow) = analyze_str(text_pow);
    assert!(program_pow.is_some(), "{diags_pow:#?}");
    assert_eq!(codes(text_pow), [Code::LintWarning]);
}

/// `[]` takes its element type from an expected optional list too (R-TYP-13, R-TYP-20).
#[test]
fn empty_list_fits_an_optional_list() {
    let p = program(
        "goal G(tags: List<Text>?) -> Number:\n    plan: \"x\"\n    check:\n        - tags == [] or tags is empty\n    \
         examples:\n        - G([]) == 0\n",
    );
    assert_eq!(p.type_name(&p.goals[0].examples[0].args[0].ty), "List<Text>");
}

/// `language/12` §8.1 and §8.2, as written there.
const WORKED_PROGRAMS: &str = r#"type Player:
    name: Text
    jump_height: Number
    score: Number

type PlayerSummary:
    name: Text
    score: Number
    badge: Text

goal CalculateScore(player: Player) -> Number:
    plan: "Return the player's score."
    check:
        - result == player.score

goal FindBadge(player: Player) -> Text:
    plan: |
        Give the player Gold for a score of at least 1000,
        Silver for a score of at least 500, Bronze otherwise.
    check:
        - result == "Gold" or result == "Silver" or result == "Bronze"
    examples:
        - FindBadge(Player(name: "Lina", jump_height: 3, score: 820)) == "Silver"
        - FindBadge(Player(name: "Tom", jump_height: 5, score: 1000)) == "Gold"

goal BuildPlayerSummary(player: Player) -> PlayerSummary:
    call:
        score = CalculateScore(player)
        badge = FindBadge(player)
    plan: |
        Build a player summary using the player's name,
        calculated score, and badge.
    check:
        - result.name == player.name
        - result.score == score
        - result.badge == badge

goal FindHighestJumpingPlayer(players: List<Player>) -> Player?:
    plan: |
        Look at all the players.
        Find the one whose jump_height is the biggest.
        Return that player.
    check:
        - if players is empty then result is empty
        - if players is not empty then result is not empty
        - if result is not empty then every p in players has result.jump_height >= p.jump_height
"#;

/// `type Player` and a leaf `Score(player: Player) -> Number`, then `goal G(player: Player, x: Number) -> Number`
/// with `lines` as its `call:` block.
fn with_calls(lines: &str) -> String {
    format!(
        "type Stats:\n    height: Number\n\ntype Player:\n    name: Text\n    stats: Stats\n\n\
         goal Score(player: Player) -> Number:\n    plan: \"x\"\n\ngoal Height(stats: Stats) -> Number:\n    plan: \"x\"\n\n\
         goal G(player: Player, x: Number) -> Number:\n    call:\n{lines}    plan: \"x\"\n"
    )
}

fn repo_file(rel: &str) -> String {
    std::fs::read_to_string(format!("{}/../../{rel}", env!("CARGO_MANIFEST_DIR"))).expect("repository file")
}

#[test]
fn ac_goal_01_goal_needs_a_plan_or_a_result_binding() {
    let d = only("goal G(x: Number) -> Number:\n    check:\n        - result > x\n");
    assert_eq!(d.code, Code::GoalHasNoBody);
    assert_eq!(d.message, "`G` needs a `plan:` that says what it should do.");
    assert_eq!(
        codes("goal G(x: Number) -> Number:\n    plan: \"\"\n"),
        [Code::GoalHasNoBody]
    );
}

#[test]
fn ac_goal_02_argument_type_is_checked_before_synthesis() {
    let d = only(&with_calls("        score = Score(\"hello\")\n"));
    assert_eq!(d.code, Code::TypeMismatch);
    assert_eq!(d.message, "Expected Player, but got Text.");
}

#[test]
fn ac_goal_03_self_call_and_cycle_path() {
    let d = only("goal A(x: Number) -> Number:\n    call:\n        value = A(x)\n    plan: \"x\"\n");
    assert_eq!(d.code, Code::CallCycle);
    assert_eq!(d.message, "These goals call each other in a circle: A → A.");
    let d = only(
        "goal A(x: Number) -> Number:\n    call:\n        b = B(x)\n    plan: \"x\"\n\n\
         goal B(x: Number) -> Number:\n    call:\n        a = A(x)\n    plan: \"x\"\n",
    );
    assert_eq!(d.code, Code::CallCycle);
    assert_eq!(d.message, "These goals call each other in a circle: A → B → A.");
}

#[test]
fn ac_goal_04_binding_used_before_its_line() {
    let d = only(&with_calls("        b = Score(a)\n        a = Score(player)\n"));
    assert_eq!(d.code, Code::BindingUsedBeforeDefinition);
    assert_eq!(d.message, "`a` is used before it's made — move its line up.");
}

#[test]
fn ac_goal_05_arguments_are_paths_or_literals() {
    let d = only(&with_calls("        s = Score(x + 1)\n"));
    assert_eq!(d.code, Code::InvalidCall);
    let p = program(&with_calls("        s = Height(player.stats)\n"));
    let s = &p.goals[2].bindings[0];
    assert_eq!((s.ty.clone(), s.wave), (Type::Number, 1));
    assert_eq!(
        codes(&with_calls("        s = Score(player.name.length)\n")),
        [Code::InvalidCall]
    );
}

/// A call block can't narrow, so a field of a value that might be empty gets the call-block advice (R-TYP-12).
#[test]
fn optional_field_path_in_a_call() {
    let text = "type R:\n    name: Text\n\ntype P:\n    rival: R?\n\ngoal N(name: Text) -> Number:\n    plan: \"x\"\n\n\
                goal G(p: P) -> Number:\n    call:\n        n = N(p.rival.name)\n    plan: \"x\"\n";
    let d = only(text);
    assert_eq!(d.code, Code::NullableAccess);
    assert_eq!(d.message, "`p.rival` might be empty, so a call can't use its `name`.");
    assert_eq!(
        d.help.as_deref(),
        Some("a call can't check that first — pass `p.rival` itself to an input of type `R?`")
    );
}

#[test]
fn ac_goal_06_unknown_goal_and_arity() {
    let d = only(&with_calls("        s = Scor(player)\n"));
    assert_eq!(d.code, Code::UnknownGoal);
    assert_eq!(d.message, "I don't know a goal called `Scor`.");
    assert_eq!(d.help.as_deref(), Some("did you mean `Score`?"));
    let d = only(&with_calls("        s = Score(player, x)\n"));
    assert_eq!(d.code, Code::CallArityMismatch);
    assert_eq!(d.message, "`Score` needs 1 input, but got 2.");
}

#[test]
fn ac_goal_07_mixed_waves() {
    let p = program(&repo_file("examples/games/level_summary.velme"));
    let goal = p
        .goals
        .iter()
        .find(|g| g.name == "CreateLevelSummary")
        .expect("the §8.4 goal");
    let waves: Vec<(&str, usize)> = goal.bindings.iter().map(|b| (b.name.as_str(), b.wave)).collect();
    assert_eq!(
        waves,
        [
            ("enemies", 1),
            ("treasures", 1),
            ("score", 1),
            ("difficulty", 2),
            ("reward", 2)
        ]
    );
    assert_eq!(goal.kind, GoalKind::Composite);
}

#[test]
fn ac_goal_10_budget_only_lowers_the_caps() {
    let d = only("goal G(x: Number) -> Number:\n    budget cpu=10ms calls=10001\n    plan: \"x\"\n");
    assert_eq!(d.code, Code::InvalidBudget);
    assert_eq!(
        d.message,
        format!(
            "`budget` can only make limits smaller — `calls` can be at most `{}`.",
            limits::MAX_GOAL_CALLS
        )
    );
    let p = program("goal G(x: Number) -> Number:\n    budget cpu=10ms depth=2\n    plan: \"x\"\n");
    let budget = p.goals[0].budget;
    assert_eq!(budget.max_call_depth, 2);
    assert_eq!(budget.max_fuel, 10 * limits::FUEL_PER_MS);
    assert_eq!(
        (budget.max_goal_calls, budget.max_memory),
        (Budget::SYSTEM.max_goal_calls, Budget::SYSTEM.max_memory)
    );
}

/// `analyze_with` lowers the defaults a goal without a `budget` line gets and clamps them to the system caps, so no caller
/// can raise them (R-GOAL-20, D-8).
#[test]
fn ac_goal_10_defaults_given_to_analyze_with_never_exceed_the_system_caps() {
    let text = "goal G(x: Number) -> Number:\n    plan: \"x\"\n";
    let file = SourceFile::new("test.velme", text);
    let system = Budget::SYSTEM;
    let raised = Budget {
        max_fuel: u64::MAX,
        max_memory: u64::MAX,
        max_goal_calls: u64::MAX,
        max_call_depth: u64::MAX,
    };
    let (program, diagnostics) = velme_sema::analyze_with(&file, raised);
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    assert_eq!(program.expect("a program").goals[0].budget, system);
    let lowered = Budget {
        max_goal_calls: 2,
        ..raised
    };
    let goals = velme_sema::analyze_with(&file, lowered).0.expect("a program").goals;
    assert_eq!(
        goals[0].budget,
        Budget {
            max_goal_calls: 2,
            ..system
        }
    );
}

#[test]
fn ac_goal_12_result_binding_must_fit_the_output() {
    let text = "goal Name(x: Number) -> Text:\n    plan: \"x\"\n\n\
                goal Main(x: Number) -> Number:\n    call:\n        result = Name(x)\n";
    let d = only(text);
    assert_eq!(d.code, Code::TypeMismatch);
    assert_eq!(d.message, "Expected Number, but got Text.");
    let optional = "goal Maybe(x: Number) -> Number:\n    plan: \"x\"\n\n\
                    goal Main(x: Number) -> Number?:\n    call:\n        result = Maybe(x)\n";
    assert_eq!(program(optional).goals[1].kind, GoalKind::Wired);
}

#[test]
fn ac_goal_13_worked_programs_check_clean() {
    let p = program(WORKED_PROGRAMS);
    let kinds: Vec<GoalKind> = p.goals.iter().map(|g| g.kind).collect();
    assert_eq!(
        kinds,
        [GoalKind::Leaf, GoalKind::Leaf, GoalKind::Composite, GoalKind::Leaf]
    );
}

#[test]
fn ac_goal_14_fractional_and_wrong_unit_cpu() {
    let budget = |line: &str| {
        only(&format!(
            "goal G(x: Number) -> Number:\n    budget {line}\n    plan: \"x\"\n"
        ))
    };
    let d = budget("cpu=1.5ms");
    assert_eq!(
        (d.code, d.message.as_str()),
        (Code::InvalidBudget, "`cpu` is written as a whole number, without a `.`")
    );
    let d = budget("cpu=10.0ms");
    assert_eq!(d.message, "`cpu` is written as a whole number, without a `.`");
    let d = budget("depth=1.0");
    assert_eq!(d.message, "`depth` is written as a whole number, without a `.`");
    assert!(d.help.is_none());
    let d = budget("memory=1.5mb");
    assert_eq!(d.message, "`memory` is written as a whole number, without a `.`");
    assert_eq!(d.help.as_deref(), Some("write `memory=1536kb`"));
    assert_eq!(budget("memory=1.5_0mb").help.as_deref(), Some("write `memory=1536kb`"));
    assert!(budget("memory=128.5mb").help.is_none());
    let d = budget("memory=1.0mb");
    assert_eq!(d.help.as_deref(), Some("write `memory=1024kb`"));
    program("goal G(x: Number) -> Number:\n    budget calls=1_0\n    plan: \"x\"\n");
    let d = budget("cpu=10s");
    assert_eq!(
        (d.code, d.message.as_str()),
        (
            Code::InvalidBudget,
            "`cpu` is a time in whole milliseconds, like `cpu=10ms`."
        )
    );
}

#[test]
fn ac_goal_16_duplicate_binding_and_parameter_name() {
    let d = only(&with_calls(
        "        total = Score(player)\n        total = Score(player)\n",
    ));
    assert_eq!(d.code, Code::DuplicateBinding);
    assert_eq!(d.message, "`total` is already used in this goal.");
    assert_eq!(
        codes(&with_calls("        x = Score(player)\n")),
        [Code::DuplicateBinding]
    );
}

#[test]
fn ac_goal_18_result_names_only_the_last_binding() {
    let early = with_calls("        result = Score(player)\n        s = Score(player)\n");
    assert_eq!(codes(&early), [Code::UnexpectedToken]);
    assert_eq!(
        codes(&with_calls("        s = Score(result)\n")),
        [Code::UnexpectedToken]
    );
    let d = only(&with_calls("        s = Height(result.stats + 1)\n"));
    assert_eq!(
        (d.code, d.message.as_str()),
        (Code::UnexpectedToken, "`result` can only name the last binding.")
    );
    let wired = "goal Score(x: Number) -> Number:\n    plan: \"x\"\n\n\
                 goal Main(x: Number) -> Number:\n    call:\n        s = Score(x)\n        result = Score(s)\n";
    let p = program(wired);
    assert_eq!(p.goals[1].kind, GoalKind::Wired);
    assert_eq!(p.goals[1].bindings[1].wave, 2);
}

/// Every goal can be the top of a run, so each run tree is held to the system caps; a goal above one that is already
/// over isn't reported again.
#[test]
fn ac_run_06_call_tree_over_the_cap_is_rejected_statically() {
    let fan = |name: &str, callee: &str, n: u64| {
        let lines: String = (0..n).map(|i| format!("        c{i} = {callee}(x)\n")).collect();
        format!("goal {name}(x: Number) -> Number:\n    call:\n{lines}    plan: \"x\"\n\n")
    };
    let leaf = "goal Leaf(x: Number) -> Number:\n    plan: \"x\"\n\n";
    program(&format!("{leaf}{}", fan("Wide", "Leaf", limits::MAX_GOAL_CALLS - 1)));
    let text = format!(
        "{leaf}{}{}",
        fan("Wide", "Leaf", limits::MAX_GOAL_CALLS),
        fan("Top", "Wide", 1)
    );
    let d = only(&text);
    assert_eq!(d.code, Code::CallLimitExceeded);
    assert_eq!(d.message, "Too many goals were called while running `Wide`.");
    assert_eq!(
        d.notes,
        [format!(
            "it would run {} goals, counting itself, but its limit is {}",
            limits::MAX_GOAL_CALLS + 1,
            limits::MAX_GOAL_CALLS
        )]
    );
}

/// `max_call_depth` counts the calls below the top of the run (`runtime/30` §7).
#[test]
fn call_depth_over_the_cap_is_rejected_statically() {
    let chain = |n: u64| {
        let mut text = "goal G0(x: Number) -> Number:\n    plan: \"x\"\n".to_owned();
        for i in 1..=n {
            text.push_str(&format!(
                "\ngoal G{i}(x: Number) -> Number:\n    call:\n        y = G{}(x)\n    plan: \"x\"\n",
                i - 1
            ));
        }
        text
    };
    program(&chain(limits::MAX_CALL_DEPTH));
    let d = only(&chain(limits::MAX_CALL_DEPTH + 2));
    assert_eq!(d.code, Code::CallLimitExceeded);
    assert_eq!(
        d.message,
        format!(
            "Goals call each other too deeply while running `G{}`.",
            limits::MAX_CALL_DEPTH + 1
        )
    );
    assert_eq!(
        d.notes,
        [format!(
            "its calls would nest {} deep, but its limit is {}",
            limits::MAX_CALL_DEPTH + 1,
            limits::MAX_CALL_DEPTH
        )]
    );
}

/// The recursive-type label points at the field that leads back, even when a duplicate field comes first.
#[test]
fn recursive_type_label_survives_a_duplicate_field() {
    let text = "type Node:\n    a: Number\n    a: Number\n    next: Node?\n";
    let d = analyze_str(text).1;
    let d = d.iter().find(|d| d.code == Code::RecursiveType).expect("recursive");
    assert_eq!(d.labels.len(), 1);
    let start = d.labels[0].span.start;
    assert_eq!(&text[start..start + 4], "next");
}

/// An example that calls another goal gets advice fit for an example, not for a `call:` block.
#[test]
fn example_calling_another_goal_says_what_examples_may_call() {
    let text = "goal Half(x: Number) -> Number:\n    plan: \"x\"\n\ngoal Double(x: Number) -> Number:\n    plan: \"x\"\n    examples:\n        - Half(2) == 1\n";
    let d = only(text);
    assert_eq!(d.code, Code::InvalidCall);
    assert_eq!(d.message, "An example can only call `Double`, the goal it belongs to.");
}

/// A goal with a repeated parameter still takes as many inputs as it lists, so calls to it aren't reported again.
#[test]
fn duplicate_parameter_keeps_the_goal_arity() {
    let text = "goal Pair(a: Number, a: Number) -> Number:\n    plan: \"x\"\n\n\
                goal G(x: Number) -> Number:\n    call:\n        p = Pair(x, x)\n        q = Pair(x)\n    plan: \"x\"\n";
    assert_eq!(codes(text), [Code::DuplicateDeclaration, Code::CallArityMismatch]);
    let d = &analyze_str(text).1[1];
    assert_eq!(d.message, "`Pair` needs 2 inputs, but got 1.");
}

#[test]
fn ac_cmp_03_independent_errors_from_three_phases() {
    let text = repo_file("tests/golden/sema/reject/independent_errors.velme");
    assert_eq!(
        codes(&text),
        [Code::UnexpectedToken, Code::UnknownType, Code::CallCycle]
    );
}

// ---- conditional calls (`language/12` §4.1) ----

/// The goal `name` of the golden `conditional_calls.velme`.
fn conditional(name: &str) -> velme_sema::hir::Goal {
    let p = program(&repo_file("tests/golden/sema/accept/conditional_calls.velme"));
    p.goals
        .into_iter()
        .find(|g| g.name == name)
        .expect("a goal of the golden file")
}

/// `Half`, `Pair` and `Open(on: Boolean, x: Number)` whose call block is `lines`.
fn gated(lines: &str) -> String {
    format!(
        "goal Half(x: Number) -> Number:\n    plan: \"x\"\n\ngoal Pair(a: Number, b: Number) -> Number:\n    plan: \"x\"\n\n\
         goal Open(on: Boolean, x: Number) -> Number:\n    call:\n{lines}    plan: \"x\"\n"
    )
}

#[test]
fn ac_goal_23_condition_must_be_boolean() {
    let d = only(&gated("        when x:\n            a = Half(x)\n"));
    assert_eq!(d.code, Code::TypeMismatch);
    assert_eq!(d.message, "Expected Boolean, but got Number.");
}

/// Arms that bind one name to types with no join are `VL0204`, and the help names both arms (R-GOAL-28, D-192).
#[test]
fn arm_types_without_a_join_are_vl0204() {
    let source = format!(
        "goal Label(x: Number) -> Text:\n    plan: \"x\"\n\n{}",
        gated("        when on:\n            price = Half(x)\n        otherwise:\n            price = Label(x)\n")
    );
    let d = only(&source);
    assert_eq!(d.code, Code::TypeMismatch);
    assert_eq!(d.message, "Expected Number, but got Text.");
    assert_eq!(
        d.help.as_deref(),
        Some(
            "`price` is Number in `when on` and Text in `otherwise`; every arm's `price` must be the same kind of value"
        )
    );
}

#[test]
fn ac_goal_24_arms_bind_the_same_names() {
    // Each name is reported against the arm that lacks it.
    let (_, diags) = analyze_str(&gated(
        "        when on:\n            price = Half(x)\n        otherwise:\n            cost = Half(x)\n",
    ));
    let found: Vec<(Code, &str)> = diags.iter().map(|d| (d.code, d.message.as_str())).collect();
    assert_eq!(
        found,
        [
            (
                Code::BranchMismatch,
                "Every choice in this block must make the same values — `cost` is missing from the `when on` choice."
            ),
            (
                Code::BranchMismatch,
                "Every choice in this block must make the same values — `price` is missing from the `otherwise` choice."
            ),
        ]
    );
    let (_, diags) = analyze_str(&gated(
        "        choose:\n            when on:\n                a = Half(x)\n            when x > 1:\n                \
         b = Half(x)\n",
    ));
    let messages: Vec<&str> = diags.iter().map(|d| d.message.as_str()).collect();
    assert_eq!(
        messages,
        [
            "Every choice in this block must make the same values — `b` is missing from the `when on` choice.",
            "Every choice in this block must make the same values — `a` is missing from the `when x > 1` choice.",
        ]
    );
}

#[test]
fn ac_goal_25_name_without_otherwise_is_optional() {
    let open = "        when on:\n            price = Half(x)\n";
    let d = only(&gated(&format!("{open}        next = Half(price)\n")));
    assert_eq!(d.code, Code::TypeMismatch);
    assert_eq!(d.message, "Expected Number, but got Number?.");
    assert!(
        d.help.as_deref().is_some_and(|h| h.contains("add `otherwise:`")),
        "{d:#?}"
    );
    // With `otherwise:` the name is `Number`.
    let p = program(&gated(&format!(
        "{open}        otherwise:\n            price = Half(x)\n        next = Half(price)\n"
    )));
    let goal = p.goals.iter().find(|g| g.name == "Open").expect("Open");
    assert_eq!(goal.gates[0].names, [("price".to_owned(), Type::Number)]);
    // An optional name stays `T?`, never `T??` (R-GOAL-28).
    let p = program(&gated(&format!("{open}        maybe = Half(x)\n")));
    let goal = p.goals.iter().find(|g| g.name == "Open").expect("Open");
    assert_eq!(
        goal.gates[0].names,
        [("price".to_owned(), Type::Optional(Box::new(Type::Number)))]
    );
}

#[test]
fn ac_goal_27_final_block_binding_result_is_wired() {
    let price = conditional("Price");
    assert_eq!(price.kind, GoalKind::Wired);
    assert!(price.plan.is_none());
    let checkout = conditional("Checkout");
    assert_eq!(checkout.kind, GoalKind::Wired);
    // A block whose arms bind `result` but isn't last never parses (R-GOAL-23).
    let d = only(&gated(
        "        when on:\n            result = Half(x)\n        otherwise:\n            result = Half(x)\n        \
         y = Half(x)\n",
    ));
    assert_eq!(d.code, Code::UnexpectedToken);
}

#[test]
fn ac_goal_28_blocks_are_one_node_and_arms_run_in_sub_waves() {
    let checkout = conditional("Checkout");
    let waves: Vec<(&str, usize)> = checkout.bindings.iter().map(|b| (b.name.as_str(), b.wave)).collect();
    assert_eq!(
        waves,
        [
            ("total", 1),
            ("price", 2),
            ("price", 2),
            ("gift", 2),
            ("gift", 2),
            ("result", 3)
        ]
    );
    assert_eq!(checkout.gates.iter().map(|g| g.wave).collect::<Vec<_>>(), [2, 2]);
    // The taken arm's lines that use each other run in sub-waves.
    let price = conditional("Price");
    let steps: Vec<(&str, Option<usize>)> = price
        .bindings
        .iter()
        .map(|b| (b.name.as_str(), b.arm.map(|a| a.step)))
        .collect();
    assert_eq!(
        steps,
        [
            ("total", None),
            ("off", Some(1)),
            ("result", Some(2)),
            ("off", Some(1)),
            ("result", Some(2))
        ]
    );
    assert_eq!(price.gates[0].wave, 2);
}

/// Every arm binds the same names, so the `when` arm's 3 calls are a call of `Trio`, a wired goal making 2 more, and
/// the `otherwise` arm's 1 is a call of `Half`.
#[test]
fn ac_goal_29_most_expensive_arm_counts() {
    let goal = |calls: &str| {
        format!(
            "goal Half(x: Number) -> Number:\n    plan: \"x\"\n\n\
             goal Trio(x: Number) -> Number:\n    call:\n        a = Half(x)\n        result = Half(a)\n\n\
             goal G(on: Boolean, x: Number) -> Number:\n    budget calls={calls}\n    call:\n        when on:\n            \
             a = Trio(x)\n        otherwise:\n            a = Half(x)\n    plan: \"x\"\n"
        )
    };
    let d = only(&goal("3"));
    assert_eq!(d.code, Code::CallLimitExceeded);
    assert_eq!(d.notes, ["it would run 4 goals, counting itself, but its limit is 3"]);
    program(&goal("4"));
}

#[test]
fn ac_chk_17_condition_narrows_like_a_check() {
    let src = |cond: &str| {
        format!(
            "type Coupon:\n    valid: Boolean\n\ntype Order:\n    coupon: Coupon?\n\n\
             goal Half(o: Order) -> Number:\n    plan: \"x\"\n\n\
             goal G(order: Order) -> Number:\n    call:\n        when {cond}:\n            a = Half(order)\n    \
             plan: \"x\"\n"
        )
    };
    assert_eq!(only(&src("order.coupon.valid")).code, Code::NullableAccess);
    program(&src("order.coupon is not empty and order.coupon.valid"));
}

/// R-GOAL-27: a `when` arm's arguments are narrowed by its own condition; an `otherwise` arm's aren't, nor is a
/// `choose` arm by an earlier arm's condition being false.
#[test]
fn when_arm_arguments_are_narrowed_by_its_condition() {
    let src = |block: &str| {
        format!(
            "type Coupon:\n    code: Text\n\ntype Order:\n    coupon: Coupon?\n\n\
             goal Redeem(c: Coupon) -> Number:\n    plan: \"x\"\n\n\
             goal Code(t: Text) -> Number:\n    plan: \"x\"\n\n\
             goal G(order: Order) -> Number:\n    call:\n{block}    plan: \"x\"\n"
        )
    };
    let p = program(&src(
        "        when order.coupon is not empty:\n            c = Redeem(order.coupon)\n            \
         d = Code(order.coupon.code)\n",
    ));
    let goal = p.goals.iter().find(|g| g.name == "G").expect("G");
    assert_eq!(goal.bindings[0].args[0].ty, Type::Record(velme_sema::hir::TypeId(0)));
    let d = only(&src(
        "        when order.coupon is not empty:\n            c = Redeem(order.coupon)\n        otherwise:\n            \
         c = Redeem(order.coupon)\n",
    ));
    assert_eq!(d.code, Code::TypeMismatch);
    let d = only(&src(
        "        choose:\n            when order.coupon is empty:\n                c = Code(\"none\")\n            \
         when true:\n                c = Redeem(order.coupon)\n",
    ));
    assert_eq!(d.code, Code::TypeMismatch);
}

// ---- `for` bindings (`language/12` §4.2) ----

/// The goal `name` of the golden `for_calls.velme`.
fn looped(name: &str) -> velme_sema::hir::Goal {
    let p = program(&repo_file("tests/golden/sema/accept/for_calls.velme"));
    p.goals
        .into_iter()
        .find(|g| g.name == name)
        .expect("a goal of the golden file")
}

/// `CityReport(name: Text) -> Report`, `Score(player: Number) -> Number` and `G(players: List<Number>, player:
/// Number, total: Number)` whose call block is `lines`.
fn for_goal(lines: &str) -> String {
    format!(
        "type Report:\n    city: Text\n\ngoal CityReport(name: Text) -> Report:\n    plan: \"x\"\n\n\
         goal Score(player: Number) -> Number:\n    plan: \"x\"\n\n\
         goal G(players: List<Number>, player: Number, total: Number) -> Number:\n    call:\n{lines}    plan: \"x\"\n"
    )
}

/// `reports = for c in cities: CityReport(c)` is a `List<Report>`; its argument reads the item, and a `for` over an
/// earlier binding runs a wave after it (R-GOAL-30, R-GOAL-14).
#[test]
fn ac_goal_31_for_binding_is_a_list_of_the_child_outputs() {
    let goal = looped("Reports");
    let reports = &goal.bindings[0];
    let report = Type::Record(velme_sema::hir::TypeId(1));
    assert_eq!(reports.ty, Type::List(Box::new(report.clone())));
    let each = reports.each.as_ref().expect("a `for` binding");
    assert_eq!(each.item, "c");
    assert_eq!(each.list.kind, velme_sema::hir::ExprKind::Input { index: 0 });
    assert_eq!(reports.args[0].kind, velme_sema::hir::ExprKind::Item);
    assert_eq!(reports.args[0].ty, Type::Text);
    let waves: Vec<(&str, usize)> = goal.bindings.iter().map(|b| (b.name.as_str(), b.wave)).collect();
    assert_eq!(waves, [("reports", 1), ("found", 1), ("again", 2)]);
    // `result` may be a `for` line, typed as the list.
    let wired = looped("Wired");
    assert_eq!(wired.kind, GoalKind::Wired);
    assert_eq!(wired.bindings[0].ty, Type::List(Box::new(report)));
}

/// The item can't take a name already used by an input or a `call` line, its own included (R-GOAL-29).
#[test]
fn ac_goal_32_item_named_like_an_input_is_vl0306() {
    let d = only(&for_goal("        scores = for player in players: Score(player)\n"));
    assert_eq!(d.code, Code::DuplicateBinding);
    assert_eq!(d.message, "`player` is already used in this goal.");
    for lines in [
        "        scores = for scores in players: Score(scores)\n",
        "        scores = for later in players: Score(later)\n        later = Score(total)\n",
    ] {
        assert_eq!(codes(&for_goal(lines)), [Code::DuplicateBinding], "{lines}");
    }
    // The item is only in its own line's arguments.
    let d = only(&for_goal(
        "        scores = for p in players: Score(p)\n        next = Score(p)\n",
    ));
    assert_eq!(d.code, Code::UnknownName);
}

/// A `for` over something that isn't a list is `VL0204`; over a block's name with no `otherwise` arm, the help says to
/// add one (R-GOAL-29, R-GOAL-28).
#[test]
fn ac_goal_36_for_over_a_non_list_is_vl0204() {
    let d = only(&for_goal("        scores = for c in total: Score(c)\n"));
    assert_eq!(d.code, Code::TypeMismatch);
    assert_eq!(d.message, "Expected a list, but got Number.");
    let open = "type City:\n    name: Text\n\ngoal Cities(x: Number) -> List<City>:\n    plan: \"x\"\n\n\
                goal Name(city: City) -> Text:\n    plan: \"x\"\n\n\
                goal G(on: Boolean, x: Number) -> Number:\n    call:\n        when on:\n            \
                cities = Cities(x)\n        names = for c in cities: Name(c)\n    plan: \"x\"\n";
    let d = only(open);
    assert_eq!(d.code, Code::TypeMismatch);
    assert_eq!(d.message, "Expected a list, but got List<City>?.");
    assert!(
        d.help.as_deref().is_some_and(|h| h.contains("add `otherwise:`")),
        "{d:#?}"
    );
}

/// A `when` arm's condition narrows its arguments and its `for` lists; its `otherwise` arm, and a `choose` arm whose
/// own condition doesn't narrow, aren't narrowed (R-GOAL-27, R-TYP-22).
#[test]
fn ac_goal_38_arm_condition_narrows_call_arguments_and_for_lists() {
    let src = |block: &str| {
        format!(
            "type Coupon:\n    code: Text\n\ntype Line:\n    qty: Number\n\n\
             type Order:\n    coupon: Coupon?\n    lines: List<Line>?\n\n\
             goal Redeem(c: Coupon) -> Number:\n    plan: \"x\"\n\n\
             goal Price(line: Line) -> Number:\n    plan: \"x\"\n\n\
             goal Zero(order: Order) -> Number:\n    plan: \"x\"\n\n\
             goal Zeros(order: Order) -> List<Number>:\n    plan: \"x\"\n\n\
             goal G(order: Order) -> Number:\n    call:\n{block}    plan: \"x\"\n"
        )
    };
    program(&src(
        "        when order.coupon is not empty:\n            c = Redeem(order.coupon)\n",
    ));
    program(&src(
        "        when order.lines is not empty:\n            prices = for l in order.lines: Price(l)\n",
    ));
    let otherwise = src(
        "        when order.coupon is empty:\n            c = Zero(order)\n        otherwise:\n            \
         c = Redeem(order.coupon)\n",
    );
    assert_eq!(codes(&otherwise), [Code::TypeMismatch]);
    let otherwise = src(
        "        when order.lines is empty:\n            p = Zeros(order)\n        otherwise:\n            \
         p = for l in order.lines: Price(l)\n",
    );
    assert_eq!(codes(&otherwise), [Code::TypeMismatch]);
    let choose = src(
        "        choose:\n            when order.coupon is empty:\n                c = Zero(order)\n            \
         when order.lines is not empty:\n                c = Redeem(order.coupon)\n",
    );
    assert_eq!(codes(&choose), [Code::TypeMismatch]);
}

/// A goal whose calls go through a `for` line isn't held to `max_goal_calls` statically, nor are its callers: its
/// item count is known only at run time, which meters it (R-GOAL-30, D-181); depth still is.
#[test]
fn for_lines_leave_the_call_count_to_run_time() {
    let fan = |name: &str, callee: &str, n: u64| {
        let lines: String = (0..n).map(|i| format!("        c{i} = {callee}(x)\n")).collect();
        format!("goal {name}(x: Number) -> Number:\n    call:\n{lines}    plan: \"x\"\n\n")
    };
    let leaf = "goal Leaf(x: Number) -> Number:\n    plan: \"x\"\n\n";
    let looped = "goal Each(xs: List<Number>) -> Number:\n    budget calls=2\n    call:\n        \
                  ys = for x in xs: Wide(x)\n    plan: \"x\"\n\n";
    program(&format!(
        "{leaf}{}{looped}",
        fan("Wide", "Leaf", limits::MAX_GOAL_CALLS - 1)
    ));
    // The same goals without the `for` line are over the limit of 2.
    let plain = looped.replace("for x in xs: Wide(x)", "Wide(1)");
    let plain = plain.replace("ys = Wide(1)", "ys = Wide(1)\n        zs = Leaf(1)");
    let d = only(&format!("{leaf}{}{plain}", fan("Wide", "Leaf", 1)));
    assert_eq!(d.code, Code::CallLimitExceeded);
}

#[test]
fn ac_goal_20_invalid_or_repeated_effects() {
    let d = only("goal G() -> Text:\n    effects network\n    plan: \"p\"\n");
    assert_eq!(d.code, Code::InvalidEffects);
    assert_eq!(
        d.message,
        "`network` isn't an effect Velme knows. Effects are: clock, random, read, fetch, write."
    );
    // P4k review: a repeat has a message of its own, not the unknown-name one that lists it. The second `read` is the
    // one reported.
    let d = only("goal G() -> Text:\n    effects read, read\n    plan: \"p\"\n");
    assert_eq!(d.code, Code::InvalidEffects);
    assert_eq!(d.message, "`read` is listed twice in `G`'s `effects` line.");
    assert_eq!(d.span.start, "goal G() -> Text:\n    effects read, ".len());
    let program = program("goal G() -> Text:\n    effects write, fetch\n    plan: \"p\"\n");
    assert_eq!(program.goals[0].effects, ["fetch", "write"]);
}

#[test]
fn ac_goal_21_effects_are_transitive() {
    let source = "goal Child() -> Text:\n    effects fetch\n    plan: \"p\"\ngoal Parent() -> Text:\n    call:\n        result = Child()\n";
    let d = only(source);
    assert_eq!(d.code, Code::EffectNotDeclared);
    assert_eq!(
        d.message,
        "`Parent` calls `Child`, which uses `fetch` — add `fetch` to `Parent`'s `effects` line."
    );
    // Declaring it, or more, is enough; a child called twice, or in a `for` line, is reported once per effect.
    program(&source.replace("Parent() -> Text:\n", "Parent() -> Text:\n    effects fetch, read\n"));
    let twice = "goal Child(x: Number) -> Text:\n    effects clock, fetch\n    plan: \"p\"\n\
                 goal Parent(xs: List<Number>) -> Text:\n    call:\n        a = Child(1)\n        \
                 b = for x in xs: Child(x)\n    plan: \"p\"\n";
    let (_, diags) = analyze_str(twice);
    let found: Vec<_> = diags.iter().map(|d| (d.code, d.message.as_str())).collect();
    assert_eq!(found.len(), 2, "{diags:#?}");
    assert!(found.iter().all(|(code, _)| *code == Code::EffectNotDeclared));
    assert!(found[0].1.contains("uses `clock`") && found[1].1.contains("uses `fetch`"));
}

#[test]
fn ac_chk_19_effect_operations_are_not_callable_in_checks() {
    let d = only("goal G() -> Number:\n    plan: \"p\"\n    check:\n        - result == now_ms()\n");
    assert_eq!(d.code, Code::UnknownName);
    assert_eq!(
        d.help.as_deref(),
        Some("`now_ms` uses the `clock` effect, and checks never use effects")
    );
}

/// P4 gate F5: the help names where the effect operation was written: a `when` condition or a domain's condition, not
/// a check. A goal call's argument never reaches it: an expression there is refused first (`VL0303`, "A call's
/// inputs can only be names…"), and a builtin's argument belongs to the condition or check around it.
#[test]
fn p4_gate_f5_the_effect_help_names_a_condition_rather_than_a_check() {
    let condition = only(&gated("        when now_ms() > x:\n            a = Half(x)\n"));
    let argument = only(&gated(
        "        when length(read_text(\"a\")) > x:\n            a = Half(x)\n",
    ));
    let domain = only("type Late = Number where value > now_ms()\n");
    for d in [&condition, &argument] {
        assert_eq!(d.code, Code::UnknownName);
    }
    let helps: Vec<String> = [&condition, &argument, &domain]
        .iter()
        .map(|d| format!("{}: {}", d.code.as_str(), d.help.as_deref().unwrap_or_default()))
        .collect();
    insta::assert_snapshot!("p4_gate_f5_effect_help_by_place", helps.join("\n"));
}

#[test]
fn ac_blt_35_overload_flags_keep_list_and_text_checks_callable() {
    use velme_builtins::{Builtin, Shape};
    for name in ["length", "contains"] {
        let builtin = Builtin::find(name).expect("mixed builtin");
        assert!(builtin.in_checks && builtin.in_ir);
        assert!(builtin.signatures.iter().any(|s| s.in_checks));
        let maps: Vec<_> = builtin
            .signatures
            .iter()
            .filter(|s| matches!(s.params.first(), Some(Shape::Map(..))))
            .collect();
        assert_eq!(maps.len(), 1);
        assert!(maps.iter().all(|s| s.in_ir && !s.in_checks));
    }
    for name in ["get", "keys", "values", "entries", "group_by", "to_map"] {
        let builtin = Builtin::find(name).expect("IR-only builtin");
        assert!(builtin.in_ir && !builtin.in_checks);
        assert!(builtin.signatures.iter().all(|s| s.in_ir && !s.in_checks));
        let text = format!(
            "language: velme/0.3\n\ngoal G(xs: List<Number>) -> Number:\n    plan: \"x\"\n    check:\n        - {name}(xs) == 1\n"
        );
        assert!(!codes(&text).is_empty(), "{name} must not be callable in a check");
    }
    program(
        "language: velme/0.3\n\ngoal G(xs: List<Number>, t: Text) -> Number:\n    plan: \"x\"\n    check:\n        - length(xs) >= 0\n        - length(t) >= 0\n        - contains(xs, 1) or not contains(xs, 1)\n",
    );
}

#[test]
fn check_round_mode_must_be_a_valid_literal() {
    let d = only(&check_item("x: Number", "Number", "round(x, 2, \"nearest\") == 1"));
    assert_eq!(d.code, Code::TypeMismatch);
    for mode in ["half_up", "half_even", "half_down", "up", "down", "ceiling", "floor"] {
        program(&check_item(
            "x: Number",
            "Number",
            &format!("round(x, 2, \"{mode}\") == 1"),
        ));
    }
}

#[test]
fn ac_syn_31_field_keys_and_lints() {
    let check = |fields: &str| codes(&format!("language: velme/0.6\ntype Event:\n    {fields}\n"));
    assert!(check("as: Text\n    likes as '+1': Number\n    createdAt as '': Text").is_empty());
    assert!(check("as as 'x': Text").is_empty());
    assert!(codes("language: velme/0.6\ngoal G(as: Text) -> Text:\n    plan: 'x'\n").is_empty());
    assert_eq!(check("x as 'x': Text"), [Code::LintWarning]);
    for fields in [
        "a as 'b': Text\n    b: Text",
        r"a as 'type': Text
    b as '\u{74}ype': Text",
    ] {
        assert_eq!(check(fields), [Code::DuplicateDeclaration]);
    }
    assert_eq!(
        codes("language: velme/0.6\ntype Checked where value.a != '':\n    a as 'k': Text\n    b as 'k': Text\n"),
        [Code::DuplicateDeclaration]
    );
    assert_eq!(
        codes("language: velme/0.6\ngoal G(createdAt: Text) -> Text:\n    plan: 'x'\n"),
        [Code::LintWarning]
    );
    assert_eq!(
        codes(
            "language: velme/0.6\ngoal Make() -> Text:\n    plan: 'x'\ngoal G() -> Text:\n    call:\n        createdAt = Make()\n    plan: 'use createdAt'\n"
        ),
        [Code::LintWarning]
    );
}

/// P16c review A F4: the goal after an unfinished `a.` is still declared, so its caller adds no `VL0301`.
#[test]
fn ac_syn_30_review_a_f4_no_unknown_goal_after_a_trailing_dot() {
    let src = "language: velme/0.5\ngoal G() -> Text:\n    check:\n        - result == (a.\n\ngoal Good() -> Text:\n    plan: \"ok\"\n\ngoal H() -> Text:\n    call:\n        result = Good()\n";
    assert_eq!(codes(src), [Code::UnexpectedToken]);
    // Review 3 also covers the word-field grammar.
    assert_eq!(codes(&src.replace("0.5", "0.6")), [Code::UnexpectedToken]);
}
