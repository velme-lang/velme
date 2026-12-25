//! Finding what to ask after a build (R-RUN-45, D-385, D-387): inputs of the main goal that take a branch no example
//! takes, with the program's answer and the calls that led to it. Everything here is counted in runs and fuel, never in
//! time, so the same program gives the same questions everywhere (INV-3).

mod variants;

use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use velme_builtins::Value;
use velme_builtins::execution::HostBudget;
use velme_builtins::limits::{MAX_FUEL, MAX_GOAL_CALLS, MAX_RUN_OUTPUT_BYTES, MIB};
use velme_check::{GoalChecks, Membership};
use velme_diagnostics::Diagnostic;
use velme_interp::{Budget, Limits};
use velme_ir::{Node, ValidIr, contract_key, encode_canonical};
use velme_sema::hir::{Goal, GoalId, GoalKind, Program, Type};
use velme_synth::{WallClock, goal_inputs};

use crate::clock::{Clock, Watchdog};
use crate::coverage::{BranchKind, BranchObserver};
use crate::input::decode_inputs;
use crate::leaf::ObservedBody;
use crate::registry::{Registry, reachable_goals};
use crate::sched::{Embedded, GoalRun, Observers, Options};
use crate::transitive_effects;

use variants::{Constants, variants};

/// The most questions after a build (D-385).
pub const MAX_QUESTIONS: usize = 3;
/// The most bytes of a question's inputs, and of its answer, as JSON. A sample of 20 rows fits.
pub const MAX_QUESTION_BYTES: usize = 16 * 1024;
/// The most steps shown with a question.
pub const MAX_STEPS: usize = 40;
/// The most bytes of all the steps of a question, as JSON.
pub const MAX_STEP_BYTES: usize = 64 * 1024;
/// Memory a host sets aside for the search, on top of two copies of the loaded program: one run, the examples' caps
/// being the larger, and `KEPT_MEMORY`. Of a browser's 128 MiB (`tooling/43` §2), 4 are fixed, so 40 are left for the
/// request and the copies.
pub const SEARCH_MEMORY: u64 = TRIED.memory + KEPT_MEMORY;

/// What the search keeps between runs: a hash of each candidate, [`MAX_WAITING_BYTES`], the variants of one example and
/// the questions.
const KEPT_MEMORY: u64 = 4 * MIB;
/// The most bytes, as JSON, of the candidates kept for a second look.
const MAX_WAITING_BYTES: usize = MIB as usize;

/// What one run may take. All of it is counted alike on every platform, so a run fails on all of them or on none.
#[derive(Debug, Clone, Copy)]
struct Caps {
    /// The most one body takes, if its goal's own budget isn't less.
    body: Limits,
    /// The most invocations.
    calls: u64,
    /// The most output bytes.
    output: u64,
    /// Memory for its calls, its results and one body at a time, by the charges of [`HostBudget::portable`].
    memory: u64,
}

/// An example, or an input already asked about, has the limits of an ordinary run: one that passed its build passes
/// here, and what it takes is known.
const TRIED: Caps = Caps {
    body: Limits::SYSTEM,
    calls: MAX_GOAL_CALLS,
    output: MAX_RUN_OUTPUT_BYTES,
    memory: 80 * MIB,
};

/// A candidate that needs more is no question, and the search goes on.
const CANDIDATE: Caps = Caps {
    body: Limits {
        memory: 8 * MIB,
        ..Limits::SYSTEM
    },
    calls: 1000,
    output: 4 * MIB,
    memory: 48 * MIB,
};

// A browser's memory: the fixed part, the search, and the request with the copies of the program.
const _: () = assert!(CANDIDATE.memory <= TRIED.memory && 4 * MIB + SEARCH_MEMORY + 40 * MIB <= 128 * MIB);

/// Nested evaluator frames, as in a browser run (`tooling/43` §2).
const RUN_FRAMES: usize = 128;
/// What a run costs besides its fuel, in fuel, about as long as each takes: for the run, for each byte of the source,
/// whose program every run copies, and for each invocation.
const RUN_COST: u64 = 2_000;
const SOURCE_COST: u64 = 4;
const CALL_COST: u64 = 2_000;

