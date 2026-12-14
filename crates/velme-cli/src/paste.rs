//! Native manual submissions (R-CLI-38). Only the caller keeps the continuation.
use super::{Cli, Code, Diagnostic, Outcome, Project, Span, print_err, render};

use std::io::{self, BufRead, IsTerminal, Read};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use velme_sema::hir::{GoalId, GoalKind, Program};
use velme_synth::{
    RetryCause, RetryState, SynthOptions,
    paste::{Feedback, MAX_REPLY, Paste, Prompt},
};

pub(super) fn invalid(message: &str) -> Diagnostic {
    Diagnostic::new(Code::InvalidInput, Span::default(), message)
}
const STALE: &str = "This paste continuation no longer matches the build.";
const MAX_TOKEN: usize = 16 * 1024;
type Shared = Arc<Mutex<State>>;
pub(super) struct State {
    root: PathBuf,
    file: String,
    revision: blake3::Hash,
    source_bytes: u64,
    generation: Option<blake3::Hash>,
    failed: Vec<(String, Code)>,
    consumed: usize,
    feedback: Option<Feedback>,
    submission: Option<(String, String)>,
    terminal: bool,
    pending: Option<Prompt>,
    error: Option<Diagnostic>,
}

fn unreadable(path: &std::path::Path) -> Diagnostic {
    Diagnostic::new(
        Code::FileError,
        Span::default(),
        format!("I couldn't read `{}`.", path.display()),
    )
}

fn generation(root: &std::path::Path) -> Result<Option<blake3::Hash>, Diagnostic> {
    velme_runtime::Lock::read_bytes(root)
        .map(|bytes| bytes.map(|b| blake3::hash(&b)))
        .map_err(|_| unreadable(&velme_runtime::Lock::path(root)))
}

pub(super) fn start(
    cli: &Cli,
    project: &Project,
    program: &Program,
    text: &str,
    options: &SynthOptions,
) -> Result<(Paste, Shared), Diagnostic> {
    let submission = cli.paste_reply.clone().zip(cli.continuation.clone());
    let terminal = submission.is_none()
        && (io::stdin().is_terminal()
            || (cfg!(feature = "test-provider") && std::env::var_os("VELME_TEST_PASTE_TTY").is_some()));
    let state = Arc::new(Mutex::new(State {
        root: project.root.clone(),
        file: project.file.clone(),
        revision: blake3::hash(text.as_bytes()),
        source_bytes: text.len() as u64,
        generation: generation(&project.root)?,
        failed: Vec::new(),
        consumed: 0,
        feedback: None,
        submission,
        terminal,
        pending: None,
        error: None,
    }));
    let shared = state.clone();
    let mut provider = Paste::new(options.clone(), move |prompt| {
        let mut state = shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.pending.is_some() || state.error.is_some() {
            return None;
        }
        state.exchange(prompt).unwrap_or_else(|d| {
            state.error = Some(d);
            None
        })
    });
    if let Some(token) = &cli.continuation {
        if token.len() > MAX_TOKEN {
            return Err(invalid("The paste continuation exceeds 16 KiB."));
        }
        let mut current = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (goal, attempt, previous) = current.decode(token, program, text, options)?;
        provider.resume(goal, attempt, previous);
        let shared = state.clone();
        provider.retain_failures(move |goal| {
            let mut state = shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.submission.is_some()
                && let Some((name, code)) = state.failed.get(state.consumed)
                && name == goal
            {
                let code = *code;
                state.consumed += 1;
                return Some(code);
            }
            None
        });
    }
    Ok((provider, state))
}

fn stale() -> Diagnostic {
    invalid(STALE).with_help("Start the paste build again to get a new prompt.")
}

fn retry_state(
    attempt: u32,
    text: &str,
    program: &Program,
    goal: GoalId,
    source: &str,
    stop_on_repeat: bool,
) -> Result<Option<RetryState>, Diagnostic> {
    if attempt == 0 && text.is_empty() {
        return Ok(None);
    }
    let mut parts = text.split(',');
    let caps = parts.next().ok_or_else(stale)?;
    if attempt == 0 || !matches!(caps, "empty" | "capped" | "other") || parts.clone().count() != attempt as usize {
        return Err(stale());
    }
    let mut causes = Vec::new();
    for entry in parts {
        let cause = RetryCause::decode_paste(program, goal, source, entry).ok_or_else(stale)?;
        if stop_on_repeat
            && causes
                .last()
                .is_some_and(|last: &RetryCause| last.code == cause.code && last.key == cause.key)
        {
            return Err(stale());
        }
        causes.push(cause);
    }
    Ok(Some(RetryState {
        causes,
        all_capped: caps != "other",
        run_limit: caps == "capped",
    }))
}

