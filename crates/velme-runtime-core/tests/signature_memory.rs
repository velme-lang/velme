//! The working memory a Check signature and `locked` are charged (`tooling/42` R-WEB-16, R-WEB-18, INV-5) covers what
//! building them takes.
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use velme_runtime_core::embed::bindings;
use velme_runtime_core::locked;
use velme_sema::hir::GoalId;

/// What an allocator may add to each block.
const BLOCK: usize = 16;

thread_local! {
    /// This thread's live bytes and their peak, so the test harness's other threads don't count.
    static LIVE: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
}

struct Counting;

fn count(change: impl FnOnce(usize) -> usize) {
    let _ = LIVE.try_with(|live| {
        let (held, peak) = live.get();
        let held = change(held);
        live.set((held, peak.max(held)));
    });
}

// SAFETY: every call goes to `System` unchanged. The counter is a const-initialized `Cell`, which never allocates.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(|held| held + layout.size() + BLOCK);
        // SAFETY: the caller's contract is `System`'s.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        count(|held| held.saturating_sub(layout.size() + BLOCK));
        // SAFETY: `ptr` came from `System` with this layout.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn lines(n: usize, line: impl Fn(usize) -> String) -> String {
    (0..n).map(line).collect()
}

/// AC-WEB-15: the peak of `bindings::signature` stays within its charge for the sources that take the most of each
/// kind. Pointers are at most half as wide in the browser.
#[test]
fn ac_web_15_signature_charge_covers_its_peak() {
    // Unoptimized, analysis of the longest operator chain needs more than a test thread's stack.
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(measure)
        .expect("a thread")
        .join()
        .expect("every peak is covered");
}

fn measure() {
    let goal = |params: &str| format!("goal G({params}) -> Number:\n    plan: \"x\"\n");
    let sum = |n: usize| format!("value{}>1", "+1".repeat(n));
    let using = |n: usize| {
        format!(
            "type All:\n{}{}",
            lines(n, |i| format!("    f{i}: T{i}\n")),
            goal("all: All")
        )
    };
    let quad = [sum(15), sum(15), sum(15), sum(15)].join(" and ");
    let members = lines(999, |i| format!("\"{i}\", ")) + "\"x\"";
    for (case, source) in [
        ("one goal", goal("x: Number")),
        (
            "conditions",
            lines(1123, |i| format!("type T{i} = Number where {quad}\n")) + &using(1123),
        ),
        (
            "long conditions",
            lines(480, |i| format!("type T{i} = Number where {}\n", sum(240))) + &using(480),
        ),
        (
            "small domains",
            lines(4000, |i| format!("type T{i} = Number where value>1\n")) + &using(4000),
        ),
        (
            "closed sets",
            lines(30, |i| format!("type T{i} = Text one of {members}\n")) + &using(30),
        ),
        (
            "wide record",
            format!(
                "type R:\n{}{}",
                lines(12_000, |i| format!("    f{i}: Text\n")),
                goal("r: R")
            ),
        ),
        (
            "small records",
            lines(4000, |i| format!("type T{i}:\n    a: Text\n")) + &using(4000),
        ),
        (
            "nested lists",
            format!(
                "type R:\n{}{}",
                lines(1200, |i| format!(
                    "    f{i}: {}Text{}\n",
                    "List<".repeat(28),
                    ">".repeat(28)
                )),
                goal("r: R")
            ),
        ),
        (
            "goals",
            lines(4000, |i| format!("goal G{i}() -> Date:\n    plan: \"x\"\n")),
        ),
        (
            "parameters",
            goal(&(lines(9000, |i| format!("p{i}: Text, ")) + "last: Text")),
        ),
    ] {
        let source = format!("language: velme/0.5\n{source}");
        assert!(source.len() <= 256 * 1024, "{case}: {}", source.len());
        let program = velme_test_support::program(&source);
        covers(case, |reserve| bindings::signature(&program, &source, reserve));
    }
}

/// Requires what `make` allocates at its peak to stay within what it reserves.
fn covers<T>(case: &str, make: impl FnOnce(&mut dyn FnMut(u64) -> bool) -> Option<T>) {
    let mut charge = 0;
    let start = LIVE.with(|live| {
        let (held, _) = live.get();
        live.set((held, held));
        held
    });
    let made = make(&mut |bytes| {
        charge = bytes;
        true
    });
    let peak = LIVE.with(Cell::get).1 - start;
    assert!(made.is_some(), "{case}");
    assert!(peak as u64 <= charge, "{case}: peak {peak} over charge {charge}");
}

/// AC-WEB-18: the same for `locked`, with every goal usable, with none, and with one that every other goal calls or that
/// calls the most.
#[test]
fn ac_web_18_locked_charge_covers_its_peak() {
    let leaf = |i: usize| format!("goal G{i}() -> Date:\n    plan: \"x\"\n");
    let calls = |name: &str, n: usize| {
        let last = "        result = G0()\n";
        format!(
            "goal {name}() -> Date:\n    call:\n{}{last}",
            lines(n, |i| format!("        a{i} = G0()\n"))
        )
    };
    for (case, source) in [
        ("one goal", leaf(0)),
        ("goals", lines(4000, leaf)),
        ("callers", leaf(0) + &lines(3000, |i| calls(&format!("C{i}"), 0))),
        ("calls", leaf(0) + &calls("Main", 60)),
    ] {
        let source = format!("language: velme/0.5\n{source}");
        assert!(source.len() <= 256 * 1024, "{case}: {}", source.len());
        let program = velme_test_support::program(&source);
        let all: Vec<_> = (0..program.goals.len()).map(GoalId).collect();
        for loaded in [&all[..], &[], &all[..1], &all[1..]] {
            covers(case, |reserve| locked::runnable(&program, loaded, reserve));
        }
    }
}
