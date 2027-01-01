//! `velme` binary: the only crate that prints, reads the environment and picks exit codes (R-CMP-03).
#![deny(unsafe_code)]

mod approval;
mod args;
mod bindings;
mod config;
mod mutants;
mod outbound;
mod paste;
mod preview;
mod project;
mod record;
mod secrets;
mod shortcuts;
mod synth;
mod user_store;

use std::cell::LazyCell;
use std::io::{IsTerminal, Write};
use std::ops::Range;
use std::path::Path;
use std::process::ExitCode;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use serde::Serialize;
use velme_builtins::Value;
use velme_check::{NoticeSource, WeakCheck};
use velme_diagnostics::render::{self, JsonDiagnostic, LineIndex};
use velme_diagnostics::{Code, Diagnostic, Span};
use velme_runtime::{
    ARTIFACT_FORMAT, Backend, BuildInput, CallStatus, FetchCredentials, GoalRun, Lock, LockedGoal, Mode, Options,
    OrderedValue, Registry, RunSnapshot, RunSources, Source, Status, Store, Trace, Wasm, decode_inputs, explain,
    find_goal, load, run_goal, test_goal,
};
use velme_runtime_core::report::{self, CallJson, Envelope, JSON_FORMAT, SavedJson, WeakCheckJson};
use velme_sema::hir::{GoalId, Program};
use velme_syntax::SourceFile;
use velme_synth::{SynthBackend, SynthOptions};

use crate::args::{Bad, Cli, Cmd, Color, Parsed};
use crate::config::Settings;
use crate::project::Project;
use crate::synth::{BuildFlags, NotConfigured, backend, provider_name, reword_not_configured, synth_options};

/// Exit codes (`tooling/40` §4, R-CLI-10).
const EXIT_OK: u8 = 0;
const EXIT_INVALID_PROGRAM: u8 = 1;
const EXIT_BUILD_FAILED: u8 = 2;
const EXIT_EXECUTION_FAILED: u8 = 3;
const EXIT_ARTIFACT: u8 = 4;
const EXIT_USAGE: u8 = 64;
const EXIT_INTERNAL: u8 = 70;

/// When codes from different rows fail together, the earlier exit code here wins (R-CLI-16).
const EXIT_PRECEDENCE: [u8; 6] = [
    EXIT_INTERNAL,
    EXIT_USAGE,
    EXIT_INVALID_PROGRAM,
    EXIT_ARTIFACT,
    EXIT_BUILD_FAILED,
    EXIT_EXECUTION_FAILED,
];

/// Stack for the threads commands and analysis run on. The D-71 and `compiler/21` §7 limits bound how deep parsing,
/// checking, validation, evaluation and value rendering recurse (`runtime/30` §3); the main thread's default stack
/// differs by platform (1 MiB on Windows), so the size is set here (R-SYN-19).
const STACK: usize = 64 * 1024 * 1024;

/// The `velme check` progress lines (`tooling/40` §3.3) this build can reach, each with the code prefixes of the phase
/// it reports on (`reference/90` groups codes by phase). The static call limits are checked with the call graph
/// (`runtime/30` §7).
const CHECK_LINES: [(&str, &[&str]); 3] = [
    ("✓ Parsed", &["VL01"]),
    ("✓ Types valid", &["VL02"]),
    ("✓ Call graph valid", &["VL03", "VL0605"]),
];

const USAGE: &str = "usage: velme check FILE [--locked] [--json]\n       \
                     velme build FILE [--provider NAME] [--paste-reply FILE|- --continuation TOKEN] [--model ID] [--external-url URL] [--ollama-url URL] [--locked] [--offline] [-v] [--json]\n       \
                     velme run FILE --goal G [--input FILE.json|-] [--arg NAME=JSON]... [--jobs N] [--build|--dry-run] [--allow-effects] [--seed N] [--record FILE.json | --replay FILE.json [--live]] [--locked] [--offline] [--backend interp|wasm|auto] [--json]\n       \
                     velme test FILE [--goal G] [--jobs N] [--build] [--locked] [--offline] [--backend interp|wasm|auto] [--json]\n       \
                     velme test FILE --mutants [--backend interp] [--goal G] [--jobs N] [--locked] [--offline] [--json]\n       \
                     velme test FILE --shortcuts [--backend interp] [--goal G] [--jobs N] [--locked] [--offline] [--json]\n       \
                     velme explain FILE --goal G [--json]\n       \
                     velme artifact FILE --goal G [--json]\n       \
                     velme trace FILE --goal G [--input FILE.json|-] [--arg NAME=JSON]... [--jobs N] [--build] [--allow-effects] [--seed N] [--record FILE.json | --replay FILE.json [--live]] [--locked] [--offline] [--backend interp|wasm|auto] [--json]\n       \
                     velme allow [FILE] [--yes] [--unattended LABEL:METHOD]... | velme allow [FILE] --revoke\n       \
                     velme gc | velme cache clean\n       \
                     velme --version\n\
                     every command also takes [--color auto|always|never] [-q] [-v]; FILE commands take [--config PATH]";

/// The `velme check` line for locked IR (`tooling/40` §3.3), shown when the project has a lock.
const IR_LINE: &str = "✓ IR valid        ";

/// The last `velme check` line (`tooling/40` §3.3): the file's checks and examples are well-formed.
const CHECKS_LINE: &str = "✓ Checks valid\n";

/// `--input`'s name for standard input (`tooling/40` §3.1).
const STDIN: &str = "-";

/// How standard input is named when it can't be read.
const STDIN_NAME: &str = "standard input";

fn version_line() -> String {
    format!("velme {}", env!("CARGO_PKG_VERSION"))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = on_big_stack(|| command(&args)).unwrap_or_else(|| stopped(&args));
    ExitCode::from(code)
}

/// Reports the bug that stopped the command `args` name, with the WASM backend's bug notes so far (D-136), and gives
/// its exit code: under `--json` as the envelope, on standard output like any other outcome (R-CLI-15), otherwise
/// without source lines, as it belongs to no place in any file.
fn stopped(args: &[String]) -> u8 {
    let parsed = args::parse(args);
    let cli = match &parsed {
        Ok(Parsed::Run(cli)) => Some(cli),
        _ => None,
    };
    let noted = cli.map_or_else(Noted::default, |cli| wasm_noted(cli));
    let Some(cli) = cli.filter(|cli| cli.json) else {
        print_err(&format!("{}\n", Diagnostic::internal_error().message));
        print_err(&note_lines(&noted.stderr));
        return EXIT_INTERNAL;
    };
    let shown = if cli.file.is_empty() {
        String::new()
    } else {
        shown_path(&Project::of(Path::new(&cli.file)), &cli.file)
    };
    print_err(&note_lines(&noted.stderr));
    if let Some(out) = internal_envelope(&shown, noted.notices) {
        print_out(&out);
    }
    EXIT_INTERNAL
}

/// The `--json` envelope of a command on the file shown as `path` that a bug stopped: `VL0607` alone, then `notices`.
fn internal_envelope(path: &str, notices: Vec<String>) -> Option<String> {
    diagnostic_envelope(Diagnostic::internal_error(), path, notices)
}

/// The `--json` envelope of a command that only has `diagnostic` to report, on the file shown as `path`, with
/// `notices`.
fn diagnostic_envelope(diagnostic: Diagnostic, path: &str, notices: Vec<String>) -> Option<String> {
    let envelope: Envelope<JsonResult> = Envelope {
        format: JSON_FORMAT,
        status: "failed",
        results: Vec::new(),
        diagnostics: vec![JsonDiagnostic::new(&diagnostic, path, &LineIndex::new(""))],
        notices,
        summary: None,
    };
    envelope.encode(usize::MAX).ok()
}

/// Runs the command `args` name, and gives its exit code.
fn command(args: &[String]) -> u8 {
    match args::parse(args) {
        Ok(Parsed::Version) => {
            print_out(&format!("{}\n", version_line()));
            EXIT_OK
        }
        Ok(Parsed::Run(cli)) => match cli.cmd {
            Cmd::Check => check(&cli),
            Cmd::Bindings => bindings::run(&cli),
            Cmd::Build => build_command(&cli),
            Cmd::Run => run(&cli, false),
            Cmd::Trace => run(&cli, true),
            Cmd::Explain => explain_goal(&cli),
            Cmd::Artifact => artifact(&cli),
            Cmd::Test => test(&cli),
            Cmd::Gc => gc(&cli),
            Cmd::CacheClean => cache_clean(&cli),
            Cmd::Allow => allow(&cli),
        },
        Err(bad) => usage_error(&bad),
    }
}

/// A command line that is wrong (R-CLI-14, R-CLI-21, D-108): `VL0902`, in the envelope under `--json`, else the usage and the
/// diagnostic; exit 64 either way.
fn usage_error(bad: &Bad) -> u8 {
    let path = bad
        .file
        .as_deref()
        .map(|file| shown_path(&Project::of(Path::new(file)), file))
        .unwrap_or_default();
    if bad.json {
        // A bad command line is about no file (D-111).
        match diagnostic_envelope(bad.diagnostic.clone(), "", Vec::new()) {
            Some(out) => print_out(&out),
            None => return EXIT_INTERNAL,
        }
    } else {
        let color = stream_colors(bad.color, false, std::io::stderr().is_terminal(), no_color()).1;
        print_err(&format!("{USAGE}\n\n"));
        print_err(&render::render_human(
            std::slice::from_ref(&bad.diagnostic),
            &path,
            None,
            color,
        ));
    }
    exit_code(std::slice::from_ref(&bad.diagnostic))
}

/// Output errors (a closed pipe) are ignored: there is nowhere left to report them.
fn print_out(s: &str) {
    let _ = std::io::stdout().lock().write_all(s.as_bytes());
}

fn print_err(s: &str) {
    let _ = std::io::stderr().lock().write_all(s.as_bytes());
}

/// A source file read and analyzed (phases 1–6, `compiler/20` §3).
struct Analyzed {
    /// The path shown: from the project root (R-CLI-19), or as given if the file can't be found.
    path: String,
    /// The file's project, if the file exists.
    project: Option<Project>,
    /// Its text, if it could be read.
    text: Option<String>,
    /// The checked program, if it has no errors.
    program: Option<Program>,
    /// Everything analysis found.
    diagnostics: Vec<Diagnostic>,
    /// The project's and the user's config, each validated, or what is wrong with them. Read before the file is analyzed,
    /// since a `[budget]` in it sets the limits the file's goals are checked against (D-8).
    settings: Result<Settings, Vec<Diagnostic>>,
}

/// How the file `arg` is shown: from its project's root (R-CLI-19), or as given if it can't be found.
fn shown_path(project: &std::io::Result<Project>, arg: &str) -> String {
    project.as_ref().map_or_else(|_| display_path(arg), |p| p.file.clone())
}

fn analyze(cli: &Cli) -> Analyzed {
    analyze_with_config(cli, config::load)
}

fn analyze_with_config(
    cli: &Cli,
    load: impl FnOnce(&Path, Option<&str>) -> Result<Settings, Vec<Diagnostic>>,
) -> Analyzed {
    let arg = cli.file.as_str();
    let project = Project::of(Path::new(arg));
    let settings = match &project {
        Ok(project) => load(&project.root, cli.config.as_deref()),
        Err(_) => Ok(Settings::default()),
    };
    let defaults = settings
        .as_ref()
        .map_or(velme_sema::hir::Budget::SYSTEM, |s| s.project.budget.effective());
    let path = shown_path(&project, arg);
    let read = std::fs::read(arg).and_then(|bytes| project.as_ref().map(|_| bytes).map_err(clone_error));
    let (text, program, diagnostics) = match read {
        Err(err) => (None, None, vec![SourceFile::unreadable(&path, &err)]),
        Ok(bytes) => match SourceFile::from_bytes(path.clone(), bytes.clone()) {
            // A thread of its own, so a bug in analysis is reported like any other (R-SYN-19).
            Ok(file) => match on_big_stack(|| {
                let (ast, diags) = timed("parse", || velme_syntax::parse(&file));
                let (program, mut diags) = timed("check", || velme_sema::analyze_parsed(&file, &ast, diags, defaults));
                // A program without errors goes through the domain passes: its domain-typed source literals checked in
                // full (`language/11` R-TYP-31), then every domain probed for scarcity, before anything is generated or
                // synthesized (`compiler/22` R-SYNTH-65).
                if let Some(program) = program.as_ref().filter(|_| !diags.iter().any(Diagnostic::is_error)) {
                    diags.extend(velme_synth::domain_passes(program, &file.text));
                }
                (program, diags)
            }) {
                Some((program, diagnostics)) => (Some(file.text), program, diagnostics),
                // Shown without source lines: it belongs to no place in the file.
                None => (None, None, vec![Diagnostic::internal_error()]),
            },
            // The span is a byte offset into the raw bytes, which the lossy text keeps up to the bad byte.
            Err(diag) => (Some(String::from_utf8_lossy(&bytes).into_owned()), None, vec![diag]),
        },
    };
    let program = program.filter(|_| !diagnostics.iter().any(Diagnostic::is_error));
    Analyzed {
        path,
        project: project.ok(),
        text,
        program,
        diagnostics,
        settings,
    }
}

