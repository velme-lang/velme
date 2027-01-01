//! Stage 1 playground state (RFC 0008 §7, D-293, D-305). Release-authored, pure, locked goals turn the committed
//! state of a preview demo and one typed event into the next state and at most four local intents. The state Worker
//! is stateless: the host sends the committed state with every event and commits the reply only when it is `ok`.
//!
//! A `velme-state-table/1` release asset pins each demo's source, lock and artifacts. Loading the table runs the
//! validator over every event goal's closure once per Worker and caches the analysed program, so a step only runs the
//! scheduler. A step frame is a fence header, then the canonical state and payload, as little-endian u32 sections.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use velme_builtins::Value;
use velme_ir::Fingerprint;
use velme_runtime_core::embed::{self, Failure, Handle, Kind};
use velme_runtime_core::input::find_goal;
use velme_runtime_core::trace::OrderedValue;
use velme_sema::hir::{GoalId, Program, Type};

#[cfg(not(target_arch = "wasm32"))]
use crate::Project;
use crate::ZeroClock;
#[cfg(not(target_arch = "wasm32"))]
use crate::project::{Admitted, Working};

/// The state table format tag (D-305).
pub const FORMAT: &str = "velme-state-table/1";
/// The independent settings lane (D-327).
pub const SHELL_FORMAT: &str = "velme-shell-table/1";
/// Fuel for one state step, including the scheduler and membership walks (RFC 0008 §7).
pub const STEP_FUEL: u64 = 200_000;
/// Canonical next-state bytes a step may commit (RFC 0008 §7).
pub const MAX_STATE_BYTES: usize = 65_536;
/// Items any list of a committed state may hold (RFC 0008 §7).
pub const MAX_LIST_ITEMS: usize = 1_000;
/// Intents one step may return (RFC 0008 §7, D-305).
pub const MAX_INTENTS: usize = 4;
const MAX_TABLE_BYTES: usize = 1024 * 1024;
const MAX_PAYLOAD_BYTES: usize = 16 * 1024;
const MAX_HEADER_BYTES: usize = 1024;
const STEP_WORKING_BYTES: u64 = 32 * 1024 * 1024;
const STEP_FRAMES: usize = 128;
const INTENT_KINDS: [&str; 2] = ["focus", "scroll"];

/// A step refusal or a table the Worker will not load. Every code is safe to show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StateCode {
    /// The incoming state or the computed next state is not a valid state of the demo.
    InvalidState,
    /// The computed intents are not allowlisted for the demo.
    InvalidIntent,
    /// The step reached its fuel or memory bound.
    Fuel,
    /// A demo source, lock or artifact is not the pinned one, or a goal declares effects.
    NotPinned,
    /// The frame, fence, demo, kind or payload is not admissible.
    MalformedProtocol,
}

impl StateCode {
    /// The stable wire tag.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidState => "invalid_state",
            Self::InvalidIntent => "invalid_intent",
            Self::Fuel => "fuel",
            Self::NotPinned => "not_pinned",
            Self::MalformedProtocol => "malformed_protocol",
        }
    }
}

use StateCode::{Fuel, InvalidIntent, InvalidState, MalformedProtocol, NotPinned};

/// `velme-state-table/1`: the release's demos, read only from the verified deployment snapshot (D-305).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Table {
    /// [`FORMAT`].
    pub format: String,
    /// The release id (the runtime WASM SHA-256) this table was generated for.
    pub release: String,
    /// The demos in release order.
    pub demos: Vec<Demo>,
}

/// One release-authored demo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Demo {
    /// Stable demo id.
    pub id: String,
    /// The source file, relative to the directory of its lock.
    pub file: String,
    /// The pinned source text.
    pub source: String,
    /// The pinned lock text.
    pub lock: String,
    /// The pinned artifacts of the lock's entries for `file`.
    pub artifacts: Vec<Artifact>,
    /// BLAKE3 digests of the exact bytes above.
    pub pin: Pin,
    /// Record and goal signatures generated from sema at release; the Worker checks its own analysis equals them.
    pub schema: Schema,
    /// The state record type.
    pub state: String,
    /// The canonical initial state.
    pub initial: String,
    /// The host-authored event-to-goal table (S8).
    pub events: Vec<Event>,
    /// The local intents a step may return (S4).
    pub intents: Intents,
    /// The demo's committed-state caps.
    pub caps: Caps,
}

/// One pinned artifact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Artifact {
    /// The artifact address, the BLAKE3 digest of `text`.
    pub id: Fingerprint,
    /// The exact artifact file text.
    pub text: String,
}

/// The digests every loaded byte must match.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pin {
    /// BLAKE3 of the source.
    pub source: Fingerprint,
    /// BLAKE3 of the lock.
    pub lock: Fingerprint,
    /// The artifact addresses, sorted.
    pub artifacts: Vec<Fingerprint>,
}

/// Field lists as sema writes their types.
pub type Fields = Vec<(String, String)>;

/// Record and goal signatures of a demo source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Schema {
    /// Every record type of the source, by name.
    pub records: BTreeMap<String, Fields>,
    /// Every event goal's inputs and output, by name.
    pub goals: BTreeMap<String, Signature>,
}

/// A goal's inputs and output type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Signature {
    /// Inputs in order.
    pub inputs: Fields,
    /// The output type.
    pub output: String,
}

/// One typed event kind and the goal the host chose for it (S8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    /// The event kind.
    pub kind: String,
    /// The goal run for it.
    pub goal: String,
    /// The payload record type, or `None` for an event whose goal takes only the state (payload `{}`).
    pub payload: Option<String>,
    /// The payload record's fields, generated from sema.
    pub fields: Fields,
    /// When present, the only canonical payloads the host may send (a catalog). A shell event without one takes only a
    /// row selector (D-368).
    pub payloads: Option<Vec<String>>,
}

/// The intent allowlist of one demo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Intents {
    /// Allowed kinds, a subset of `focus` and `scroll`.
    pub kinds: Vec<String>,
    /// Allowed targets inside the demo's preview pane.
    pub targets: Vec<String>,
    /// At most [`MAX_INTENTS`].
    pub max_per_step: usize,
}

/// Committed-state caps, within [`MAX_STATE_BYTES`] and [`MAX_LIST_ITEMS`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Caps {
    /// Canonical state bytes.
    pub next_state_bytes: usize,
    /// Items in any list of the state.
    pub list_items: usize,
}

/// The committed result of one step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stepped {
    /// The canonical next state.
    pub next_state: String,
    /// The canonical intents.
    pub intents: String,
    /// Fuel the run meter charged for the step.
    pub fuel: u64,
}

struct Loaded {
    id: String,
    handle: Handle,
    program: Arc<Program>,
    state: Type,
    events: Vec<LoadedEvent>,
    intents: Intents,
    caps: Caps,
}

struct LoadedEvent {
    kind: String,
    goal: GoalId,
    slot: usize,
    payload: Option<Type>,
    payloads: Option<BTreeSet<String>>,
}

/// One state Worker's loaded demos: the analysed programs and validated registries are cached here, so a step never
/// parses, analyses or validates again (RFC 0008 §7, D-305).
pub struct StateAdapter {
    build: Box<str>,
    demos: Vec<Loaded>,
    shell: bool,
    fuel: u64,
}

impl std::fmt::Debug for StateAdapter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StateAdapter")
            .field("build", &self.build)
            .finish_non_exhaustive()
    }
}

