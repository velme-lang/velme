//! The command line (`tooling/40` §2, §2.1): which command, which flags, and which of them may go together. A bad flag is
//! not a usage screen but a `VL0902` (R-CLI-14, R-CLI-21, D-108), so it can travel in the `--json` envelope like any input
//! error.

use velme_diagnostics::{Code, Diagnostic, Span};

/// `--color` (`tooling/40` §2.1, R-CLI-28).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Color {
    /// Each stream by its own state.
    Auto,
    /// Both streams.
    Always,
    /// Neither.
    Never,
}

/// `--backend` (`tooling/40` §2, `runtime/31` R-SBX-02): what evaluates leaf goal bodies in `run`, `test` and `trace`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    /// The reference interpreter, the CLI's default on every platform for v0.1 (D-122, D-134).
    Interp,
    /// WASM, and a leaf the WASM backend can't run is `VL0607`.
    Wasm,
    /// WASM, and on the interpreter a leaf whose module fails before it starts (D-121).
    Auto,
}

/// The command (`tooling/40` §2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cmd {
    Check,
    Bindings,
    Build,
    Run,
    Test,
    Explain,
    Trace,
    Artifact,
    Gc,
    CacheClean,
    Allow,
}

impl Cmd {
    /// How the command is typed.
    fn name(self) -> &'static str {
        match self {
            Cmd::Check => "check",
            Cmd::Bindings => "bindings",
            Cmd::Build => "build",
            Cmd::Run => "run",
            Cmd::Test => "test",
            Cmd::Explain => "explain",
            Cmd::Trace => "trace",
            Cmd::Artifact => "artifact",
            Cmd::Gc => "gc",
            Cmd::CacheClean => "cache clean",
            Cmd::Allow => "allow",
        }
    }

    /// Whether the command takes a source file.
    pub fn takes_file(self) -> bool {
        !matches!(self, Cmd::Gc | Cmd::CacheClean)
    }

    /// Whether the command runs goals (`run`, `test`, `trace`), and so may be told to `--build` first.
    fn executes(self) -> bool {
        matches!(self, Cmd::Run | Cmd::Test | Cmd::Trace)
    }
}

pub use velme_runtime_core::clock::MAX_SEED;

/// A command line that parsed.
#[derive(Debug, Clone)]
pub struct Cli {
    pub policy: Option<String>,
    pub out: Option<String>,
    pub cmd: Cmd,
    /// The source file; empty for the commands that take none.
    pub file: String,
    pub json: bool,
    pub color: Color,
    pub quiet: bool,
    pub verbose: bool,
    pub paste_reply: Option<String>,
    pub continuation: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub external_url: Option<String>,
    pub ollama_url: Option<String>,
    pub locked: bool,
    pub mutants: bool,
    pub shortcuts: bool,
    pub offline: bool,
    pub allow_effects: bool,
    pub dry_run: bool,
    /// The run seed `fresh_seed()` derives from (`--seed N`, `run`/`trace` only; `tooling/40` §2.1).
    pub seed: Option<u64>,
    /// Where to write the run's `velme-run/1` record (`--record RUN.json`, `run`/`trace` only; R-CLI-32).
    pub record: Option<String>,
    /// A recorded run to replay (R-CLI-33).
    pub replay: Option<String>,
    /// Repeat only digest-payload reads and fetches (R-CLI-34).
    pub live: bool,
    pub yes: bool,
    pub unattended: Vec<String>,
    pub revoke: bool,
    pub build: bool,
    pub jobs: Option<usize>,
    pub backend: Option<Backend>,
    pub config: Option<String>,
    pub goal: Option<String>,
    pub input: Option<String>,
    pub args: Vec<(String, String)>,
}

impl Cli {
    /// The flag of a read-only analysis of the current locks, `--mutants` or `--shortcuts`, if one was given.
    pub fn locked_analysis(&self) -> Option<&'static str> {
        match (self.mutants, self.shortcuts) {
            (true, _) => Some("--mutants"),
            (_, true) => Some("--shortcuts"),
            _ => None,
        }
    }
}

