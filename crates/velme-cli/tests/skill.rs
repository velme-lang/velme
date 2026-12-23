//! The agent skill, `skills/velme/SKILL.md`: what it says about the language and the CLI stays true. So does the recipe of
//! `reference/91` §4.
// `clippy.toml` allows these in `#[test]` bodies only; the helpers below are test code too.
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use velme_test_support::{read, repo, velme_command};

const SKILL: &str = "skills/velme/SKILL.md";

struct Run {
    stdout: String,
    stderr: String,
    code: i32,
}

/// Runs `velme` in `dir` with every provider setting of the user's environment removed.
fn velme(dir: &Path, args: &[&str], envs: &[(&str, &str)]) -> Run {
    let out = velme_command(env!("CARGO_BIN_EXE_velme"), env!("CARGO_TARGET_TMPDIR"))
        .args(args)
        .current_dir(dir)
        .env_remove("NO_COLOR")
        .env_remove("VELME_SYNTH_SCRIPT")
        .env_remove("VELME_SYNTH_RECORD")
        .env_remove("VELME_API_KEY")
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("VELME_MODEL")
        .env_remove("VELME_EXTERNAL_URL")
        .envs(envs.iter().copied())
        .output()
        .expect("velme runs");
    Run {
        stdout: String::from_utf8(out.stdout).expect("stdout is UTF-8"),
        stderr: String::from_utf8(out.stderr).expect("stderr is UTF-8"),
        code: out.status.code().expect("an exit code"),
    }
}

fn scratch(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("skill").join(test);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("scratch directory");
    dir
}

fn skill() -> String {
    read(&repo(SKILL))
}

/// The fenced blocks of the skill as (info string, text).
fn blocks(text: &str) -> Vec<(String, String)> {
    let mut found = Vec::new();
    let mut open: Option<(String, String)> = None;
    for line in text.lines() {
        match &mut open {
            None => {
                if let Some(info) = line.strip_prefix("```") {
                    open = Some((info.to_owned(), String::new()));
                }
            }
            Some(_) if line == "```" => found.extend(open.take()),
            Some((_, body)) => {
                body.push_str(line);
                body.push('\n');
            }
        }
    }
    assert!(open.is_none(), "a fence is left open");
    found
}

/// The pieces of `text` that `is` accepts, maximal runs only.
fn words(text: &str, is: impl Fn(char) -> bool) -> impl Iterator<Item = &str> {
    text.split(move |c| !is(c)).filter(|word| !word.is_empty())
}

#[test]
fn skill_frontmatter_names_its_folder_and_describes_itself() {
    let text = skill();
    let front = text.strip_prefix("---\n").and_then(|rest| rest.split_once("\n---\n"));
    let (front, _) = front.expect("frontmatter");
    let field = |key: &str| front.lines().find_map(|line| line.strip_prefix(key)).expect(key).trim();
    let folder = repo(SKILL);
    let folder = folder.parent().and_then(Path::file_name).expect("a folder");
    assert_eq!(field("name:"), folder.to_str().expect("UTF-8"));
    let description = field("description:");
    assert!(
        !description.is_empty() && description.chars().count() <= 1024,
        "{}",
        description.len()
    );
}

#[test]
fn skill_programs_pass_velme_check_and_wrong_ones_give_their_code() {
    let dir = scratch("check");
    let (mut good, mut wrong) = (0, 0);
    for (at, (info, body)) in blocks(&skill()).iter().enumerate() {
        let code = info.strip_prefix("text VL").map(|digits| format!("VL{digits}"));
        if info != "velme" && code.is_none() {
            continue;
        }
        let file = format!("block{at}.velme");
        fs::write(dir.join(&file), body).expect("source");
        let run = velme(&dir, &["check", &file], &[]);
        match code {
            None => {
                assert_eq!(run.code, 0, "{body}\n{}", run.stderr);
                good += 1;
            }
            Some(code) => {
                assert_eq!(run.code, 1, "{body}\n{}", run.stderr);
                assert!(run.stderr.contains(&format!("[{code}]")), "{code}\n{}", run.stderr);
                wrong += 1;
            }
        }
    }
    assert!(good >= 3 && wrong >= 1, "{good} complete, {wrong} wrong");
}

/// The skill's `call:` form with `choose` and `for` is only a fragment, so it is checked inside a goal.
#[test]
fn skill_call_fragment_passes_velme_check_inside_a_goal() {
    let found: Vec<String> = blocks(&skill())
        .into_iter()
        .filter_map(|(info, body)| (info == "text call").then_some(body))
        .collect();
    let [fragment] = &found[..] else {
        panic!("one `text call` block, got {}", found.len());
    };
    let source = format!(
        "language: velme/0.4

type Order:
    total: Number

goal ReadOrder(path: Text) -> Order?:
    plan: \"x\"

goal Accept() -> Text:
    plan: \"x\"

goal Reject(order: Order?) -> Text:
    plan: \"x\"

goal PriceLine(item: Number) -> Number:
    plan: \"x\"

goal Wrap(path: Text, items: List<Number>) -> Text:
{fragment}    plan: \"x\"
"
    );
    let dir = scratch("fragment");
    fs::write(dir.join("call.velme"), &source).expect("source");
    let run = velme(&dir, &["check", "call.velme"], &[]);
    assert_eq!(run.code, 0, "{source}\n{}", run.stderr);
}