fn read(mut input: impl BufRead, terminal: bool) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    if !terminal {
        input.take(MAX_REPLY as u64 + 1).read_to_end(&mut bytes)?;
        return Ok(bytes);
    }
    loop {
        let start = bytes.len();
        if input
            .by_ref()
            .take((MAX_REPLY + 7 - start) as u64)
            .read_until(b'\n', &mut bytes)?
            == 0
        {
            return Ok(Vec::new());
        }
        if matches!(
            bytes.get(start..).unwrap_or_default(),
            b":end\n" | b":end\r\n" | b":end"
        ) {
            bytes.truncate(start);
            return Ok(bytes);
        }
        if bytes.len() > MAX_REPLY {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
    }
}

impl State {
    fn current(&self) -> Result<(), Diagnostic> {
        let path = self.root.join(&self.file);
        let bytes = velme_synth::fsio::read_file(&path, self.source_bytes).map_err(|_| unreadable(&path))?;
        if generation(&self.root)? != self.generation || bytes.as_deref().map(blake3::hash) != Some(self.revision) {
            return Err(invalid(STALE));
        }
        Ok(())
    }

    // A checksum for stale state, never authentication of caller-supplied history.
    fn checksum(&self, scope: &str) -> blake3::Hash {
        let generation = self.generation.map_or_else(String::new, |hash| hash.to_string());
        blake3::hash(
            format!(
                "velme/paste-continuation\0{}\0{}\0{generation}\0{scope}",
                self.file, self.revision
            )
            .as_bytes(),
        )
    }

    fn decode(
        &mut self,
        token: &str,
        program: &Program,
        source: &str,
        options: &SynthOptions,
    ) -> Result<(String, u32, Option<RetryState>), Diagnostic> {
        let (scope, digest) = token.rsplit_once('.').ok_or_else(stale)?;
        let fields = scope.split('.').collect::<Vec<_>>();
        let ["v1", goal, number, feedback, history, failures, prompt] = fields.as_slice() else {
            return Err(stale());
        };
        if self.checksum(scope).to_string() != digest
            || prompt
                .parse::<blake3::Hash>()
                .ok()
                .is_none_or(|h| h.to_string() != *prompt)
        {
            return Err(stale());
        }
        let attempt = number
            .parse::<u32>()
            .ok()
            .filter(|n| n.to_string() == *number && *n <= options.max_retries)
            .ok_or_else(stale)?;
        // Consume a subsequence of the actual dependency order, ending at the pending goal.
        // Lock/store hits and blocked goals cannot consume claims in the synthesis loop.
        let mut order = velme_runtime_core::build::post_order(program)
            .into_iter()
            .filter_map(|id| {
                let g = program.goals.get(id.0)?;
                (g.kind != GoalKind::Wired).then_some((g.name.as_str(), id))
            });
        let mut failed = Vec::new();
        if !failures.is_empty() {
            for item in failures.split(',') {
                let (name, code) = item.split_once(':').ok_or_else(stale)?;
                let code = match code {
                    "VL0403" => Code::SynthesisFailed,
                    "VL0611" => Code::RunLimitExceeded,
                    _ => return Err(stale()),
                };
                order.find(|(g, _)| *g == name).ok_or_else(stale)?;
                failed.push((name.to_owned(), code));
            }
        }
        let (_, id) = order.find(|(g, _)| g == goal).ok_or_else(stale)?;
        let previous = retry_state(attempt, history, program, id, source, options.stop_on_repeat)?;
        if let Some(last) = previous.as_ref().and_then(|state| state.causes.last()) {
            self.feedback =
                Some(Feedback::decode(feedback, last, program.goals.get(id.0).ok_or_else(stale)?).ok_or_else(stale)?);
        }
        self.failed = failed;
        Ok((goal.to_string(), attempt, previous))
    }

