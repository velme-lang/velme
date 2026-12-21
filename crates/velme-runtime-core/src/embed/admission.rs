//! Ordered selection and bounded locked Run verification (D-335).
use std::collections::{BTreeMap, BTreeSet};

use velme_builtins::execution::HostBudget;
use velme_diagnostics::{Code, Diagnostic};
use velme_ir::Fingerprint;
use velme_sema::SourceFile;
use velme_sema::hir::{Budget, Goal, GoalId, Program, Type};

use super::BindingDetail;
use super::limits::{Bounds, MAX_CONFIG, MAX_SOURCE, SLOT, reserve, resource, slots};
use super::{Admitted, Event, Failure, HostReason, Snapshot, malformed};
use crate::artifact::{Artifact, Manifest};
use crate::config::{PROJECT_FILE, ProjectConfig};
use crate::files::{MAX_PATH_BYTES, fold};
use crate::input::find_goal_while;
use crate::lock::{Lock, MAX_LOCK_BYTES};
use crate::memory::{ARTIFACT_HEADER_BYTES, PROJECT_HEADER_BYTES, SECTION_BYTES, path_fits, valid_source_path};
use crate::registry::{Registry, reachable_goals};
use crate::store::{self, ArtifactReader, LoadError, MAX_ARTIFACT_BYTES};
use crate::{locked, transitive_effects};

type Check<'a> = &'a dyn Fn() -> Result<(), Failure>;

fn utf8(bytes: &[u8]) -> Result<&str, Failure> {
    std::str::from_utf8(bytes).map_err(|_| malformed())
}

