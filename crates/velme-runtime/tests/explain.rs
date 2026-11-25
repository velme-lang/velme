//! Explain mode (`runtime/30` §9): waves in plain words, from the program alone.
// `clippy.toml` allows these in `#[test]` bodies only; the helpers below are test code too.
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use velme_runtime::explain;
use velme_test_support::{goal_id, program};

const SOURCE: &str = "language: velme/0.3

goal Base(n: Number) -> Number:
    call:
        inner = Plain(n)
    plan: \"Return the inner number.\"

goal Plain(n: Number) -> Number:
    call:
        result = Leaf(n)

goal Leaf(n: Number) -> Number:
    plan: \"Return n. Nothing else happens here.\"

goal Abbrev(n: Number) -> Number:
    plan: \"Use the player's avg. score, e.g. 820. Then stop.\"

goal Top(n: Number) -> Number:
    call:
        a = Base(n)
        b = Leaf(n)
        c = Plain(a)
    plan: \"Add a, b and c.\"
";

/// A wave of one binding is "First:" / "Then:", several are "At the same time:"; a callee's line is its name in words and
/// its plan's first sentence, or ``run `Child` `` when it has none; a wired goal ends with its answer (R-RUN-22).
#[test]
fn ac_run_10_explain_words_the_waves() {
    let program = program(SOURCE);
    let text = explain(&program, goal_id(&program, "Top"), SOURCE).expect("explained");
    assert_eq!(
        text,
        "Top\n\
         At the same time:\n  - Base — Return the inner number.\n  - Leaf — Return n.\n\
         Then: Plain — run `Plain`\n\
         Finally: Add a, b and c.\n"
    );
    let wired = explain(&program, goal_id(&program, "Plain"), SOURCE).expect("explained");
    assert_eq!(wired, "Plain\nFirst: Leaf — Return n.\nThe answer is `result`.\n");
    let leaf = explain(&program, goal_id(&program, "Leaf"), SOURCE).expect("explained");
    assert_eq!(leaf, "Leaf\nThis goal calls no others: Return n.\n");
}

/// An abbreviation doesn't end a plan's first sentence: only a stop before a capital letter or the end does.
#[test]
fn a_plans_first_sentence_survives_abbreviations() {
    let program = program(SOURCE);
    let text = explain(&program, goal_id(&program, "Abbrev"), SOURCE).expect("explained");
    assert_eq!(
        text,
        "Abbrev\nThis goal calls no others: Use the player's avg. score, e.g. 820.\n"
    );
}

/// AC-RUN-21's explain half: a conditional block reads "When …:" / "Otherwise:", each arm's lines under it, alone in its
/// wave or as one item of "At the same time:" (R-RUN-29).
#[test]
fn ac_run_21_explain_words_conditional_blocks() {
    let source = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/golden/sema/accept/conditional_calls.velme"
    ))
    .expect("golden file");
    let program = program(&source);
    let text = explain(&program, goal_id(&program, "Checkout"), &source).expect("explained");
    assert_eq!(
        text,
        "Checkout\n\
         First: Subtotal — Add up the prices.\n\
         At the same time:\n\
         \x20 - When order.member:\n\
         \x20     Member price — Take ten percent off.\n\
         \x20   Otherwise:\n\
         \x20     List price — Keep the total.\n\
         \x20 - When total > 500:\n\
         \x20     Big gift — Pick a big gift.\n\
         \x20   When total > 100:\n\
         \x20     Small gift — Pick a small gift.\n\
         Then: Make receipt — Write the receipt.\n\
         The answer is `result`.\n"
    );
    let text = explain(&program, goal_id(&program, "Price"), &source).expect("explained");
    assert_eq!(
        text,
        "Price\n\
         First: Subtotal — Add up the prices.\n\
         Then:\n\
         \x20 When order.coupon is not empty:\n\
         \x20   Redeem — Give the coupon's discount.\n\
         \x20   Member price — Take ten percent off.\n\
         \x20 Otherwise:\n\
         \x20   List price — Keep the total.\n\
         \x20   List price — Keep the total.\n\
         The answer is `result`.\n"
    );
}

/// AC-RUN-22's and AC-GOAL-30's explain half: a `for` binding reads "For each c in cities: …", alone in its wave, as
/// one item of "At the same time:", or in a `when` arm (R-RUN-30, R-GOAL-16).
#[test]
fn ac_goal_30_explain_words_for_bindings() {
    let source = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/golden/sema/accept/for_calls.velme"
    ))
    .expect("golden file");
    let program = program(&source);
    let text = explain(&program, goal_id(&program, "Reports"), &source).expect("explained");
    assert_eq!(
        text,
        "Reports\n\
         At the same time:\n\
         \x20 - For each c in cities: City report — Describe the city.\n\
         \x20 - Cities — Look the cities up.\n\
         Then: For each city in found: City report — Describe the city.\n\
         Finally: Keep the reports.\n"
    );
    let text = explain(&program, goal_id(&program, "Total"), &source).expect("explained");
    assert_eq!(
        text,
        "Total\n\
         First:\n\
         \x20 When order.lines is not empty:\n\
         \x20   For each l in order.lines: Price — Price one line.\n\
         Finally: Add up the prices.\n"
    );
}

/// The plan row's explain item for effects: `runtime/30` R-RUN-22 says nothing of a goal's `effects`, so a goal that
/// declares them, and its callers, explain exactly as their pure twins do.
#[test]
fn effects_leave_the_explanation_unchanged() {
    let effectful = SOURCE
        .replace(
            "goal Leaf(n: Number) -> Number:\n",
            "goal Leaf(n: Number) -> Number:\n    effects clock, fetch\n",
        )
        .replace(
            "goal Plain(n: Number) -> Number:\n",
            "goal Plain(n: Number) -> Number:\n    effects clock, fetch\n",
        )
        .replace(
            "goal Base(n: Number) -> Number:\n",
            "goal Base(n: Number) -> Number:\n    effects clock, fetch\n",
        )
        .replace(
            "goal Top(n: Number) -> Number:\n",
            "goal Top(n: Number) -> Number:\n    effects clock, fetch\n",
        );
    let pure = program(SOURCE);
    let with = program(&effectful);
    for goal in ["Top", "Plain", "Leaf"] {
        assert_eq!(
            explain(&with, goal_id(&with, goal), &effectful),
            explain(&pure, goal_id(&pure, goal), SOURCE),
            "{goal}"
        );
    }
}