/// What a command found, to print as text or as the `--json` envelope (`tooling/40` §3.2).
#[derive(Default)]
struct Outcome {
    /// Printed to stdout in human mode, above the diagnostics: the lines that tell how it went, which `-q` drops (R-CLI-24).
    progress: String,
    build_progress_fields: Vec<Range<usize>>,
    /// What the command was asked for, printed to stdout in human mode after `progress`: a result, an explanation, an
    /// artifact. `-q` keeps it.
    shown: String,
    /// Whether `shown` is already escaped (R-CLI-17), as `velme artifact` does so its IR stays JSON.
    escaped: bool,
    /// The notice lines of `tooling/41` R-SEC-12, which `--json` carries instead of stderr.
    notices: Vec<String>,
    /// The notices about one goal each, by its place in the file, which `--json` carries after `notices` in source order
    /// (R-CLI-15).
    goal_notices: Vec<(usize, String)>,
    /// The weak checks a build found that no output shows yet: [`Outcome::show_weak`] writes them.
    weak: Vec<PendingWeak>,
    /// The build summary of `compiler/22` R-SYNTH-21, for `--json`.
    summary: Option<serde_json::Value>,
    /// The diagnostics of the file rather than of one goal (D-72), besides the analysis's own.
    diagnostics: Vec<Diagnostic>,
    /// Printed to stderr in human mode after the diagnostics, `-q` or not: the run seed of a failed run (D-201).
    after_errors: String,
    /// One per goal the command reports on.
    results: Vec<GoalResult>,
    /// The run's credential snapshot, used when serializing results and traces (R-CLI-17).
    credentials: Option<FetchCredentials>,
}

/// A weak check of a goal just built (R-CLI-41), kept until a run's credentials are known or `velme test` reports the goal
/// itself.
struct PendingWeak {
    /// The goal's place in the file.
    goal: usize,
    name: String,
    /// Where in the progress text its line goes.
    at: usize,
    check: WeakCheck,
}

/// What a command found for one goal (R-CLI-15).
struct GoalResult {
    trust: velme_runtime_core::trust::Trust,
    goal: String,
    status: &'static str,
    diagnostics: Vec<Diagnostic>,
    result: Option<Value>,
    /// The run and the file it is of, for `velme trace` to show its trace (`runtime/30` §8).
    trace: Option<(GoalRun, String)>,
    /// The artifact `velme artifact` shows, as the `artifact` of `--json` (R-CLI-22, D-111).
    artifact: Option<LockedGoal>,
    /// The completed mutation and branch analysis (R-CLI-36).
    mutation_report: Option<velme_runtime::MutationReport>,
    /// The completed shortcut probe (R-CLI-42).
    shortcut_report: Option<velme_runtime::ShortcutReport>,
    /// Its checks that tested nothing, in source order; `None` if they weren't looked at (R-CLI-41).
    weak_checks: Option<Vec<WeakCheck>>,
    /// The goals it called, in source order (R-CLI-27).
    calls: Vec<CallJson>,
    stopped_by: Option<String>,
    /// The files a run saved, in staging order (R-CLI-27).
    saved: Vec<SavedJson>,
    outbound_preview: Option<preview::Report>,
    outbound: Option<outbound::Report>,
    historical_send: Option<serde_json::Value>,
    local_publication: Option<velme_runtime::PublicationState>,
}

impl GoalResult {
    fn new(goal: &str, outcome: Result<Option<Value>, Vec<Diagnostic>>) -> Self {
        let (status, diagnostics, result) = match outcome {
            Ok(result) => ("ok", Vec::new(), result),
            Err(diagnostics) => ("failed", diagnostics, None),
        };
        GoalResult {
            trust: Default::default(),
            goal: goal.to_owned(),
            status,
            diagnostics,
            result,
            trace: None,
            artifact: None,
            mutation_report: None,
            shortcut_report: None,
            weak_checks: None,
            calls: Vec::new(),
            stopped_by: None,
            saved: Vec::new(),
            outbound_preview: None,
            outbound: None,
            historical_send: None,
            local_publication: None,
        }
    }

    /// A result with a status of its own, and no value.
    fn with_status(goal: &str, status: &'static str, diagnostics: Vec<Diagnostic>) -> Self {
        GoalResult {
            status,
            diagnostics,
            ..GoalResult::new(goal, Ok(None))
        }
    }
}

/// The settings of a command on the analyzed file: its project's `velme.toml` or the `--config` file, and the user-level file,
/// each validated (R-CLI-25). A file that isn't there has no project, and no settings to be wrong.
fn settings(analyzed: &Analyzed) -> Result<Settings, Box<Outcome>> {
    analyzed.settings.clone().map_err(|d| Box::new(Outcome::with(d)))
}

/// `velme check FILE`: phases 1–6 (`compiler/20` §3), then the locked IR of the file's goals if the project has a
/// lock (`tooling/40` §2). Check evaluation follows in a later phase.
fn check(cli: &Cli) -> u8 {
    let analyzed = analyze(cli);
    let mut outcome = Outcome::file(&analyzed);
    if let Err(bad) = settings(&analyzed) {
        return finish(&analyzed, &bad, cli);
    }
    if let (Some(program), Some(text), Some(project)) = (&analyzed.program, &analyzed.text, &analyzed.project) {
        let contradictions = on_big_stack(|| velme_synth::source_contradictions(program, text));
        outcome
            .diagnostics
            .extend(contradictions.unwrap_or_else(|| vec![Diagnostic::internal_error()]));
        if outcome.diagnostics.iter().any(Diagnostic::is_error) {
            return finish(&analyzed, &outcome, cli);
        }
        match locked_ir(project, program) {
            Ok(None) => {}
            Ok(Some((locked, failed))) if failed.is_empty() => {
                let s = if locked == 1 { "" } else { "s" };
                outcome
                    .progress
                    .push_str(&format!("{IR_LINE}({locked} goal{s} locked)\n"));
            }
            Ok(Some((_, failed))) => outcome.results = failed,
            Err(diag) => outcome.diagnostics.push(diag),
        }
        // Its checks and examples were read with everything else in phases 1–6, and nothing above failed.
        if outcome.results.is_empty() && outcome.diagnostics.is_empty() {
            outcome.progress.push_str(CHECKS_LINE);
        }
    }
    finish(&analyzed, &outcome, cli)
}

/// Validates the locked IR of every goal of `program` pinned in its project's lock (R-ART-10): `None` without a lock,
/// else how many loaded and the goals whose locked IR is unusable. An entry stale only because the source changed
/// since the last build is left to `velme build`; it isn't locked IR of this source.
fn locked_ir(project: &Project, program: &Program) -> Result<Option<(usize, Vec<GoalResult>)>, Diagnostic> {
    timed("load", || locked_ir_untimed(project, program))
}

fn locked_ir_untimed(project: &Project, program: &Program) -> Result<Option<(usize, Vec<GoalResult>)>, Diagnostic> {
    let Some(lock) = Lock::read(&project.root).map_err(|e| e.diagnostic())? else {
        return Ok(None);
    };
    let store = Store::new(&project.root);
    let lock = velme_runtime_core::lock::Lock::from(lock);
    let (locked, failed) = velme_runtime_core::locked::check_pins(program, &project.file, &lock.entries, &store);
    let failed = failed
        .into_iter()
        .map(|(name, diagnostic)| GoalResult::new(name, Err(vec![diagnostic])))
        .collect();
    Ok(Some((locked.len(), failed)))
}

/// `velme build FILE`: checks the file, then gives every goal without a fresh lock entry a verified artifact and a lock
/// entry (`tooling/40` §2, `runtime/32` R-ART-15).
fn build_command(cli: &Cli) -> u8 {
    let analyzed = analyze(cli);
    let settings = match settings(&analyzed) {
        Ok(settings) => settings,
        Err(bad) => return finish(&analyzed, &bad, cli),
    };
    let (Some(program), Some(text), Some(project)) = (&analyzed.program, &analyzed.text, &analyzed.project) else {
        return finish(&analyzed, &Outcome::file(&analyzed), cli);
    };
    let mut outcome = build_phase(cli, &analyzed, (program, text, project), &settings);
    outcome.show_weak(text, &str::to_owned);
    finish(&analyzed, &outcome, cli)
}

/// Whether a build outcome stops a `--build` command before it runs anything: a goal that isn't built, or an error.
fn build_stopped(built: &Outcome) -> bool {
    built.results.iter().any(|r| r.status != "ok") || built.diagnostics.iter().any(Diagnostic::is_error)
}

/// The build of `velme build` and of `--build` on `run`, `test` and `trace` (D-28): every goal without a fresh lock entry gets
/// a verified artifact and a lock entry. With `--locked` or `--offline` no provider is constructed. With `-v`, every attempt
/// of a failed goal is listed (`compiler/22` R-SYNTH-13). The caller shows the weak checks (R-CLI-41).
fn build_phase(cli: &Cli, analyzed: &Analyzed, file: (&Program, &str, &Project), settings: &Settings) -> Outcome {
    timed("build", || build_untimed(cli, analyzed, file, settings))
}

fn build_untimed(cli: &Cli, analyzed: &Analyzed, file: (&Program, &str, &Project), settings: &Settings) -> Outcome {
    let (program, text, project) = file;
    let json = cli.json;
    let flags = BuildFlags {
        provider: cli.provider.as_deref(),
        model: cli.model.as_deref(),
        external_url: cli.external_url.as_deref(),
        ollama_url: cli.ollama_url.as_deref(),
        settings,
        verbose: cli.verbose,
        locked: cli.locked,
        offline: cli.offline,
    };
    let name = provider_name(&flags);
    let verbose = flags.verbose;
    // `--locked` is checked first, so with `--offline` too a stale goal is `VL0702` (R-CLI-05, D-106).
    let mode = if flags.locked {
        Mode::Locked
    } else if flags.offline {
        Mode::Offline
    } else {
        Mode::Build
    };
    // Neither flag constructs a provider, not even to ask its identity (R-CLI-04, R-CLI-05, AC-SYNTH-08).
    let contacts = mode == Mode::Build;
    // One set of options for the prompt side and the loop, so they can't disagree (R-SYNTH-40).
    let (options, clamped) = if contacts {
        synth_options(name, project, settings)
    } else {
        (SynthOptions::default(), Vec::new())
    };
    // The names and values are still checked, without building anything or reading a key (R-CLI-21).
    if (!contacts || name == "paste")
        && let Err(diagnostic) = synth::check_flags(name, &flags)
    {
        return Outcome::with(vec![diagnostic]);
    }
    let manual = contacts && name == "paste";
    if cli.paste_reply.is_some() != cli.continuation.is_some()
        || (!manual && (cli.paste_reply.is_some() || cli.continuation.is_some()))
    {
        return Outcome::with(vec![paste::invalid(
            "Use --paste-reply and --continuation together with an unlocked, online paste build.",
        )]);
    }
    let mut exchange = None;
    let chosen = if manual {
        let (provider, state) = match paste::start(cli, project, program, text, &options) {
            Ok(pair) => pair,
            Err(d) => return Outcome::with(vec![d]),
        };
        exchange = Some(state);
        Some(Ok((Box::new(provider) as Box<dyn SynthBackend>, String::new())))
    } else {
        contacts.then(|| backend(name, project, &flags, &options, program.version()))
    };
    // A provider that can't be used doesn't stop a build that needs none; a name or script that is wrong does.
    if let Some(Err(diagnostic)) = &chosen
        && matches!(diagnostic.code, Code::InvalidInput | Code::FileError)
    {
        return Outcome::with(vec![diagnostic.clone()]);
    }
    let mut notices = Vec::new();
    let mut announce = |line: &str| {
        if json && !line.is_empty() {
            notices.push(line.to_owned());
        } else if !line.is_empty() {
            // The line names the user's external host and model, text Velme didn't produce (`tooling/41` R-SEC-12, D-47).
            print_err(&format!("{}\n", render::escape(line)));
        }
    };
    // Why a request would end with `VL0405` in the words of the setup: a provider that couldn't be built, or an Anthropic
    // one built with no usable key, which still answers from the store and sends nothing (R-SYNTH-02).
    let key_problem = if contacts && name == "anthropic" {
        synth::key_problem()
    } else {
        None
    };
    let unusable = chosen.as_ref().and_then(|c| c.as_ref().err()).or(key_problem.as_ref());
    let notice = match &chosen {
        Some(Ok((_, notice))) if key_problem.is_none() && !clamped.is_empty() => {
            format!("{notice} {}", clamped.join(" "))
        }
        Some(Ok((_, notice))) if key_problem.is_none() => notice.clone(),
        _ => String::new(),
    };
    let backend: Option<&dyn SynthBackend> = match &chosen {
        None => None,
        Some(Ok((backend, _))) => Some(backend.as_ref()),
        Some(Err(_)) => Some(&NotConfigured),
    };
    let input = BuildInput {
        mode,
        program,
        source: text,
        project: &project.root,
        file: &project.file,
        backend,
        options,
        run: Options::default(),
    };
    let report = if let Some(state) = &exchange {
        velme_runtime::build_with_lock_guard(
            &input,
            &mut || announce(&notice),
            &|| paste::can_publish(state),
            &|lock| paste::published(state, lock),
        )
    } else {
        velme_runtime::build(&input, &mut || announce(&notice))
    };
    for line in &report.notices {
        announce(line);
    }
    let model = synth::model_name(flags.model, settings);
    let mut outcome = Outcome::file(analyzed);
    outcome.progress.clear();
    for goal in &report.goals {
        let (line, status) = match goal.status {
            Status::Built(source) => (built_line(source), "ok"),
            Status::Failed => ("✗", "failed"),
            Status::Pending => ("… waiting for an answer", "pending"),
            Status::Blocked => ("– not built", "blocked"),
        };
        outcome.push_build_progress_field(&goal.goal);
        outcome.progress.push_str(&format!("  {line}\n"));
        let mut diagnostics = goal.diagnostics.clone();
        reword_not_configured(&mut diagnostics, name, &model, unusable, &goal.goal);
        // The checked-again note stays; only the per-attempt lines wait for `-v` (R-SYNTH-13, R-SYNTH-46).
        let mut notes = goal.notes.clone();
        if verbose {
            notes.extend(goal.attempts.iter().cloned());
        }
        if let Some(first) = diagnostics.first_mut() {
            first.notes.extend(notes);
        } else {
            for note in notes {
                outcome.progress.push_str("  note: ");
                outcome.push_build_progress_field(&note);
                outcome.progress.push('\n');
            }
        }
        let place = program
            .goals
            .iter()
            .position(|g| g.name == goal.goal)
            .unwrap_or_default();
        if goal.omitted_inputs != 0 {
            let notice = omission_notice(&goal.goal, goal.omitted_inputs);
            outcome.goal_notices.push((place, notice));
        }
        outcome
            .weak
            .extend(goal.weak_checks.iter().flatten().map(|check| PendingWeak {
                goal: place,
                name: goal.goal.clone(),
                at: outcome.progress.len(),
                check: check.clone(),
            }));
        let mut result = GoalResult::with_status(&goal.goal, status, diagnostics);
        result.weak_checks = goal.weak_checks.clone();
        result.trust = goal.trust.clone();
        outcome.results.push(result);
    }
    outcome.diagnostics.extend(report.diagnostics.iter().cloned());
    let summary = report.summary;
    outcome.progress.push_str(&format!(
        "\n{} provider calls, {} tokens in, {} out; {} goals up to date, {} from the store\n",
        summary.calls, summary.usage.input_tokens, summary.usage.output_tokens, summary.lock_hits, summary.store_hits
    ));
    outcome.summary = Some(serde_json::json!({
        "calls": summary.calls,
        "input_tokens": summary.usage.input_tokens,
        "output_tokens": summary.usage.output_tokens,
        "cache_read_tokens": summary.usage.cache_read_tokens.unwrap_or(0),
        "cache_write_tokens": summary.usage.cache_write_tokens.unwrap_or(0),
        "lock_hits": summary.lock_hits,
        "store_hits": summary.store_hits,
        "synthesized": summary.synthesized,
    }));
    if let Some(state) = exchange {
        paste::finish(&state, &mut outcome);
    }
    outcome.notices.splice(..0, notices);
    outcome
}