/// Where a search ends with what it has found.
#[derive(Debug, Clone, Copy)]
struct Bounds {
    /// Runs of a candidate.
    runs: usize,
    /// Candidates made, the ones that aren't run included.
    made: usize,
    /// Fuel of all runs, examples included, with [`RUN_COST`], [`SOURCE_COST`] and [`CALL_COST`].
    fuel: u64,
}

const BOUNDS: Bounds = Bounds {
    runs: 2_000,
    made: 8_000,
    fuel: 150_000_000,
};

/// What to look for.
#[derive(Debug, Clone, Copy)]
pub struct Search<'a> {
    /// The checked program.
    pub program: &'a Program,
    /// Its source.
    pub source: &'a str,
    /// The main goal.
    pub root: GoalId,
    /// Its locked closure.
    pub registry: &'a Registry,
    /// How many questions are wanted; more than [`MAX_QUESTIONS`] are never found.
    pub wanted: usize,
    /// Inputs of the main goal already asked about. The branches they take count as tried.
    pub asked: &'a [Vec<Value>],
}

/// An answer to ask about. Inputs and answers are canonical JSON text, so a number keeps every digit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Question {
    /// The main goal's inputs, an object by name.
    pub inputs: String,
    /// The main goal's answer.
    pub answer: String,
    /// The untried branches that made it a question.
    pub took: Vec<Taken>,
    /// Each different call to another goal in the run, in call order, a call before the ones it makes.
    pub steps: Vec<StepRun>,
    /// How many more there were.
    pub steps_left_out: usize,
}

/// A branch outcome of a locked body (R-RUN-40).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Taken {
    /// The goal.
    pub goal: String,
    /// The site, as a JSON Pointer rooted at `/body`.
    pub path: String,
    /// The branch construct there.
    pub kind: BranchKind,
    /// The outcome.
    pub outcome: &'static str,
}

/// One call to another goal (D-385).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StepRun {
    /// The goal called.
    pub goal: String,
    /// Its inputs, as [`Question::inputs`].
    pub inputs: String,
    /// Its answer.
    pub answer: String,
}

/// The questions about `search`'s program, at most as many as wanted. None, and no error, when any goal of the closure
/// has an effect, when the examples take every branch an input found here takes, or when a bound is reached first.
pub fn find(search: Search<'_>) -> Result<Vec<Question>, Diagnostic> {
    find_within(search, BOUNDS)
}

fn find_within(search: Search<'_>, bounds: Bounds) -> Result<Vec<Question>, Diagnostic> {
    let wanted = search.wanted.min(MAX_QUESTIONS);
    if wanted == 0 || !transitive_effects(search.program, search.root).is_empty() {
        return Ok(Vec::new());
    }
    let mut finder = Finder::new(search, bounds)?;
    let mut found = Vec::new();
    // Without what the examples take, nothing is known to be untried.
    if finder.try_examples()?.is_some() {
        finder.ask(wanted, &mut found)?;
    }
    Ok(found)
}

/// A selected outcome: the goal's place in the closure, the site and the outcome.
type Hit = (usize, usize, usize);

struct Observed<'a> {
    id: GoalId,
    goal: &'a Goal,
    /// None for a wired goal, which has no sites.
    observer: Option<Arc<BranchObserver>>,
    /// The sites inside functions lowering added: no example or question is about them (R-RUN-45).
    added: BTreeSet<usize>,
}

/// The sites of `observer` in the functions of `ir` named `__v<n>`, a form no author's function has (R-SYNTH-89).
fn added_sites(ir: &ValidIr, observer: &BranchObserver) -> BTreeSet<usize> {
    let Node::LetFn { fns, .. } = ir.body().node() else {
        return BTreeSet::new();
    };
    let added = |name: &str| {
        name.strip_prefix("__v")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    };
    let functions = fns.iter().enumerate().filter(|(_, function)| added(&function.name));
    let inside: Vec<_> = functions.map(|(i, _)| format!("/body/fns/{i}/")).collect();
    let within = |site: &usize| {
        let place = observer.outcome((*site, 0));
        place.is_some_and(|(path, ..)| inside.iter().any(|function| path.starts_with(function)))
    };
    (0..observer.sites()).filter(within).collect()
}