/// P12 gate F2: each output that "Check it yourself" (`reference/91` §4) quotes under a command is what it prints.
#[test]
fn the_recipe_of_reference_91_shows_what_the_cli_prints() {
    let page = read(&repo("docs/spec/reference/91-accepted.md"));
    let (_, recipe) = page.split_once("\n## 4. Check it yourself\n").expect("the recipe");
    let blocks = blocks(recipe);
    let mut shown = Vec::new();
    for pair in blocks.windows(2) {
        let [(shell, command), (text, output)] = pair else {
            continue;
        };
        if (shell.as_str(), text.as_str()) != ("sh", "text") {
            continue;
        }
        let args = command
            .trim()
            .strip_prefix("cargo run -p velme-cli -- ")
            .expect(command);
        let args: Vec<_> = args.split_whitespace().collect();
        let run = velme(&repo(""), &args, &[]);
        assert_eq!(run.code, 0, "{command}\n{}", run.stderr);
        let mut printed = run.stdout.lines();
        for line in output.lines() {
            assert!(printed.any(|l| l == line), "{line:?} isn't in\n{}", run.stdout);
        }
        shown.push(args[2..].join(" "));
    }
    assert_eq!(shown, ["--locked --offline", "--mutants", "--shortcuts"]);
}

#[test]
fn skill_codes_are_in_the_catalog() {
    let catalog = read(&repo("docs/spec/reference/90-errors-glossary.md"));
    let text = skill();
    let codes: BTreeSet<&str> = words(&text, |c| c.is_ascii_alphanumeric())
        .filter(|w| w.len() == 6 && w.starts_with("VL") && w[2..].bytes().all(|b| b.is_ascii_digit()))
        .collect();
    assert!(!codes.is_empty());
    for code in codes {
        assert!(
            catalog.contains(&format!("| {code} |")),
            "{code} is not in reference/90"
        );
    }
}

#[test]
fn skill_links_to_files_that_exist() {
    let text = skill();
    let mut links = 0;
    for base in ["/blob/main/", "/tree/main/"] {
        for part in text
            .split(&format!("https://github.com/velme-lang/velme{base}"))
            .skip(1)
        {
            let path = part.split([')', ' ', '#', '\n']).next().expect("a path");
            assert!(repo(path).exists(), "{path} does not exist");
            links += 1;
        }
    }
    assert!(links > 0);
    let other = text.matches("https://github.com/velme-lang/velme/").count();
    assert_eq!(other, links, "a link to another branch or page isn't checked");
}

/// Every `velme <command>` and `--flag` in a code span or block is one the binary takes: a flag written with a
/// command is tried on it, one written alone on any command.
#[test]
fn skill_commands_and_flags_exist_in_the_cli() {
    const FILE_COMMANDS: [&str; 7] = ["check", "build", "run", "test", "explain", "artifact", "trace"];
    let dir = scratch("flags");
    // Any refusal but a missing value means the command doesn't take the flag.
    let refused = |args: &[&str], flag: &str| {
        let message = velme(&dir, args, &[]).stderr;
        message.contains(&format!("`{flag}` can't be used here")) && !message.contains("it needs a value")
    };
    let text = skill();
    let fenced = blocks(&text);
    let mut spans: Vec<&str> = fenced.iter().flat_map(|(_, body)| body.lines()).collect();
    let prose: String = text.split("\n```").step_by(2).collect::<Vec<_>>().join("\n");
    let prose = prose.replace('\n', " ");
    spans.extend(prose.split('`').skip(1).step_by(2));
    let (mut commands, mut flags) = (0, 0);
    for span in spans {
        let mut parts = span.split_whitespace();
        let command = if parts.next() == Some("velme") {
            parts.next()
        } else {
            None
        };
        if command == Some("--version") {
            assert_eq!(velme(&dir, &["--version"], &[]).code, 0);
            continue;
        }
        if let Some(command) = command {
            let message = velme(&dir, &[command], &[]).stderr;
            assert!(
                !message.contains("Velme has no such command"),
                "`velme {command}` is not a command"
            );
            commands += 1;
        }
        for flag in span
            .split(|c: char| c.is_whitespace() || c == '[')
            .filter(|w| w.starts_with("--"))
        {
            let tried = command.as_ref().map_or(FILE_COMMANDS.to_vec(), |c| vec![*c]);
            let taken = tried.iter().any(|c| !refused(&[c, "missing.velme", flag], flag));
            assert!(taken, "`{flag}` is not taken by {tried:?}");
            flags += 1;
        }
    }
    assert!(commands > 5 && flags > 5, "{commands} commands, {flags} flags");
}