/// What the progress line of a built goal says.
fn built_line(source: Source) -> &'static str {
    match source {
        Source::Lock | Source::Reverified => "✓ up to date",
        Source::Store => "✓ from the store",
        Source::Synthesized => "✓ built",
        Source::Compiler => "✓ built by the compiler",
    }
}

/// `velme run FILE --goal G`: runs a goal with its locked artifact and those of the goals it calls, leaf bodies on the
/// backend of `--backend` and everything else on the reference interpreter, its calls wave by wave, then its checks (`tooling/40` §2, `runtime/30` §4). `--jobs` sets the workers; with
/// `--build` the file is built first (D-28). With `traced` (`velme trace`) the whole execution trace is printed too
/// (`runtime/30` §8).
fn run(cli: &Cli, traced: bool) -> u8 {
    run_with_outbound(cli, traced, analyze, send_terminal, outbound::Outbound::new, finish)
}

fn run_with_outbound(
    cli: &Cli,
    traced: bool,
    analyze_run: impl FnOnce(&Cli) -> Analyzed,
    open_terminal: fn() -> outbound::TerminalOpen,
    make_outbound: impl FnOnce(secrets::SendHost, outbound::TerminalOpen, String) -> outbound::Outbound,
    finish_run: impl FnOnce(&Analyzed, &Outcome, &Cli) -> u8,
) -> u8 {
    let replay_record = match cli
        .replay
        .as_deref()
        .map(|path| record::read(path).map(Arc::new))
        .transpose()
    {
        Ok(record) => record,
        Err(diagnostic) => return finish_run(&no_file(), &Outcome::with(vec![diagnostic]), cli),
    };
    let mut analyzed = analyze_run(cli);
    let settings = match settings(&analyzed) {
        Ok(settings) => settings,
        Err(bad) => return finish(&analyzed, &bad, cli),
    };
    let (Some(program), Some(text), Some(project)) = (&analyzed.program, &analyzed.text, &analyzed.project) else {
        return finish(&analyzed, &Outcome::file(&analyzed), cli);
    };
    let goal = cli
        .goal
        .as_deref()
        .or_else(|| replay_record.as_ref().map(|r| r.goal()))
        .unwrap_or_default();
    if let Some(record) = &replay_record
        && goal != record.goal()
    {
        return finish(
            &analyzed,
            &Outcome::with(vec![Diagnostic::new(
                Code::ReplayUnavailable,
                Span::default(),
                format!(
                    "This record can't be replayed: the record is for goal {}.",
                    record.goal()
                ),
            )]),
            cli,
        );
    }
    let id = match find_goal(program, goal) {
        Ok(id) => id,
        Err(_) if replay_record.is_some() => {
            return finish(
                &analyzed,
                &Outcome::with(vec![Diagnostic::new(
                    Code::ReplayUnavailable,
                    Span::default(),
                    "This record can't be replayed: the recorded goal is absent.",
                )]),
                cli,
            );
        }
        Err(diag) => return finish(&analyzed, &Outcome::with(vec![diag]), cli),
    };
    let live_effects = if replay_record.is_none() {
        match effect_preflight(program, id, &settings, &project.root, cli) {
            Ok(effects) => effects,
            Err(diagnostic) => return finish(&analyzed, &Outcome::with(vec![diagnostic]), cli),
        }
    } else {
        LiveEffects::default()
    };
    let host_files = Arc::new(velme_runtime::HostFiles::beside_config(settings.user_path.as_deref()));
    // A record path the run reads or keeps is refused before anything runs (R-CLI-32).
    if let Some(diagnostic) = cli
        .record
        .as_deref()
        .and_then(|path| record::refused(path, &project.root, &project.file, &host_files))
    {
        return finish(&analyzed, &Outcome::with(vec![diagnostic]), cli);
    }
    if cli.build && cli.input.as_deref() == Some("-") && cli.paste_reply.as_deref() == Some("-") {
        return finish(
            &analyzed,
            &Outcome::with(vec![paste::invalid(
                "Use a file for either --input or --paste-reply so only one reads stdin.",
            )]),
            cli,
        );
    }
    let input = match cli.input.as_deref().map(read_input).transpose() {
        Ok(input) => input,
        Err(diag) => return finish(&analyzed, &Outcome::with(vec![diag]), cli),
    };
    let input = replay_record.as_ref().map(|r| r.inputs()).or(input);
    let inputs = decode_inputs(program, id, input.as_deref(), &cli.args);
    // A typo in an argument costs no build, and so no provider call.
    if let (true, Err(diagnostics)) = (cli.build, &inputs) {
        return finish(&analyzed, &Outcome::with(diagnostics.clone()), cli);
    }
    // Before the build and the lock are read, so the WASM backend starts meanwhile (D-133).
    let options = run_options(cli, &project.root);
    let mut built = cli
        .build
        .then(|| build_phase(cli, &analyzed, (program, text, project), &settings));
    if let Some(built) = built.as_mut().filter(|b| build_stopped(b)) {
        built.show_weak(text, &str::to_owned);
        return finish(&analyzed, built, cli);
    }
    let mut options = options;
    let log = velme_runtime_core::trust::Observations::default();
    options.evidence = cli.json.then(|| log.clone());
    let mut trust = velme_runtime_core::trust::Trust {
        examples_rerun: Some(false),
        ..Default::default()
    };
    // A plain run shows no trace and writes no record, so it holds no events (INV-5).
    options.keep_events = traced || cli.record.is_some();
    options.record_events = cli.record.is_some();
    // Input and lock problems are both reported, so the exit code follows R-CLI-16's precedence.
    let registry = registry(project, program, id, |version| {
        trust.compiler_version = Some(version.to_owned());
        trust.validation_cached = Some(false);
    });
    let execution_id = registry
        .as_ref()
        .ok()
        .and_then(|registry| velme_runtime::execution_id_of(program, registry, id));
    let mut replay = None;
    let mut credentials = None;
    if let Some(record) = &replay_record {
        let prepared = (|| -> Result<(), Vec<Diagnostic>> {
            let registry = registry.as_ref().map_err(Clone::clone)?;
            let execution = execution_id.ok_or_else(|| vec![Diagnostic::internal_error()])?;
            let target = program
                .goals
                .get(id.0)
                .ok_or_else(|| vec![Diagnostic::internal_error()])?;
            let one = |d| vec![d];
            record
                .identity(
                    goal,
                    execution,
                    velme_ir::Versions::select(program.version(), &target.effects),
                )
                .map_err(one)?;
            record
                .check_send_root(
                    velme_runtime::transitive_effects(program, id).contains(velme_builtins::send::CAPABILITY),
                    cli.live,
                )
                .map_err(one)?;
            record.payloads(cli.live).map_err(one)?;
            let recorded_config = record.config().map_err(one)?;
            let live_fetch = if cli.live {
                if record.fetch_auth() != &settings.project.fetch_auth {
                    return Err(vec![record.binding_mismatch()]);
                }
                if recorded_config != {
                    let mut config = settings.project.effects.clone();
                    config.record = recorded_config.record.clone();
                    config
                } || record.send_config() != &settings.project.send
                {
                    return Err(vec![record.config_mismatch()]);
                }
                inputs.as_ref().map_err(Clone::clone)?;
                // Approval precedes offline refusal (D-205 (17)).
                let mut approval_cli = cli.clone();
                approval_cli.offline = false;
                effect_preflight(program, id, &settings, &project.root, &approval_cli).map_err(one)?;
                record.check_fetch_events(program, registry, id).map_err(one)?;
                let live_fetch = record.live_fetch();
                if cli.offline && live_fetch {
                    return Err(vec![Diagnostic::new(
                        Code::EffectNotAllowed,
                        Span::default(),
                        "`fetch` can't be used with `--offline`.",
                    )]);
                }
                live_fetch
            } else {
                false
            };
            let live = if cli.live {
                let (live, snapshot) =
                    live_options(options.clone(), cli, &project.root, &settings, &host_files, live_fetch)
                        .map_err(|unresolved| one(*unresolved.diagnostic))?;
                credentials = snapshot;
                Some(live.effects)
            } else {
                None
            };
            let handler = Arc::new(
                record
                    .handler(program, live)
                    .with_fetch_credentials(credentials.clone()),
            );
            options = handler.options(options.clone()).map_err(one)?;
            replay = Some(handler);
            Ok(())
        })();
        if let Err(diagnostics) = prepared {
            return finish_run(&analyzed, &Outcome::with(diagnostics), cli);
        }
    }
    let mut preview = None;
    let mut outbound = None;
    let mut replay_notes = Vec::new();
    let mut replay_verified = true;
    let (executed, mut result) = match (inputs, registry) {
        (Ok(inputs), Ok(registry)) => {
            if replay.is_none() {
                if let Some(send) = live_effects.send {
                    let host = match secrets::SendHost::preflight(
                        send,
                        live_effects.fetch,
                        settings.user_path.as_deref(),
                        |name| std::env::var_os(name),
                    ) {
                        Ok(host) => host,
                        Err(unresolved) => return finish_unstarted(&mut analyzed, unresolved, built, cli),
                    };
                    credentials = Some(host.credentials());
                    options =
                        setup_live_options(options, cli, &project.root, &settings, &host_files, credentials.clone());
                    if cli.dry_run {
                        let Some(limit) = host.preview_limit() else {
                            return finish(&analyzed, &Outcome::with(vec![Diagnostic::internal_error()]), cli);
                        };
                        options.preview_send_limit = Some(limit);
                        let handler = Arc::new(preview::Preview::new(host, Arc::clone(&options.effects)));
                        options.effects = handler.clone();
                        preview = Some(handler);
                    } else {
                        let handler = Arc::new(make_outbound(host, open_terminal(), goal.to_owned()));
                        options.live_send = Some(handler.clone());
                        outbound = Some(handler);
                    }
                } else {
                    options =
                        match live_options(options, cli, &project.root, &settings, &host_files, live_effects.fetch) {
                            Ok((options, snapshot)) => {
                                credentials = snapshot;
                                options
                            }
                            Err(unresolved) => return finish_unstarted(&mut analyzed, unresolved, built, cli),
                        };
                }
                if cli.dry_run {
                    options.commit_writes = false;
                }
            }
            if let (Some(locked), Some(target)) = (registry.get(id), program.goals.get(id.0)) {
                trust = options.locked_trust(target, &locked.manifest.compiler_version);
            }
            let mut executed = timed("run", || run_goal(program, id, text, &registry, inputs, options));
            let checked = replay.as_ref().map(|handler| handler.finish(&mut executed)).transpose();
            let result = match checked {
                Ok(notes) => {
                    replay_notes = notes.unwrap_or_default();
                    executed.result().map(Some)
                }
                Err(diagnostic) => {
                    replay_verified = false;
                    Err(vec![diagnostic])
                }
            };
            (Some(executed), result)
        }
        (inputs, registry) => (
            None,
            Err(inputs
                .err()
                .into_iter()
                .flatten()
                .chain(registry.err().into_iter().flatten())
                .collect()),
        ),
    };
    let redact = |text: &str| match &credentials {
        Some(snapshot) => snapshot.redact(text).into_owned(),
        None => text.to_owned(),
    };
    // The record is written after commit, which is part of the run (R-RUN-38); a failed write is reported with the
    // results (R-CLI-32).
    let mut recorded = String::new();
    let mut record_problem = None;
    if let (Some(path), Some(executed)) = (cli.record.as_deref(), &executed) {
        let config = &settings.project.effects;
        let written = match execution_id {
            Some(execution_id) => {
                let meta = velme_runtime::RecordMeta {
                    goal,
                    execution_id,
                    config,
                    fetch_auth: &settings.project.fetch_auth,
                    send: &settings.project.send,
                    policy: velme_runtime::RecordPolicy::of(config),
                };
                velme_runtime::prepare_record(executed, &meta)
                    .and_then(|checked| record::write(Path::new(path), &host_files, |out| checked.write(out)))
            }
            None => Err(std::io::Error::other("the goal has no locked artifact")),
        };
        let path = redact(path);
        match written {
            Ok(()) => recorded = format!("Recorded {path}\n"),
            Err(error) => record_problem = Some(record::write_diagnostic(path, &error)),
        }
    }
    let trace = executed.as_ref().map(|run| {
        run.trace(&analyzed.path)
            .redacting(credentials.as_ref().map(FetchCredentials::as_redaction))
    });
    if let Some(trace) = &trace
        && credentials.is_some()
        && replay_verified
        && result.is_err()
    {
        result = Err(trace.diagnostics());
    }
    let mut progress = match &executed {
        Some(executed) if !traced && !cli.json && !cli.quiet => call_lines(executed, credentials.as_ref(), &redact),
        Some(_) => String::new(),
        None => format!("{}  ✗\n", redact(goal)),
    };
    let mut shown = match &trace {
        Some(trace) if traced && !cli.json => trace.to_text(),
        _ => String::new(),
    };
    // Each file the run saved, in staging order, kept under `-q` like the result (`tooling/40` R-CLI-27, `runtime/30`
    // R-RUN-34, D-201).
    let mut saved = String::new();
    if !cli.json {
        for path in executed.iter().flat_map(|executed| &executed.saved) {
            saved.push_str(&format!("Saved {}\n", redact(path)));
        }
    }
    shown.push_str(&saved);
    if !cli.json
        && let Ok(Some(value)) = &result
    {
        // The blank line sits between the lines before it and the value.
        if traced || !saved.is_empty() {
            shown.push('\n');
        } else {
            progress.push('\n');
        }
        shown.push_str(&format!("Result:\n{}\n", pretty(value, credentials.as_ref())));
    }
    // A failed run of a goal declaring `random` names its seed beside the failure, so it can be run again (D-201).
    let after_errors = match (&result, trace.as_ref().and_then(Trace::seed)) {
        (Err(_), Some(seed)) if replay_record.is_none() => format!("run seed {seed} (rerun with `--seed {seed}`)\n"),
        _ => String::new(),
    };
    let mut goal_result = GoalResult::new(&redact(goal), result);
    log.finish(&mut trust);
    // D-350: a mask would disclose the binding name and corrupt the identifier.
    trust.compiler_version = trust.compiler_version.filter(|version| redact(version) == *version);
    for field in [&mut trust.effects, &mut trust.grants] {
        if field.as_ref().is_some_and(|ids| ids.iter().any(|id| redact(id) != *id)) {
            *field = None;
        }
    }
    goal_result.trust = trust;
    if let Some(executed) = &executed {
        if let Some(handler) = &preview {
            let report = handler.report(executed);
            if !cli.json {
                shown.insert_str(0, &report.render(&redact(goal)));
            }
            goal_result.outbound_preview = Some(report);
        }
        if let Some(handler) = &outbound {
            let report = handler.report();
            if !cli.json {
                let mut outbound = report.render(&redact(goal), executed.outcome.is_err());
                if let Some(publication) = executed.local_publication {
                    let _ = std::fmt::Write::write_fmt(
                        &mut outbound,
                        format_args!("Local publication: {}\n", publication.as_str()),
                    );
                    if publication == velme_runtime::PublicationState::Committed && executed.commit_failed {
                        outbound.push_str("Files were saved. Cleanup did not finish.\n");
                    }
                }
                shown.insert_str(0, &outbound);
            }
            goal_result.outbound = Some(report);
            goal_result.local_publication = executed.local_publication;
        }
        if replay_verified && let Some(handler) = &replay {
            if cli.json {
                goal_result.historical_send = handler.historical_send();
            } else if let Some(history) = handler.historical_send_details() {
                let mut text = String::new();
                use std::fmt::Write as _;
                let _ = writeln!(
                    text,
                    "Recorded outbound consent: {}",
                    history
                        .pointer("/approval/state")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default()
                );
                let _ = writeln!(
                    text,
                    "Recorded local publication: {}",
                    history
                        .get("local_publication")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default()
                );
                for request in history
                    .get("send_outcomes")
                    .and_then(serde_json::Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let _ = writeln!(
                        text,
                        "  {} {} ({}): {}",
                        request
                            .get("method")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or_default(),
                        request
                            .get("label")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or_default(),
                        request
                            .get("request_digest")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or_default(),
                        request
                            .pointer("/historical_delivery/state")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or_default()
                    );
                    if let Some(values) = request.pointer("/substitutions/values") {
                        let _ = writeln!(text, "    Substitutions: {values}");
                    } else {
                        text.push_str("    Substitutions unavailable\n");
                    }
                }
                shown.insert_str(0, &text);
            }
        }
        goal_result.stopped_by = trace.as_ref().and_then(Trace::stopped_by).map(|key| key.into_owned());
        if cli.json {
            goal_result.calls = executed.calls.iter().map(|call| CallJson::of(call, &redact)).collect();
            goal_result.saved = executed
                .saved
                .iter()
                .map(|path| SavedJson { path: redact(path) })
                .collect();
        }
    }
    if traced && cli.json {
        goal_result.trace = executed.map(|executed| (executed, analyzed.path.clone()));
    }
    let mut outcome = Outcome {
        progress,
        shown,
        diagnostics: Vec::new(),
        after_errors,
        notices: replay_notes,
        results: vec![goal_result],
        ..Outcome::default()
    };
    if let Some(built) = built {
        outcome.report_build(built, text, credentials.as_ref());
    }
    let run_exit = record_problem.as_ref().map(|_| {
        let own: Vec<Diagnostic> = analyzed
            .diagnostics
            .iter()
            .chain(&outcome.diagnostics)
            .chain(outcome.results.iter().flat_map(|r| &r.diagnostics))
            .cloned()
            .collect();
        exit_code(&own)
    });
    outcome.diagnostics.extend(record_problem);
    if let Some(snapshot) = &credentials {
        mask_source(&mut analyzed, snapshot, cli);
    }
    outcome.credentials = credentials;
    let exit = finish_run(&analyzed, &outcome, cli);
    // Kept under `-q`, like the `Saved` lines (D-205 (16)).
    print_err(&recorded);
    match run_exit {
        // The run's own nonzero exit stands; a failed record alone is 64 (R-CLI-32).
        Some(run_exit) if run_exit != EXIT_OK => run_exit,
        _ => exit,
    }
}