/// A demo id (D-307): a lowercase ASCII letter, then at most 31 lowercase letters, digits or `-`, the grammar the
/// page's Stage 0 reducer accepts (`^[a-z][a-z0-9-]{0,31}$`), so a table demo never reaches a page that refuses it.
pub fn demo_id(id: &str) -> bool {
    let mut bytes = id.bytes();
    bytes.next().is_some_and(|first| first.is_ascii_lowercase())
        && id.len() <= 32
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

impl StateAdapter {
    /// Load every demo of a table generated for `build`. Any digest, effect or schema mismatch is `not_pinned`.
    pub fn new(build: &str, table: &[u8]) -> Result<Self, StateCode> {
        Self::load_table(build, table, FORMAT)
    }

    /// Load the independently pinned shell table with its stricter event and intent contract.
    pub fn shell(build: &str, table: &[u8]) -> Result<Self, StateCode> {
        Self::load_table(build, table, SHELL_FORMAT)
    }

    fn load_table(build: &str, table: &[u8], format: &str) -> Result<Self, StateCode> {
        if table.len() > MAX_TABLE_BYTES {
            return Err(MalformedProtocol);
        }
        let text = std::str::from_utf8(table).map_err(|_| MalformedProtocol)?;
        let table: Table =
            velme_ir::from_json_str(text, velme_ir::ReservedKeys::Reject).map_err(|_| MalformedProtocol)?;
        if table.format != format || table.release != build {
            return Err(MalformedProtocol);
        }
        let shell = format == SHELL_FORMAT;
        if shell {
            type Binding<'a> = (&'a str, &'a str, &'a str, &'a [(&'a str, &'a str, Option<usize>)]);
            // The host's closed binding, in table order: id, state type, initial record, then each event kind with its
            // goal and the size of its payload catalog. Only `select_row` has none: it takes a row selector (D-368).
            const BINDINGS: [Binding<'_>; 4] = [
                (
                    "settings",
                    "Settings",
                    r#"{"font":"monospace","size":"16","theme":"system"}"#,
                    &[
                        ("set_theme", "SetTheme", Some(3)),
                        ("set_font", "SetFont", Some(3)),
                        ("set_size", "SetSize", Some(4)),
                    ],
                ),
                (
                    "layout",
                    "Layout",
                    r#"{"split":55}"#,
                    &[("set_split", "SetSplit", Some(101))],
                ),
                (
                    "panel",
                    "Panel",
                    r#"{"selected":"Check"}"#,
                    &[("set_panel", "SelectPanel", Some(6))],
                ),
                (
                    "selection",
                    "Selection",
                    r#"{"row":""}"#,
                    &[("select_row", "SelectRow", None)],
                ),
            ];
            let bound = table.demos.len() == BINDINGS.len()
                && table
                    .demos
                    .iter()
                    .zip(BINDINGS)
                    .all(|(demo, (id, state, initial, events))| {
                        demo.id == id
                            && demo.state == state
                            && demo.initial == initial
                            && demo.intents.max_per_step == 0
                            && demo.intents.kinds.is_empty()
                            && demo.intents.targets.is_empty()
                            && demo.caps.next_state_bytes == 65_536
                            && demo.caps.list_items == 1_000
                            && demo
                                .events
                                .iter()
                                .map(|e| (e.kind.as_str(), e.goal.as_str(), e.payloads.as_ref().map(Vec::len)))
                                .eq(events.iter().map(|&(kind, goal, count)| (kind, goal, count)))
                            // A catalog lists every payload of its event. The one event without a catalog takes one text.
                            && demo.events.iter().all(|e| {
                                e.payload.as_deref() == Some("Change")
                                    && (e.payloads.is_some()
                                        || matches!(e.fields.as_slice(), [(name, ty)] if name == "value" && ty == "Text"))
                            })
                    });
            if !bound {
                return Err(NotPinned);
            }
        }
        let mut ids = BTreeSet::new();
        let mut demos = Vec::with_capacity(table.demos.len());
        for demo in &table.demos {
            if !demo_id(&demo.id) || !ids.insert(demo.id.as_str()) {
                return Err(MalformedProtocol);
            }
            demos.push(load(demo)?);
        }
        Ok(Self {
            build: build.into(),
            demos,
            shell,
            fuel: STEP_FUEL,
        })
    }

    /// Run one fenced step frame and return the reply frame. A frame whose fence can't be read has no reply.
    pub fn step_frame(&self, mut frame: &[u8]) -> Result<Vec<u8>, StateCode> {
        let header = section(&mut frame)?;
        let state = section(&mut frame)?;
        let payload = section(&mut frame)?;
        if !frame.is_empty() || header.len() > MAX_HEADER_BYTES {
            return Err(MalformedProtocol);
        }
        let header: StepHeader<'_> = serde_json::from_slice(header).map_err(|_| MalformedProtocol)?;
        for id in [
            header.instance,
            header.epoch,
            header.revision,
            header.event,
            header.generation,
        ] {
            decimal(id)?;
        }
        if header.release != &*self.build {
            return Err(MalformedProtocol);
        }
        // Event zero belongs only to startup (D-363).
        let warmup = self.shell && header.event == "0";
        let outcome = self.run(header.demo, header.kind, state, payload, warmup);
        let reply = Reply {
            release: header.release,
            instance: header.instance,
            epoch: header.epoch,
            revision: header.revision,
            event: header.event,
            generation: header.generation,
            record: self.shell.then_some(header.demo),
            status: if outcome.is_ok() { "ok" } else { "refused" },
            code: outcome.as_ref().err().map(|code| code.as_str()),
        };
        let reply = serde_json::to_vec(&reply).map_err(|_| MalformedProtocol)?;
        let mut bytes = Vec::new();
        push(&mut bytes, &reply)?;
        if let Ok(stepped) = outcome {
            push(&mut bytes, stepped.next_state.as_bytes())?;
            push(&mut bytes, stepped.intents.as_bytes())?;
        }
        Ok(bytes)
    }

    /// Run `kind` of `demo` on the canonical `state` and `payload`, validating the next state and intents together (S7).
    pub fn step(&self, demo: &str, kind: &str, state: &[u8], payload: &[u8]) -> Result<Stepped, StateCode> {
        self.run(demo, kind, state, payload, false)
    }

    fn run(&self, demo: &str, kind: &str, state: &[u8], payload: &[u8], warmup: bool) -> Result<Stepped, StateCode> {
        let demo = self.demos.iter().find(|d| d.id == demo).ok_or(MalformedProtocol)?;
        let event = demo.events.iter().find(|e| e.kind == kind).ok_or(MalformedProtocol)?;
        if state.len() > demo.caps.next_state_bytes {
            return Err(InvalidState);
        }
        let state = demo.decode(state, &demo.state, &demo.caps).ok_or(InvalidState)?;
        if payload.len() > MAX_PAYLOAD_BYTES {
            return Err(MalformedProtocol);
        }
        let mut inputs = vec![state];
        match &event.payload {
            Some(ty) => {
                let admitted = match &event.payloads {
                    Some(allowed) => allowed.contains(std::str::from_utf8(payload).unwrap_or_default()),
                    None => !self.shell || row_selector(payload) || (warmup && payload == br#"{"value":""}"#),
                };
                if !admitted {
                    return Err(MalformedProtocol);
                }
                let caps = Caps {
                    next_state_bytes: MAX_PAYLOAD_BYTES,
                    list_items: demo.caps.list_items,
                };
                inputs.push(demo.decode(payload, ty, &caps).ok_or(MalformedProtocol)?);
            }
            None if payload == b"{}" => {}
            None => return Err(MalformedProtocol),
        }
        let goal = demo.program.goals.get(event.goal.0).ok_or(NotPinned)?;
        let fields = goal.params.iter().map(|p| p.name.clone()).zip(inputs).collect();
        let frame = serde_json::to_vec(&OrderedValue(&Value::record("", fields))).map_err(|_| InvalidState)?;
        let done = demo
            .handle
            .call(event.slot, &frame, &[("max_run_fuel", &self.fuel.to_string())])
            .map_err(|failure| refusal(failure, InvalidState))?;
        let Some(Value::Record(step)) = done.execution.result() else {
            return Err(InvalidState);
        };
        let (Some(next), Some(Value::List(intents))) = (step.get("state"), step.get("intents")) else {
            return Err(InvalidState);
        };
        if !within(next, demo.caps.list_items) {
            return Err(InvalidState);
        }
        let next_state = velme_ir::encode_canonical(next, demo.caps.next_state_bytes)
            .map_err(|_| InvalidState)?
            .text;
        if next_state.len() > demo.caps.next_state_bytes {
            return Err(InvalidState);
        }
        if intents.len() > demo.intents.max_per_step {
            return Err(InvalidIntent);
        }
        for intent in intents.iter() {
            let Value::Record(intent) = intent else {
                return Err(InvalidIntent);
            };
            let allowed = |field: &str, list: &[String]| match intent.get(field) {
                Some(Value::Text(text)) => list.iter().any(|item| **item == **text),
                _ => false,
            };
            if !allowed("kind", &demo.intents.kinds) || !allowed("target", &demo.intents.targets) {
                return Err(InvalidIntent);
            }
        }
        let intents = velme_ir::encode_canonical(&Value::List(intents.clone()), MAX_PAYLOAD_BYTES)
            .map_err(|_| InvalidIntent)?
            .text;
        Ok(Stepped {
            next_state,
            intents,
            fuel: done.execution.total_fuel(),
        })
    }

    /// The demo ids in table order.
    pub fn demos(&self) -> impl Iterator<Item = &str> {
        self.demos.iter().map(|demo| demo.id.as_str())
    }
}

impl Loaded {
    /// Decode canonical bytes of `ty` within `caps`; anything else, including a non-canonical encoding, is refused.
    fn decode(&self, bytes: &[u8], ty: &Type, caps: &Caps) -> Option<Value> {
        let text = std::str::from_utf8(bytes).ok()?;
        let json: serde_json::Value =
            velme_ir::from_json_str(text, velme_ir::ReservedKeys::for_language(self.program.version())).ok()?;
        let value = velme_ir::decode_value(&json, ty, &self.program).ok()?;
        let canonical = velme_ir::encode_canonical(&value, caps.next_state_bytes).ok()?;
        (canonical.text == text && within(&value, caps.list_items)).then_some(value)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StepHeader<'a> {
    release: &'a str,
    instance: &'a str,
    epoch: &'a str,
    revision: &'a str,
    event: &'a str,
    generation: &'a str,
    demo: &'a str,
    kind: &'a str,
}

#[derive(Serialize)]
struct Reply<'a> {
    release: &'a str,
    instance: &'a str,
    epoch: &'a str,
    revision: &'a str,
    event: &'a str,
    generation: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    record: Option<&'a str>,
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<&'static str>,
}

// P7p4a review finding 7: the fence ids and the section framing are the Worker frame's own rules (fence.rs), so a
// later change to either reaches the state step too.
fn decimal(text: &str) -> Result<u64, StateCode> {
    crate::fence::canonical_u64(text).ok_or(MalformedProtocol)
}

/// Whether `payload` is the canonical `{"value":"s<decimal u64>"}`, the only shell input without a catalog (D-368).
fn row_selector(payload: &[u8]) -> bool {
    std::str::from_utf8(payload)
        .ok()
        .and_then(|text| text.strip_prefix(r#"{"value":"s"#)?.strip_suffix(r#""}"#))
        .is_some_and(|id| decimal(id).is_ok())
}

fn section<'a>(frame: &mut &'a [u8]) -> Result<&'a [u8], StateCode> {
    crate::fence::section(frame).map_err(|_| MalformedProtocol)
}

fn push(bytes: &mut Vec<u8>, field: &[u8]) -> Result<(), StateCode> {
    let len = u32::try_from(field.len()).map_err(|_| MalformedProtocol)?;
    bytes.extend(len.to_le_bytes());
    bytes.extend_from_slice(field);
    Ok(())
}

/// Every list of `value` holds at most `items` (and [`MAX_LIST_ITEMS`]) items.
fn within(value: &Value, items: usize) -> bool {
    match value {
        Value::List(list) => list.len() <= items.min(MAX_LIST_ITEMS) && list.iter().all(|item| within(item, items)),
        Value::Record(record) => record.fields.iter().all(|(_, field)| within(field, items)),
        Value::Number(_) | Value::Text(_) | Value::Boolean(_) => true,
        Value::Date(_) | Value::Nothing | Value::Map(_) | Value::Entry(_) => false,
    }
}

/// Stage 1 state and payloads hold records, lists, Text, Number and Boolean only (RFC 0008 §7).
fn plain(program: &Program, ty: &Type) -> bool {
    match ty {
        Type::Number | Type::Text | Type::Boolean => true,
        Type::List(item) => plain(program, item),
        Type::Record(id) => program
            .types
            .get(id.0)
            .is_some_and(|record| record.fields.iter().all(|field| plain(program, &field.ty))),
        _ => false,
    }
}

fn fields(program: &Program, ty: &Type) -> Option<Fields> {
    let Type::Record(id) = ty else { return None };
    let record = program.types.get(id.0)?;
    Some(
        record
            .fields
            .iter()
            .map(|field| (field.name.clone(), program.type_name(&field.ty)))
            .collect(),
    )
}

/// The record and event goal signatures sema gives `program` (D-305): what the table records and the Worker checks.
pub fn schema<'a>(program: &Program, goals: impl IntoIterator<Item = &'a str>) -> Option<Schema> {
    let records = program
        .types
        .iter()
        .map(|record| {
            let fields = record
                .fields
                .iter()
                .map(|field| (field.name.clone(), program.type_name(&field.ty)))
                .collect();
            (record.name.clone(), fields)
        })
        .collect();
    let mut signatures = BTreeMap::new();
    for name in goals {
        let goal = program.goals.get(find_goal(program, name).ok()?.0)?;
        let inputs = goal
            .params
            .iter()
            .map(|param| (param.name.clone(), program.type_name(&param.ty)))
            .collect();
        signatures.insert(
            name.to_owned(),
            Signature {
                inputs,
                output: program.type_name(&goal.output),
            },
        );
    }
    Some(Schema {
        records,
        goals: signatures,
    })
}

fn record_type(program: &Program, name: &str) -> Option<Type> {
    let id = program.types.iter().position(|record| record.name == name)?;
    Some(Type::Record(velme_sema::hir::TypeId(id)))
}

fn refusal(failure: Failure, fallback: StateCode) -> StateCode {
    if failure.kind == Kind::Limit { Fuel } else { fallback }
}

fn load(demo: &Demo) -> Result<Loaded, StateCode> {
    load_with_limits(
        demo,
        &[
            ("live_bytes", &STEP_WORKING_BYTES.to_string()),
            ("frames", &STEP_FRAMES.to_string()),
            ("max_run_fuel", &STEP_FUEL.to_string()),
        ],
    )
}

fn load_with_limits(demo: &Demo, limits: &[(&str, &str)]) -> Result<Loaded, StateCode> {
    let mut pinned: Vec<Fingerprint> = demo.artifacts.iter().map(|artifact| artifact.id).collect();
    pinned.sort_unstable();
    if Fingerprint::of_bytes(demo.source.as_bytes()) != demo.pin.source
        || Fingerprint::of_bytes(demo.lock.as_bytes()) != demo.pin.lock
        || pinned != demo.pin.artifacts
        || demo
            .artifacts
            .iter()
            .any(|artifact| Fingerprint::of_bytes(artifact.text.as_bytes()) != artifact.id)
    {
        return Err(NotPinned);
    }
    if demo.intents.max_per_step > MAX_INTENTS
        || demo
            .intents
            .kinds
            .iter()
            .any(|kind| !INTENT_KINDS.contains(&kind.as_str()))
        || demo.caps.next_state_bytes > MAX_STATE_BYTES
        || demo.caps.list_items > MAX_LIST_ITEMS
    {
        return Err(MalformedProtocol);
    }
    let artifacts = demo
        .artifacts
        .iter()
        .map(|a| (a.id, a.text.as_bytes()))
        .collect::<Vec<_>>();
    if !velme_runtime_core::memory::valid_source_path(&demo.file) {
        return Err(MalformedProtocol);
    }
    let snapshot = embed::Snapshot {
        path: &demo.file,
        source: demo.source.as_bytes(),
        config: None,
        lock: demo.lock.as_bytes(),
        artifacts: &artifacts,
    };
    let mut roots = Vec::new();
    let mut kinds = BTreeSet::new();
    let mut policy = Vec::new();
    for event in &demo.events {
        if !kinds.insert(event.kind.as_str()) {
            return Err(MalformedProtocol);
        }
        if !roots.contains(&event.goal.as_str()) {
            roots.push(event.goal.as_str());
        }
        policy.push(embed::Event {
            kind: &event.kind,
            goal: &event.goal,
            state: &demo.state,
            payload: event.payload.as_deref(),
        });
    }
    let handle = embed::load_with_clock(snapshot, &roots, &policy, limits, Arc::new(ZeroClock)).map_err(|failure| {
        if failure.kind == Kind::Limit
            || (failure.reason == Some(embed::HostReason::MalformedFrame)
                && !matches!(failure.detail.as_deref(), Some(embed::BindingDetail::Event(..))))
        {
            MalformedProtocol
        } else {
            NotPinned
        }
    })?;
    let admitted = handle.program().map_err(|_| NotPinned)?;
    let program = admitted.as_ref();
    let state = record_type(program, &demo.state)
        .filter(|ty| plain(program, ty))
        .ok_or(NotPinned)?;
    let goals = demo.events.iter().map(|event| event.goal.as_str());
    if schema(program, goals).as_ref() != Some(&demo.schema) {
        return Err(NotPinned);
    }
    // Shared admission checked the Step and Intent shapes and the payload type name.
    let mut events = Vec::with_capacity(demo.events.len());
    for event in &demo.events {
        let id = find_goal(program, &event.goal).map_err(|_| NotPinned)?;
        let goal = program.goals.get(id.0).ok_or(NotPinned)?;
        let payload = match goal.params.as_slice() {
            [first] if first.ty == state => None,
            [first, second] if first.ty == state && plain(program, &second.ty) => Some(second.ty.clone()),
            _ => return Err(NotPinned),
        };
        let payload_fields = match &payload {
            Some(ty) => fields(program, ty).ok_or(NotPinned)?,
            None => Vec::new(),
        };
        if payload_fields != event.fields {
            return Err(NotPinned);
        }
        let slot = handle.event_slot(&event.kind).map_err(|_| NotPinned)?;
        let payloads = event
            .payloads
            .as_ref()
            .map(|payloads| payloads.iter().cloned().collect());
        events.push(LoadedEvent {
            kind: event.kind.clone(),
            goal: id,
            slot,
            payload,
            payloads,
        });
    }
    let loaded = Loaded {
        id: demo.id.clone(),
        handle,
        program: admitted,
        state,
        events,
        intents: demo.intents.clone(),
        caps: demo.caps.clone(),
    };
    // Every allowed payload and the initial state are admissible inputs.
    let initial = loaded.decode(demo.initial.as_bytes(), &loaded.state, &loaded.caps);
    let payloads_ok = loaded.events.iter().all(|event| {
        event.payloads.iter().flatten().all(|payload| {
            event.payload.as_ref().is_some_and(|ty| {
                let caps = Caps {
                    next_state_bytes: MAX_PAYLOAD_BYTES,
                    list_items: loaded.caps.list_items,
                };
                loaded.decode(payload.as_bytes(), ty, &caps).is_some()
            })
        })
    });
    if initial.is_none() || !payloads_ok {
        return Err(NotPinned);
    }
    Ok(loaded)
}

/// The state-only export of the release runtime (D-305): the role-fixed state Worker entry reaches nothing else.
#[cfg(target_arch = "wasm32")]
mod wasm {
    use super::StateAdapter;
    use wasm_bindgen::prelude::*;

    /// One state Worker's pinned demos.
    #[wasm_bindgen]
    pub struct StateWorker(StateAdapter);

    #[wasm_bindgen]
    impl StateWorker {
        /// Load the verified state table for this release; any refusal is a safe code.
        #[wasm_bindgen(constructor)]
        pub fn new(build: &str, table: &[u8]) -> Result<StateWorker, String> {
            StateAdapter::new(build, table)
                .map(StateWorker)
                .map_err(|code| code.as_str().to_owned())
        }

        /// The fixed shell entry accepts only a shell table (D-327).
        pub fn shell(build: &str, table: &[u8]) -> Result<StateWorker, String> {
            StateAdapter::shell(build, table)
                .map(StateWorker)
                .map_err(|code| code.as_str().to_owned())
        }

        /// Run one fenced step frame and return its reply frame.
        pub fn step(&self, frame: &[u8]) -> Result<Vec<u8>, String> {
            self.0.step_frame(frame).map_err(|code| code.as_str().to_owned())
        }
    }
}

/// The checked-in state pin the release generates the table from (`tests/browser/state.json`, D-305).
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinFile {
    /// The demo project directory, holding `velme.lock` and `.velme/artifacts`.
    pub dir: String,
    /// The demos in release order.
    pub demos: Vec<PinDemo>,
    /// SHA-256 of every pinned file by repository path, which the release checks against the tree and the table.
    pub sha256: BTreeMap<String, String>,
}

/// One demo of the state pin.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinDemo {
    /// Stable demo id.
    pub id: String,
    /// The source file in [`PinFile::dir`].
    pub file: String,
    /// The state record type.
    pub state: String,
    /// The initial state as JSON.
    pub initial: serde_json::Value,
    /// The event-to-goal table.
    pub events: Vec<PinEvent>,
    /// The intent allowlist.
    pub intents: Intents,
    /// The committed-state caps.
    pub caps: Caps,
}