/// What the command line asked for.
#[derive(Debug, Clone)]
pub enum Parsed {
    Version,
    Run(Box<Cli>),
}

/// A command line that is a usage error: what to report, and where.
#[derive(Debug, Clone)]
pub struct Bad {
    pub json: bool,
    /// The file the command was given, if it got as far as one.
    pub file: Option<String>,
    /// The last valid `--color` value on the line, else `auto`, so the usage error itself honours it (R-CLI-28).
    pub color: Color,
    pub diagnostic: Diagnostic,
}

fn invalid(message: String, help: Option<&str>) -> Diagnostic {
    let d = Diagnostic::new(Code::InvalidInput, Span::default(), message);
    match help {
        Some(help) => d.with_help(help),
        None => d,
    }
}

/// "`{flag}` can't be used here: {reason}." (`reference/90` VL0902).
fn misuse(flag: &str, reason: &str) -> Diagnostic {
    invalid(format!("`{flag}` can't be used here: {reason}."), None)
}

/// "Input `{name}` should be {expected}, but got {found}." (`reference/90` VL0902).
fn expected(name: &str, expected: &str, found: &str) -> Diagnostic {
    invalid(format!("Input `{name}` should be {expected}, but got {found}."), None)
}

/// The command line `args` (after the program name). `--json` is a global flag, so it may come before or after the command;
/// the other flags follow it, in any order.
pub fn parse(args: &[String]) -> Result<Parsed, Box<Bad>> {
    let json = args.iter().any(|a| a == "--json");
    let mut rest = args.iter().map(String::as_str).filter(|a| *a != "--json");
    let color = args
        .iter()
        .zip(args.iter().skip(1))
        .filter(|(flag, _)| *flag == "--color")
        .filter_map(|(_, value)| match value.as_str() {
            "auto" => Some(Color::Auto),
            "always" => Some(Color::Always),
            "never" => Some(Color::Never),
            _ => None,
        })
        .next_back()
        .unwrap_or(Color::Auto);
    let bad = |file: Option<&str>, diagnostic: Diagnostic| {
        Box::new(Bad {
            json,
            color,
            file: file.map(str::to_owned),
            diagnostic,
        })
    };
    let Some(word) = rest.next() else {
        return Err(bad(None, expected("COMMAND", "a command", "nothing")));
    };
    if matches!(word, "--version" | "-V") {
        return match rest.next() {
            None if !json => Ok(Parsed::Version),
            _ => Err(bad(None, misuse(word, "it takes nothing with it"))),
        };
    }
    let cmd = match word {
        "check" => Cmd::Check,
        "bindings" => Cmd::Bindings,
        "build" => Cmd::Build,
        "run" => Cmd::Run,
        "test" => Cmd::Test,
        "explain" => Cmd::Explain,
        "trace" => Cmd::Trace,
        "artifact" => Cmd::Artifact,
        "gc" => Cmd::Gc,
        "allow" => Cmd::Allow,
        "cache" => match rest.next() {
            Some("clean") => Cmd::CacheClean,
            _ => {
                return Err(bad(
                    None,
                    misuse("cache", "the only cache command is `velme cache clean`"),
                ));
            }
        },
        other => return Err(bad(None, misuse(other, "Velme has no such command"))),
    };
    let mut cli = Cli {
        policy: None,
        out: None,
        cmd,
        file: String::new(),
        json,
        color: Color::Auto,
        quiet: false,
        verbose: false,
        paste_reply: None,
        continuation: None,
        provider: None,
        model: None,
        external_url: None,
        ollama_url: None,
        locked: false,
        mutants: false,
        shortcuts: false,
        offline: false,
        allow_effects: false,
        dry_run: false,
        seed: None,
        record: None,
        replay: None,
        live: false,
        yes: false,
        unattended: Vec::new(),
        revoke: false,
        build: false,
        jobs: None,
        backend: None,
        config: None,
        goal: None,
        input: None,
        args: Vec::new(),
    };
    let mut file: Option<String> = None;
    let mut provider_flag: Option<&str> = None;
    while let Some(arg) = rest.next() {
        let at = |file: &Option<String>| file.clone();
        let fail = |file: &Option<String>, d: Diagnostic| bad(at(file).as_deref(), d);
        // The value of a flag that takes one.
        let mut value = |flag: &str, file: &Option<String>| -> Result<String, Box<Bad>> {
            rest.next()
                .map(str::to_owned)
                .ok_or_else(|| fail(file, misuse(flag, "it needs a value")))
        };
        let once = |flag: &str, set: bool, file: &Option<String>| -> Result<(), Box<Bad>> {
            if set {
                Err(fail(file, misuse(flag, "it was given twice")))
            } else {
                Ok(())
            }
        };
        let only = |flag: &str, ok: bool, why: &str, file: &Option<String>| -> Result<(), Box<Bad>> {
            if ok { Ok(()) } else { Err(fail(file, misuse(flag, why))) }
        };
        let run_only = format!("`velme {}` doesn't take it", cmd.name());
        if cmd == Cmd::Bindings
            && arg.starts_with('-')
            && !matches!(
                arg,
                "--policy" | "--out" | "--color" | "-q" | "--quiet" | "-v" | "--verbose"
            )
        {
            return Err(fail(&file, misuse(arg, &run_only)));
        }
        match arg {
            "--policy" | "--out" => {
                only(arg, cmd == Cmd::Bindings, &run_only, &file)?;
                let slot = if arg == "--policy" {
                    &mut cli.policy
                } else {
                    &mut cli.out
                };
                once(arg, slot.is_some(), &file)?;
                *slot = Some(value(arg, &file)?);
            }
            "--color" => {
                let v = value(arg, &file)?;
                cli.color = match v.as_str() {
                    "auto" => Color::Auto,
                    "always" => Color::Always,
                    "never" => Color::Never,
                    _ => return Err(fail(&file, expected(arg, "auto, always or never", &format!("`{v}`")))),
                };
            }
            "-q" | "--quiet" => cli.quiet = true,
            "-v" | "--verbose" => cli.verbose = true,
            "--config" => {
                only(arg, cmd.takes_file(), &run_only, &file)?;
                once(arg, cli.config.is_some(), &file)?;
                cli.config = Some(value(arg, &file)?);
            }
            "--paste-reply" | "--continuation" | "--provider" | "--model" | "--external-url" | "--ollama-url" => {
                only(arg, cmd.takes_file() && cmd != Cmd::Allow, &run_only, &file)?;
                let slot = match arg {
                    "--paste-reply" => &mut cli.paste_reply,
                    "--continuation" => &mut cli.continuation,
                    "--provider" => &mut cli.provider,
                    "--model" => &mut cli.model,
                    "--external-url" => &mut cli.external_url,
                    _ => &mut cli.ollama_url,
                };
                once(arg, slot.is_some(), &file)?;
                let v = value(arg, &file)?;
                // A blank service URL is a mistake, not "unset": it would fall through to the environment (D-111).
                if v.trim().is_empty() && matches!(arg, "--external-url" | "--ollama-url") {
                    return Err(fail(&file, expected(arg, "a URL", "nothing")));
                }
                *slot = Some(v);
                provider_flag.get_or_insert(arg);
            }
            "--locked" => {
                only(arg, cmd.takes_file() && cmd != Cmd::Allow, &run_only, &file)?;
                cli.locked = true;
            }
            "--mutants" => {
                only(arg, cmd == Cmd::Test, "only `velme test` takes it", &file)?;
                cli.mutants = true;
            }
            "--shortcuts" => {
                only(arg, cmd == Cmd::Test, "only `velme test` takes it", &file)?;
                cli.shortcuts = true;
            }
            "--offline" => {
                only(arg, cmd.takes_file() && cmd != Cmd::Allow, &run_only, &file)?;
                cli.offline = true;
            }
            "--dry-run" => {
                only(arg, cmd == Cmd::Run, "only `velme run` takes it", &file)?;
                cli.dry_run = true;
            }
            "--allow-effects" => {
                only(
                    arg,
                    matches!(cmd, Cmd::Run | Cmd::Trace),
                    "only `velme run` and `velme trace` take it",
                    &file,
                )?;
                cli.allow_effects = true;
            }
            "--seed" => {
                only(
                    arg,
                    matches!(cmd, Cmd::Run | Cmd::Trace),
                    "only `velme run` and `velme trace` take it",
                    &file,
                )?;
                once(arg, cli.seed.is_some(), &file)?;
                let v = value(arg, &file)?;
                // Below 2⁵³, so the seed is a JSON integer every reader keeps exactly (D-201).
                let seed = v.parse::<u64>().ok().filter(|seed| *seed <= MAX_SEED);
                cli.seed = Some(seed.ok_or_else(|| {
                    fail(
                        &file,
                        expected(arg, "a whole number from 0 to 9007199254740991", &format!("`{v}`")),
                    )
                })?);
            }
            "--record" | "--replay" => {
                only(
                    arg,
                    matches!(cmd, Cmd::Run | Cmd::Trace),
                    "only `velme run` and `velme trace` take it",
                    &file,
                )?;
                let slot = if arg == "--record" {
                    &mut cli.record
                } else {
                    &mut cli.replay
                };
                once(arg, slot.is_some(), &file)?;
                let v = value(arg, &file)?;
                if v.is_empty() {
                    return Err(fail(&file, expected(arg, "a file path", "nothing")));
                }
                *slot = Some(v);
            }
            "--live" => {
                only(arg, matches!(cmd, Cmd::Run | Cmd::Trace), &run_only, &file)?;
                cli.live = true;
            }
            "--yes" => {
                only(arg, cmd == Cmd::Allow, "only `velme allow` takes it", &file)?;
                cli.yes = true;
            }
            "--unattended" => {
                only(arg, cmd == Cmd::Allow, "only `velme allow` takes it", &file)?;
                cli.unattended.push(value(arg, &file)?);
            }
            "--revoke" => {
                only(arg, cmd == Cmd::Allow, "only `velme allow` takes it", &file)?;
                once(arg, cli.revoke, &file)?;
                cli.revoke = true;
            }
            "--build" => {
                only(
                    arg,
                    cmd.executes(),
                    if cmd == Cmd::Build {
                        "`velme build` always builds"
                    } else {
                        &run_only
                    },
                    &file,
                )?;
                cli.build = true;
            }
            "--jobs" => {
                only(arg, cmd.executes(), &run_only, &file)?;
                once(arg, cli.jobs.is_some(), &file)?;
                let v = value(arg, &file)?;
                cli.jobs = Some(match v.parse::<usize>() {
                    Ok(n) if n >= 1 => n,
                    _ => {
                        return Err(fail(
                            &file,
                            expected(arg, "a whole number of at least 1", &format!("`{v}`")),
                        ));
                    }
                });
            }
            "--backend" => {
                only(arg, cmd.executes(), &run_only, &file)?;
                once(arg, cli.backend.is_some(), &file)?;
                cli.backend = Some(match value(arg, &file)?.as_str() {
                    "interp" => Backend::Interp,
                    "wasm" => Backend::Wasm,
                    "auto" => Backend::Auto,
                    v => return Err(fail(&file, expected(arg, "interp, wasm or auto", &format!("`{v}`")))),
                });
            }
            "--goal" => {
                only(
                    arg,
                    cmd.takes_file() && cmd != Cmd::Check && cmd != Cmd::Build && cmd != Cmd::Allow,
                    &run_only,
                    &file,
                )?;
                once(arg, cli.goal.is_some(), &file)?;
                cli.goal = Some(value(arg, &file)?);
            }
            "--input" => {
                only(arg, matches!(cmd, Cmd::Run | Cmd::Trace), &run_only, &file)?;
                once(arg, cli.input.is_some(), &file)?;
                cli.input = Some(value(arg, &file)?);
            }
            "--arg" => {
                only(arg, matches!(cmd, Cmd::Run | Cmd::Trace), &run_only, &file)?;
                let v = value(arg, &file)?;
                match v.split_once('=') {
                    Some((name, json)) => cli.args.push((name.to_owned(), json.to_owned())),
                    None => return Err(fail(&file, expected(arg, "name=JSON", &format!("`{v}`")))),
                }
            }
            flag if flag.starts_with('-') => {
                return Err(fail(&file, misuse(flag, "Velme has no such flag")));
            }
            positional => {
                if !cmd.takes_file() {
                    return Err(fail(
                        &file,
                        misuse(positional, &format!("`velme {}` takes no file", cmd.name())),
                    ));
                }
                if file.is_some() {
                    return Err(fail(&file, misuse(positional, "only one file at a time")));
                }
                file = Some(positional.to_owned());
            }
        }
    }
    if cmd.takes_file() {
        let file = match file {
            Some(file) => file,
            None if cmd == Cmd::Allow => String::new(),
            None => return Err(bad(None, expected("FILE", "a source file", "nothing"))),
        };
        if cmd == Cmd::Bindings && (cli.policy.is_none() || cli.out.is_none()) {
            return Err(bad(Some(&file), misuse("bindings", "it needs --policy and --out")));
        }
        if cmd != Cmd::Bindings
            && cmd != Cmd::Check
            && cmd != Cmd::Build
            && cmd != Cmd::Test
            && cmd != Cmd::Allow
            && cli.goal.is_none()
            && cli.replay.is_none()
        {
            return Err(bad(Some(&file), expected("--goal", "the name of a goal", "nothing")));
        }
        cli.file = file;
    }
    let file = cmd.takes_file().then(|| cli.file.clone());
    if cli.revoke && !cli.unattended.is_empty() {
        return Err(bad(
            file.as_deref(),
            misuse("--unattended", "it can't be combined with `--revoke`"),
        ));
    }
    if cli.dry_run {
        for (flag, present) in [
            ("--build", cli.build),
            ("--record", cli.record.is_some()),
            ("--replay", cli.replay.is_some()),
            ("--live", cli.live),
        ] {
            if present {
                return Err(bad(
                    file.as_deref(),
                    misuse(flag, "it can't be combined with `--dry-run`"),
                ));
            }
        }
    }
    if cli.live && cli.replay.is_none() {
        return Err(bad(file.as_deref(), misuse("--live", "it needs `--replay`")));
    }
    if cli.replay.is_some() {
        for (flag, present) in [
            ("--seed", cli.seed.is_some()),
            ("--record", cli.record.is_some()),
            ("--input", cli.input.is_some()),
            ("--arg", !cli.args.is_empty()),
            ("--build", cli.build),
            ("--allow-effects", cli.allow_effects && !cli.live),
        ] {
            if present {
                return Err(bad(
                    file.as_deref(),
                    misuse(flag, "it can't be combined with `--replay`"),
                ));
            }
        }
    }
    if cli.mutants && cli.shortcuts {
        return Err(bad(
            file.as_deref(),
            misuse("--mutants", "it can't be combined with `--shortcuts`"),
        ));
    }
    if let Some(flag) = cli.locked_analysis() {
        if cli.build {
            return Err(bad(
                file.as_deref(),
                misuse("--build", &format!("it can't be combined with `{flag}`")),
            ));
        }
        if matches!(cli.backend, Some(Backend::Wasm | Backend::Auto)) {
            return Err(bad(
                file.as_deref(),
                misuse("--backend", &format!("this backend can't be used with `{flag}`"))
                    .with_help(format!("Use `--backend interp` with `{flag}`, or omit `--backend`")),
            ));
        }
        cli.locked = true;
    }
    if cli.build && cli.locked {
        return Err(bad(
            file.as_deref(),
            invalid(
                "`--build` and `--locked` can't be used together.".to_owned(),
                Some("`--locked` forbids synthesis; drop one of them"),
            ),
        ));
    }
    if let Some(flag) = provider_flag
        && cmd != Cmd::Build
        && !cli.build
    {
        return Err(bad(
            file.as_deref(),
            misuse(
                flag,
                "it chooses how goals are built, so it needs `velme build` or `--build`",
            ),
        ));
    }
    Ok(Parsed::Run(Box::new(cli)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(line: &str) -> Result<Parsed, Box<Bad>> {
        let args: Vec<String> = line.split_whitespace().map(str::to_owned).collect();
        parse(&args)
    }

    fn message(line: &str) -> String {
        parsed(line).expect_err("a usage error").diagnostic.message
    }

    #[test]
    fn a_bad_flag_is_vl0902_naming_the_flag_and_why() {
        assert_eq!(
            message("check a.velme --provider replay"),
            "`--provider` can't be used here: it chooses how goals are built, so it needs `velme build` or `--build`."
        );
        assert_eq!(
            message("check a.velme --nope"),
            "`--nope` can't be used here: Velme has no such flag."
        );
        assert_eq!(
            message("run a.velme --goal G --backend native"),
            "Input `--backend` should be interp, wasm or auto, but got `native`."
        );
        assert_eq!(
            message("run a.velme --goal G --jobs 0"),
            "Input `--jobs` should be a whole number of at least 1, but got `0`."
        );
        assert_eq!(
            message("check a.velme --color pink"),
            "Input `--color` should be auto, always or never, but got `pink`."
        );
        assert_eq!(
            message("check a.velme --build"),
            "`--build` can't be used here: `velme check` doesn't take it."
        );
    }

    /// `--backend` takes its three values once, on the commands that run goals (R-SBX-02, R-CLI-21, D-117).
    #[test]
    fn backend_takes_interp_wasm_or_auto_on_run_test_and_trace() {
        let backend = |line: &str| match parsed(line) {
            Ok(Parsed::Run(cli)) => cli.backend,
            other => panic!("{line}: {other:?}"),
        };
        assert_eq!(backend("run a.velme --goal G"), None);
        assert_eq!(backend("run a.velme --goal G --backend interp"), Some(Backend::Interp));
        assert_eq!(backend("test a.velme --backend wasm"), Some(Backend::Wasm));
        assert_eq!(backend("trace a.velme --goal G --backend auto"), Some(Backend::Auto));
        assert!(parsed("check a.velme --backend wasm").is_err());
        assert!(parsed("run a.velme --goal G --backend wasm --backend auto").is_err());
    }

    #[test]
    fn provider_flags_are_valid_on_build_and_with_build() {
        assert!(parsed("build a.velme --provider replay --model m").is_ok());
        assert!(parsed("run a.velme --goal G --build --provider replay").is_ok());
        assert!(parsed("test a.velme --build --ollama-url http://localhost:1").is_ok());
        assert!(parsed("run a.velme --goal G --provider replay").is_err());
        assert!(parsed("run a.velme --goal G --build --locked").is_err());
    }

    /// A blank `--external-url` or `--ollama-url` is `VL0902`, not "unset" (D-111).
    #[test]
    fn a_blank_service_url_flag_is_a_usage_error() {
        for flag in ["--external-url", "--ollama-url"] {
            for blank in ["", "  "] {
                let args: Vec<String> = ["build", "a.velme", flag, blank].map(str::to_owned).into();
                let bad = parse(&args).expect_err("a usage error");
                assert_eq!(
                    bad.diagnostic.message,
                    format!("Input `{flag}` should be a URL, but got nothing.")
                );
            }
        }
    }

    /// A valid `--color` on a bad command line is kept for the usage error's own rendering (R-CLI-28).
    #[test]
    fn a_usage_error_keeps_a_valid_color_flag() {
        assert_eq!(
            parsed("check a.velme --color always --nope").expect_err("bad").color,
            Color::Always
        );
        assert_eq!(
            parsed("check a.velme --color pink").expect_err("bad").color,
            Color::Auto
        );
        assert_eq!(parsed("check a.velme --nope").expect_err("bad").color, Color::Auto);
    }

    #[test]
    fn json_may_come_first_and_reaches_the_error() {
        let bad = parsed("--json check a.velme --nope").expect_err("a usage error");
        assert!(bad.json);
        assert_eq!(bad.file.as_deref(), Some("a.velme"));
    }

    #[test]
    fn gc_and_cache_clean_take_no_file() {
        assert!(parsed("gc").is_ok());
        assert!(parsed("cache clean -q").is_ok());
        assert!(parsed("gc a.velme").is_err());
        assert!(parsed("cache").is_err());
        assert!(parsed("gc --provider replay").is_err());
    }

    #[test]
    fn p4l_review_3_allow_rejects_unrelated_flags() {
        for command in [
            "allow --goal G",
            "allow --locked",
            "allow --offline",
            "allow --provider replay",
            "allow --build",
            "allow --jobs 1",
            "allow --backend interp",
        ] {
            assert!(parsed(command).is_err(), "{command}");
        }
    }

    #[test]
    fn effect_approval_flags_are_confined_to_their_commands() {
        for command in [
            "run a.velme --goal G --allow-effects",
            "trace a.velme --goal G --allow-effects",
            "run a.velme --goal G --seed 7",
            "trace a.velme --goal G --seed 9007199254740991",
            "allow --yes",
        ] {
            assert!(parsed(command).is_ok(), "{command}");
        }
        for command in [
            "check a.velme --allow-effects",
            "build a.velme --allow-effects",
            "test a.velme --allow-effects",
            "explain a.velme --allow-effects",
            "artifact a.velme --allow-effects",
            "gc --allow-effects",
            "cache clean --allow-effects",
            "allow --allow-effects",
            "run a.velme --yes",
        ] {
            let error = parsed(command).expect_err(command);
            assert!(
                error.diagnostic.message.contains(if command.ends_with("--yes") {
                    "--yes"
                } else {
                    "--allow-effects"
                }),
                "{command}"
            );
        }
    }

    /// `tooling/40` R-CLI-21, R-CLI-32: `--record` takes one path, once, and only `run` and `trace` take it.
    #[test]
    fn record_takes_one_path_for_run_and_trace_only() {
        for command in [
            "check a.velme --record r.json",
            "build a.velme --record r.json",
            "test a.velme --record r.json",
            "explain a.velme --record r.json",
            "artifact a.velme --record r.json",
            "gc --record r.json",
            "allow --record r.json",
            "run a.velme --goal G --record",
            "run a.velme --goal G --record ''",
            "run a.velme --goal G --record a.json --record b.json",
        ] {
            let mut words: Vec<String> = command.split(' ').map(str::to_owned).collect();
            if let Some(empty) = words.iter_mut().find(|w| w.as_str() == "''") {
                *empty = String::new();
            }
            let bad = parse(&words).expect_err(command);
            assert_eq!(bad.diagnostic.code, Code::InvalidInput, "{command}");
        }
        for command in ["run", "trace"] {
            let words: Vec<String> = [command, "a.velme", "--goal", "G", "--record", "r.json"]
                .map(str::to_owned)
                .into();
            let Ok(Parsed::Run(cli)) = parse(&words) else {
                panic!("{command} takes --record");
            };
            assert_eq!(cli.record.as_deref(), Some("r.json"));
        }
    }

    /// `tooling/40` §2.1, R-CLI-21: `--seed` is a whole number, given once, to `run` or `trace` only.
    #[test]
    fn seed_is_a_whole_number_for_run_and_trace_only() {
        for command in [
            "check a.velme --seed 1",
            "build a.velme --seed 1",
            "test a.velme --seed 1",
            "explain a.velme --seed 1",
            "artifact a.velme --seed 1",
            "gc --seed 1",
            "allow --seed 1",
            "run a.velme --goal G --seed -1",
            "run a.velme --goal G --seed 1.5",
            "run a.velme --goal G --seed 18446744073709551616",
            // F6: the seed is below 2⁵³.
            "run a.velme --goal G --seed 9007199254740992",
            "run a.velme --goal G --seed 1 --seed 2",
            "run a.velme --goal G --seed",
        ] {
            let error = parsed(command).expect_err(command);
            assert!(error.diagnostic.message.contains("--seed"), "{command}");
        }
    }
}