/// Finishes a run that has no secrets to start with, beside what `--build` did if it built (AC-CLI-56). The build's report
/// is masked as a run that started would have masked it.
fn finish_unstarted(analyzed: &mut Analyzed, unresolved: secrets::Unresolved, built: Option<Outcome>, cli: &Cli) -> u8 {
    let secrets::Unresolved { diagnostic, mask } = unresolved;
    let mut outcome = Outcome::with(vec![*diagnostic]);
    if let Some(built) = built {
        outcome.report_build(built, analyzed.text.as_deref().unwrap_or_default(), Some(&mask));
        mask_source(analyzed, &mask, cli);
    }
    finish(analyzed, &outcome, cli)
}

/// Keeps `snapshot`'s secrets out of the path and the source excerpts a report shows (R-CLI-17).
fn mask_source(analyzed: &mut Analyzed, snapshot: &FetchCredentials, cli: &Cli) {
    analyzed.path = snapshot.redact(&analyzed.path).into_owned();
    // Diagnostic spans refer to the original bytes. A source excerpt with different bytes would point elsewhere.
    if !cli.json
        && analyzed
            .text
            .as_deref()
            .is_some_and(|source| snapshot.contains_in(source))
    {
        analyzed.text = None;
    }
}

/// The call-by-call view of a run (`tooling/40` §3.3): each call of the goal in source order with ✓ or ✗, then the
/// lines of conditional arms not taken, marked "not taken" (`runtime/30` R-RUN-29), then the goal itself; on failure
/// the values of the calls that ran follow their marks, cut as `runtime/30` R-RUN-20 says.
fn call_lines(run: &GoalRun, credentials: Option<&FetchCredentials>, redact: &impl Fn(&str) -> String) -> String {
    let failed = run.outcome.is_err();
    let not_taken: Vec<String> = run
        .gates
        .iter()
        .flat_map(|gate| gate.not_taken.iter().map(|line| redact(&line.goal)))
        .collect();
    // A `for` binding's calls are told apart by their item's index (`runtime/30` R-RUN-30).
    let called: Vec<String> = run
        .calls
        .iter()
        .map(|call| match call.index {
            Some(k) => format!("{}[{k}]", redact(&call.callee)),
            None => redact(&call.callee),
        })
        .collect();
    let goal = redact(&run.goal);
    let width = called
        .iter()
        .map(|name| name.chars().count())
        .chain(not_taken.iter().map(|goal| goal.chars().count()))
        .chain([goal.chars().count()])
        .max()
        .unwrap_or(0)
        + 2;
    let mut out = String::new();
    for (name, call) in called.iter().zip(&run.calls) {
        let shown = match (call.status(), &call.run) {
            (CallStatus::Skipped, _) => "skipped".to_owned(),
            (CallStatus::Failed, _) => "✗".to_owned(),
            (CallStatus::Ok, Some(GoalRun { outcome: Ok(value), .. })) if failed => {
                let value = match credentials {
                    Some(snapshot) => snapshot.display_value(value),
                    None => velme_ir::display_value(value),
                };
                format!("✓ {value}")
            }
            (CallStatus::Ok, _) => "✓".to_owned(),
        };
        out.push_str(&format!("{name:<width$}{shown}\n"));
    }
    for goal in not_taken {
        out.push_str(&format!("{goal:<width$}not taken\n"));
    }
    let mark = if failed { "✗" } else { "✓" };
    out.push_str(&format!("{goal:<width$}{mark}\n"));
    out
}

/// `velme explain FILE --goal G`: the goal's calls as plain-language steps, from the call DAG alone (`tooling/40` §3.4,
/// `runtime/30` §9). It reads no lock, builds nothing and asks no provider.
fn explain_goal(cli: &Cli) -> u8 {
    let analyzed = analyze(cli);
    if let Err(bad) = settings(&analyzed) {
        return finish(&analyzed, &bad, cli);
    }
    let Some(program) = &analyzed.program else {
        return finish(&analyzed, &Outcome::file(&analyzed), cli);
    };
    let goal = cli.goal.as_deref().unwrap_or_default();
    let id = match find_goal(program, goal) {
        Ok(id) => id,
        Err(diag) => return finish(&analyzed, &Outcome::with(vec![diag]), cli),
    };
    let Some(text) = explain(program, id, analyzed.text.as_deref().unwrap_or_default()) else {
        return finish(&analyzed, &Outcome::with(vec![Diagnostic::internal_error()]), cli);
    };
    let outcome = Outcome {
        shown: text.clone(),
        diagnostics: Vec::new(),
        results: vec![GoalResult::new(goal, Ok(Some(Value::text(&text))))],
        ..Outcome::default()
    };
    finish(&analyzed, &outcome, cli)
}

/// `velme test FILE [--goal G]`: runs the `examples:` of every goal, or of `G`, leaf or composite, then its generated inputs,
/// with the locked artifacts of the goal and of those it calls and through the verifier `velme build` uses (`tooling/40` §2,
/// R-CLI-04, R-GOAL-22, D-107). With `--build` the file is built first; `--locked` only forbids that.
fn test(cli: &Cli) -> u8 {
    let analyzed = analyze(cli);
    let settings = match settings(&analyzed) {
        Ok(settings) => settings,
        Err(bad) => return finish(&analyzed, &bad, cli),
    };
    let (Some(program), Some(text), Some(project)) = (&analyzed.program, &analyzed.text, &analyzed.project) else {
        return finish(&analyzed, &Outcome::file(&analyzed), cli);
    };
    let ids = match cli.goal.as_deref().map(|g| find_goal(program, g)).transpose() {
        Ok(Some(id)) => vec![id],
        Ok(None) => (0..program.goals.len()).map(GoalId).collect(),
        Err(diag) => return finish(&analyzed, &Outcome::with(vec![diag]), cli),
    };
    if cli.mutants {
        let outcome = mutants::test(cli, program, &ids, text, project, velme_runtime::MUTATION_WALL_CLOCK);
        return finish(&analyzed, &outcome, cli);
    }
    if cli.shortcuts {
        let outcome = shortcuts::test(cli, program, &ids, text, project, velme_runtime::MUTATION_WALL_CLOCK);
        return finish(&analyzed, &outcome, cli);
    }
    // Before the build, so the WASM backend starts meanwhile (D-133).
    let options = run_options(cli, &project.root);
    let mut built = cli
        .build
        .then(|| build_phase(cli, &analyzed, (program, text, project), &settings));
    if let Some(built) = built.as_mut().filter(|b| build_stopped(b)) {
        built.show_weak(text, &str::to_owned);
        return finish(&analyzed, built, cli);
    }
    let source = LazyCell::new(|| NoticeSource::new(text));
    let mut outcome = Outcome::with(Vec::new());
    for &id in &ids {
        let Some(g) = program.goals.get(id.0) else { continue };
        let mut options = options.clone();
        let log = velme_runtime_core::trust::Observations::default();
        options.evidence = cli.json.then(|| log.clone());
        let mut trust = velme_runtime_core::trust::Trust::default();
        let tested = registry(project, program, id, |version| {
            trust.compiler_version = Some(version.to_owned());
            trust.validation_cached = Some(false);
            trust.examples_rerun = (!g.examples.is_empty()).then_some(false);
        })
        .and_then(|registry| {
            if let Some(locked) = registry.get(id) {
                options.effect_limits = velme_runtime_core::effects::EffectLimits::ceilings();
                trust = options.locked_trust(g, &locked.manifest.compiler_version);
                trust.examples_rerun = (!g.examples.is_empty()).then_some(true);
            }
            let result = timed("test", || test_goal(program, id, text, &registry, &options));
            log.finish(&mut trust);
            result
        });
        let line = match &tested {
            Ok(t) => {
                let counts = counted(t.examples, t.generated_inputs);
                if t.omitted_inputs == 0 {
                    format!("✓ {counts}")
                } else {
                    let notice = omission_notice(&g.name, t.omitted_inputs);
                    outcome.goal_notices.push((id.0, notice));
                    format!(
                        "✓ {counts}, {} omitted. Add examples with send fixtures.",
                        t.omitted_inputs
                    )
                }
            }
            Err(_) => "✗".to_owned(),
        };
        outcome.progress.push_str(&format!("{}  {line}\n", g.name));
        let weak_checks = tested.as_ref().ok().and_then(|t| t.weak_checks.clone());
        for check in weak_checks.iter().flatten() {
            let notice = check.notice(&g.name, &source, &str::to_owned);
            outcome.progress.push_str(&weak_line(&notice));
            outcome.goal_notices.push((id.0, notice));
        }
        let mut result = GoalResult::new(&g.name, tested.map(|_| None));
        result.weak_checks = weak_checks;
        result.trust = trust;
        outcome.results.push(result);
    }
    if let Some(mut built) = built {
        // The test reports its goals' weak checks, so the build adds only those of the goals not tested (R-CLI-41).
        built.weak.retain(|weak| !ids.iter().any(|id| id.0 == weak.goal));
        built.show_weak(text, &str::to_owned);
        outcome.merge_built(built);
    }
    finish(&analyzed, &outcome, cli)
}