/// A run that succeeded, and the outcomes it selected.
struct Ran {
    run: GoalRun,
    answer: Value,
    hits: BTreeSet<Hit>,
}

/// The outcomes a run selected: with the rest of it, or up to where it failed.
type Selected = Result<Ran, BTreeSet<Hit>>;

struct Finder<'a> {
    search: Search<'a>,
    target: &'a Goal,
    /// The closure, the main goal first.
    goals: Vec<Observed<'a>>,
    observers: Observers,
    membership: Membership,
    left: Bounds,
    tried: BTreeSet<Hit>,
    /// Inputs that can't be a question any more: an example's, an asked one, or a candidate already looked at.
    /// As hashes, since there can be thousands of 16 KiB.
    seen: HashSet<blake3::Hash>,
}

impl<'a> Finder<'a> {
    fn new(search: Search<'a>, bounds: Bounds) -> Result<Self, Diagnostic> {
        let mut goals = Vec::new();
        let mut observers = Observers::new();
        for (id, goal) in reachable_goals(search.program, search.root) {
            let goal = goal.ok_or_else(Diagnostic::internal_error)?;
            let locked = search.registry.get(id).ok_or_else(Diagnostic::internal_error)?;
            let observer = (goal.kind != GoalKind::Wired)
                .then(|| BranchObserver::new(&locked.ir, || Ok(())).map(Arc::new))
                .transpose()?;
            if let Some(observer) = &observer {
                observers.insert(id, Arc::clone(observer) as Arc<dyn ObservedBody>);
            }
            let added = observer.as_ref().map(|observer| added_sites(&locked.ir, observer));
            goals.push(Observed {
                id,
                goal,
                observer,
                added: added.unwrap_or_default(),
            });
        }
        Ok(Finder {
            target: goals.first().ok_or_else(Diagnostic::internal_error)?.goal,
            goals,
            observers,
            membership: Membership::new(search.program, search.source)?,
            left: bounds,
            search,
            tried: BTreeSet::new(),
            seen: HashSet::new(),
        })
    }

    /// Runs every example of every goal, each on its own goal, and then the inputs already asked about. `None` if the
    /// fuel ends first.
    fn try_examples(&mut self) -> Result<Option<()>, Diagnostic> {
        let ids: Vec<GoalId> = self.goals.iter().map(|goal| goal.id).collect();
        for id in ids {
            for args in self.examples(id)? {
                if !self.take(id, args) {
                    return Ok(None);
                }
            }
        }
        for args in self.search.asked {
            if !self.take(self.search.root, args.clone()) {
                return Ok(None);
            }
        }
        Ok(Some(()))
    }

    /// Counts what `args` take as tried, up to its failure if it fails. Whether the fuel was enough to run it.
    fn take(&mut self, goal: GoalId, args: Vec<Value>) -> bool {
        if goal == self.search.root {
            let json = self.inputs_json(self.target, &args, usize::MAX);
            self.seen.extend(json.map(|json| blake3::hash(json.as_bytes())));
        }
        let Some(ran) = self.run(goal, args, TRIED) else {
            return false;
        };
        self.tried.extend(ran.map_or_else(|hits| hits, |ran| ran.hits));
        true
    }

    fn examples(&self, id: GoalId) -> Result<Vec<Vec<Value>>, Diagnostic> {
        let checks = GoalChecks::new(self.search.program, id, self.search.source)?;
        Ok(checks.examples().iter().map(|example| example.args.clone()).collect())
    }