    fn token(&self, p: &Prompt) -> String {
        let failed = self
            .failed
            .iter()
            .map(|(goal, code)| format!("{goal}:{}", code.as_str()))
            .collect::<Vec<_>>()
            .join(",");

        let previous = p.previous.as_ref().map_or_else(String::new, |state| {
            let caps = if state.run_limit {
                "capped"
            } else if state.all_capped {
                "empty"
            } else {
                "other"
            };
            let mut history = caps.to_owned();
            for cause in &state.causes {
                history.push_str(&format!(",{}~{}~{}", cause.code.as_str(), cause.label, cause.key));
            }
            history
        });
        let prompt = blake3::hash(format!("{}\0{}", p.key, p.text).as_bytes());
        let scope = format!(
            "v1.{}.{}.{}.{previous}.{failed}.{prompt}",
            p.goal, p.attempt, p.feedback
        );
        format!("{scope}.{}", self.checksum(&scope))
    }

    fn exchange(&mut self, mut p: Prompt) -> Result<Option<Vec<u8>>, Diagnostic> {
        let bytes = if let Some((path, token)) = self.submission.take() {
            if let Some(feedback) = self.feedback.take() {
                p.feedback = feedback;
            }
            if self.consumed != self.failed.len() {
                return Err(stale());
            }
            // Compare the complete prompt after the build has recomputed eligibility.
            let expected = self.token(&p);
            if expected != token {
                return Err(stale());
            }
            if path == "-" {
                read(io::stdin().lock(), false)
            } else {
                let file = std::path::Path::new(&path);
                Ok(velme_synth::fsio::read_file(file, MAX_REPLY as u64)
                    .map_err(|_| unreadable(file))?
                    .ok_or_else(|| invalid("The paste reply exceeds 128 KiB."))?)
            }
        } else if self.terminal {
            print_err(&format!(
                "{}\nEnd the reply with :end on its own line.\n",
                render::escape(&p.copy_text())
            ));
            read(io::stdin().lock(), true)
        } else {
            Ok(Vec::new())
        }
        .map_err(|_| invalid("Could not read the paste reply within 128 KiB."))?;
        if bytes.len() > MAX_REPLY {
            return Err(invalid("The paste reply exceeds 128 KiB."));
        }
        self.current()?;
        if bytes.iter().all(u8::is_ascii_whitespace) {
            self.pending = Some(p);
            return Ok(None);
        }
        Ok(Some(bytes))
    }
}

// The native build may pin a store hit even when no provider was opened. A stale
// submission must not publish that hit or overwrite a concurrent lock edit.
pub(super) fn can_publish(shared: &Shared) -> bool {
    let mut state = shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if state.error.is_some() || state.submission.is_some() {
        state.error.get_or_insert_with(|| invalid(STALE));
        return false;
    }
    if let Err(error) = state.current() {
        state.error = Some(error);
        return false;
    }
    true
}

pub(super) fn published(shared: &Shared, lock: &str) {
    let mut state = shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    state.generation = Some(blake3::hash(lock.as_bytes()));
}

pub(super) fn finish(shared: &Shared, out: &mut Outcome) {
    let mut state = shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(d) = state
        .error
        .take()
        .or_else(|| state.submission.is_some().then(|| invalid(STALE)))
    {
        *out = Outcome::with(vec![d]);
    } else if let Some(p) = state.pending.take() {
        if out.diagnostics.iter().any(Diagnostic::is_error) {
            return;
        }
        if let Err(error) = state.current() {
            *out = Outcome::with(vec![error]);
            return;
        }
        state.failed = out
            .results
            .iter()
            .take_while(|r| r.goal != p.goal)
            .filter(|r| r.status == "failed")
            .filter_map(|r| {
                let code = r.diagnostics.first()?.code;
                matches!(code, Code::SynthesisFailed | Code::RunLimitExceeded).then(|| (r.goal.clone(), code))
            })
            .collect();
        let token = state.token(&p);
        if token.len() > MAX_TOKEN {
            *out = Outcome::with(vec![invalid("The paste continuation exceeds 16 KiB.")]);
            return;
        }
        let text = p.copy_text();
        out.shown = format!("{text}\n--continuation {token} --paste-reply -\n");
        if let Some(summary) = &mut out.summary {
            summary["paste"] = serde_json::json!({"goal":p.goal,"prompt":text,"continuation":token});
        }
    }
}