/// One event kind of the state pin.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinEvent {
    /// The event kind.
    pub kind: String,
    /// The goal run for it.
    pub goal: String,
    /// The only payloads the host may send, if restricted.
    #[serde(default)]
    pub payloads: Option<Vec<serde_json::Value>>,
}

/// Generate the canonical `velme-state-table/1` bytes for `release` from the state pin, reading repository files
/// through `read`. Field lists and payload types come from sema, never from the pin, and the result is loaded as the
/// Worker would load it, so an effectful goal, an unpinned artifact or an invalid initial state fails here first.
#[cfg(not(target_arch = "wasm32"))]
pub fn generate(release: &str, pin: &[u8], read: &dyn Fn(&str) -> Option<Vec<u8>>) -> Result<Vec<u8>, String> {
    generate_table(release, pin, read, FORMAT)
}

/// Generate and revalidate the independently pinned shell table.
#[cfg(not(target_arch = "wasm32"))]
pub fn generate_shell(release: &str, pin: &[u8], read: &dyn Fn(&str) -> Option<Vec<u8>>) -> Result<Vec<u8>, String> {
    generate_table(release, pin, read, SHELL_FORMAT)
}

#[cfg(not(target_arch = "wasm32"))]
fn generate_table(
    release: &str,
    pin: &[u8],
    read: &dyn Fn(&str) -> Option<Vec<u8>>,
    format: &str,
) -> Result<Vec<u8>, String> {
    let text = std::str::from_utf8(pin).map_err(|e| e.to_string())?;
    let pin: PinFile = velme_ir::from_json_str(text, velme_ir::ReservedKeys::Reject).map_err(|e| e.to_string())?;
    let text = |path: &str| {
        read(path)
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .ok_or_else(|| format!("unreadable {path}"))
    };
    let lock = text(&format!("{}/{}", pin.dir, velme_runtime_core::lock::LOCK_FILE))?;
    let entries = velme_runtime_core::lock::Lock::parse(&lock)
        .map_err(|_| "invalid state lock".to_owned())?
        .entries;
    let mut demos = Vec::new();
    for spec in &pin.demos {
        let source = text(&format!("{}/{}", pin.dir, spec.file))?;
        let mut artifacts = Vec::new();
        for entry in entries.entries().iter().filter(|entry| entry.file == spec.file) {
            let name = entry.artifact.to_string().replace(':', "-");
            let text = text(&format!("{}/.velme/artifacts/{name}.json", pin.dir))?;
            artifacts.push(Artifact {
                id: entry.artifact,
                text,
            });
        }
        artifacts.sort_by_key(|artifact| artifact.id);
        let project = Project {
            path: spec.file.as_bytes(),
            source: source.as_bytes(),
            config: None,
            lock: None,
            artifacts: &[],
        };
        let prepared = Admitted::new(project, None, Working::default(), 0)
            .map_err(|tag| tag.as_str().to_owned())?
            .prepare(false);
        let program = prepared
            .program
            .as_ref()
            .ok_or_else(|| format!("{}: invalid source", spec.id))?;
        let canonical = |json: &serde_json::Value, name: &str| -> Result<String, String> {
            let ty = record_type(program, name).ok_or_else(|| format!("{}: no record {name}", spec.id))?;
            let value = velme_ir::decode_value(json, &ty, program).map_err(|_| format!("{}: not a {name}", spec.id))?;
            velme_ir::encode_canonical(&value, MAX_STATE_BYTES)
                .map(|c| c.text)
                .map_err(|_| format!("{}: {name} too large", spec.id))
        };
        let mut events = Vec::new();
        for event in &spec.events {
            let id = find_goal(program, &event.goal).map_err(|_| format!("{}: no goal {}", spec.id, event.goal))?;
            let goal = program.goals.get(id.0).ok_or("goal")?;
            let payload_ty = goal.params.get(1).map(|param| param.ty.clone());
            let payload = payload_ty.as_ref().map(|ty| program.type_name(ty));
            let fields = match &payload_ty {
                Some(ty) => fields(program, ty).ok_or_else(|| format!("{}: payload is not a record", event.goal))?,
                None => Vec::new(),
            };
            let payloads = match (&event.payloads, &payload) {
                (Some(list), Some(name)) => Some(
                    list.iter()
                        .map(|json| canonical(json, name))
                        .collect::<Result<_, _>>()?,
                ),
                (None, _) => None,
                (Some(_), None) => return Err(format!("{}: payloads without a payload type", event.goal)),
            };
            events.push(Event {
                kind: event.kind.clone(),
                goal: event.goal.clone(),
                payload,
                fields,
                payloads,
            });
        }
        let schema = schema(program, spec.events.iter().map(|event| event.goal.as_str())).ok_or("schema")?;
        let initial = canonical(&spec.initial, &spec.state)?;
        let mut ids: Vec<Fingerprint> = artifacts.iter().map(|artifact| artifact.id).collect();
        ids.sort_unstable();
        demos.push(Demo {
            id: spec.id.clone(),
            file: spec.file.clone(),
            pin: Pin {
                source: Fingerprint::of_bytes(source.as_bytes()),
                lock: Fingerprint::of_bytes(lock.as_bytes()),
                artifacts: ids,
            },
            source,
            lock: lock.clone(),
            artifacts,
            schema,
            state: spec.state.clone(),
            initial,
            events,
            intents: spec.intents.clone(),
            caps: spec.caps.clone(),
        });
    }
    let table = Table {
        format: format.to_owned(),
        release: release.to_owned(),
        demos,
    };
    let bytes = velme_ir::to_canonical_string(&table)
        .map_err(|e| e.to_string())?
        .into_bytes();
    StateAdapter::load_table(release, &bytes, format)
        .map_err(|code| format!("the generated table is refused: {}", code.as_str()))?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    const RELEASE: &str = "0123";

    fn repo(path: &str) -> Option<Vec<u8>> {
        std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(path)).ok()
    }

    fn table() -> Vec<u8> {
        let pin = repo("tests/browser/state.json").expect("state pin");
        generate(RELEASE, &pin, &repo).expect("table")
    }

    fn adapter() -> StateAdapter {
        StateAdapter::new(RELEASE, &table()).expect("demos load")
    }

    fn edit(change: impl FnOnce(&mut Table)) -> Vec<u8> {
        let mut table: Table = velme_ir::from_json_str(
            std::str::from_utf8(&table()).expect("UTF-8"),
            velme_ir::ReservedKeys::Reject,
        )
        .expect("table");
        change(&mut table);
        velme_ir::to_canonical_string(&table).expect("table").into_bytes()
    }

    fn frame(header: &str, state: &[u8], payload: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for field in [header.as_bytes(), state, payload] {
            push(&mut bytes, field).expect("section");
        }
        bytes
    }

    fn header(release: &str, generation: &str, kind: &str) -> String {
        format!(
            r#"{{"release":"{release}","instance":"1","epoch":"2","revision":"3","event":"4","generation":"{generation}","demo":"cart","kind":"{kind}"}}"#
        )
    }

    const TEA: &[u8] = br#"{"name":"Green tea","price":4.5,"sku":"green-tea"}"#;
    const EMPTY: &[u8] = br#"{"lines":[],"selected":"","total":0}"#;

    #[test]
    fn ac_emb_05_payload_free_step_wire_bytes() {
        let header = br#"{"release":"0123","instance":"1","epoch":"2","revision":"3","event":"4","generation":"9","demo":"form","kind":"reset"}"#;
        let state = br#"{"errors":[],"fields":[]}"#;
        let mut request = b"\x76\0\0\0".to_vec();
        request.extend(header);
        request.extend(b"\x19\0\0\0");
        request.extend(state);
        request.extend(b"\x02\0\0\0{}");
        let mut expected = b"\x67\0\0\0".to_vec();
        expected.extend(br#"{"release":"0123","instance":"1","epoch":"2","revision":"3","event":"4","generation":"9","status":"ok"}"#);
        expected.extend(b"\x19\0\0\0");
        expected.extend(state);
        expected.extend(b"\x02\0\0\0[]");
        assert_eq!(adapter().step_frame(&request), Ok(expected));
    }

    #[test]
    fn p9_gate_r6_cart_event_signature_vs_malformed_frame() {
        fn add(cart: &mut Demo) -> &mut Event {
            cart.events.iter_mut().find(|e| e.kind == "add").unwrap()
        }
        let reject = |change: fn(&mut Demo)| {
            let bytes = edit(|t| change(t.demos.iter_mut().find(|d| d.id == "cart").unwrap()));
            StateAdapter::new(RELEASE, &bytes).expect_err("reject changed table")
        };
        let missing = reject(|cart| {
            assert_eq!(add(cart).payload.as_deref(), Some("AddEvent"));
            add(cart).payload = None;
        });
        assert_eq!(missing, NotPinned);
        assert_eq!(reject(|cart| add(cart).payload = Some("RemoveEvent".into())), NotPinned);
        assert_eq!(reject(|cart| cart.state = "AddEvent".into()), NotPinned);
        assert_eq!(
            reject(|cart| cart.events.push(cart.events[0].clone())),
            MalformedProtocol
        );
        assert_eq!(reject(|cart| cart.events.clear()), MalformedProtocol);
        assert_eq!(adapter().step_frame(&[0, 0, 0]), Err(MalformedProtocol));
    }

    #[test]
    fn p9c2_r1_malformed_project_path() {
        let mut parsed: Table = serde_json::from_slice(&table()).unwrap();
        parsed.demos[0].file = "cart.txt".to_owned();
        assert_eq!(load(&parsed.demos[0]).err(), Some(MalformedProtocol));
    }

    #[test]
    fn ac_emb_03_escaped_policy_names() {
        // Same cart policy as the Node and browser probes, passed directly to core.
        let parsed: Table = serde_json::from_slice(&table()).unwrap();
        let demo = parsed.demos.iter().find(|d| d.id == "cart").unwrap();
        let artifacts = demo
            .artifacts
            .iter()
            .map(|a| (a.id, a.text.as_bytes()))
            .collect::<Vec<_>>();
        let snapshot = embed::Snapshot {
            path: &demo.file,
            source: demo.source.as_bytes(),
            config: None,
            lock: demo.lock.as_bytes(),
            artifacts: &artifacts,
        };
        let event = embed::Event {
            kind: "add \"x\"",
            goal: "CartAdd",
            state: "CartState",
            payload: Some("AddEvent"),
        };
        let handle = embed::load(snapshot, &[event.goal], &[event], &[]).unwrap();
        assert_eq!(handle.event_slot(event.kind).unwrap(), 0);
        let failure = embed::load(snapshot, &["Mi\"ss"], &[], &[]).err().unwrap();
        assert_eq!(failure.diagnostics[0].code, velme_diagnostics::Code::GoalNotFound);
    }

    #[test]
    fn ac_emb_05_oversized_demo_is_malformed_at_load() {
        let parsed: Table = serde_json::from_slice(&table()).unwrap();
        let mut demo = parsed.demos[0].clone();
        demo.file = "a/".repeat(40) + "x.velme";
        assert_eq!(load(&demo).err(), Some(MalformedProtocol));
        demo.file = "a".repeat(1024) + ".velme";
        assert_eq!(load(&demo).err(), Some(MalformedProtocol));
        demo.file.clone_from(&parsed.demos[0].file);
        demo.source = " ".repeat(256 * 1024 + 1);
        demo.pin.source = Fingerprint::of_bytes(demo.source.as_bytes());
        assert_eq!(load(&demo).err(), Some(MalformedProtocol));
    }

    #[test]
    fn ac_emb_05_invocation_stops_and_retained_output_publish_nothing() {
        let parsed: Table = serde_json::from_slice(&table()).expect("table");
        let demo = parsed.demos.iter().find(|d| d.id == "cart").expect("cart");
        for key in ["max_fuel", "max_memory", "max_run_output_bytes"] {
            let mut adapter = adapter();
            adapter.demos = vec![load_with_limits(demo, &[(key, "1")]).expect("cart")];
            assert_eq!(adapter.step("cart", "add", EMPTY, TEA), Err(Fuel), "{key}");
        }
    }

    #[test]
    fn ac_emb_05_resource_failures_without_stop_flags() {
        use velme_diagnostics::{Code, Diagnostic};
        for code in [
            Code::BudgetExceeded,
            Code::MemoryLimitExceeded,
            Code::CallLimitExceeded,
            Code::SizeLimitExceeded,
            Code::NestingTooDeep,
            Code::RunLimitExceeded,
            Code::Timeout,
        ] {
            let failure = Diagnostic::new(code, Default::default(), "limit").into();
            assert_eq!(refusal(failure, InvalidState), Fuel, "{code:?}");
        }
        for reason in [embed::HostReason::Deadline, embed::HostReason::ResourceLimit] {
            let failure = Failure {
                trust: embed::FailureTrust::Call(Box::default()),
                identities: None,
                detail: None,
                kind: Kind::Limit,
                reason: Some(reason),
                diagnostics: Vec::new(),
                execution: None,
            };
            assert_eq!(refusal(failure, InvalidState), Fuel, "{reason:?}");
        }
        let mut adapter = adapter();
        adapter.fuel = 1;
        let reply = adapter
            .step_frame(&frame(&header(RELEASE, "9", "add"), EMPTY, TEA))
            .expect("reply");
        let mut rest = reply.as_slice();
        assert_eq!(section(&mut rest), Ok(&br#"{"release":"0123","instance":"1","epoch":"2","revision":"3","event":"4","generation":"9","status":"refused","code":"fuel"}"#[..]));
        assert!(rest.is_empty());
    }

    #[test]
    fn arch_f7_demo_ids_outside_the_stage0_grammar_are_refused() {
        for id in ["cart", "a", "todo-list-2", &format!("a{}", "b".repeat(31))] {
            assert!(demo_id(id), "{id}");
        }
        for id in [
            "",
            "Cart2",
            "todo_list",
            "2cart",
            "-cart",
            "cart.x",
            "é",
            &format!("a{}", "b".repeat(32)),
        ] {
            assert!(!demo_id(id), "{id}");
            let bytes = edit(|table| table.demos[0].id = id.to_owned());
            assert_eq!(
                StateAdapter::new(RELEASE, &bytes).err(),
                Some(MalformedProtocol),
                "{id}"
            );
        }
    }

    #[test]
    fn arch_f4_the_cart_total_is_the_sum_the_goals_keep() {
        let adapter = adapter();
        let mut state = String::from_utf8(EMPTY.to_vec()).expect("UTF-8");
        let mug = br#"{"name":"Mug","price":12,"sku":"mug"}"#;
        for payload in [TEA, TEA, &mug[..]] {
            state = adapter
                .step("cart", "add", state.as_bytes(), payload)
                .expect("add")
                .next_state;
        }
        assert!(state.ends_with(r#""total":21}"#), "{state}");
        state = adapter
            .step("cart", "remove", state.as_bytes(), br#"{"sku":"green-tea"}"#)
            .expect("remove")
            .next_state;
        assert!(state.ends_with(r#""total":16.5}"#), "{state}");
        let selected = adapter
            .step("cart", "select", state.as_bytes(), br#"{"selected":"s1"}"#)
            .expect("select");
        assert!(
            selected.next_state.ends_with(r#""selected":"s1","total":16.5}"#),
            "{}",
            selected.next_state
        );
    }

    #[test]
    fn ac_emb_09_stage_one_projection_bytes() {
        let bytes = table();
        let table: Table = velme_ir::from_json_str(
            std::str::from_utf8(&bytes).expect("UTF-8"),
            velme_ir::ReservedKeys::Reject,
        )
        .expect("table");
        let schemas = table
            .demos
            .iter()
            .map(|demo| (&demo.id, &demo.schema))
            .collect::<Vec<_>>();
        let projected = velme_ir::to_canonical_string(&schemas).expect("Stage 1 projection");
        assert_eq!(
            velme_ir::Fingerprint::of_bytes(projected.as_bytes()).hex(),
            "8b9f6905d258e28a50d96d66a68e11c3e34e5a61017d7f8e6bc17d9bfa36d9b4"
        );
    }

    #[test]
    fn p7p4a_table_is_canonical_and_generated_from_sema() {
        let bytes = table();
        let table: Table = velme_ir::from_json_str(
            std::str::from_utf8(&bytes).expect("UTF-8"),
            velme_ir::ReservedKeys::Reject,
        )
        .expect("table");
        assert_eq!(
            velme_ir::to_canonical_string(&table).expect("table").into_bytes(),
            bytes
        );
        let cart = &table.demos[0];
        assert_eq!(cart.id, "cart");
        let add = cart.events.iter().find(|event| event.kind == "add").expect("add");
        assert_eq!(add.payload.as_deref(), Some("AddEvent"));
        assert_eq!(add.fields, cart.schema.records["AddEvent"]);
        assert_eq!(cart.initial, std::str::from_utf8(EMPTY).expect("UTF-8"));
        let form = &table.demos[1];
        let reset = form.events.iter().find(|event| event.kind == "reset").expect("reset");
        assert_eq!((reset.payload.as_deref(), reset.fields.len()), (None, 0));
        // A field list copied by hand that no longer matches sema is refused.
        let changed = edit(|table| table.demos[0].events[0].fields.reverse());
        assert_eq!(StateAdapter::new(RELEASE, &changed).err(), Some(NotPinned));
        let changed = edit(|table| {
            table.demos[0]
                .schema
                .records
                .get_mut("Line")
                .expect("Line")
                .pop()
                .map(drop)
                .expect("field")
        });
        assert_eq!(StateAdapter::new(RELEASE, &changed).err(), Some(NotPinned));
    }

    #[test]
    fn p7p4a_step_commits_next_state_and_intents_together() {
        let adapter = adapter();
        let stepped = adapter.step("cart", "add", EMPTY, TEA).expect("add");
        assert_eq!(
            stepped.next_state,
            r#"{"lines":[{"name":"Green tea","price":4.5,"quantity":1,"sku":"green-tea"}],"selected":"","total":4.5}"#
        );
        assert_eq!(stepped.intents, r#"[{"kind":"scroll","target":"cart.lines"}]"#);
        assert!(stepped.fuel > 0 && stepped.fuel <= STEP_FUEL);
        // Stateless: the same input gives the same bytes.
        assert_eq!(adapter.step("cart", "add", EMPTY, TEA), Ok(stepped.clone()));
        let removed = adapter
            .step(
                "cart",
                "remove",
                stepped.next_state.as_bytes(),
                br#"{"sku":"green-tea"}"#,
            )
            .expect("remove");
        assert_eq!(removed.next_state, std::str::from_utf8(EMPTY).expect("UTF-8"));
        assert_eq!(removed.intents, r#"[{"kind":"focus","target":"cart.lines"}]"#);
        let reset = adapter
            .step(
                "form",
                "reset",
                br#"{"errors":[],"fields":[{"name":"name","value":"Ann"}]}"#,
                b"{}",
            )
            .expect("reset");
        assert_eq!(
            reset.next_state,
            r#"{"errors":[],"fields":[{"name":"name","value":""}]}"#
        );
    }

    #[test]
    fn p7p4a_refuses_invalid_state_payload_and_unknown_events() {
        let adapter = adapter();
        for state in [
            &br#"{"selected":"","lines":[],"total":0}"#[..],
            br#"{"lines":[],"selected":"","total":0,"x":1}"#,
            br#"{"lines":[],"selected":1,"total":0}"#,
            br#"{"lines":[],"selected":"","selected":"","total":0}"#,
            br#"{"lines":[],"selected":"","total":"0"}"#,
            // arch F4: the cart keeps its own total, so a state without one is not a CartState.
            br#"{"lines":[],"selected":""}"#,
            b"not json",
        ] {
            assert_eq!(adapter.step("cart", "add", state, TEA), Err(InvalidState));
        }
        // A state over the demo's list cap is refused before it runs.
        let line = r#"{"name":"n","price":1,"quantity":1,"sku":"s"}"#;
        let full = format!(r#"{{"lines":[{}],"selected":"","total":21}}"#, vec![line; 21].join(","));
        assert_eq!(
            adapter.step("cart", "remove", full.as_bytes(), br#"{"sku":"s"}"#),
            Err(InvalidState)
        );
        // Only catalog payloads, in canonical form, are admitted.
        assert_eq!(
            adapter.step("cart", "add", EMPTY, br#"{"name":"Free","price":0,"sku":"green-tea"}"#),
            Err(MalformedProtocol)
        );
        assert_eq!(
            adapter.step(
                "cart",
                "add",
                EMPTY,
                br#"{"sku":"green-tea","name":"Green tea","price":4.5}"#
            ),
            Err(MalformedProtocol)
        );
        assert_eq!(
            adapter.step("cart", "remove", EMPTY, br#"{"sku":1}"#),
            Err(MalformedProtocol)
        );
        assert_eq!(
            adapter.step("form", "reset", br#"{"errors":[],"fields":[]}"#, b""),
            Err(MalformedProtocol)
        );
        assert_eq!(adapter.step("cart", "checkout", EMPTY, b"{}"), Err(MalformedProtocol));
        assert_eq!(adapter.step("shop", "add", EMPTY, TEA), Err(MalformedProtocol));
    }

    #[test]
    fn p7p4a_refuses_intents_outside_the_allowlist_with_zero_intents() {
        let refused = |change: fn(&mut Intents)| {
            let bytes = edit(|table| change(&mut table.demos[0].intents));
            StateAdapter::new(RELEASE, &bytes)
                .expect("table")
                .step("cart", "add", EMPTY, TEA)
        };
        assert_eq!(
            refused(|intents| intents.targets.retain(|t| t != "cart.lines")),
            Err(InvalidIntent)
        );
        assert_eq!(
            refused(|intents| intents.kinds.retain(|k| k != "scroll")),
            Err(InvalidIntent)
        );
        assert_eq!(refused(|intents| intents.max_per_step = 0), Err(InvalidIntent));
        let bytes = edit(|table| table.demos[0].intents.kinds.push("navigate".into()));
        assert_eq!(StateAdapter::new(RELEASE, &bytes).err(), Some(MalformedProtocol));
        let bytes = edit(|table| table.demos[0].intents.max_per_step = MAX_INTENTS + 1);
        assert_eq!(StateAdapter::new(RELEASE, &bytes).err(), Some(MalformedProtocol));
    }

    #[test]
    fn p7p4a_next_state_over_its_caps_is_invalid_state() {
        let line = |i: usize| format!(r#"{{"name":"n","price":1,"quantity":1,"sku":"s{i}"}}"#);
        let lines = (0..20).map(line).collect::<Vec<_>>().join(",");
        let state = format!(r#"{{"lines":[{lines}],"selected":"","total":20}}"#);
        let adapter = adapter();
        let full = adapter.step("cart", "add", state.as_bytes(), TEA).expect("full cart");
        assert_eq!(full.next_state, state, "a full cart keeps its lines");
        assert_eq!(full.intents, r#"[{"kind":"focus","target":"cart.total"}]"#);
        let tight = |caps: Caps| {
            let bytes = edit(|table| table.demos[0].caps = caps);
            StateAdapter::new(RELEASE, &bytes)
                .expect("table")
                .step("cart", "add", EMPTY, TEA)
        };
        assert_eq!(
            tight(Caps {
                next_state_bytes: 40,
                list_items: 20
            }),
            Err(InvalidState)
        );
        assert_eq!(
            tight(Caps {
                next_state_bytes: 65_536,
                list_items: 0
            }),
            Err(InvalidState)
        );
        let bytes = edit(|table| table.demos[0].caps.next_state_bytes = MAX_STATE_BYTES + 1);
        assert_eq!(StateAdapter::new(RELEASE, &bytes).err(), Some(MalformedProtocol));
        let bytes = edit(|table| table.demos[0].caps.list_items = MAX_LIST_ITEMS + 1);
        assert_eq!(StateAdapter::new(RELEASE, &bytes).err(), Some(MalformedProtocol));
    }

    #[test]
    fn p7p4a_fuel_stop_is_a_deterministic_refusal() {
        let mut adapter = adapter();
        let measured = adapter.step("cart", "add", EMPTY, TEA).expect("add").fuel;
        adapter.fuel = measured - 1;
        assert_eq!(adapter.step("cart", "add", EMPTY, TEA), Err(Fuel));
        assert_eq!(
            adapter.step("cart", "add", EMPTY, TEA),
            Err(Fuel),
            "the stop is deterministic"
        );
        adapter.fuel = measured;
        assert!(adapter.step("cart", "add", EMPTY, TEA).is_ok());
    }

    #[test]
    fn p7p4a_not_pinned_source_lock_artifact_or_effects() {
        let source = edit(|table| table.demos[0].source.push('\n'));
        assert_eq!(StateAdapter::new(RELEASE, &source).err(), Some(NotPinned));
        // A valid lock that is not the pinned one confers no provenance (S5).
        let lock = edit(|table| table.demos[0].lock.push('\n'));
        assert_eq!(StateAdapter::new(RELEASE, &lock).err(), Some(NotPinned));
        let lock = edit(|table| {
            let demo = &mut table.demos[0];
            demo.lock.push('\n');
            demo.pin.lock = Fingerprint::of_bytes(demo.lock.as_bytes());
        });
        assert!(
            StateAdapter::new(RELEASE, &lock).is_ok(),
            "a re-pinned valid lock loads"
        );
        let extra = edit(|table| {
            let demo = &mut table.demos[0];
            let artifact = demo.artifacts[0].clone();
            demo.artifacts.push(Artifact {
                id: Fingerprint::of_bytes(b"{}"),
                text: "{}".into(),
            });
            drop(artifact);
        });
        assert_eq!(StateAdapter::new(RELEASE, &extra).err(), Some(NotPinned));
        let altered = edit(|table| table.demos[0].artifacts[0].text.push(' '));
        assert_eq!(StateAdapter::new(RELEASE, &altered).err(), Some(NotPinned));
        let missing = edit(|table| {
            let demo = &mut table.demos[0];
            demo.artifacts.remove(0);
            demo.pin.artifacts = demo.artifacts.iter().map(|a| a.id).collect();
        });
        assert_eq!(StateAdapter::new(RELEASE, &missing).err(), Some(NotPinned));
        // A goal that declares an effect is refused even when every digest matches.
        let effects = edit(|table| {
            let demo = &mut table.demos[1];
            demo.source = demo.source.replace(
                "goal FormReset(state: FormState) -> Step:\n",
                "goal FormReset(state: FormState) -> Step:\n    effects read\n",
            );
            demo.pin.source = Fingerprint::of_bytes(demo.source.as_bytes());
        });
        assert_eq!(StateAdapter::new(RELEASE, &effects).err(), Some(NotPinned));
        assert_eq!(StateAdapter::new("4567", &table()).err(), Some(MalformedProtocol));
        assert_eq!(StateAdapter::new(RELEASE, b"{}").err(), Some(MalformedProtocol));
    }

    #[test]
    fn p7p4a_step_frame_fences_and_echoes() {
        let adapter = adapter();
        let reply = adapter
            .step_frame(&frame(&header(RELEASE, "9", "add"), EMPTY, TEA))
            .expect("reply");
        let mut rest = reply.as_slice();
        let head: serde_json::Value = serde_json::from_slice(section(&mut rest).expect("header")).expect("JSON");
        assert_eq!(
            head,
            serde_json::json!({"release":RELEASE,"instance":"1","epoch":"2","revision":"3","event":"4","generation":"9","status":"ok"})
        );
        assert_eq!(
            section(&mut rest),
            Ok(&br#"{"lines":[{"name":"Green tea","price":4.5,"quantity":1,"sku":"green-tea"}],"selected":"","total":4.5}"#[..])
        );
        assert_eq!(
            section(&mut rest),
            Ok(&br#"[{"kind":"scroll","target":"cart.lines"}]"#[..])
        );
        assert!(rest.is_empty());
        // A refusal echoes the fence and carries zero intents.
        let reply = adapter
            .step_frame(&frame(&header(RELEASE, "9", "add"), b"{}", TEA))
            .expect("reply");
        let mut rest = reply.as_slice();
        let head: serde_json::Value = serde_json::from_slice(section(&mut rest).expect("header")).expect("JSON");
        assert_eq!(
            (head["status"].as_str(), head["code"].as_str()),
            (Some("refused"), Some("invalid_state"))
        );
        assert!(rest.is_empty());
        // Unreadable fences have no reply.
        for header in [
            header("other", "9", "add"),
            header(RELEASE, "09", "add"),
            header(RELEASE, "18446744073709551616", "add"),
            header(RELEASE, "-1", "add"),
            header(RELEASE, "9", "add").replace(r#""kind":"add""#, r#""kind":"add","kind":"add""#),
            header(RELEASE, "9", "add").replace(r#","kind":"add""#, ""),
            header(RELEASE, "9", "add").replace(r#""kind":"add""#, r#""kind":"add","role":"build""#),
        ] {
            assert_eq!(
                adapter.step_frame(&frame(&header, EMPTY, TEA)),
                Err(MalformedProtocol),
                "{header}"
            );
        }
        let mut extra = frame(&header(RELEASE, "9", "add"), EMPTY, TEA);
        extra.push(0);
        assert_eq!(adapter.step_frame(&extra), Err(MalformedProtocol));
        assert_eq!(adapter.step_frame(&extra[..10]), Err(MalformedProtocol));
    }
}