    /// Looks through the candidates: an untried branch of the main goal's own body makes a question at once, one of a
    /// goal below it only when the main goal's own have run out.
    fn ask(&mut self, wanted: usize, found: &mut Vec<Question>) -> Result<(), Diagnostic> {
        let search = self.search;
        let types: Vec<&Type> = self.target.params.iter().map(|param| &param.ty).collect();
        let constants = Constants::of(
            self.goals
                .iter()
                .filter_map(|goal| search.registry.get(goal.id))
                .map(|locked| &locked.ir),
        );
        let examples = self.examples(search.root)?;
        let changed = examples
            .iter()
            .flat_map(|inputs| variants(search.program, &types, inputs, &constants));
        // Generated only when they are reached. A goal that was built has them, so an error leaves none.
        let generated = std::iter::once_with(|| {
            let key = contract_key(search.program, search.root)?;
            goal_inputs(search.program, search.root, search.source, key)
        })
        .flatten()
        .flat_map(|suite| suite.inputs.into_iter().skip(suite.examples).map(|input| input.args));

        // Candidates for a second look, in order, each with a branch below the main goal that none before it takes.
        let mut later: Vec<(String, BTreeSet<Hit>)> = Vec::new();
        let mut kept = 0;
        let mut waiting: BTreeSet<Hit> = BTreeSet::new();
        for inputs in changed.chain(generated).take(self.left.made) {
            if self.tried.union(&waiting).count() == self.outcomes() {
                break;
            }
            let Some(json) = self.inputs_json(self.target, &inputs, MAX_QUESTION_BYTES) else {
                continue;
            };
            if !self.seen.insert(blake3::hash(json.as_bytes())) || !self.admits(&inputs) {
                continue;
            }
            let Some(runs) = self.left.runs.checked_sub(1) else {
                break;
            };
            self.left.runs = runs;
            let Some(ran) = self.run(search.root, inputs, CANDIDATE) else {
                break;
            };
            let Ok(ran) = ran else { continue };
            let own: Vec<Hit> = self.untried(&ran.hits).filter(|(goal, ..)| *goal == 0).collect();
            if !own.is_empty() {
                let Some(question) = self.question(&ran, &own) else {
                    continue;
                };
                found.push(question);
                if found.len() == wanted {
                    return Ok(());
                }
                self.tried.extend(ran.hits);
            } else if self.untried(&ran.hits).any(|hit| !waiting.contains(&hit))
                && kept + json.len() <= MAX_WAITING_BYTES
                && canonical(&ran.answer).is_some()
            {
                waiting.extend(&ran.hits);
                kept += json.len();
                later.push((json, ran.hits));
            }
        }
        for (json, hits) in later {
            let below: Vec<Hit> = self.untried(&hits).collect();
            if below.is_empty() {
                continue;
            }
            // It ran within the bounds already, and at most three do so again.
            let Ok(inputs) = decode_inputs(search.program, search.root, Some(&json), &[]) else {
                continue;
            };
            let (ran, _) = self.execute(search.root, inputs, CANDIDATE, BOUNDS.fuel);
            if let Some(question) = ran.ok().and_then(|ran| self.question(&ran, &below)) {
                found.push(question);
                if found.len() == wanted {
                    return Ok(());
                }
                self.tried.extend(hits);
            }
        }
        Ok(())
    }