/// The line of a weak check's notice, under its goal's own (R-CLI-41).
fn weak_line(notice: &str) -> String {
    format!("  note: {notice}\n")
}

fn omission_notice(goal: &str, count: impl std::fmt::Display) -> String {
    format!("{goal}: Omitted {count} generated inputs. Add examples with send fixtures.")
}

/// "2 examples, 14 generated inputs" for what a passing `velme test` ran.
fn counted(examples: usize, generated: usize) -> String {
    let plural = |n: usize, noun: &str| format!("{n} {noun}{}", if n == 1 { "" } else { "s" });
    format!(
        "{}, {}",
        plural(examples, "example"),
        plural(generated, "generated input")
    )
}

/// `velme artifact FILE --goal G`: the goal's locked artifact, loaded with the checks and the codes `velme run` has
/// (`runtime/32` R-ART-10, R-ART-16), then its hash, its manifest and its IR (`tooling/40` R-CLI-22, D-107). It never
/// builds and never shows a stale artifact.
fn artifact(cli: &Cli) -> u8 {
    let analyzed = analyze(cli);
    if let Err(bad) = settings(&analyzed) {
        return finish(&analyzed, &bad, cli);
    }
    let (Some(program), Some(project)) = (&analyzed.program, &analyzed.project) else {
        return finish(&analyzed, &Outcome::file(&analyzed), cli);
    };
    let goal = cli.goal.as_deref().unwrap_or_default();
    let id = match find_goal(program, goal) {
        Ok(id) => id,
        Err(diag) => return finish(&analyzed, &Outcome::with(vec![diag]), cli),
    };
    let mut outcome = Outcome::with(Vec::new());
    let result = match locked_goal(project, program, id) {
        Ok(locked) => {
            let Some(text) = shown_artifact(&locked) else {
                return finish(&analyzed, &Outcome::with(vec![Diagnostic::internal_error()]), cli);
            };
            outcome.shown = text;
            outcome.escaped = true;
            let mut result = GoalResult::new(goal, Ok(None));
            result.artifact = Some(locked);
            result
        }
        Err(diagnostics) => GoalResult::new(goal, Err(diagnostics)),
    };
    outcome.results.push(result);
    finish(&analyzed, &outcome, cli)
}

/// The outcome of a command that takes no file (`velme gc`, `velme cache clean`): nothing of a source file to show.
fn no_file() -> Analyzed {
    Analyzed {
        path: String::new(),
        project: None,
        text: None,
        program: None,
        diagnostics: Vec::new(),
        settings: Ok(Settings::default()),
    }
}

fn live_options(
    options: Options,
    cli: &Cli,
    root: &Path,
    settings: &Settings,
    host_files: &Arc<velme_runtime::HostFiles>,
    live_fetch: bool,
) -> Result<(Options, Option<velme_runtime::FetchCredentials>), secrets::Unresolved> {
    let credentials = if live_fetch {
        // R-RUN-41 snapshots all effective fetch bindings. Replay never resolves send bindings.
        secrets::snapshot(&settings.project.fetch_auth, root, settings.user_path.as_deref())?
    } else {
        None
    };
    let options = setup_live_options(options, cli, root, settings, host_files, credentials.clone());
    Ok((options, credentials))
}

fn setup_live_options(
    options: Options,
    cli: &Cli,
    root: &Path,
    settings: &Settings,
    host_files: &Arc<velme_runtime::HostFiles>,
    credentials: Option<FetchCredentials>,
) -> Options {
    let grants = velme_runtime::Grants::new(settings.project.effects.clone(), root.to_owned())
        .with_evidence(options.evidence.clone())
        .with_host_files(Arc::clone(host_files));
    let proxy = velme_runtime::ProxyEnvironment {
        https_proxy: std::env::var("HTTPS_PROXY")
            .ok()
            .or_else(|| std::env::var("https_proxy").ok()),
        no_proxy: std::env::var("NO_PROXY")
            .ok()
            .or_else(|| std::env::var("no_proxy").ok()),
    };
    // The seed and clock are read when execution starts, after any build (R-RUN-05).
    let snapshot = RunSnapshot::capture(&CliRunSources(cli));
    options.with_live_effects(Arc::new(grants), snapshot.seed, snapshot.now_ms, proxy, credentials)
}

/// The approval store lives beside the selected user config (R-CLI-31).
fn approval_path(user_config: Option<&Path>) -> Result<std::path::PathBuf, Diagnostic> {
    user_config
        .map(|p| p.with_file_name(velme_runtime::APPROVALS_FILE))
        .ok_or_else(|| {
            SourceFile::unreadable(
                velme_runtime::APPROVALS_FILE,
                &std::io::Error::other("user config directory is unavailable"),
            )
        })
}

fn approval_error(path: &Path, error: &std::io::Error) -> Diagnostic {
    let diagnostic = SourceFile::unreadable(&path.to_string_lossy(), error);
    if error.kind() == std::io::ErrorKind::InvalidData {
        diagnostic.with_help("Fix or delete it, then run `velme allow` again.")
    } else {
        diagnostic
    }
}

#[derive(Default)]
struct LiveEffects {
    fetch: bool,
    send: Option<Box<approval::ApprovedSend>>,
}

fn send_pin_refusal() -> Diagnostic {
    Diagnostic::new(
        Code::EffectNotAllowed,
        Span::default(),
        "A private send route is missing its approved pin or has changed.",
    )
    .with_help("Run `velme allow` to verify and approve this project's private send routes.")
}

fn send_ceiling(settings: &Settings) -> Result<(), Diagnostic> {
    if let Some(origins) = &settings.user.send_allowed_origins
        && let Some(destination) = settings
            .project
            .send
            .destinations
            .values()
            .find(|destination| !origins.iter().any(|origin| origin == destination.origin()))
    {
        return Err(Diagnostic::new(
            Code::InvalidInput,
            Span::default(),
            format!(
                "The send origin `{}` is outside the user config's [send] allowed_origins.",
                destination.origin()
            ),
        ));
    }
    Ok(())
}

fn effect_preflight(
    program: &Program,
    id: GoalId,
    settings: &Settings,
    root: &Path,
    cli: &Cli,
) -> Result<LiveEffects, Diagnostic> {
    use velme_builtins::send::CAPABILITY as SEND;
    let project = &settings.project;
    let effects = velme_runtime::transitive_effects(program, id);
    let needs_saved_approval = cli.allow_effects && !project.fetch_auth.is_empty();
    let denied = |message: String| {
        let diagnostic = Diagnostic::new(Code::EffectNotAllowed, Span::default(), message);
        if needs_saved_approval {
            diagnostic.with_help("Run `velme allow` to approve this project's fetch bindings.")
        } else {
            diagnostic
        }
    };
    let fetch = effects.contains("fetch");
    let send = effects.contains(SEND);
    if send && cli.allow_effects {
        return Err(denied("`--allow-effects` can't be used with `send`.".into())
            .with_help("Run `velme allow` to approve this project's send grants."));
    }
    if cli.dry_run && fetch && cli.allow_effects {
        return Err(denied("Preview GETs require saved approval. Run `velme allow`.".into()));
    }
    if send && !cli.dry_run {
        check_send_stdin(cli.input.as_deref(), std::io::stdin().is_terminal())?;
    }
    if send {
        send_ceiling(settings)?;
    }
    if cli.offline && send && !cli.dry_run {
        return Err(denied("`send` can't be used with `--offline`.".into()));
    }
    if cli.offline && fetch {
        return Err(denied("`fetch` can't be used with `--offline`.".into()));
    }
    let config = &project.effects;
    for effect in &effects {
        let granted = match *effect {
            "clock" => config.clock,
            "random" => config.random,
            "read" => !config.read.is_empty(),
            "write" => !config.write.is_empty(),
            "fetch" => !config.fetch.is_empty(),
            SEND => !project.send.destinations.is_empty(),
            _ => false,
        };
        if !granted {
            return Err(denied(format!("This project doesn't let goals use `{effect}`.")));
        }
    }
    if needs_saved_approval {
        return Err(denied(
            "`--allow-effects` can't be used with `[effects.fetch_auth]`.".into(),
        ));
    }
    let needs: Vec<_> = effects
        .into_iter()
        .filter(|effect| match *effect {
            "fetch" | "write" | SEND => true,
            "read" => config
                .read
                .iter()
                .any(|entry| !velme_runtime::project_relative_grant(entry)),
            _ => false,
        })
        .collect();
    let mut live = LiveEffects { fetch, send: None };
    if !needs.is_empty() && !cli.allow_effects {
        let path = approval_path(settings.user_path.as_deref())?;
        let saved = approval::approved(&path, root, project).map_err(|e| approval_error(&path, &e))?;
        let Some(saved) = saved else {
            return Err(denied(format!(
                "Run `velme allow` to let this project use: {}.",
                needs.join(", ")
            )));
        };
        if send {
            let approval::SavedApproval::Send(approved) = saved else {
                return Err(send_pin_refusal());
            };
            if !approved.has_pins() {
                return Err(send_pin_refusal());
            }
            live.send = Some(approved);
        }
    }
    Ok(live)
}

fn check_send_stdin(input: Option<&str>, terminal: bool) -> Result<(), Diagnostic> {
    if input == Some("-") && terminal {
        return Err(Diagnostic::new(
            Code::InvalidInput,
            Span::default(),
            "`--input -` needs redirected stdin for a live send.",
        ));
    }
    Ok(())
}

#[cfg(unix)]
fn send_terminal() -> outbound::TerminalOpen {
    use rustix::fs::{Mode, OFlags, open};
    let flags = OFlags::RDWR | OFlags::NOCTTY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
    checked_send_terminal(open("/dev/tty", flags, Mode::empty()))
}

#[cfg(unix)]
fn checked_send_terminal(opened: rustix::io::Result<rustix::fd::OwnedFd>) -> outbound::TerminalOpen {
    use rustix::io::Errno;
    match opened.map(std::fs::File::from) {
        Ok(terminal) if terminal.is_terminal() => Ok(Some(terminal)),
        Err(Errno::NXIO | Errno::NODEV | Errno::NOTTY) => Ok(None),
        Ok(_) => Err(std::io::Error::other("the trusted terminal is not a terminal device")),
        Err(error) => Err(error.into()),
    }
}

#[cfg(not(unix))]
fn send_terminal() -> outbound::TerminalOpen {
    // Saved send approval is unavailable on platforms without verified store access.
    Ok(None)
}

fn allow(cli: &Cli) -> u8 {
    let analyzed = no_file();
    let root = if cli.file.is_empty() {
        std::env::current_dir().and_then(std::fs::canonicalize).map(|cwd| {
            cwd.ancestors()
                .find(|dir| dir.join(project::CONFIG_FILE).is_file())
                .unwrap_or(&cwd)
                .to_path_buf()
        })
    } else {
        Project::of(Path::new(&cli.file)).map(|project| project.root)
    };
    let mut outcome = Outcome::default();
    let result = (|| -> Result<(), Diagnostic> {
        let root = root.map_err(|e| SourceFile::unreadable(&cli.file, &e))?;
        if root.to_str().is_none() {
            return Err(SourceFile::unreadable(
                &root.to_string_lossy(),
                &std::io::Error::new(std::io::ErrorKind::InvalidInput, "project root is not UTF-8"),
            ));
        }
        if cli.revoke {
            let path = approval_path(config::selected_user_path().as_deref())?;
            approval::revoke(&path, &root).map_err(|error| approval_error(&path, &error))?;
            outcome.shown = format!("Revoked effects for {}.\n", display_path(&root.to_string_lossy()));
            return Ok(());
        }
        let settings = config::load(&root, cli.config.as_deref()).map_err(|mut errors| errors.remove(0))?;
        let project = &settings.project;
        send_ceiling(&settings)?;
        let unattended = approval::select_pairs(&cli.unattended, project)?;
        let mut shown = approval::send_display(project, &unattended);
        shown.push_str(&approval::display(project, &root));
        let routes = secrets::private_routes(project, &root, settings.user_path.as_deref())?;
        if !project.send.destinations.is_empty() {
            let path = approval_path(settings.user_path.as_deref())?;
            shown.push_str(
                &approval::route_status(&path, &root, project, &routes)
                    .map_err(|error| approval_error(&path, &error))?,
            );
        }
        outcome.shown = shown;
        let consent = if cli.yes {
            if cli.json && !project.send.destinations.is_empty() {
                print_err(&render::escape(&outcome.shown));
            }
            true
        } else if std::io::stdin().is_terminal() {
            print_err(&render::escape(&outcome.shown));
            outcome.shown.clear();
            print_err(&render::escape(&format!(
                "Allow these effects for {}? [y/N] ",
                root.display()
            )));
            let mut answer = String::new();
            std::io::stdin()
                .read_line(&mut answer)
                .map_err(|e| SourceFile::unreadable("stdin", &e))?;
            approval::consent(&answer)
        } else {
            return Err(Diagnostic::new(
                Code::InvalidInput,
                Span::default(),
                "`velme allow` needs `--yes` outside a terminal.",
            ));
        };
        if consent {
            let path = approval_path(settings.user_path.as_deref())?;
            approval::save(&path, &root, project, unattended, &routes).map_err(|e| approval_error(&path, &e))?;
            if !cli.yes {
                print_err(&render::escape(&format!("Approved effects for {}.\n", root.display())));
            }
        }
        Ok(())
    })();
    if let Err(diagnostic) = result {
        outcome.diagnostics.push(diagnostic);
    }
    finish(&analyzed, &outcome, cli)
}