pub(super) fn admit(
    snapshot: Snapshot<'_>,
    roots: &[&str],
    events: &[Event<'_>],
    bounds: Bounds,
    check: Check<'_>,
    binding: Option<&mut super::bindings::Request<'_>>,
) -> Result<Admitted, Failure> {
    let Snapshot {
        path,
        source,
        config,
        lock,
        artifacts,
    } = snapshot;
    let config_len = config.map_or(0, <[u8]>::len);
    if !path_fits(path.as_bytes())
        || source.len() > MAX_SOURCE
        || config_len > MAX_CONFIG
        || lock.len() as u64 > MAX_LOCK_BYTES
    {
        return Err(resource());
    }
    let mut bytes = (PROJECT_HEADER_BYTES + path.len() + source.len() + config_len + lock.len()) as u64;
    for (_, data) in artifacts {
        check()?;
        if data.len() as u64 > MAX_ARTIFACT_BYTES {
            return Err(resource());
        }
        bytes += (ARTIFACT_HEADER_BYTES + data.len()) as u64;
        if bytes > bounds.snapshot {
            return Err(resource());
        }
    }
    if bytes > bounds.snapshot {
        return Err(resource());
    }
    let mut remaining = bounds.message.checked_sub(bytes).ok_or_else(resource)?;
    let mut charge = |field: &str| {
        remaining = remaining
            .checked_sub((field.len() + SECTION_BYTES) as u64)
            .ok_or_else(resource)?;
        Ok::<_, Failure>(())
    };
    for name in roots.iter().copied().chain(events.iter().map(|e| e.goal)) {
        check()?;
        if name.len() > MAX_PATH_BYTES {
            return Err(resource());
        }
        charge(name)?;
    }
    for event in events {
        check()?;
        charge(event.kind)?;
        charge(event.state)?;
        charge(event.payload.unwrap_or_default())?;
    }
    let policy = bounds.message - bytes - remaining + (events.len() + roots.len()) as u64 * SLOT;
    let host = bounds.budget(0)?;
    let retained = source.len() as u64 * 32 + path.len() as u64 + policy;
    reserve(
        &host,
        bytes + retained + 4096 + config_len as u64 * 8 + lock.len() as u64 * 4 + artifacts.len() as u64 * SLOT,
    )?;
    if roots.is_empty() || !valid_source_path(path) || roots.iter().collect::<BTreeSet<_>>().len() != roots.len() {
        return Err(malformed());
    }
    let source = utf8(source)?.to_owned();
    let lock = utf8(lock)?;
    let config = config.map(utf8).transpose()?;
    let mut store = Store {
        bytes: BTreeMap::new(),
        host: &host,
        frames: bounds.frames as usize,
    };
    for &(id, data) in artifacts {
        check()?;
        if store.bytes.insert(id, data.to_vec()).is_some() {
            return Err(malformed());
        }
    }
    check()?;
    let config = config.map(|text| ProjectConfig::parse(text, PROJECT_FILE)).transpose();
    let defaults = config
        .as_ref()
        .ok()
        .and_then(Option::as_ref)
        .map_or(Budget::SYSTEM, |c| c.budget.effective());
    let file = SourceFile::new(path, &source);
    let (program, mut diagnostics) = velme_sema::analyze_with(&file, defaults);
    check()?;
    if let Some(program) = &program
        && !diagnostics.iter().any(Diagnostic::is_error)
    {
        diagnostics.extend(velme_synth::domain_passes(program, &source));
    }
    if let Err(error) = config {
        diagnostics.push(error);
    }
    if diagnostics.iter().any(Diagnostic::is_error) {
        diagnostics.retain(Diagnostic::is_error);
        return Err(Failure::language(diagnostics));
    }
    let program = program.ok_or_else(Diagnostic::internal_error)?;
    let roots = roots
        .iter()
        .map(|name| {
            resolve(&program, name, check).map_err(|e| {
                if binding.is_some() {
                    e.with_detail(BindingDetail::Roots(vec![name.to_string()]))
                } else {
                    e
                }
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    check()?;
    let lock = Lock::parse(lock).map_err(|error| error.diagnostic())?;
    let selected = fold(path);
    if lock
        .entries
        .entries()
        .iter()
        .any(|entry| entry.file != path && fold(&entry.file) == selected)
    {
        return Err(malformed());
    }
    let before = host.remaining();
    let mut goals = BTreeMap::new();
    let mut seen = BTreeSet::new();
    let mut failures = Vec::new();
    let mut owners = Vec::new();
    for &root in &roots {
        check()?;
        for (id, target) in reachable_goals(&program, root) {
            if !seen.insert(id) {
                continue;
            }
            check()?;
            let target = target.ok_or_else(Diagnostic::internal_error)?;
            match locked::load(&program, id, path, &lock.entries, &store) {
                Ok(loaded) => {
                    goals.insert(id, loaded);
                }
                Err(error) => {
                    owners.push(
                        program
                            .goals
                            .get(root.0)
                            .ok_or_else(Diagnostic::internal_error)?
                            .name
                            .clone(),
                    );
                    failures.push(error.diagnostic(&target.name, target.span));
                }
            }
            if host.exhausted() {
                return Err(resource());
            }
        }
    }
    if !failures.is_empty() {
        let e = Failure::language(failures);
        return Err(if binding.is_some() {
            e.with_detail(BindingDetail::Roots(owners))
        } else {
            e
        });
    }
    for &root in &roots {
        check()?;
        if let Some(effect) = transitive_effects(&program, root).first() {
            let goal = program.goals.get(root.0).ok_or_else(Diagnostic::internal_error)?;
            owners.push(goal.name.clone());
            failures.push(
                Diagnostic::new(
                    Code::EffectNotAllowed,
                    goal.span,
                    format!("This project doesn't let goals use `{effect}`."),
                )
                .with_help("Only pure goals can run here. Select a pure entry goal."),
            );
        }
    }
    if !failures.is_empty() {
        let e = Failure::language(failures);
        return Err(if binding.is_some() {
            e.with_detail(BindingDetail::Roots(owners))
        } else {
            e
        });
    }
    let detailed = binding.is_some();
    let slots = policy_slots(&program, &roots, events, check, detailed)?;
    if let Some(request) = binding {
        let available = host.remaining();
        // Charge each signature node before building the IR JSON graph. A list or
        // optional occupies a map in both the source and cloned graph plus a
        // projected pair and its copies. Budget four 1 KiB blocks per node.
        let mut scratch = source.len() as u64 * 96 + policy * 4 + seen.len() as u64 * 1024;
        let signatures = roots
            .iter()
            .filter_map(|id| program.goals.get(id.0))
            .flat_map(|g| g.params.iter().map(|p| &p.ty).chain([&g.output]));
        let fields = program.types.iter().flat_map(|r| r.fields.iter().map(|f| &f.ty));
        for mut ty in signatures.chain(fields) {
            scratch += 4096;
            while let Type::List(inner) | Type::Optional(inner) | Type::Domain(_, inner) = ty {
                scratch += 4096;
                ty = inner;
            }
        }
        reserve(&host, scratch)?;
        let result = request.verify(snapshot, &program, &roots, events, &lock, &seen, bounds, &host);
        host.release(available - host.remaining());
        result?;
    }
    let events = slots;
    check_types(&program, &roots, detailed)?;
    Ok(Admitted {
        path: path.to_owned(),
        source,
        roots,
        program: program.into(),
        events,
        registry: Registry::of(goals),
        held: retained + (before - host.remaining()),
    })
}

fn resolve(program: &Program, name: &str, check: Check<'_>) -> Result<GoalId, Failure> {
    check()?;
    let mut deadline = Ok(());
    let found = find_goal_while(program, name, || {
        deadline = check();
        deadline.is_ok()
    });
    deadline?;
    Ok(found?)
}

fn policy_slots(
    program: &Program,
    roots: &[GoalId],
    events: &[Event<'_>],
    check: Check<'_>,
    detailed: bool,
) -> Result<BTreeMap<String, usize>, Failure> {
    let mut slots = BTreeMap::new();
    for event in events {
        let reject = |reason| {
            if detailed {
                malformed().with_detail(BindingDetail::Event(event.goal.into(), event.kind.into(), reason))
            } else {
                malformed()
            }
        };
        let id = resolve(program, event.goal, check).map_err(|e| {
            if detailed && e.reason.is_none() {
                reject("unknown goal")
            } else {
                e
            }
        })?;
        let slot = roots
            .iter()
            .position(|root| *root == id)
            .ok_or_else(|| reject("target not selected"))?;
        let goal = program.goals.get(id.0).ok_or_else(Diagnostic::internal_error)?;
        if slots.insert(event.kind.to_owned(), slot).is_some() {
            return Err(reject("duplicate kind"));
        }
        let Some(first) = goal.params.first() else {
            return Err(reject("missing state parameter"));
        };
        let record = matches!(first.ty, Type::Record(_))
            || matches!(&first.ty, Type::Domain(_, base) if matches!(base.as_ref(), Type::Record(_)));
        if !record || program.type_name(&first.ty) != event.state {
            return Err(reject("state is not a matching record"));
        }
        if goal.params.len() > 2 || goal.params.get(1).map(|p| program.type_name(&p.ty)).as_deref() != event.payload {
            return Err(reject("payload mismatch"));
        }
        if !step_shape(program, goal, &first.ty) {
            return Err(reject("invalid Step shape"));
        }
    }
    Ok(slots)
}

fn step_shape(program: &Program, goal: &Goal, first: &Type) -> bool {
    let Type::Record(step) = goal.output else { return false };
    let Some([state, intents]) = program.types.get(step.0).map(|r| r.fields.as_slice()) else {
        return false;
    };
    if state.name != "state" || &state.ty != first || intents.name != "intents" {
        return false;
    }
    let Type::List(item) = &intents.ty else { return false };
    let Type::Record(intent) = item.as_ref() else {
        return false;
    };
    matches!(program.types.get(intent.0).map(|r| r.fields.as_slice()), Some([kind, target])
        if kind.name == "kind" && kind.ty == Type::Text && target.name == "target" && target.ty == Type::Text)
}

pub(super) fn check_types(program: &Program, roots: &[GoalId], detailed: bool) -> Result<(), Failure> {
    let mut pending = Vec::new();
    let mut seen = BTreeSet::new();
    for root in roots {
        let goal = program.goals.get(root.0).ok_or_else(Diagnostic::internal_error)?;
        pending.push((&goal.output, format!("{}.output", goal.name)));
        pending.extend(
            goal.params
                .iter()
                .rev()
                .map(|p| (&p.ty, format!("{}.{}", goal.name, p.name))),
        );
        while let Some((ty, path)) = pending.pop() {
            match ty {
                Type::Number | Type::Text | Type::Date | Type::Boolean => {}
                Type::Optional(item) | Type::Domain(_, item) => pending.push((item, path)),
                Type::List(item) => pending.push((item, format!("{path}[]"))),
                Type::Record(id) => {
                    if seen.insert(id) {
                        let record = program.types.get(id.0).ok_or_else(Diagnostic::internal_error)?;
                        pending.extend(
                            record
                                .fields
                                .iter()
                                .rev()
                                .map(|f| (&f.ty, format!("{path}.{}", f.name))),
                        );
                    }
                }
                _ => {
                    let mut failure = Failure::host(HostReason::UnsupportedType);
                    if detailed {
                        failure = failure.with_detail(BindingDetail::Unsupported(
                            goal.name.clone(),
                            path,
                            program.type_name(ty),
                            goal.span,
                        ));
                    }
                    return Err(failure);
                }
            }
        }
    }
    Ok(())
}

// R-ART-10 remains the sole decoder. Reserve space for decoding and revalidation before either allocates.
struct Store<'a> {
    bytes: BTreeMap<Fingerprint, Vec<u8>>,
    host: &'a HostBudget,
    frames: usize,
}

// Keep the validation workspace charged through key and IR checks. Only a
// successfully admitted goal keeps its decoded representation in the registry.
struct Validation<'a> {
    host: &'a HostBudget,
    bytes: u64,
    retained: u64,
}

impl Drop for Validation<'_> {
    fn drop(&mut self) {
        self.host.release(self.bytes);
    }
}

impl store::ValidationReservation for Validation<'_> {
    fn retain(mut self: Box<Self>) {
        self.bytes -= self.retained;
    }
}

impl Store<'_> {
    fn text(&self, id: Fingerprint) -> Result<&str, LoadError> {
        let bytes = self.bytes.get(&id).ok_or(LoadError::Unavailable { id })?;
        store::checked_text(id, bytes)
    }
}

impl ArtifactReader for Store<'_> {
    fn reserve_validation(
        &self,
        id: Fingerprint,
    ) -> Result<Option<Box<dyn store::ValidationReservation + '_>>, LoadError> {
        let text = self.text(id)?;
        let Some(count) = slots(text, self.frames) else {
            self.host.enter(self.frames + 1);
            return Err(LoadError::Unavailable { id });
        };
        let retained = count * SLOT + text.len() as u64 * 4;
        let bytes = retained * 4 + text.len() as u64 * 4;
        if !self.host.reserve(bytes) {
            return Err(LoadError::Unavailable { id });
        }
        Ok(Some(Box::new(Validation {
            host: self.host,
            bytes,
            retained,
        })))
    }

    fn get(&self, id: Fingerprint) -> Result<Artifact, LoadError> {
        store::decode(id, self.text(id)?)
    }

    fn manifest(&self, id: Fingerprint) -> Result<Manifest, LoadError> {
        store::decode_manifest(id, self.text(id)?)
    }
}