    /// How many outcomes the closure's bodies have.
    fn outcomes(&self) -> usize {
        let sites = |goal: &Observed<'_>| {
            goal.observer
                .as_ref()
                .map_or(0, |observer| observer.sites() - goal.added.len())
        };
        self.goals.iter().map(|goal| sites(goal) * 2).sum()
    }

    fn untried<'h>(&'h self, hits: &'h BTreeSet<Hit>) -> impl Iterator<Item = Hit> + 'h {
        hits.difference(&self.tried).copied()
    }

    /// Whether the main goal takes `inputs`.
    fn admits(&mut self, inputs: &[Value]) -> bool {
        let budget = Budget::new(crate::leaf::limits(self.target));
        let (walked, spent) = self.membership.inputs(self.target, inputs, budget);
        self.left.fuel = self.left.fuel.saturating_sub(spent.fuel);
        walked.is_ok()
    }

    /// Runs `goal`, if the fuel left covers any one body.
    fn run(&mut self, goal: GoalId, inputs: Vec<Value>, caps: Caps) -> Option<Selected> {
        if self.left.fuel < MAX_FUEL {
            return None;
        }
        let (ran, cost) = self.execute(goal, inputs, caps, self.left.fuel);
        self.left.fuel = self.left.fuel.saturating_sub(cost);
        Some(ran)
    }

    fn execute(&self, goal: GoalId, inputs: Vec<Value>, caps: Caps, fuel: u64) -> (Selected, u64) {
        let clock: Arc<Still> = Arc::new(Still);
        let mut options = Options::new(clock.clone(), clock.clone(), clock);
        options.limits = (fuel, caps.output);
        options.host_budget = Some(Arc::new(HostBudget::portable(caps.memory, RUN_FRAMES)));
        let (run, spending) = Embedded {
            watchdog: Arc::new(Watchdog::start(&options)),
            limits: caps.body,
            calls: caps.calls,
            observers: self.observers.clone(),
        }
        .run(
            self.search.program,
            goal,
            self.search.source,
            self.search.registry,
            inputs,
            options,
        );
        let mut hits = BTreeSet::new();
        for (i, goal) in self.goals.iter().enumerate() {
            let taken = goal.observer.iter().flat_map(|observer| observer.take_hits());
            let asked = taken.filter(|(site, _)| !goal.added.contains(site));
            hits.extend(asked.map(|(site, outcome)| (i, site, outcome)));
        }
        let ran = match run.outcome.clone() {
            Ok(answer) => Ok(Ran { run, answer, hits }),
            Err(_) => Err(hits),
        };
        let source = self.search.source.len() as u64 * SOURCE_COST;
        (ran, RUN_COST + source + spending.fuel + spending.calls * CALL_COST)
    }

    /// The question about `ran`, for the branches `took`. `None` if its answer is too long to judge.
    fn question(&self, ran: &Ran, took: &[Hit]) -> Option<Question> {
        let mut steps = Steps::default();
        steps.add(&ran.run)?;
        let inputs: Vec<Value> = ran.run.inputs.iter().map(|(_, value)| value.clone()).collect();
        Some(Question {
            inputs: self.inputs_json(self.target, &inputs, MAX_QUESTION_BYTES)?,
            answer: canonical(&ran.answer)?,
            took: took.iter().filter_map(|hit| self.taken(*hit)).collect(),
            steps: steps.shown,
            steps_left_out: steps.left_out,
        })
    }

    fn taken(&self, (goal, site, outcome): Hit) -> Option<Taken> {
        let goal = self.goals.get(goal)?;
        let (path, kind, outcome) = goal.observer.as_ref()?.outcome((site, outcome))?;
        Some(Taken {
            goal: goal.goal.name.clone(),
            path,
            kind,
            outcome,
        })
    }

    fn inputs_json(&self, goal: &Goal, inputs: &[Value], max: usize) -> Option<String> {
        let names = goal.params.iter().map(|param| param.name.clone());
        object(names.zip(inputs.iter().cloned()).collect(), max)
    }
}

/// The calls of a run, equal ones once.
#[derive(Default)]
struct Steps {
    seen: HashSet<(String, String)>,
    shown: Vec<StepRun>,
    bytes: usize,
    left_out: usize,
}

impl Steps {
    fn add(&mut self, run: &GoalRun) -> Option<()> {
        for call in run.calls.iter().filter_map(|call| call.run.as_ref()) {
            let inputs = object(call.inputs.clone(), usize::MAX)?;
            // The same inputs give the same answer.
            if self.seen.insert((call.goal.clone(), inputs.clone())) {
                let answer = crate::events::canonical(call.outcome.as_ref().ok()?).ok()?;
                let bytes = self.bytes + call.goal.len() + inputs.len() + answer.len();
                // The first that doesn't fit ends the list, so that it has no gaps.
                if self.left_out > 0 || self.shown.len() == MAX_STEPS || bytes > MAX_STEP_BYTES {
                    self.left_out += 1;
                } else {
                    self.bytes = bytes;
                    self.shown.push(StepRun {
                        goal: call.goal.clone(),
                        inputs,
                        answer,
                    });
                }
            }
            self.add(call)?;
        }
        Some(())
    }
}

fn object(fields: Vec<(String, Value)>, max: usize) -> Option<String> {
    Some(encode_canonical(&Value::record("", fields), max).ok()?.text)
}

fn canonical(answer: &Value) -> Option<String> {
    Some(encode_canonical(answer, MAX_QUESTION_BYTES).ok()?.text)
}

/// A clock that stands still: only counts bound a search.
#[derive(Debug)]
struct Still;

impl Clock for Still {
    fn now(&self) -> Duration {
        Duration::ZERO
    }
}

impl WallClock for Still {
    fn unix_millis(&self) -> i64 {
        0
    }
}

#[cfg(test)]
mod tests;