/// `velme gc`: deletes the artifact files the project's lock doesn't name and the temporary files left in `.velme/tmp`.
fn gc(cli: &Cli) -> u8 {
    let analyzed = no_file();
    let cwd = std::env::current_dir().unwrap_or_default();
    let root = cwd
        .ancestors()
        .find(|dir| dir.join(project::CONFIG_FILE).is_file())
        .unwrap_or(&cwd);
    let removed = Lock::require(root).map_err(|e| e.diagnostic()).and_then(|lock| {
        let keep: Vec<_> = lock.entries().iter().map(|e| e.artifact).collect();
        Store::new(root)
            .collect(&keep, std::time::SystemTime::now(), velme_runtime::GC_MIN_AGE)
            .map_err(|e| SourceFile::unreadable(velme_runtime::VELME_DIR, &e))
    });
    let mut outcome = Outcome::default();
    match removed {
        Ok(n) => {
            let s = if n == 1 { "" } else { "s" };
            outcome.shown = format!("Removed {n} unused file{s}.\n");
            outcome.summary = Some(serde_json::json!({ "removed": n }));
        }
        Err(diagnostic) => outcome.diagnostics.push(diagnostic),
    }
    finish(&analyzed, &outcome, cli)
}

/// `velme cache clean`: deletes the user-level WASM module cache if it exists, and is done if it doesn't (`tooling/40`
/// R-CLI-24, D-108). A cache directory that is a link is left alone.
fn cache_clean(cli: &Cli) -> u8 {
    let analyzed = no_file();
    let get = |name: &str| std::env::var_os(name);
    let mut outcome = Outcome::default();
    let cleaned = match config::wasm_cache_path(&get, config::Platform::current()) {
        None => Ok(false),
        Some(dir) => match std::fs::symlink_metadata(&dir) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(SourceFile::unreadable(&display_path(&dir.to_string_lossy()), &e)),
            Ok(meta) if meta.file_type().is_symlink() => Err(SourceFile::unreadable(
                &display_path(&dir.to_string_lossy()),
                &std::io::Error::other("it is a symbolic link, which Velme doesn't follow"),
            )),
            Ok(_) => std::fs::remove_dir_all(&dir)
                .map(|()| true)
                .map_err(|e| SourceFile::unreadable(&display_path(&dir.to_string_lossy()), &e)),
        },
    };
    match cleaned {
        Ok(removed) => {
            outcome.shown = if removed {
                "Removed the WASM module cache.\n".to_owned()
            } else {
                "There is no WASM module cache to remove.\n".to_owned()
            };
            outcome.summary = Some(serde_json::json!({ "removed": u8::from(removed) }));
        }
        Err(diagnostic) => outcome.diagnostics.push(diagnostic),
    }
    finish(&analyzed, &outcome, cli)
}

/// The compact JSON of `value`.
fn compact<T: Serialize>(value: &T) -> Option<String> {
    serde_json::to_string(value).ok()
}

/// What `velme artifact` prints: the hash, the manifest's fields one `name: value` per line, a blank line, then the IR
/// as pretty JSON. The fields are named here, in the manifest's order, because a JSON map would sort them; a test keeps
/// the list whole.
fn shown_artifact(locked: &LockedGoal) -> Option<String> {
    let m = &locked.manifest;
    let mut lines = vec![
        ("format", ARTIFACT_FORMAT.to_owned()),
        ("goal", m.goal.clone()),
        ("kind", compact(&m.kind)?.trim_matches('"').to_owned()),
        ("signature", m.signature.to_string()),
        ("contract_key", m.contract_key.to_string()),
        ("synthesis_key", m.synthesis_key.to_string()),
        ("language_version", m.language_version.clone()),
        ("compiler_version", m.compiler_version.clone()),
        ("ir_version", m.ir_version.clone()),
        ("builtins_version", m.builtins_version.clone()),
    ];
    lines.extend(m.prompt_version.iter().map(|v| ("prompt_version", v.clone())));
    lines.push(("provider", m.provider.clone()));
    lines.extend(m.backend.iter().map(|v| ("backend", v.clone())));
    lines.extend(m.model_version.iter().map(|v| ("model_version", v.clone())));
    lines.push(("children", compact(&m.children)?));
    lines.push(("verification", compact(&m.verification)?));
    let mut out = format!("{}\n", locked.artifact);
    for (name, value) in lines {
        out.push_str(&format!("{name}: {value}\n"));
    }
    // The manifest's lines are escaped like any text; the IR is JSON, so it is escaped as JSON and stays parseable.
    let ir = serde_json::to_string_pretty(locked.ir.goal()).ok()?;
    Some(format!("{}\n{}\n", render::escape(&out), render::escape_json(&ir)))
}

/// The project's lock, or an empty one when it has none.
fn read_lock(project: &Project, program: &Program) -> Result<Lock, Vec<Diagnostic>> {
    Ok(Lock::read(&project.root)
        .map_err(|e| vec![e.diagnostic()])?
        .unwrap_or_else(|| Lock::new(program.language_version.clone())))
}

struct CliRunSources<'a>(&'a Cli);

impl RunSources for CliRunSources<'_> {
    fn seed(&self) -> u64 {
        run_seed(self.0)
    }

    fn unix_millis(&self) -> u64 {
        now_ms()
    }
}

/// The run seed: `--seed N`, or else one from the operating system's RNG (`tooling/40` §2.1, `runtime/30` R-RUN-05),
/// which seeds every `HashMap` of the process from it; the time and process id are mixed in as well. It is below 2⁵³
/// either way (D-201).
fn run_seed(cli: &Cli) -> u64 {
    use std::hash::{BuildHasher as _, Hasher as _};
    cli.seed.unwrap_or_else(|| {
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        hasher.write_u128(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos()),
        );
        hasher.write_u32(std::process::id());
        hasher.finish() & args::MAX_SEED
    })
}

/// The clock, read once for the whole run: milliseconds since the Unix epoch (`language/14` §6).
fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// The execution options `--jobs` and `--backend` ask for, for the project at `root`. Only leaf bodies of this
/// command use the backend: a `--build` before it verifies on the interpreter (`runtime/31` R-SBX-17).
fn run_options(cli: &Cli, root: &Path) -> Options {
    let mut options = cli
        .jobs
        .map_or_else(Options::default, |jobs| Options::default().with_jobs(jobs));
    options.backend = match cli.backend.unwrap_or(args::Backend::Interp) {
        args::Backend::Interp => Backend::Interp,
        args::Backend::Wasm => Backend::Wasm(wasm(root)),
        args::Backend::Auto => Backend::Auto(wasm(root)),
    };
    options
}

/// The process's WASM backend, the one sandbox of `runtime/31` §6, with the user-level module cache if it lies
/// outside the project at `root` (R-SBX-13, R-SBX-20, T-11): made only for `--backend wasm` or `auto`, which start
/// Wasmtime in the background as soon as they are read.
static WASM: OnceLock<Arc<Wasm>> = OnceLock::new();

fn wasm(root: &Path) -> Arc<Wasm> {
    let made = WASM.get_or_init(|| {
        let get = |name: &str| std::env::var_os(name);
        let wasm = Arc::new(Wasm::for_project(
            config::wasm_cache_path(&get, config::Platform::current()),
            root,
        ));
        // Wasmtime starts while the command reads its project (D-133).
        wasm.start();
        wasm
    });
    Arc::clone(made)
}

/// Where the WASM backend's notes of a command go.
#[derive(Debug, Default, PartialEq, Eq)]
struct Noted {
    /// Each printed on stderr as a `note:` line, after the command's own output.
    stderr: Vec<String>,
    /// Added to the envelope's `notices[]`, after the R-SEC-12 lines.
    notices: Vec<String>,
}

/// Where the WASM backend's notes go, from its `bugs` and its `verbose` notes, `-v` and `--json` (D-136). A bug note,
/// a leaf `auto` ran on the interpreter because of a bug in Velme or a backstop that fired, is always given: on stderr,
/// or under `--json` in `notices[]` (D-123, R-SBX-12). A `--verbose` note, any other leaf `auto` ran on the
/// interpreter or a disk cache that is off, is on stderr under `-v` only, `--json` or not, and never in `notices[]`
/// (D-121, R-SBX-20).
fn noted(bugs: Vec<String>, verbose: Vec<String>, verbose_flag: bool, json: bool) -> Noted {
    let verbose = if verbose_flag { verbose } else { Vec::new() };
    if json {
        Noted {
            stderr: verbose,
            notices: bugs,
        }
    } else {
        Noted {
            stderr: bugs.into_iter().chain(verbose).collect(),
            notices: Vec::new(),
        }
    }
}

/// The `note:` lines of `notes` on stderr, each escaped: text Velme made, but naming goals and paths (R-CLI-17).
fn note_lines(notes: &[String]) -> String {
    notes
        .iter()
        .map(|note| format!("note: {}\n", render::escape(note)))
        .collect()
}

/// The notes of the process's WASM backend, if it made one, for `cli`.
fn wasm_noted(cli: &Cli) -> Noted {
    WASM.get().map_or_else(Noted::default, |wasm| {
        noted(wasm.bug_notes(), wasm.notes(), cli.verbose, cli.json)
    })
}

/// The phases `-v` times, in the order their lines are printed (`tooling/40` §2, D-137): parsing the file, checking it,
/// building it (`velme build`, `--build`), reading the lock and loading locked artifacts, running a goal, testing goals.
const PHASES: [&str; 6] = ["parse", "check", "build", "load", "run", "test"];

/// The time each phase took so far, summed when a phase runs more than once (a `load` per goal tested).
static TIMINGS: Mutex<Vec<(&str, Duration)>> = Mutex::new(Vec::new());

/// `work`, its time added to the phase `phase` for `-v` (D-137).
fn timed<T>(phase: &'static str, work: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let done = work();
    record_timing(phase, start.elapsed());
    done
}

fn record_timing(phase: &'static str, took: Duration) {
    let mut timings = TIMINGS.lock().unwrap_or_else(PoisonError::into_inner);
    match timings.iter_mut().find(|(p, _)| *p == phase) {
        Some((_, total)) => *total += took,
        None => timings.push((phase, took)),
    }
}

/// The `-v` lines on stderr (`tooling/40` §2, D-137): `timing: <phase> <ms>` for each phase in `timings`, in the order
/// of [`PHASES`], then the WASM module cache's hits and misses if the command made the backend. On stderr only, also
/// under `--json`: never on stdout, in the envelope or in a trace.
fn timing_lines(timings: &[(&str, Duration)], cache: Option<(usize, usize)>) -> String {
    let mut out = String::new();
    for phase in PHASES {
        if let Some((_, took)) = timings.iter().find(|(p, _)| *p == phase) {
            out.push_str(&format!("timing: {phase} {:.1}\n", took.as_secs_f64() * 1000.0));
        }
    }
    if let Some((hits, misses)) = cache {
        let count = |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
        out.push_str(&format!(
            "module cache: {}, {}\n",
            count(hits, "hit", "hits"),
            count(misses, "miss", "misses")
        ));
    }
    out
}

/// The locked artifact of goal `id` of the file of `project` (R-ART-10, R-ART-16): never synthesized here.
fn locked_goal(project: &Project, program: &Program, id: GoalId) -> Result<LockedGoal, Vec<Diagnostic>> {
    let goal = program
        .goals
        .get(id.0)
        .ok_or_else(|| vec![Diagnostic::internal_error()])?;
    timed("load", || {
        let lock = read_lock(project, program)?;
        load(program, id, &project.file, &lock, &Store::new(&project.root))
            .map_err(|e| vec![e.diagnostic(&goal.name, goal.span)])
    })
}

/// The locked artifacts of goal `id` and of every goal it calls (R-ART-10, R-ART-16): never synthesized here.
fn registry(
    project: &Project,
    program: &Program,
    id: GoalId,
    observed: impl FnOnce(&str),
) -> Result<Registry, Vec<Diagnostic>> {
    timed("load", || {
        let lock = read_lock(project, program)?;
        Registry::load_observed(program, id, &project.file, &lock, &Store::new(&project.root), |root| {
            observed(&root.manifest.compiler_version)
        })
    })
}

/// The text of `--input`: a file, or standard input for `-` (`tooling/40` §3.1), read no further than the input limit.
fn read_input(input: &str) -> Result<String, Diagnostic> {
    if input == STDIN {
        return velme_runtime::read_input(std::io::stdin().lock(), STDIN_NAME);
    }
    let path = display_path(input);
    let file = std::fs::File::open(input).map_err(|e| SourceFile::unreadable(&path, &e))?;
    velme_runtime::read_input(file, &path)
}

/// A value as pretty JSON, by the one mapping (`tooling/40` §3.2, D-23): records' fields in declaration order.
fn pretty(value: &Value, credentials: Option<&FetchCredentials>) -> String {
    serde_json::to_string_pretty(&OrderedValue(value).redacting(credentials.map(FetchCredentials::as_redaction)))
        .unwrap_or_default()
}

impl Outcome {
    fn push_build_progress_field(&mut self, field: &str) {
        let start = self.progress.len();
        self.progress.push_str(field);
        self.build_progress_fields.push(start..self.progress.len());
    }

