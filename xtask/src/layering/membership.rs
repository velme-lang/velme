//! Source-level membership ownership (AC-CMP-09, D-164).

use std::path::Path;

use anyhow::{Context, Result};

pub(super) fn check(root: &Path) -> Result<Vec<String>> {
    let mut found = Vec::new();
    let mut seen = Vec::new();
    for &(name, _) in super::ALLOWED {
        let mut stack = vec![root.join("crates").join(name).join("src")];
        let mut scanned = false;
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).with_context(|| format!("reading {}", dir.display()))? {
                let path = entry?.path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    let text = std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
                    scanned = true;
                    for call in membership_calls(&text) {
                        seen.push((name, call.kind));
                        if !call.kind.allowed_in(name) {
                            let shown = path
                                .strip_prefix(root)
                                .unwrap_or(&path)
                                .display()
                                .to_string()
                                .replace('\\', "/");
                            found.push(format!(
                                "{shown}:{}: forbidden membership {:?} (AC-CMP-09)",
                                call.line, call.kind
                            ));
                        }
                    }
                }
            }
        }
        if !scanned {
            found.push(format!("membership scan found no Rust sources in {name}"));
        }
    }
    // A moved or renamed call must not silently disable the check.
    for (krate, kind) in [
        ("velme-runtime-core", CallKind::Walk),
        ("velme-runtime-core", CallKind::New),
        ("velme-synth", CallKind::Member),
        ("velme-synth", CallKind::New),
        ("velme-check", CallKind::Member),
    ] {
        if !seen.contains(&(krate, kind)) {
            found.push(format!("membership scan found no {kind:?} in {krate}"));
        }
    }
    Ok(found)
}

/// What a source file does with `velme_check::Membership`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CallKind {
    /// The walk over a value, `.inputs(…)` or `.output(…)`: only `velme-runtime-core`'s (AC-CMP-09).
    Walk,
    /// One domain's predicate, `.member(…)` or `.member_within(…)`: the generator and probe in `velme-synth`, the
    /// source-literal pass in `velme-check` (R-CHK-15).
    Member,
    /// `Membership::new`: wherever one of the others is allowed. The runtime needs one for its walk.
    New,
}

impl CallKind {
    fn allowed_in(self, krate: &str) -> bool {
        match self {
            CallKind::Walk => krate == "velme-runtime-core",
            CallKind::Member => matches!(krate, "velme-check" | "velme-synth"),
            CallKind::New => matches!(krate, "velme-check" | "velme-runtime-core" | "velme-synth"),
        }
    }
}

struct MembershipCall {
    kind: CallKind,
    /// The 1-based line of the call's name.
    line: usize,
}

// A walk takes goal, value and budget, plus the receiver in associated function syntax.
// Count outer arguments so command.output() and the two-argument WASM reader stay out.
fn walk_arguments(rest: &str, required: usize) -> bool {
    let mut depth = 0;
    let mut count = 0;
    let mut start = true;
    for byte in rest.bytes() {
        match byte {
            b')' if depth == 0 => break,
            b',' if depth == 0 => {
                start = true;
                continue;
            }
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            _ => {}
        }
        if start {
            count += 1;
            if count == required {
                return true;
            }
            start = false;
        }
    }
    false
}

/// Scan any receiver, including a type aliased in another module (AC-CMP-09).
fn membership_calls(text: &str) -> Vec<MembershipCall> {
    // The code squeezed of whitespace, and the line of each of its bytes.
    let mut code = String::new();
    let mut lines = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.split("//").next().unwrap_or_default();
        for c in line.chars().filter(|c| !c.is_whitespace()) {
            code.push(c);
            lines.resize(code.len(), n + 1);
        }
    }
    let mut found = Vec::new();
    let mut add = |pattern: &str, kind: CallKind, wanted: &dyn Fn(&str) -> bool| {
        for (at, _) in code.match_indices(pattern) {
            if wanted(code.get(at + pattern.len()..).unwrap_or_default()) {
                let line = lines.get(at + 1).copied().unwrap_or(0);
                found.push(MembershipCall { kind, line });
            }
        }
    };
    for method in [".inputs(", ".output("] {
        add(method, CallKind::Walk, &|rest| walk_arguments(rest, 3));
    }
    for function in ["::inputs(", "::output("] {
        add(function, CallKind::Walk, &|rest| walk_arguments(rest, 4));
    }
    add(".member(", CallKind::Member, &|_| true);
    add(".member_within(", CallKind::Member, &|_| true);
    add(".member_within_watched(", CallKind::Member, &|_| true);
    add("Membership::new(", CallKind::New, &|_| true);
    found.sort_by_key(|c| c.line);
    found
}

/// AC-CMP-09, the layering finding of D5: the scan sees a walk across line breaks and on any receiver, and each call in
/// a crate it isn't allowed in, and isn't fooled by a comment or by a process's `.output()`.
#[test]
fn ac_cmp_09_the_membership_scan_catches_what_it_should() {
    let lines = |text: &str| -> Vec<(usize, CallKind)> {
        membership_calls(text).into_iter().map(|c| (c.line, c.kind)).collect()
    };
    let walk =
        "use velme_check::Membership;\nfn f(m: &Membership) {\n    let w = m\n        .inputs(\n        t, a, b);\n}\n";
    assert_eq!(lines(walk), [(4, CallKind::Walk)]);
    assert!(!CallKind::Walk.allowed_in("velme-synth"));
    assert!(CallKind::Walk.allowed_in("velme-runtime-core"));
    let output = "// Membership\nfn f(tracker: &velme_check::Membership) { tracker.output (t, v, b); }\n";
    assert_eq!(lines(output), [(2, CallKind::Walk)]);
    let member = "fn f(x: &Membership) { x\n.member(id, v); x.member_within(id, v, 1); }";
    assert_eq!(lines(member), [(2, CallKind::Member), (2, CallKind::Member)]);
    assert!(!CallKind::Member.allowed_in("velme-runtime"));
    assert!(CallKind::Member.allowed_in("velme-synth"));
    let new = "let m = velme_check::Membership::new(p, s);";
    assert_eq!(lines(new), [(1, CallKind::New)]);
    assert!(!CallKind::New.allowed_in("velme-cli"));
    assert!(CallKind::New.allowed_in("velme-runtime-core"));
    // Not membership: a process's output, a file that never names it, and a comment.
    assert!(lines("use velme_check::Membership;\nlet o = command.output();\n").is_empty());
    assert!(lines("reader.output(&a, b);").is_empty());
    assert!(lines("// Membership: m.inputs(t, a, b)\n/// m.member(x, y)\n").is_empty());
}