/// The complete program of the skill that declares `goal`, built by the scripted provider from `bodies`, one for each
/// goal a model writes, in source order.
#[cfg(feature = "test-provider")]
fn build(test: &str, goal: &str, bodies: &[serde_json::Value]) -> (PathBuf, Run) {
    let source = blocks(&skill())
        .into_iter()
        .find(|(info, body)| info == "velme" && body.contains(&format!("goal {goal}(")))
        .expect("the program")
        .1;
    let dir = scratch(test);
    fs::write(dir.join("p.velme"), source).expect("source");
    fs::write(
        dir.join("velme.toml"),
        "[synthesis]\nreply_format = \"ir-json\"\nmax_retries = 0\n",
    )
    .expect("velme.toml");
    let replies: Vec<String> = bodies
        .iter()
        .map(|body| serde_json::json!({ "body": body }).to_string())
        .collect();
    let script = dir.join("script.json");
    fs::write(&script, serde_json::to_string(&replies).expect("JSON")).expect("script");
    let envs = [("VELME_SYNTH_SCRIPT", script.to_str().expect("UTF-8"))];
    let run = velme(&dir, &["build", "p.velme", "--provider", "scripted"], &envs);
    (dir, run)
}

#[cfg(feature = "test-provider")]
mod built {
    use serde_json::{Value, json};

    use super::{build, velme};

    fn number(value: i64) -> Value {
        json!({"kind": "literal", "type": {"t": "Number"}, "value": value})
    }

    fn input(name: &str) -> Value {
        json!({"kind": "input", "name": name})
    }

    fn local(name: &str) -> Value {
        json!({"kind": "local", "name": name})
    }

    fn binary(op: &str, left: Value, right: Value) -> Value {
        json!({"kind": "binary", "op": op, "left": left, "right": right})
    }

    fn sum(list: Value, item: Value) -> Value {
        json!({"kind": "reduce", "list": list, "init": number(0),
               "fn": {"acc": "sum", "param": "item", "body": binary("add", local("sum"), item)}})
    }

    fn order_shipping() -> [Value; 2] {
        let field = |name: &str| json!({"kind": "field", "of": local("item"), "field": name});
        let subtotal = sum(input("items"), binary("mul", field("price"), field("quantity")));
        let free = binary("ge", input("total"), number(50));
        [
            subtotal,
            json!({"kind": "if", "cond": free, "then": number(0), "else": number(5)}),
        ]
    }

    fn triangle(n: Value) -> Value {
        binary("div", binary("mul", n.clone(), binary("sub", n, number(1))), number(2))
    }

    fn compared(fast: Value) -> [Value; 3] {
        let numbers = json!({"kind": "builtin", "name": "range", "args": [input("n")]});
        [sum(numbers, local("item")), fast, local("fast")]
    }

    #[test]
    fn skill_first_program_builds_and_tests_without_weak_checks_or_shortcuts() {
        let (dir, run) = build("first", "OrderShipping", &order_shipping());
        assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
        for flags in [&["--locked"][..], &["--shortcuts"][..]] {
            let args = [&["test", "p.velme"][..], flags].concat();
            let test = velme(&dir, &args, &[]);
            assert_eq!(test.code, 0, "{}{}", test.stdout, test.stderr);
            assert!(!test.stdout.contains("note:"), "{}", test.stdout);
            assert!(!test.stdout.contains("Passed:"), "{}", test.stdout);
            if flags == ["--shortcuts"] {
                assert!(test.stdout.contains("None passed."), "{}", test.stdout);
            }
        }
    }

    #[test]
    fn skill_plain_goal_first_builds_and_tests() {
        let (dir, run) = build("plain", "SumCompared", &compared(triangle(input("n"))));
        assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
        let test = velme(&dir, &["test", "p.velme", "--locked"], &[]);
        assert_eq!(test.code, 0, "{}{}", test.stdout, test.stderr);
    }

    /// The comparison fails the wrapper, not the fast goal, when the fast one is wrong away from its examples.
    #[test]
    fn skill_plain_goal_first_catches_a_fast_goal_that_is_wrong() {
        let four = binary("eq", input("n"), number(4));
        let wrong = json!({"kind": "if", "cond": four, "then": number(6), "else": triangle(input("n"))});
        let off =
            json!({"kind": "if", "cond": binary("gt", input("n"), number(100)), "then": number(0), "else": wrong});
        let (_, run) = build("wrong", "SumCompared", &compared(off));
        assert_eq!(run.code, 2, "{}{}", run.stdout, run.stderr);
        assert!(run.stdout.contains("SumFast  ✓"), "{}", run.stdout);
        assert!(run.stderr.contains("fast == simple"), "{}", run.stderr);
    }
}