    /// Writes the notice of each weak check a build of `text` found, under its goal's line and for `notices[]`, what it
    /// quotes passed through `show` (R-CLI-41).
    fn show_weak(&mut self, text: &str, show: &dyn Fn(&str) -> String) {
        // From the last one, so an insertion moves only what is already in place.
        let source = LazyCell::new(|| NoticeSource::new(text));
        let mut notices = Vec::with_capacity(self.weak.len());
        for weak in std::mem::take(&mut self.weak).into_iter().rev() {
            let notice = weak.check.notice(&weak.name, &source, show);
            let line = weak_line(&notice);
            self.progress.insert_str(weak.at, &line);
            for field in &mut self.build_progress_fields {
                if field.start >= weak.at {
                    *field = field.start + line.len()..field.end + line.len();
                }
            }
            notices.push((weak.goal, notice));
        }
        self.goal_notices.extend(notices.into_iter().rev());
    }

    /// Mask buffered build fields before they are merged into an authenticated run's report (R-CLI-17). `text` is the
    /// source built, which weak checks quote.
    fn redact_build(&mut self, text: &str, redact: &impl Fn(&str) -> String) {
        for notice in self
            .notices
            .iter_mut()
            .chain(self.goal_notices.iter_mut().map(|(_, notice)| notice))
        {
            *notice = redact(notice);
        }
        self.show_weak(text, redact);
        self.progress = velme_diagnostics::render_fields(&self.progress, &self.build_progress_fields, redact);
        for diagnostic in &mut self.diagnostics {
            diagnostic.render_message_fields(redact);
            for label in &mut diagnostic.labels {
                label.text = redact(&label.text);
            }
            for note in &mut diagnostic.notes {
                *note = redact(note);
            }
            if let Some(help) = &mut diagnostic.help {
                *help = redact(help).into_boxed_str();
            }
            if let Some(file) = &mut diagnostic.file {
                **file = redact(file);
            }
        }
    }

    /// Puts what `--build` did to `text` in front of this outcome of a run, masked if the run resolved `credentials`
    /// (R-CLI-17, R-CLI-41).
    fn report_build(&mut self, mut built: Outcome, text: &str, credentials: Option<&FetchCredentials>) {
        match credentials {
            Some(snapshot) => built.redact_build(text, &|text: &str| snapshot.redact(text).into_owned()),
            None => built.show_weak(text, &str::to_owned),
        }
        self.merge_built(built);
    }

    /// Puts what `--build` did in front of this outcome.
    fn merge_built(&mut self, built: Outcome) {
        self.progress.insert_str(0, &format!("{}\n", built.progress.trim_end()));
        self.notices.splice(..0, built.notices);
        self.goal_notices.splice(..0, built.goal_notices);
        self.summary = built.summary;
        self.diagnostics.splice(..0, built.diagnostics);
    }

    /// The outcome of analysis alone: its progress lines.
    fn file(analyzed: &Analyzed) -> Self {
        Outcome {
            progress: progress_lines(&analyzed.diagnostics),
            ..Outcome::default()
        }
    }

    /// An outcome that is only file diagnostics.
    fn with(diagnostics: Vec<Diagnostic>) -> Self {
        Outcome {
            diagnostics,
            ..Outcome::default()
        }
    }
}

/// Whether each of stdout and stderr is coloured (`tooling/40` R-CLI-28): `always` and `never` apply to both, and `auto` to a
/// stream by its own state, so stdout is coloured when it is a terminal and stderr when it is one, and `NO_COLOR`, set to
/// anything, turns both off.
fn stream_colors(color: Color, stdout_tty: bool, stderr_tty: bool, no_color: bool) -> (bool, bool) {
    match color {
        Color::Always => (true, true),
        Color::Never => (false, false),
        Color::Auto => (stdout_tty && !no_color, stderr_tty && !no_color),
    }
}

/// Whether `NO_COLOR` is set to any value (R-CLI-28).
fn no_color() -> bool {
    std::env::var_os("NO_COLOR").is_some()
}

/// The colours of this process's streams for `--color`.
fn colors(color: Color) -> (bool, bool) {
    stream_colors(
        color,
        std::io::stdout().is_terminal(),
        std::io::stderr().is_terminal(),
        no_color(),
    )
}

/// Marks in already escaped stdout text painted: `✓` green and `✗` red. The text holds no escape byte, so what is painted
/// is only Velme's own marks (R-CLI-17).
fn paint(text: &str) -> String {
    text.replace('✓', "\u{1b}[32m✓\u{1b}[0m")
        .replace('✗', "\u{1b}[31m✗\u{1b}[0m")
}

/// Prints `outcome`, then the WASM backend's notes and the `-v` timings (D-136, D-137), and returns the exit code of
/// every diagnostic in it (R-CLI-16).
fn finish(analyzed: &Analyzed, outcome: &Outcome, cli: &Cli) -> u8 {
    let noted = wasm_noted(cli);
    let exit = print_outcome(analyzed, outcome, cli, noted.notices);
    print_err(&note_lines(&noted.stderr));
    if cli.verbose {
        let timings = TIMINGS.lock().unwrap_or_else(PoisonError::into_inner);
        let cache = WASM.get().map(|wasm| wasm.cache_counts());
        print_err(&timing_lines(&timings, cache));
        for key in outcome.results.iter().filter_map(|result| result.stopped_by.as_deref()) {
            print_err(&format!("run limit: {key}\n"));
        }
    }
    exit
}

fn file_diagnostics<'a>(analyzed: &'a Analyzed, outcome: &'a Outcome, cli: &Cli) -> Vec<&'a Diagnostic> {
    if cli.locked_analysis().is_some()
        && outcome
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == Code::Timeout)
    {
        return outcome.diagnostics.iter().collect();
    }
    analyzed.diagnostics.iter().chain(&outcome.diagnostics).collect()
}

fn outcome_diagnostics(file: &[&Diagnostic], outcome: &Outcome) -> Vec<Diagnostic> {
    file.iter()
        .copied()
        .chain(outcome.results.iter().flat_map(|result| &result.diagnostics))
        .cloned()
        .collect()
}

fn json_outcome(
    analyzed: &Analyzed,
    outcome: &Outcome,
    file: Vec<&Diagnostic>,
    notices: Vec<String>,
    exit: u8,
) -> Result<String, report::EncodeError> {
    let path = &analyzed.path;
    let lines = LineIndex::new(analyzed.text.as_deref().unwrap_or(""));
    let results: Vec<JsonResult> = outcome
        .results
        .iter()
        .map(|r| JsonResult {
            trust: Some(&r.trust),
            goal: r.goal.clone(),
            status: r.status,
            diagnostics: r
                .diagnostics
                .iter()
                .map(|d| JsonDiagnostic::new(d, path, &lines))
                .collect(),
            result: r.result.as_ref().map(|value| {
                OrderedValue(value).redacting(outcome.credentials.as_ref().map(FetchCredentials::as_redaction))
            }),
            artifact: r.artifact.as_ref().map(|a| ArtifactJson {
                artifact: a.artifact.to_string(),
                manifest: &a.manifest,
                ir: a.ir.goal(),
            }),
            trace: r.trace.as_ref().map(|(run, file)| {
                run.trace(file)
                    .redacting(outcome.credentials.as_ref().map(FetchCredentials::as_redaction))
            }),
            mutation: r.mutation_report.as_ref().map(mutants::MutationJson::from),
            branch_coverage: r.mutation_report.as_ref().map(|report| &report.branch_coverage),
            shortcuts: r.shortcut_report.as_ref().map(shortcuts::ShortcutsJson::from),
            weak_checks: r.weak_checks.as_ref().map(|weak| {
                weak.iter()
                    .map(|weak| WeakCheckJson {
                        kind: weak.kind.as_str(),
                        span: lines.locate(weak.span),
                    })
                    .collect()
            }),
            calls: r.calls.clone(),
            saved: r.saved.clone(),
            outbound_preview: r.outbound_preview.as_ref(),
            outbound: r.outbound.as_ref(),
            historical_send: r.historical_send.as_ref(),
            local_publication: r.local_publication,
        })
        .collect();
    let mut goal_notices: Vec<_> = outcome.goal_notices.iter().collect();
    // Stable: what one goal's build and test each say keeps its order.
    goal_notices.sort_by_key(|(goal, _)| *goal);
    let failed = exit != EXIT_OK || results.iter().any(|r| r.status == "failed");
    let envelope: Envelope<JsonResult> = Envelope {
        format: JSON_FORMAT,
        status: if failed { "failed" } else { "ok" },
        results,
        diagnostics: file.iter().map(|d| JsonDiagnostic::new(d, path, &lines)).collect(),
        notices: outcome
            .notices
            .iter()
            .chain(goal_notices.into_iter().map(|(_, notice)| notice))
            .cloned()
            .chain(notices)
            .collect(),
        summary: outcome.summary.clone(),
    };
    envelope.encode(usize::MAX)
}

/// Prints `outcome`, with `notices` after its own under `--json`, and returns the exit code of every diagnostic in it.
fn print_outcome(analyzed: &Analyzed, outcome: &Outcome, cli: &Cli, notices: Vec<String>) -> u8 {
    print_outcome_to(analyzed, outcome, cli, notices, print_out)
}

fn print_outcome_to(
    analyzed: &Analyzed,
    outcome: &Outcome,
    cli: &Cli,
    notices: Vec<String>,
    mut stdout: impl FnMut(&str),
) -> u8 {
    let path = &analyzed.path;
    let file = file_diagnostics(analyzed, outcome, cli);
    let all = outcome_diagnostics(&file, outcome);
    let exit = exit_code(&all);
    if cli.json {
        match json_outcome(analyzed, outcome, file, notices, exit) {
            Ok(out) => stdout(&out),
            Err(_) => return EXIT_INTERNAL,
        }
    } else {
        let (out_color, err_color) = colors(cli.color);
        let show = |text: &str| {
            let text = render::escape(text);
            if out_color { paint(&text) } else { text }
        };
        // Progress first, so the lines for what passed read above the errors (`tooling/40` §3.3); `-q` drops them.
        if !cli.quiet {
            stdout(&show(&outcome.progress));
        }
        if outcome.escaped {
            stdout(&outcome.shown);
        } else {
            stdout(&show(&outcome.shown));
        }
        let text = analyzed.text.as_deref();
        let mut err = render::render_human(&analyzed.diagnostics, path, text, err_color);
        // What a command adds without a place in the file, such as an unknown `--goal` or an unreadable lock, is shown
        // without source lines.
        let (placed, unplaced): (Vec<Diagnostic>, Vec<Diagnostic>) = all
            .into_iter()
            .skip(analyzed.diagnostics.len())
            .partition(|d| d.span != Span::default());
        err.push_str(&render::render_human(&unplaced, path, None, err_color));
        err.push_str(&render::render_human(&placed, path, text, err_color));
        err.push_str(&outcome.after_errors);
        if !err.is_empty() {
            print_err(&err);
        }
    }
    exit
}

/// The [`CHECK_LINES`] up to the first whose phase didn't pass: one that has an error from its own or an earlier
/// phase, or from outside the checked phases (an unreadable file).
fn progress_lines(diagnostics: &[Diagnostic]) -> String {
    let mut out = String::new();
    for (i, (line, _)) in CHECK_LINES.iter().enumerate() {
        let later: Vec<&str> = CHECK_LINES
            .iter()
            .skip(i + 1)
            .flat_map(|(_, p)| p.iter().copied())
            .collect();
        let failed = diagnostics
            .iter()
            .any(|d| d.is_error() && !later.iter().any(|p| d.code.as_str().starts_with(p)));
        if failed {
            break;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// The same failure again, for a second report of it.
fn clone_error(error: &std::io::Error) -> std::io::Error {
    std::io::Error::new(error.kind(), error.to_string())
}

/// Runs `work` on a thread with [`STACK`]; `None` only if the thread couldn't start or `work` panicked, which is a bug
/// (R-SYN-19).
fn on_big_stack<T: Send>(work: impl FnOnce() -> T + Send) -> Option<T> {
    std::thread::scope(|scope| {
        let worker = std::thread::Builder::new()
            .stack_size(STACK)
            .spawn_scoped(scope, work)
            .ok()?;
        worker.join().ok()
    })
}

/// The `--json` envelope (`tooling/40` §3.2). `diagnostics` holds the ones that belong to the file rather than to one
/// goal, such as syntax errors (D-72).
type JsonResult<'a> = report::JsonResult<
    'a,
    ArtifactJson<'a>,
    mutants::MutationJson<'a>,
    &'a velme_runtime::BranchCoverage,
    &'a preview::Report,
    &'a outbound::Report,
    shortcuts::ShortcutsJson<'a>,
>;

/// The `artifact` of `velme artifact --json` (R-CLI-22, D-111): the artifact's hash, its manifest and its IR.
#[derive(Serialize)]
struct ArtifactJson<'a> {
    artifact: String,
    manifest: &'a velme_runtime::Manifest,
    ir: &'a velme_ir::Goal,
}

/// Paths are shown with `/` separators on every platform (R-CLI-19).
fn display_path(arg: &str) -> String {
    if cfg!(windows) {
        arg.replace('\\', "/")
    } else {
        arg.to_owned()
    }
}

/// The process exit code for a set of diagnostics: warnings never fail (D-69), and errors follow R-CLI-16.
fn exit_code(diagnostics: &[Diagnostic]) -> u8 {
    diagnostics
        .iter()
        .filter(|d| d.is_error())
        .map(|d| code_exit(d.code))
        .min_by_key(|exit| EXIT_PRECEDENCE.iter().position(|e| e == exit))
        .unwrap_or(EXIT_OK)
}

/// The `tooling/40` §4 row for each code.
fn code_exit(code: Code) -> u8 {
    use Code::*;
    match code {
        UnexpectedToken
        | InconsistentIndentation
        | TabIndentation
        | ReservedWord
        | UnterminatedText
        | UnsupportedLanguageVersion
        | LintWarning
        | UnknownType
        | UnknownName
        | DuplicateDeclaration
        | TypeMismatch
        | UnknownField
        | InvalidOperandType
        | NullableAccess
        | RecursiveType
        | InvalidDomain
        | TooFewValidValues
        | UnknownGoal
        | CallArityMismatch
        | InvalidCall
        | CallCycle
        | BindingUsedBeforeDefinition
        | DuplicateBinding
        | GoalHasNoBody
        | InvalidBudget
        | EffectNotDeclared
        | InvalidEffects
        | BranchMismatch
        | ExampleContradictsCheck => EXIT_INVALID_PROGRAM,
        IRSchemaInvalid
        | IRInvalid
        | SynthesisFailed
        | ProviderUnavailable
        | ProviderNotConfigured
        | BackendFailed
        | PlanUnclear
        | SynthesisPending
        | SynthesisBlocked
        | VerificationFailed => EXIT_BUILD_FAILED,
        CheckFailed | ExampleFailed | EffectNotGiven | OutputOutsideDomain | BudgetExceeded | ArithmeticError
        | Timeout | MemoryLimitExceeded | CallLimitExceeded | SizeLimitExceeded | NestingTooDeep | RunLimitExceeded
        | CapabilityDenied | EffectNotAllowed | EffectFailed | EffectLimitExceeded | WriteConflict
        | EffectOutOfScope | SecretMissing | SendNotConfirmed => EXIT_EXECUTION_FAILED,
        InternalError => EXIT_INTERNAL,
        ArtifactUnavailable | LockStale | ArtifactCorrupt => EXIT_ARTIFACT,
        FileError | InvalidInput | GoalNotFound | ReplayUnavailable => EXIT_USAGE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn send_preflight_refuses_terminal_stdin_input() {
        let error = check_send_stdin(Some("-"), true).expect_err("terminal is reserved for consent");
        assert_eq!(error.code, Code::InvalidInput);
        assert!(check_send_stdin(Some("-"), false).is_ok());
        assert!(check_send_stdin(Some("input.json"), true).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn send_preflight_distinguishes_an_absent_terminal_from_an_error() {
        use rustix::io::Errno;
        for reason in [Errno::NXIO, Errno::NODEV, Errno::NOTTY] {
            assert!(
                checked_send_terminal(Err(reason))
                    .expect("no controlling terminal")
                    .is_none()
            );
        }
        let error = checked_send_terminal(Err(Errno::ACCESS)).expect_err("terminal error");
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn p4l_review_6_offline_walks_child_effects() {
        let source = "language: velme/0.3\n\ngoal Fetch() -> Text:\n    effects fetch\n    plan: \"Fetch.\"\n\ngoal Main() -> Text:\n    effects fetch\n    call:\n        result = Fetch()\n    plan: \"Return result.\"\n";
        let mut program = velme_test_support::program(source);
        let id = velme_test_support::goal_id(&program, "Main");
        program.goals[id.0].effects.clear();
        let args = ["run", "x.velme", "--goal", "Main", "--offline"].map(str::to_owned);
        let parsed = args::parse(&args).expect("valid args");
        let args::Parsed::Run(cli) = parsed else {
            panic!("command")
        };
        let error = effect_preflight(&program, id, &Settings::default(), Path::new("."), &cli)
            .err()
            .expect("offline");
        assert!(error.message.contains("can't be used with `--offline`"));
    }

    #[test]
    fn version_line_is_snapshotted() {
        insta::assert_snapshot!(version_line(), @"velme 0.5.1-alpha.1");
    }

    #[test]
    fn every_code_has_an_exit_row() {
        for &code in Code::ALL {
            let exit = code_exit(code);
            assert!(EXIT_PRECEDENCE.contains(&exit), "{code:?} maps to {exit}");
        }
    }

    /// Effect failures exit 3; replay refusal exits 64 (AC-CLI-41).
    #[test]
    fn ac_cli_41_effect_failures_exit_3() {
        assert_eq!(code_exit(Code::ReplayUnavailable), EXIT_USAGE);
        for code in [
            Code::EffectFailed,
            Code::EffectLimitExceeded,
            Code::NestingTooDeep,
            Code::RunLimitExceeded,
            Code::WriteConflict,
            Code::EffectOutOfScope,
            Code::SecretMissing,
        ] {
            assert_eq!(code_exit(code), EXIT_EXECUTION_FAILED, "{code:?}");
        }
    }

    /// The missing-given clause of the effect exit rule.
    #[test]
    fn ac_cli_41_missing_given_exits_3() {
        assert_eq!(code_exit(Code::EffectNotGiven), EXIT_EXECUTION_FAILED);
        assert_eq!(
            exit_code(&[Diagnostic::new(
                Code::EffectNotGiven,
                Default::default(),
                "missing stub"
            )]),
            EXIT_EXECUTION_FAILED
        );
    }

    /// A static call limit fails the call graph line, not the ones before it (AC-RUN-06).
    #[test]
    fn call_limit_is_reported_with_the_call_graph() {
        let diag = |code| Diagnostic::new(code, Default::default(), "");
        assert_eq!(
            progress_lines(&[diag(Code::CallLimitExceeded)]),
            "✓ Parsed\n✓ Types valid\n"
        );
        assert_eq!(
            progress_lines(&[diag(Code::InvalidBudget)]),
            "✓ Parsed\n✓ Types valid\n"
        );
    }

    /// `auto` decides for each stream by its own state; `NO_COLOR` turns both off, and `always` and `never` apply to both
    /// (AC-CLI-25, R-CLI-28).
    #[test]
    fn ac_cli_25_auto_colours_each_stream_by_its_own_state() {
        // (stdout is a terminal, stderr is a terminal, NO_COLOR set) -> (stdout coloured, stderr coloured)
        let auto = |out, err, no| stream_colors(Color::Auto, out, err, no);
        assert_eq!(auto(false, true, false), (false, true), "only stderr is a terminal");
        assert_eq!(auto(true, false, false), (true, false));
        assert_eq!(auto(true, true, false), (true, true));
        assert_eq!(auto(false, false, false), (false, false));
        assert_eq!(auto(true, true, true), (false, false), "NO_COLOR");
        assert_eq!(stream_colors(Color::Always, false, false, true), (true, true));
        assert_eq!(stream_colors(Color::Never, true, true, false), (false, false));
    }

    #[test]
    fn internal_error_exits_70() {
        assert_eq!(exit_code(&[Diagnostic::internal_error()]), EXIT_INTERNAL);
    }

    /// A bug that stops a `--json` command still ends in the envelope, failed with `VL0607` (R-CLI-15).
    #[test]
    fn a_stopped_json_command_prints_the_envelope() {
        let out = internal_envelope("game.velme", Vec::new()).expect("an envelope");
        let envelope: serde_json::Value = serde_json::from_str(&out).expect("JSON");
        assert_eq!(envelope["format"], JSON_FORMAT);
        assert_eq!(envelope["status"], "failed");
        assert_eq!(envelope["results"], serde_json::json!([]));
        assert_eq!(envelope["diagnostics"][0]["code"], "VL0607");
        assert_eq!(envelope["diagnostics"][0]["file"], "game.velme");
    }

    /// A bug that stops a `--json` command after the WASM backend gave bug notes keeps them in `notices[]` (D-136).
    #[test]
    fn d_136_a_stopped_json_command_keeps_its_bug_notes() {
        let out = internal_envelope("game.velme", bug_notes()).expect("an envelope");
        let envelope: serde_json::Value = serde_json::from_str(&out).expect("JSON");
        assert_eq!(envelope["diagnostics"][0]["code"], "VL0607");
        assert_eq!(envelope["notices"], serde_json::json!(bug_notes()));
    }

    /// The two bug notes of the WASM backend (D-123, D-136): a leaf `auto` ran on the interpreter, a backstop that fired.
    fn bug_notes() -> Vec<String> {
        vec![
            format!(
                "`Half` ran on the interpreter because of a bug in Velme: the WASM backend could not run it: it does not \
                 validate. Please report it: {}.",
                velme_diagnostics::REPORT_URL
            ),
            format!(
                "`Half` was stopped on WASM by a backstop before its own limit: its Wasmtime fuel ran out, which is a bug \
                 in Velme's WASM backend. Please report it: {}.",
                velme_diagnostics::REPORT_URL
            ),
        ]
    }

    /// A `--verbose` note of the WASM backend (D-121).
    fn verbose_notes() -> Vec<String> {
        vec!["`Hidden` ran on the interpreter: the WASM backend has no code for a type that holds Nothing".to_owned()]
    }

    /// A bug note is given whatever `-v` is, on stderr or under `--json` in `notices[]`; a `--verbose` note is on
    /// stderr under `-v` only, `--json` or not (D-136, D-123, D-121).
    #[test]
    fn d_136_which_notes_print_and_where() {
        let (bugs, verbose) = (bug_notes(), verbose_notes());
        let noted = |v, json| super::noted(bug_notes(), verbose_notes(), v, json);
        let both: Vec<String> = bugs.iter().chain(&verbose).cloned().collect();
        assert_eq!(
            noted(false, false),
            Noted {
                stderr: bugs.clone(),
                notices: Vec::new()
            }
        );
        assert_eq!(
            noted(true, false),
            Noted {
                stderr: both,
                notices: Vec::new()
            }
        );
        assert_eq!(
            noted(false, true),
            Noted {
                stderr: Vec::new(),
                notices: bugs.clone()
            }
        );
        assert_eq!(
            noted(true, true),
            Noted {
                stderr: verbose,
                notices: bugs
            }
        );
        assert_eq!(super::noted(Vec::new(), Vec::new(), true, true), Noted::default());
    }

    /// Each bug note as printed on stderr in human mode (D-136).
    #[test]
    fn d_136_bug_notes_on_stderr() {
        let noted = noted(bug_notes(), verbose_notes(), false, false);
        insta::assert_snapshot!(note_lines(&noted.stderr), @r"
        note: `Half` ran on the interpreter because of a bug in Velme: the WASM backend could not run it: it does not validate. Please report it: https://github.com/velme-lang/velme/issues.
        note: `Half` was stopped on WASM by a backstop before its own limit: its Wasmtime fuel ran out, which is a bug in Velme's WASM backend. Please report it: https://github.com/velme-lang/velme/issues.
        ");
    }

    /// Each bug note in `notices[]` under `--json`, after the R-SEC-12 line, in an envelope the schema accepts
    /// (D-136, R-CLI-15, AC-CLI-12).
    #[test]
    fn d_136_bug_notes_in_notices() {
        let noted = noted(bug_notes(), verbose_notes(), true, true);
        let envelope: Envelope<JsonResult> = Envelope {
            format: JSON_FORMAT,
            status: "ok",
            results: Vec::new(),
            diagnostics: Vec::new(),
            notices: ["Sending your plans, types, checks and examples to Anthropic to write the code.".to_owned()]
                .into_iter()
                .chain(noted.notices)
                .collect(),
            summary: None,
        };
        let value = serde_json::to_value(&envelope).expect("JSON");
        velme_test_support::schema::assert_cli_envelope(&value);
        insta::assert_snapshot!(serde_json::to_string_pretty(&value["notices"]).expect("JSON"), @r#"
        [
          "Sending your plans, types, checks and examples to Anthropic to write the code.",
          "`Half` ran on the interpreter because of a bug in Velme: the WASM backend could not run it: it does not validate. Please report it: https://github.com/velme-lang/velme/issues.",
          "`Half` was stopped on WASM by a backstop before its own limit: its Wasmtime fuel ran out, which is a bug in Velme's WASM backend. Please report it: https://github.com/velme-lang/velme/issues."
        ]
        "#);
    }

    /// `-v` prints a `timing:` line for each phase that ran, in a fixed order, and the module cache's counts when the
    /// command made the WASM backend (D-137).
    #[test]
    fn d_137_timing_lines() {
        let ms = Duration::from_micros;
        let timings = [
            ("load", ms(2_340)),
            ("parse", ms(150)),
            ("test", ms(12_000)),
            ("check", ms(600)),
        ];
        insta::assert_snapshot!(timing_lines(&timings, Some((1, 0))), @"
        timing: parse 0.1
        timing: check 0.6
        timing: load 2.3
        timing: test 12.0
        module cache: 1 hit, 0 misses
        ");
        insta::assert_snapshot!(timing_lines(&timings[1..2], Some((0, 2))), @"
        timing: parse 0.1
        module cache: 0 hits, 2 misses
        ");
        assert_eq!(timing_lines(&[], None), "");
    }

    /// P12 gate F3: a warning of the build stands before the failure that stopped the run, which sets the exit code.
    #[test]
    fn a_build_warning_stays_beside_the_failure_that_follows_it() {
        let warning = Diagnostic::new(Code::LintWarning, Span::default(), "From the build.");
        let failure = Diagnostic::new(Code::SecretMissing, Span::default(), "From the setup.");
        let mut outcome = Outcome::with(vec![failure]);
        outcome.report_build(Outcome::with(vec![warning]), "", None);
        let codes: Vec<_> = outcome.diagnostics.iter().map(|d| d.code).collect();
        assert_eq!(codes, [Code::LintWarning, Code::SecretMissing]);
        assert_eq!(exit_code(&outcome.diagnostics), 3);
    }

    #[test]
    fn exit_precedence_follows_r_cli_16() {
        let diag = |code| Diagnostic::new(code, Default::default(), "");
        let exit = |codes: &[Code]| exit_code(&codes.iter().map(|&c| diag(c)).collect::<Vec<_>>());
        assert_eq!(exit(&[]), EXIT_OK);
        assert_eq!(exit(&[Code::LintWarning]), EXIT_OK);
        assert_eq!(exit(&[Code::CheckFailed, Code::LockStale]), EXIT_ARTIFACT);
        assert_eq!(exit(&[Code::LockStale, Code::InvalidInput]), EXIT_USAGE);
        assert_eq!(exit(&[Code::InvalidInput, Code::InternalError]), EXIT_INTERNAL);
        assert_eq!(
            exit(&[Code::VerificationFailed, Code::UnexpectedToken]),
            EXIT_INVALID_PROGRAM
        );
    }
}
