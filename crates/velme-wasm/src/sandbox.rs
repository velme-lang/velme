//! The Wasmtime sandbox (`runtime/31` §5-§7): an emitted module compiled, linked to the whitelist and nothing else,
//! and run once per invocation in a fresh store under the run's limits. The module's own meters decide a run
//! (R-SBX-05); Wasmtime's fuel, its resource limiter and the epoch watchdog stand behind them (R-SBX-12, INV-5).

use std::any::Any;
use std::panic::{self, AssertUnwindSafe};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, SendError, Sender};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::thread;
use std::time::Duration;

use velme_builtins::effect::{EffectHandler, InvocationStep, effect_size};
use velme_builtins::execution::{Error, Failure, Interrupt, Limits, Spent};
use velme_builtins::limits::{MAX_LIST_SIZE, MAX_MEMORY, MAX_RECURSION_DEPTH, MIB, SCRATCH_STACK_BYTES};
use velme_builtins::memory::charged_bytes;
use velme_builtins::{ArithmeticOp, Function, Number, TEXT_BLOCK_BYTES, Value, range_length};
use velme_diagnostics::{Code, Diagnostic, Span};
use wasmparser::{Parser, Payload};
use wasmtime::{
    Caller, Config, Engine, Extern, Global, Instance, InstancePre, Linker, Memory, ResourceLimiter, Store, Trap,
    TypedFunc, UpdateDeadline, Val, WasmFeatures,
};

use crate::abi::{
    self, BASE_FRAME_BYTES, BASE_TOP, FRAME_AREA, FRAME_LINK, FRAME_MARSHAL, FRAME_VISITING, Import, MARSHAL_BYTES,
    Reason,
};
use crate::cache::{Cache, CacheDir};
use crate::code::PAGE_BYTES;
use crate::codec::{Image, Reader};
use crate::kept::Lru;
use crate::ty::{Signature, Ty};
use crate::validate::{FEATURES, validate};
use crate::{Literals, Module, abi::SCRATCH_BYTES};

/// Instructions one paid byte of text costs at most. The most, 130 as measured, is a member name of `decode` written
/// all in `\u` escapes: each read, hashed, then compared with its field's in both passes. Plain text costs about 47
/// in `decode` and 57 in `encode_json`, `split` 40 (`the_fuel_backstop_covers_every_runtime_function`).
pub(crate) const BYTE_INSTRUCTIONS: u64 = 144;

/// The most instructions of a module that one paid Velme fuel unit covers (R-SBX-05, D-119): a block of
/// [`TEXT_BLOCK_BYTES`] bytes of a text, walked a byte at a time. Every other unit pays for one node, one element or
/// one comparison, each a bounded stretch of code.
pub const UNIT_INSTRUCTIONS: u64 = TEXT_BLOCK_BYTES * BYTE_INSTRUCTIONS;

/// K of the Wasmtime fuel backstop (`runtime/31` §6, D-115): 4 × [`UNIT_INSTRUCTIONS`].
pub const FUEL_FACTOR: u64 = 4 * UNIT_INSTRUCTIONS;

/// Instructions one item costs at most in `sum`, the one function paid after its work: the length of its body plus
/// that of the emitted `num_add` its loop calls (D-126).
pub(crate) const SUM_ITEM_INSTRUCTIONS: u64 = 128;

/// Instructions that run unpaid besides: `velme_alloc` for the inputs, and storing the result.
const FIXED_INSTRUCTIONS: u64 = 1024;

/// The Wasmtime fuel the setup before `velme_run` gets, `velme_alloc` and the limits' globals, besides a unit a byte of
/// the run's memory for growing it (D-120), so it never runs on the run's backstop with no watchdog (R-SBX-07, D-115):
/// 4 × what runs unpaid besides `sum`.
pub(crate) const SETUP_FUEL: u64 = 4 * FIXED_INSTRUCTIONS;

/// A of the Wasmtime fuel backstop (`runtime/31` §6, D-115): 4 × what runs unpaid.
pub const FUEL_ALLOWANCE: u64 = 4 * (MAX_LIST_SIZE * SUM_ITEM_INSTRUCTIONS + FIXED_INSTRUCTIONS);

/// The most times emitted code moves one byte of a charged value with a bulk-memory copy: a `map` result into its
/// scratch frame and from there into its list (R-SBX-19). Every other copy moves a byte once, into the value that
/// is charged for it.
pub(crate) const MEMORY_MOVES: u64 = 2;

/// M of the Wasmtime fuel backstop (`runtime/31` §6, D-120, D-222): four times the bulk-copy bound.
pub const MEMORY_FACTOR: u64 = 4 * MEMORY_MOVES;

/// The initial Wasmtime fuel for `max_fuel` Velme fuel and at most `memory_limit` memory bytes:
/// `max_fuel × K + A + M × memory_limit`, saturating. Terminal map work may add one grant (D-115, D-120, D-222).
pub fn backstop_fuel(max_fuel: u64, memory_limit: u64) -> u64 {
    max_fuel
        .saturating_mul(FUEL_FACTOR)
        .saturating_add(FUEL_ALLOWANCE)
        .saturating_add(memory_limit.saturating_mul(MEMORY_FACTOR))
}

/// The stack a module may use (`runtime/31` §6, D-113).
const WASM_STACK_BYTES: usize = 4 * MIB as usize;

/// The stack of the thread a module runs on: the module's, and room for the host under and inside it, so a module
/// that uses all of its own meets Wasmtime's limit and never the end of the thread's stack, on any host.
const THREAD_STACK_BYTES: usize = WASM_STACK_BYTES + 2 * MIB as usize;

/// The most leaf bodies the runtime runs on WASM at once, whatever `--jobs` is, and so the run threads a sandbox keeps
/// (D-133): the scheduler's other bodies wait for a place. A module's memory is never freed during its run (R-SBX-03),
/// so each running body can hold up to its `max_memory` (at most 64 MiB) plus its inputs, data and scratch: four keep
/// the process under about 300 MiB of module memory on any machine, while a run of the examples still overlaps its
/// independent calls. It changes when bodies run, never what they give (R-RUN-07).
pub const MAX_WASM_RUNS: usize = 4;

/// Fixed room in a run's memory beyond what it is charged for (`runtime/31` §6, D-53).
const MEMORY_OVERHEAD_BYTES: u64 = MIB;

/// The most pages a run's memory may have: under 4 GiB, whatever the limits are.
const MAX_PAGES: u64 = 65_535;

/// The `StoreLimits` figure (`runtime/31` §6, D-90, D-113, D-184): `max_memory`, the inputs' bytes, the data segment,
/// S (the scratch region, R-SBX-19) and the overhead, rounded up to pages, saturating.
pub(crate) const fn memory_limit(max_memory: u64, inputs: u32, data: u32) -> u64 {
    let bytes = max_memory
        .saturating_add(inputs as u64)
        .saturating_add(data as u64)
        .saturating_add(SCRATCH_BYTES as u64)
        .saturating_add(MEMORY_OVERHEAD_BYTES);
    let pages = bytes.div_ceil(PAGE_BYTES);
    (if pages > MAX_PAGES { MAX_PAGES } else { pages }) * PAGE_BYTES
}

/// The address space a run's memory reserves: the figure above at the system cap, not Wasmtime's 4 GiB (D-113,
/// D-120). A run whose inputs or literals take it past that moves its memory as it grows.
const MEMORY_RESERVATION_BYTES: u64 = memory_limit(MAX_MEMORY, 0, 0);

/// How often the ticker moves the epoch on (`runtime/31` §6).
const EPOCH_TICK: Duration = Duration::from_millis(10);

/// Why a module was not loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum LoadError {
    /// `VL0801`: the module imports something outside the whitelist, named here as `module.name`. It was not
    /// compiled (R-SBX-09, R-SEC-02).
    Denied {
        /// The import.
        import: String,
    },
    /// `VL0607`: the module does not validate or compile, or the engine could not be made. A backend bug.
    Internal(String),
}

impl LoadError {
    /// The diagnostic code.
    pub fn code(&self) -> Code {
        match self {
            LoadError::Denied { .. } => Code::CapabilityDenied,
            LoadError::Internal(_) => Code::InternalError,
        }
    }

    /// The failure of the goal `goal` declared at `span`, worded as in `reference/90`.
    pub fn diagnostic(&self, goal: &str, span: Span) -> Diagnostic {
        match self {
            LoadError::Denied { import } => Diagnostic::new(
                Code::CapabilityDenied,
                span,
                format!("`{goal}` tried to use `{import}`, which goals aren't allowed to use."),
            ),
            LoadError::Internal(_) => Diagnostic::internal_error(),
        }
    }
}

fn internal(error: impl std::fmt::Display) -> LoadError {
    LoadError::Internal(error.to_string())
}

/// A host-side backstop that fired before the deterministic limit it stands behind (R-SBX-12): a backend bug.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Backstop {
    /// Wasmtime ran out of its fuel: reported as `VL0601`.
    Fuel,
    /// The resource limiter refused to grow the memory: reported as `VL0604`.
    Memory,
}

/// What one invocation on WASM gave: what the interpreter gives (INV-3), and how the backstops fared.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Run {
    /// The output, or how the run failed, with the elements being visited (R-BLT-07).
    pub result: Result<Value, Failure>,
    /// The Velme fuel and memory spent, read from the module's globals (R-SBX-03).
    pub spent: Spent,
    /// The backstop that fired, if one did (R-SBX-12).
    pub backstop: Option<Backstop>,
    /// The Wasmtime fuel the run was given and used.
    pub wasmtime_fuel: WasmtimeFuel,
    /// Whether `velme_run` was called. A run that never started failed in the host before the module ran any of the
    /// goal (its thread, its instance, its inputs): the caller may run the goal elsewhere. One that started is the
    /// goal's outcome, whatever it is (D-121).
    pub started: bool,
    /// The calls of each import, by [`Import::index`]: which path a run took (D-126).
    #[cfg(test)]
    pub(crate) imports: [u32; Import::ALL.len()],
}

/// The Wasmtime fuel of one run, which the differential suite holds under a quarter of what was given (R-SBX-15).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct WasmtimeFuel {
    /// Initial [`backstop_fuel`] plus actual allowances; 0 if the run never reached the module.
    pub given: u64,
    /// What the module used of it.
    pub used: u64,
    /// The terminal map-work allowance included in `given` (D-222), or zero.
    pub map_allowance: u64,
    /// The terminal pre-size scan allowance included in `given` (D-234), or zero.
    pub scan_allowance: u64,
    /// Full engine-fuel bound of unpaid terminal sizing work, separate from actual grants (D-234).
    pub terminal_scan_work: u64,
}

impl WasmtimeFuel {
    /// Whether the run used at most a quarter of the backstop (R-SBX-15, D-115).
    pub fn within_a_quarter(&self) -> bool {
        self.used <= self.given / 4
    }
}

impl Run {
    /// A run the host could not make sense of: `VL0607`.
    fn internal() -> Run {
        Run {
            result: Err(velme_builtins::Error::Internal.into()),
            spent: Spent::default(),
            backstop: None,
            wasmtime_fuel: WasmtimeFuel::default(),
            started: false,
            #[cfg(test)]
            imports: [0; Import::ALL.len()],
        }
    }
}

/// What a store holds for one invocation.
struct Host {
    guard: Guard,
    effects: Option<Arc<dyn EffectHandler>>,
    path: Vec<InvocationStep>,
    ordinal: u64,
    staged: Option<Image>,
    signature: Arc<Signature>,
    limits: Limits,
    heap_start: u32,
    /// The run's watchdog, asked at each epoch deadline from the call of `velme_run` on (D-115).
    interrupt: Interrupt,
    /// Whether `velme_run` has been called. Until then a deadline only moves on: the watchdog stopping the host's own
    /// setup would leave a run that never started, `VL0607`, where the goal ran out of time, `VL0603` (D-115, D-121).
    started: bool,
    /// The one terminal map-work grant, included in the engine fuel given (D-222).
    map_allowance: u64,
    /// The one terminal pre-size scan grant (D-234).
    scan_allowance: u64,
    /// The last sizing request, until its byte work is covered by spent Velme fuel (D-234).
    scan_work: Option<ScanWork>,
    /// The calls of each import, by [`Import::index`] (D-126).
    #[cfg(test)]
    imports: [u32; Import::ALL.len()],
}

struct ScanWork {
    cost: u64,
    remaining: u64,
    bound: u64,
}

/// The resource limiter of one invocation: one instance with one memory, which may grow to `memory` bytes, and no
/// table (`runtime/31` §6).
struct Guard {
    memory: usize,
}

impl ResourceLimiter for Guard {
    fn memory_growing(&mut self, _current: usize, desired: usize, _maximum: Option<usize>) -> wasmtime::Result<bool> {
        Ok(desired <= self.memory)
    }

    fn table_growing(&mut self, _current: usize, _desired: usize, _maximum: Option<usize>) -> wasmtime::Result<bool> {
        Ok(false)
    }

    fn instances(&self) -> usize {
        1
    }

    fn tables(&self) -> usize {
        0
    }

    fn memories(&self) -> usize {
        1
    }
}

/// The failure of an import, carried out of the module as the trap's own error (R-SBX-06, D-119).
#[derive(Debug)]
struct ImportFailure(velme_builtins::Error);

impl std::fmt::Display for ImportFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "a host import failed: {:?}", self.0)
    }
}

impl std::error::Error for ImportFailure {}

fn kept<T>(result: Result<T, velme_builtins::Error>) -> wasmtime::Result<T> {
    result.map_err(|error| wasmtime::Error::new(ImportFailure(error)))
}

/// One terminal grant for a text scan before its output charge and size check (D-234).
fn scan_work(caller: &mut Caller<'_, Host>, bytes: i32) -> wasmtime::Result<()> {
    let invalid = || wasmtime::Error::new(ImportFailure(velme_builtins::Error::Internal));
    if caller.data().map_allowance != 0 || caller.data().scan_allowance != 0 || bytes < 0 {
        return Err(invalid());
    }
    let memory = caller
        .get_export(abi::MEMORY)
        .and_then(Extern::into_memory)
        .ok_or_else(invalid)?;
    let bytes = bytes as u64;
    if bytes > memory.data_size(&*caller) as u64 {
        return Err(invalid());
    }
    let global = caller
        .get_export(abi::FUEL_LEFT)
        .and_then(Extern::into_global)
        .ok_or_else(invalid)?;
    let remaining = global.get(&mut *caller).i64().ok_or_else(invalid)?.cast_unsigned();
    if remaining > caller.data().limits.fuel {
        return Err(invalid());
    }
    let cost = bytes.div_ceil(TEXT_BLOCK_BYTES);
    let bound = FUEL_FACTOR.checked_mul(cost).ok_or_else(invalid)?;
    if cost > remaining {
        let allowance = FUEL_FACTOR.checked_mul(cost - remaining).ok_or_else(invalid)?;
        let total = backstop_fuel(caller.data().limits.fuel, caller.data().guard.memory as u64);
        total.checked_add(allowance).ok_or_else(invalid)?;
        let current = caller.get_fuel()?.checked_add(allowance).ok_or_else(invalid)?;
        caller.set_fuel(current)?;
        caller.data_mut().scan_allowance = allowance;
    }
    caller.data_mut().scan_work = Some(ScanWork { cost, remaining, bound });
    Ok(())
}

/// One terminal grant for map comparisons that cannot be paid after their size and memory checks (D-222).
fn map_work(caller: &mut Caller<'_, Host>, n: i32, weights: i64) -> wasmtime::Result<()> {
    let invalid = || wasmtime::Error::new(ImportFailure(velme_builtins::Error::Internal));
    if caller.data().map_allowance != 0
        || caller.data().scan_allowance != 0
        || !(0..=MAX_LIST_SIZE as i32).contains(&n)
        || weights < 0
    {
        return Err(invalid());
    }
    let n = n as u64;
    let weights = weights as u64;
    let memory = caller
        .get_export(abi::MEMORY)
        .and_then(|e| e.into_memory())
        .ok_or_else(invalid)?;
    let h = memory.data_size(&*caller) as u64;
    let max_weight = h
        .div_ceil(64)
        .checked_add(1)
        .and_then(|w| n.checked_mul(w))
        .ok_or_else(invalid)?;
    if weights < n || weights > max_weight {
        return Err(invalid());
    }
    let global = caller
        .get_export(abi::FUEL_LEFT)
        .and_then(|e| e.into_global())
        .ok_or_else(invalid)?;
    let remaining = global
        .get(&mut *caller)
        .i64()
        .map(i64::cast_unsigned)
        .ok_or_else(invalid)?;
    if remaining > caller.data().limits.fuel {
        return Err(invalid());
    }
    let levels = u64::from(u64::BITS - n.leading_zeros());
    let cost = levels
        .checked_add(1)
        .and_then(|l| l.checked_mul(weights))
        .ok_or_else(invalid)?;
    if n >= 2 && cost > remaining {
        let allowance = FUEL_FACTOR.checked_mul(cost - remaining).ok_or_else(invalid)?;
        // Check both the current balance and total accounting before changing either. Never replenish spent fuel.
        let total = backstop_fuel(caller.data().limits.fuel, caller.data().guard.memory as u64);
        total.checked_add(allowance).ok_or_else(invalid)?;
        let fuel = caller.get_fuel()?.checked_add(allowance).ok_or_else(invalid)?;
        caller.set_fuel(fuel)?;
        caller.data_mut().map_allowance = allowance;
    }
    Ok(())
}

/// The `Number` a module passed as `lo` and `hi`; one that is not in its canonical form is `VL0607` (R-SBX-04).
fn number(lo: i64, hi: i64) -> wasmtime::Result<Number> {
    kept(Number::from_bits(lo.cast_unsigned(), hi.cast_unsigned()))
}

fn bits(number: Number) -> (i64, i64) {
    let (lo, hi) = number.to_bits();
    (lo.cast_signed(), hi.cast_signed())
}

/// A built-in on numbers, as the interpreter calls it; charging it is the module's work (R-SBX-08).
fn builtin(function: Function, args: &[Number]) -> wasmtime::Result<Value> {
    let args: Vec<Value> = args.iter().copied().map(Value::Number).collect();
    Ok(kept(function.call(&args, u64::MAX, u64::MAX))?.value)
}

fn numeric(function: Function, args: &[Number]) -> wasmtime::Result<(i64, i64)> {
    match builtin(function, args)? {
        Value::Number(n) => Ok(bits(n)),
        _ => kept(Err(velme_builtins::Error::Internal)),
    }
}

type Arithmetic = fn(Number, Number) -> Result<Number, velme_builtins::Error>;

fn arithmetic(op: Arithmetic, (a, b): (i64, i64), (c, d): (i64, i64)) -> wasmtime::Result<(i64, i64)> {
    Ok(bits(kept(op(number(a, b)?, number(c, d)?))?))
}

fn unary(function: Function, a: i64, b: i64) -> wasmtime::Result<(i64, i64)> {
    numeric(function, &[number(a, b)?])
}

/// `velme.to_text`: the text of a number, written into the marshalling bytes of a scratch frame (R-SBX-11).
fn to_text(mut caller: Caller<'_, Host>, lo: i64, hi: i64, ptr: i32) -> wasmtime::Result<i32> {
    let refused = || kept(Err(velme_builtins::Error::Internal));
    let Value::Text(text) = builtin(Function::ToText, &[number(lo, hi)?])? else {
        return refused();
    };
    let ptr = ptr.cast_unsigned();
    let len = i32::try_from(text.len())
        .ok()
        .filter(|len| len.cast_unsigned() <= MARSHAL_BYTES);
    let Some(memory) = caller.get_export(abi::MEMORY).and_then(Extern::into_memory) else {
        return refused();
    };
    // The marshalling bytes of the base frame, or of a frame on the chain from the top frame (R-SBX-19).
    let marshal = marshal(memory.data(&caller), ptr);
    let (true, Some(len)) = (marshal, len) else {
        return refused();
    };
    match memory.write(&mut caller, ptr as usize, text.as_bytes()) {
        Ok(()) => Ok(len),
        Err(_) => refused(),
    }
}

/// A handler's failure crosses the boundary unchanged, including its item notes (D-204).
#[derive(Debug)]
struct EffectFailure(Failure);

impl std::fmt::Display for EffectFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "effect failed: {:?}", self.0)
    }
}
impl std::error::Error for EffectFailure {}

fn refused<T>() -> wasmtime::Result<T> {
    kept(Err(velme_builtins::Error::Internal))
}

fn marshal(memory: &[u8], ptr: u32) -> bool {
    ptr == FRAME_MARSHAL || {
        let mut found = false;
        walk(memory, |frame, _| {
            found = frame + FRAME_MARSHAL == ptr;
            found
        })
        .is_some()
            && found
    }
}

fn charge_effect(caller: &mut Caller<'_, Host>, name: &str, amount: u64) -> Result<(), Failure> {
    let invalid = || velme_builtins::Error::Internal.into();
    let Some(global) = caller.get_export(name).and_then(Extern::into_global) else {
        return Err(invalid());
    };
    let Some(left) = global.get(&mut *caller).i64().map(i64::cast_unsigned) else {
        return Err(invalid());
    };
    let limits = caller.data().limits;
    let max = if name == abi::FUEL_LEFT {
        limits.fuel
    } else {
        limits.memory
    };
    if left > max {
        return Err(invalid());
    }
    global
        .set(&mut *caller, Val::I64(left.saturating_sub(amount).cast_signed()))
        .map_err(|_| invalid())?;
    if amount > left {
        let error = if name == abi::FUEL_LEFT {
            Error::OutOfFuel { max_fuel: max }
        } else {
            Error::OutOfMemory { max_memory: max }
        };
        return Err(error.into());
    }
    Ok(())
}

fn effect(caller: &mut Caller<'_, Host>, import: Import, slot: Option<i32>) -> wasmtime::Result<Value> {
    if caller.data().staged.is_some() {
        return refused();
    }
    let mut args = Vec::new();
    if let Some(slot) = slot {
        let Some(memory) = caller.get_export(abi::MEMORY).and_then(Extern::into_memory) else {
            return refused();
        };
        let bytes = memory.data(&*caller);
        let ptr = slot.cast_unsigned();
        if !marshal(bytes, ptr) {
            return refused();
        }
        let read = |at: usize| bytes.get(at..)?.first_chunk::<4>().map(|b| u32::from_le_bytes(*b));
        let Some(start) = read(ptr as usize) else {
            return refused();
        };
        let Some(len) = read(ptr as usize + 4) else {
            return refused();
        };
        let Some(text) = bytes
            .get(start as usize..)
            .and_then(|b| b.get(..len as usize))
            .and_then(|b| std::str::from_utf8(b).ok())
        else {
            return refused();
        };
        args.push(Value::text(text));
    }
    let Some(operation) = import.operation() else {
        return refused();
    };
    let Some(handler) = caller.data().effects.clone() else {
        return refused();
    };
    let host = caller.data_mut();
    let ordinal = host.ordinal;
    host.ordinal = ordinal.saturating_add(1);
    let outcome = handler.perform_with_stop(&host.path, ordinal, operation.name, &args, &|| host.interrupt.stopped());
    let value = outcome.result.map_err(|f| wasmtime::Error::new(EffectFailure(f)))?;
    charge_result(caller, &value)?;
    Ok(value)
}

fn charge_result(caller: &mut Caller<'_, Host>, value: &Value) -> wasmtime::Result<()> {
    let (bytes, items) = effect_size(value);
    let trap = |failure| wasmtime::Error::new(EffectFailure(failure));
    charge_effect(caller, abi::FUEL_LEFT, bytes.div_ceil(64).saturating_add(items)).map_err(trap)?;
    charge_effect(caller, abi::MEMORY_LEFT, charged_bytes(value)).map_err(trap)
}

fn send_slot_start(bytes: &[u8]) -> wasmtime::Result<u32> {
    let read = |at: usize| bytes.get(at..)?.first_chunk::<4>().map(|b| u32::from_le_bytes(*b));
    let Some(first) = read(BASE_TOP as usize).and_then(|top| top.checked_add(FRAME_MARSHAL)) else {
        return refused();
    };
    if walk(bytes, |_, _| false).is_none() {
        return refused();
    }
    Ok(first)
}

#[test]
fn send_slot_start_rejects_invalid_scratch_frame_links() {
    let mut scratch = vec![0; abi::SCRATCH_BYTES as usize];
    let outer = BASE_FRAME_BYTES;
    let top = outer + FRAME_AREA;
    let put = |memory: &mut [u8], at: u32, value: u32| {
        memory[at as usize..][..4].copy_from_slice(&value.to_le_bytes());
    };
    put(&mut scratch, BASE_TOP, top);
    put(&mut scratch, top + FRAME_LINK, outer);
    assert_eq!(
        send_slot_start(&scratch).expect("valid frame chain"),
        top + FRAME_MARSHAL
    );
    for (frame, link) in [(top, top), (outer, outer)] {
        put(&mut scratch, frame + FRAME_LINK, link);
        let error = send_slot_start(&scratch).expect_err("invalid scratch frame link");
        assert_eq!(
            error
                .downcast_ref::<ImportFailure>()
                .expect("ABI refusal")
                .0
                .code()
                .as_str(),
            "VL0607"
        );
        put(&mut scratch, top + FRAME_LINK, outer);
    }
}

fn send_effect(caller: &mut Caller<'_, Host>, import: Import, slots: &[i32]) -> wasmtime::Result<i32> {
    use velme_builtins::send::{Call, Operand, operand_ceiling};

    if caller.data().staged.is_some() {
        return refused();
    }
    let Some(operation) = import.operation() else {
        return refused();
    };
    let Some(memory) = caller.get_export(abi::MEMORY).and_then(Extern::into_memory) else {
        return refused();
    };
    let bytes = memory.data(&*caller);
    let read = |at: usize| bytes.get(at..)?.first_chunk::<4>().map(|b| u32::from_le_bytes(*b));
    let first = send_slot_start(bytes)?;
    let mut operands = Vec::with_capacity(slots.len());
    for (index, slot) in slots.iter().enumerate() {
        let ptr = slot.cast_unsigned();
        if ptr != first + index as u32 * abi::TEXT_SLOT_BYTES {
            return refused();
        }
        let Some(start) = read(ptr as usize) else {
            return refused();
        };
        let Some(len) = read(ptr as usize + 4).map(|len| len as usize) else {
            return refused();
        };
        let Some(range) = bytes.get(start as usize..).and_then(|tail| tail.get(..len)) else {
            return refused();
        };
        if len > operand_ceiling(operation.name, index) {
            operands.push(Operand::Overlong(len));
        } else {
            let Ok(text) = std::str::from_utf8(range) else {
                return refused();
            };
            operands.push(Operand::Text(Arc::from(text)));
        }
    }
    let host = caller.data_mut();
    let Some(handler) = host.effects.clone() else {
        return refused();
    };
    let ordinal = host.ordinal;
    host.ordinal = ordinal.saturating_add(1);
    let path = host.path.clone();
    let interrupt = host.interrupt.clone();
    let call = Call {
        path: &path,
        ordinal,
        operation: operation.name,
        operands: &operands,
    };
    let value = handler
        .perform_send(call, &|| interrupt.stopped(), &mut |fuel| {
            charge_effect(caller, abi::FUEL_LEFT, fuel)
        })
        .map_err(|failure| wasmtime::Error::new(EffectFailure(failure)))?;
    charge_result(caller, &value)?;
    if import == Import::EffectRequest {
        stage_response(caller, &value)
    } else if value == Value::Boolean(true) {
        Ok(1)
    } else {
        refused()
    }
}

fn stage_response(caller: &mut Caller<'_, Host>, value: &Value) -> wasmtime::Result<i32> {
    let ty = caller
        .data()
        .signature
        .types
        .resolve(&velme_ir::Type::Record {
            name: velme_builtins::HTTP_RESPONSE.to_owned(),
        })
        .map_err(|_| wasmtime::Error::msg("invalid effect result type"))?;
    stage_effect(caller, &ty, value)
}

fn stage_effect(caller: &mut Caller<'_, Host>, ty: &Ty, value: &Value) -> wasmtime::Result<i32> {
    let image = Image::effect(&caller.data().signature.types, ty, value)
        .map_err(|_| wasmtime::Error::new(ImportFailure(velme_builtins::Error::Internal)))?;
    let size =
        i32::try_from(image.len()).map_err(|_| wasmtime::Error::new(ImportFailure(velme_builtins::Error::Internal)))?;
    caller.data_mut().staged = Some(image);
    Ok(size)
}

fn effect_take(caller: &mut Caller<'_, Host>, dst: i32, size: i32) -> wasmtime::Result<i32> {
    let Some(image) = &caller.data().staged else {
        return refused();
    };
    let dst = dst.cast_unsigned();
    if size < 0 || size.cast_unsigned() != image.len() || !dst.is_multiple_of(8) || dst < caller.data().heap_start {
        return refused();
    }
    let Some(heap) = caller.get_export(abi::HEAP).and_then(Extern::into_global) else {
        return refused();
    };
    let Some(heap) = heap.get(&mut *caller).i32() else {
        return refused();
    };
    if u64::from(dst) + u64::from(size.cast_unsigned()).next_multiple_of(8) != u64::from(heap.cast_unsigned()) {
        return refused();
    }
    let Some(memory) = caller.get_export(abi::MEMORY).and_then(Extern::into_memory) else {
        return refused();
    };
    if (dst as usize)
        .checked_add(size as usize)
        .is_none_or(|end| end > memory.data_size(&*caller))
    {
        return refused();
    }
    let Some(image) = caller.data_mut().staged.take() else {
        return refused();
    };
    let bytes = image
        .placed(dst)
        .map_err(|_| wasmtime::Error::new(ImportFailure(velme_builtins::Error::Internal)))?;
    memory
        .write(&mut *caller, dst as usize, &bytes)
        .map_err(|_| wasmtime::Error::new(ImportFailure(velme_builtins::Error::Internal)))?;
    Ok(dst.cast_signed())
}

/// The linker of the whitelist (`runtime/31` §5, R-SBX-09): scalar and effect imports, no WASI (R-SBX-10).
/// Scalar work is constant (D-112), except bounded `pow` (D-168); effects follow §5.1 through the supplied handler.
fn linker(engine: &Engine) -> wasmtime::Result<Linker<Host>> {
    let mut linker = Linker::new(engine);
    for import in Import::ALL {
        let (module, name) = (abi::IMPORT_MODULE, import.name());
        match import {
            Import::NumAdd => binary(&mut linker, import, Number::checked_add),
            Import::NumSub => binary(&mut linker, import, Number::checked_sub),
            Import::NumMul => binary(&mut linker, import, Number::checked_mul),
            Import::NumDiv => binary(&mut linker, import, Number::checked_div),
            Import::NumNeg => linker.func_wrap(module, name, move |mut caller: Caller<'_, Host>, a: i64, b: i64| {
                called(&mut caller, import);
                Ok(bits(-number(a, b)?))
            }),
            Import::NumCmp => linker.func_wrap(
                module,
                name,
                move |mut caller: Caller<'_, Host>, a: i64, b: i64, c: i64, d: i64| {
                    called(&mut caller, import);
                    // Exactly -1, 0 or 1 (D-119).
                    Ok(match number(a, b)?.cmp(&number(c, d)?) {
                        std::cmp::Ordering::Less => -1,
                        std::cmp::Ordering::Equal => 0,
                        std::cmp::Ordering::Greater => 1,
                    })
                },
            ),
            Import::Abs => monadic(&mut linker, import, Function::Abs),
            Import::Floor => monadic(&mut linker, import, Function::Floor),
            Import::Ceil => monadic(&mut linker, import, Function::Ceil),
            Import::Round => monadic(&mut linker, import, Function::Round),
            Import::Clamp => linker.func_wrap(
                module,
                name,
                move |mut caller: Caller<'_, Host>, a: i64, b: i64, c: i64, d: i64, e: i64, f: i64| {
                    called(&mut caller, import);
                    numeric(Function::Clamp, &[number(a, b)?, number(c, d)?, number(e, f)?])
                },
            ),
            Import::Pow => linker.func_wrap(
                module,
                name,
                move |mut caller: Caller<'_, Host>, a: i64, b: i64, c: i64, d: i64| {
                    called(&mut caller, import);
                    numeric(Function::Pow, &[number(a, b)?, number(c, d)?])
                },
            ),
            Import::Random => linker.func_wrap(
                module,
                name,
                move |mut caller: Caller<'_, Host>, a: i64, b: i64, c: i64, d: i64| {
                    called(&mut caller, import);
                    numeric(Function::Random, &[number(a, b)?, number(c, d)?])
                },
            ),
            Import::ToText => linker.func_wrap(
                module,
                name,
                move |mut caller: Caller<'_, Host>, lo: i64, hi: i64, ptr: i32| {
                    called(&mut caller, import);
                    to_text(caller, lo, hi, ptr)
                },
            ),
            Import::EffectNowMs | Import::EffectToday | Import::EffectFreshSeed => {
                linker.func_wrap(module, name, move |mut caller: Caller<'_, Host>| {
                    called(&mut caller, import);
                    match (import, effect(&mut caller, import, None)?) {
                        (Import::EffectNowMs | Import::EffectFreshSeed, Value::Number(n)) => Ok(bits(n)),
                        (Import::EffectToday, Value::Date(date)) => Ok(bits(i64::from(date.day_number()).into())),
                        _ => refused(),
                    }
                })
            }
            Import::EffectReadText | Import::EffectListFiles | Import::EffectFetchText | Import::EffectFetch => linker
                .func_wrap(module, name, move |mut caller: Caller<'_, Host>, slot: i32| {
                    called(&mut caller, import);
                    let value = effect(&mut caller, import, Some(slot))?;
                    if value == Value::Nothing && matches!(import, Import::EffectReadText | Import::EffectFetchText) {
                        return Ok(-1);
                    }
                    let ty = match import {
                        Import::EffectReadText | Import::EffectFetchText => Ty::Text,
                        Import::EffectListFiles => Ty::List(Box::new(Ty::Text)),
                        Import::EffectFetch => return stage_response(&mut caller, &value),
                        _ => return refused(),
                    };
                    stage_effect(&mut caller, &ty, &value)
                }),
            Import::EffectPostJson | Import::EffectNotify | Import::EffectPutJson | Import::EffectPatchJson => linker
                .func_wrap(
                    module,
                    name,
                    move |mut caller: Caller<'_, Host>, label: i32, path: i32, body: i32| {
                        called(&mut caller, import);
                        send_effect(&mut caller, import, &[label, path, body])
                    },
                ),
            Import::EffectDelete => linker.func_wrap(
                module,
                name,
                move |mut caller: Caller<'_, Host>, label: i32, path: i32| {
                    called(&mut caller, import);
                    send_effect(&mut caller, import, &[label, path])
                },
            ),
            Import::EffectRequest => linker.func_wrap(
                module,
                name,
                move |mut caller: Caller<'_, Host>, label: i32, method: i32, path: i32, body: i32| {
                    called(&mut caller, import);
                    send_effect(&mut caller, import, &[label, method, path, body])
                },
            ),
            Import::EffectTake => linker.func_wrap(
                module,
                name,
                move |mut caller: Caller<'_, Host>, dst: i32, size: i32| {
                    called(&mut caller, import);
                    effect_take(&mut caller, dst, size)
                },
            ),
            Import::MapWork => linker.func_wrap(
                module,
                name,
                move |mut caller: Caller<'_, Host>, n: i32, weights: i64| {
                    called(&mut caller, import);
                    map_work(&mut caller, n, weights)
                },
            ),
            Import::ScanWork => linker.func_wrap(
                abi::IMPORT_MODULE,
                import.name(),
                move |mut caller: Caller<'_, Host>, bytes: i32| {
                    called(&mut caller, import);
                    scan_work(&mut caller, bytes)
                },
            ),
            Import::RangeLen => linker.func_wrap(module, name, move |mut caller: Caller<'_, Host>, a: i64, b: i64| {
                called(&mut caller, import);
                let length = kept(range_length(number(a, b)?))?;
                // At most `max_list_size`, which fits.
                kept(i32::try_from(length).map_err(|_| velme_builtins::Error::Internal))
            }),
        }?;
    }
    Ok(linker)
}

/// The import `import`, a checked operation on two numbers (four `i64`s in, one number out).
fn binary(linker: &mut Linker<Host>, import: Import, op: Arithmetic) -> wasmtime::Result<&mut Linker<Host>> {
    linker.func_wrap(
        abi::IMPORT_MODULE,
        import.name(),
        move |mut caller: Caller<'_, Host>, a: i64, b: i64, c: i64, d: i64| {
            called(&mut caller, import);
            arithmetic(op, (a, b), (c, d))
        },
    )
}

/// The import `import`, `function` on one number.
fn monadic(linker: &mut Linker<Host>, import: Import, function: Function) -> wasmtime::Result<&mut Linker<Host>> {
    linker.func_wrap(
        abi::IMPORT_MODULE,
        import.name(),
        move |mut caller: Caller<'_, Host>, a: i64, b: i64| {
            called(&mut caller, import);
            unary(function, a, b)
        },
    )
}

/// Counts a call of `import` in tests, which check which path a run took (D-126); nothing otherwise.
#[cfg_attr(not(test), expect(unused_variables, clippy::needless_pass_by_ref_mut))]
fn called(caller: &mut Caller<'_, Host>, import: Import) {
    #[cfg(test)]
    {
        caller.data_mut().imports[import.index() as usize] += 1;
    }
}

/// The engine every module runs on (`runtime/31` §6). Its configuration is part of a cached file's name (R-SBX-13).
fn engine() -> wasmtime::Result<Engine> {
    let mut config = Config::new();
    // Wasmtime's own fuel costs, one unit an instruction and one a byte a bulk-memory instruction moves: K and A
    // cover the instructions and M the bytes (D-120). Cranelift checks fuel and the epoch after each such instruction.
    config
        .consume_fuel(true)
        .epoch_interruption(true)
        .max_wasm_stack(WASM_STACK_BYTES)
        // Nothing here is async, but Wasmtime holds the stack above to this figure.
        .async_stack_size(WASM_STACK_BYTES)
        .memory_reservation(MEMORY_RESERVATION_BYTES)
        .memory_reservation_for_growth(MEMORY_OVERHEAD_BYTES)
        .memory_guard_size(PAGE_BYTES)
        .guard_before_linear_memory(false)
        .wasm_backtrace_max_frames(None)
        // R-SBX-07: exactly what `validate` accepts, floats, sign extension and saturating conversions off too, so
        // Wasmtime would refuse whatever `validate` does. Every feature starts off and only those are turned on;
        // Wasmtime needs none besides.
        .wasm_features(WasmFeatures::all(), false)
        .wasm_features(FEATURES, true);
    Engine::new(&config)
}

/// The sandbox: one engine, its linker of the whitelist, the thread that moves its epoch on, and where its compiled
/// modules are kept. Nothing public runs bytes the emitter did not produce (R-SBX-09).
///
/// A sandbox is made once per process: its disk cache, once refused, stays off (R-SBX-20, D-120), and each module
/// it loads is compiled once for the process.
pub struct Sandbox {
    engine: Engine,
    linker: Linker<Host>,
    cache: Option<Cache>,
    /// What each module loaded so far was compiled and linked to, by BLAKE3 of its bytes, at most
    /// [`MAX_KEPT`](crate::kept::MAX_KEPT) compiled from at most [`MAX_KEPT_BYTES`](crate::kept::MAX_KEPT_BYTES):
    /// code only, never a goal's signature or data, which two goals with the same bytes need not share.
    linked: Mutex<Lru<[u8; 32], InstancePre<Host>>>,
    /// How many modules were read from the disk cache, and how many were compiled, for `-v` (D-137).
    hits: AtomicUsize,
    misses: AtomicUsize,
    #[cfg(test)]
    validations: AtomicUsize,
    /// The threads its modules run on.
    threads: Arc<Threads>,
}

impl std::fmt::Debug for Sandbox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sandbox")
            .field("cache", &self.cache)
            .finish_non_exhaustive()
    }
}

impl Sandbox {
    /// A sandbox that keeps compiled modules in the directory `cache`, or only in memory for `None` (R-SBX-20).
    /// The directory is the user-level one, checked to lie outside the project (R-SBX-13, T-11, D-48).
    pub fn new(cache: Option<CacheDir>) -> Result<Sandbox, LoadError> {
        let engine = engine().map_err(internal)?;
        let linker = linker(&engine).map_err(internal)?;
        // One ticker for the engine: it holds the engine weakly, so it ends with the last module (D-115).
        let weak = engine.weak();
        let ticker = move || {
            loop {
                thread::sleep(EPOCH_TICK);
                match weak.upgrade() {
                    Some(engine) => engine.increment_epoch(),
                    None => break,
                }
            }
        };
        thread::Builder::new()
            .name("velme-epoch".to_owned())
            .spawn(ticker)
            .map_err(internal)?;
        let cache = cache.map(|dir| Cache::new(dir, &engine));
        Ok(Sandbox {
            engine,
            linker,
            cache,
            linked: Mutex::new(Lru::default()),
            hits: AtomicUsize::new(0),
            misses: AtomicUsize::new(0),
            #[cfg(test)]
            validations: AtomicUsize::new(0),
            threads: Arc::new(Threads::default()),
        })
    }

    /// How many compiled modules are kept in memory, for the test of [`MAX_KEPT`](crate::kept::MAX_KEPT).
    #[cfg(test)]
    pub(crate) fn linked(&self) -> usize {
        self.linked.lock().unwrap_or_else(PoisonError::into_inner).len()
    }

    /// Whether the module `bytes` is kept in memory, without marking it used, for the test of which one is dropped.
    #[cfg(test)]
    pub(crate) fn is_kept(&self, bytes: &[u8]) -> bool {
        let key = blake3::hash(bytes);
        self.linked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(key.as_bytes())
    }

    /// How many run threads are kept idle, for the tests of D-133.
    #[cfg(test)]
    pub(crate) fn idle_threads(&self) -> usize {
        self.threads.idle()
    }

    /// Keeps a run thread that has ended, as if it were idle, for the tests of D-133.
    #[cfg(test)]
    pub(crate) fn keep_ended_thread(&self) {
        self.threads.keep_ended();
    }

    /// The disk cache, for the tests of what it reads.
    #[cfg(test)]
    pub(crate) fn cache(&self) -> Option<&Cache> {
        self.cache.as_ref()
    }

    /// Why the disk cache is off, if a directory was given and it is (R-SBX-20, D-120): a note for `--verbose`.
    /// Every module is then compiled on each run; nothing else changes.
    pub fn cache_off(&self) -> Option<String> {
        let (dir, why) = self.cache.as_ref()?.off()?;
        Some(crate::cache::cache_off_note(dir, why))
    }

    /// The stack available to an effect handler below the largest WASM stack, less 256 KiB for the runtime.
    #[cfg(feature = "test-hooks")]
    pub const fn effect_handler_stack_bytes() -> usize {
        THREAD_STACK_BYTES - WASM_STACK_BYTES - 256 * 1024
    }

    /// How many modules this sandbox read from its disk cache, and how many it compiled, with no disk cache too: the
    /// module cache's hits and misses that `-v` shows (`tooling/40` §2, D-137). A module kept in memory is neither.
    pub fn cache_counts(&self) -> (usize, usize) {
        (self.hits.load(Ordering::Relaxed), self.misses.load(Ordering::Relaxed))
    }

    #[cfg(test)]
    pub(crate) fn validation_count(&self) -> usize {
        self.validations.load(Ordering::Relaxed)
    }

    /// The emitted `module`, compiled and linked, ready to run any number of times. Only what Cranelift made of the
    /// module is cached on disk (R-SBX-13), and in memory only its code: the program takes the signature, data and
    /// literals of `module` itself.
    pub fn load(&self, module: &Module) -> Result<Program, LoadError> {
        self.load_keyed(module.hash, module.bytes(), module)
    }

    /// The module `bytes`, with the signature and data segment of `like`. It takes any bytes, so it stays private to
    /// the crate (R-SBX-09): imports are held against the whitelist on every load; validation (R-SBX-07) precedes
    /// compilation on a cache miss.
    #[cfg(test)]
    pub(crate) fn load_bytes(&self, bytes: &[u8], like: &Module) -> Result<Program, LoadError> {
        self.load_keyed(*blake3::hash(bytes).as_bytes(), bytes, like)
    }

    /// The module `bytes`, whose BLAKE3 is `key`: imports checked on every load, validated and compiled the first
    /// time this sandbox sees it.
    fn load_keyed(&self, key: [u8; 32], bytes: &[u8], like: &Module) -> Result<Program, LoadError> {
        whitelisted(bytes, &like.effects)?;
        let known = self.linked.lock().unwrap_or_else(PoisonError::into_inner).get(&key);
        let pre = match known {
            Some(pre) => pre,
            None => {
                #[cfg(test)]
                self.validations.fetch_add(1, Ordering::Relaxed);
                validate(bytes).map_err(LoadError::Internal)?;
                let compiled = self.compiled(bytes)?;
                let pre = self.linker.instantiate_pre(&compiled).map_err(internal)?;
                let mut linked = self.linked.lock().unwrap_or_else(PoisonError::into_inner);
                linked.keep(key, pre, bytes.len())
            }
        };
        Ok(Program {
            pre,
            threads: Arc::clone(&self.threads),
            signature: Arc::clone(&like.signature),
            data_bytes: like.data_bytes(),
            literals: like.literals,
            #[cfg(test)]
            ticks_before_call: 0,
            #[cfg(feature = "test-hooks")]
            scratch_open: 0,
        })
    }

    /// What Cranelift makes of `bytes`: from the cache if it is there, else compiled and kept.
    fn compiled(&self, bytes: &[u8]) -> Result<wasmtime::Module, LoadError> {
        let Some(cache) = &self.cache else {
            self.misses.fetch_add(1, Ordering::Relaxed);
            return wasmtime::Module::from_binary(&self.engine, bytes).map_err(internal);
        };
        let path = cache.path(bytes);
        if let Some(module) = self.cached(cache, &path) {
            self.hits.fetch_add(1, Ordering::Relaxed);
            return Ok(module);
        }
        self.misses.fetch_add(1, Ordering::Relaxed);
        let module = wasmtime::Module::from_binary(&self.engine, bytes).map_err(internal)?;
        if let Ok(serialized) = module.serialize() {
            cache.write(&path, &serialized);
        }
        Ok(module)
    }

    /// The compiled module kept at `path`, if `path` is a file of the cache directory that this engine wrote. One
    /// that does not load is deleted, and the caller compiles (R-SBX-14). Off Unix there is no disk cache (D-120).
    #[cfg(unix)]
    fn cached(&self, cache: &Cache, path: &Path) -> Option<wasmtime::Module> {
        // A refusal has turned the disk cache off (R-SBX-20); the caller compiles.
        let bytes = cache.read(path).ok()??;
        // SAFETY: a compiled module is native code that Wasmtime runs as it is, so the bytes must be ones Wasmtime
        // made. What `Cache::read` checked, and nothing more (Unix only; there is no disk cache elsewhere): the
        // directory given to the sandbox, a `CacheDir` and so absolute, with no `.` or `..` component, and outside the
        // project resolved both when it was given and again once made, just before this open (R-SBX-14, T-11), opened
        // without following a symbolic link in its last component, is, by `fstat` of that handle, a directory owned by
        // this process's effective user with no permission bit for group or others; the file, a name of the form
        // `<BLAKE3 of the module>-<compatibility hash>.cwasm` directly in it, opened through that handle without
        // following a symbolic link, is, by `fstat` of its own handle, a regular file of the same owner that neither
        // group nor others can write (R-SBX-20, D-120). The bytes are read from that handle into memory, so no swap
        // after the checks reaches them. Only this user, or root, could have put them there; Velme writes a file there
        // only whole, `0600`, by rename. Extended ACLs (macOS) are not checked: only the owner or root can set one on a
        // `0700` directory, so they are out of scope (T-11). Wasmtime checks again that it was made by this version and
        // configuration of the engine, which is no defence against crafted bytes.
        #[allow(unsafe_code)]
        let module = unsafe { wasmtime::Module::deserialize(&self.engine, &bytes) };
        if module.is_err() {
            cache.discard(path);
        }
        module.ok()
    }

    #[cfg(not(unix))]
    fn cached(&self, _cache: &Cache, _path: &Path) -> Option<wasmtime::Module> {
        None
    }
}

/// `VL0801` for the first import of the module `bytes` that the whitelist does not have (R-SBX-09, INV-4).
fn whitelisted(bytes: &[u8], effects: &[String]) -> Result<(), LoadError> {
    for payload in Parser::new(0).parse_all(bytes) {
        let Payload::ImportSection(section) = payload.map_err(internal)? else {
            continue;
        };
        let has_request = Import::EffectRequest.allowed(effects, false)
            && section.clone().into_imports().filter_map(Result::ok).any(|import| {
                import.module == abi::IMPORT_MODULE
                    && import.name == Import::EffectRequest.name()
                    && matches!(import.ty, wasmparser::TypeRef::Func(_))
            });
        for import in section.into_imports() {
            let import = import.map_err(internal)?;
            let allowed = import.module == abi::IMPORT_MODULE
                && Import::ALL
                    .iter()
                    .any(|i| i.name() == import.name && i.allowed(effects, has_request));
            if !allowed {
                return Err(LoadError::Denied {
                    import: format!("{}.{}", import.module, import.name),
                });
            }
        }
    }
    Ok(())
}

/// A loaded module: compiled once, run in a fresh store and instance each time, so no state passes between two
/// invocations (`runtime/31` §6). A clone is the same program.
#[derive(Clone)]
pub struct Program {
    pre: InstancePre<Host>,
    /// The sandbox's run threads.
    threads: Arc<Threads>,
    signature: Arc<Signature>,
    data_bytes: u32,
    literals: Literals,
    /// Ticks of the epoch the tests force between instantiating the module and calling it, so the host's own setup
    /// meets a deadline whatever the ticker does.
    #[cfg(test)]
    ticks_before_call: u64,
    /// Bytes of the scratch stack the tests open before the call, as the interpreter's `push_scratch` does, so a
    /// leaf meets the stack's budget at the nesting the validator allows (R-SBX-19).
    #[cfg(feature = "test-hooks")]
    scratch_open: u32,
}

/// What a run thread gives back: the run, or the panic of the host that ended it.
type Outcome = Result<Run, Box<dyn Any + Send>>;

/// One invocation, sent to a run thread: whether the thread may take another.
type Job = Box<dyn FnOnce() -> bool + Send>;

/// How long a run thread, or its caller, polls for what the other sends before it sleeps: a thread woken from sleep
/// costs more than most runs take, so a run finishes, and the next one starts, while the other side still looks.
const POLL: Duration = Duration::from_micros(200);

/// Whether polling can pay: only with a second CPU to run the other side meanwhile. On one, or under a CPU quota of
/// one, the poll would take the time of the thread it waits for.
fn polls() -> bool {
    static POLLS: OnceLock<bool> = OnceLock::new();
    *POLLS.get_or_init(|| thread::available_parallelism().is_ok_and(|cpus| cpus.get() >= 2))
}

/// The next message on `channel`, polled for [`POLL`] before waiting where that can pay.
fn soon<T>(channel: &Receiver<T>) -> Result<T, mpsc::RecvError> {
    if !polls() {
        return channel.recv();
    }
    let start = std::time::Instant::now();
    loop {
        match channel.try_recv() {
            Ok(message) => return Ok(message),
            Err(mpsc::TryRecvError::Disconnected) => return Err(mpsc::RecvError),
            Err(mpsc::TryRecvError::Empty) if start.elapsed() < POLL => std::hint::spin_loop(),
            Err(mpsc::TryRecvError::Empty) => return channel.recv(),
        }
    }
}

/// The threads modules run on, each with the stack of [`THREAD_STACK_BYTES`]: made when a run finds none idle, and at
/// most [`MAX_WASM_RUNS`] kept for the next runs, so a run does not pay for a thread (D-133). A thread holds nothing
/// of a run once it is done, since each run has a store of its own (`runtime/31` §6); one whose run panicked is not
/// kept (D-120).
///
/// How many run at once is bounded by the runtime, which lets at most [`MAX_WASM_RUNS`] bodies run on WASM at a time;
/// the sandbox makes a thread for each run that finds none idle, however many that is, and keeps only that many.
#[derive(Default)]
struct Threads {
    idle: Mutex<Vec<Sender<Job>>>,
}

impl Threads {
    /// The thread `job` was handed to: an idle one, or a new one, also when the idle one has ended; `None` if no new
    /// one can be made.
    fn hand(&self, job: Job) -> Option<Sender<Job>> {
        let idle = self.idle.lock().unwrap_or_else(PoisonError::into_inner).pop();
        let job = match idle {
            Some(thread) => match thread.send(job) {
                Ok(()) => return Some(thread),
                Err(SendError(job)) => job,
            },
            None => job,
        };
        let thread = Threads::spawn()?;
        thread.send(job).ok()?;
        Some(thread)
    }

    /// A new thread, waiting for its first job.
    fn spawn() -> Option<Sender<Job>> {
        let (send, jobs) = mpsc::channel::<Job>();
        let work = move || {
            // It ends with its sender, once the sandbox and every program of it are dropped, or after a panic.
            while let Ok(job) = soon(&jobs) {
                if !job() {
                    break;
                }
            }
        };
        thread::Builder::new()
            .name("velme-wasm".to_owned())
            .stack_size(THREAD_STACK_BYTES)
            .spawn(work)
            .ok()?;
        Some(send)
    }

    /// Keeps `thread`, whose run is done, unless [`MAX_WASM_RUNS`] are kept already.
    fn give_back(&self, thread: Sender<Job>) {
        let mut idle = self.idle.lock().unwrap_or_else(PoisonError::into_inner);
        if idle.len() < MAX_WASM_RUNS {
            idle.push(thread);
        }
    }

    /// How many are kept, for the tests.
    #[cfg(test)]
    fn idle(&self) -> usize {
        self.idle.lock().unwrap_or_else(PoisonError::into_inner).len()
    }

    /// Keeps a thread that has ended, as if it were idle, for the tests.
    #[cfg(test)]
    fn keep_ended(&self) {
        let (send, _) = mpsc::channel::<Job>();
        self.idle.lock().unwrap_or_else(PoisonError::into_inner).push(send);
    }
}

#[cfg(test)]
impl Program {
    pub(crate) fn with_ticks_before_call(self, ticks: u64) -> Program {
        Program {
            ticks_before_call: ticks,
            ..self
        }
    }
}

#[cfg(feature = "test-hooks")]
impl Program {
    /// The same program, run with `bytes` of its scratch stack already open, as the interpreter's `push_scratch`
    /// opens them: a test seam, so a leaf meets the stack's budget at the nesting the validator allows (R-SBX-19).
    #[must_use]
    pub fn with_scratch_open(self, bytes: u32) -> Program {
        Program {
            scratch_open: bytes,
            ..self
        }
    }
}

impl std::fmt::Debug for Program {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Program").finish_non_exhaustive()
    }
}

/// What the host uses of an instance (R-SBX-03).
struct Exports {
    memory: Memory,
    alloc: TypedFunc<i32, i32>,
    run: TypedFunc<i32, i32>,
    fuel_left: Global,
    memory_left: Global,
    reason: Global,
    depth_left: Global,
}

impl Exports {
    fn of(instance: &Instance, store: &mut Store<Host>) -> Option<Exports> {
        Some(Exports {
            memory: instance.get_memory(&mut *store, abi::MEMORY)?,
            alloc: instance.get_typed_func(&mut *store, abi::ALLOC).ok()?,
            run: instance.get_typed_func(&mut *store, abi::RUN).ok()?,
            fuel_left: instance.get_global(&mut *store, abi::FUEL_LEFT)?,
            memory_left: instance.get_global(&mut *store, abi::MEMORY_LEFT)?,
            reason: instance.get_global(&mut *store, abi::REASON)?,
            depth_left: instance.get_global(&mut *store, abi::DEPTH_LEFT)?,
        })
    }
}

impl Program {
    /// Runs the goal on `inputs`, one per input in declared order, within `limits`, stopped from outside by
    /// `interrupt`, the run's watchdog: the value, fuel and memory the interpreter gives, or the same failure
    /// (INV-3). `VL0603` is the one outcome that is not reproducible (D-10).
    ///
    /// `limits` must be within [`Limits::SYSTEM`], as the runtime's always are: the engine reserves the address space
    /// of a run at the system cap (D-120), and a run given more costs a move of its memory each time it grows.
    ///
    /// # Panics
    ///
    /// Only if the host panics on the run's thread: that panic goes on in the caller's thread.
    pub fn run(&self, inputs: &[Value], limits: Limits, interrupt: &Interrupt) -> Run {
        self.run_with_effects(inputs, limits, interrupt, (None, Vec::new()))
    }

    /// Runs with the runtime's handler and invocation path; the store owns them until the run ends (D-204).
    pub fn run_with_effects(
        &self,
        inputs: &[Value],
        limits: Limits,
        interrupt: &Interrupt,
        effects: (Option<Arc<dyn EffectHandler>>, Vec<InvocationStep>),
    ) -> Run {
        // A thread of its own, so the module has the whole of its stack whatever thread asks (D-113, D-120).
        let (send, outcome): (_, Receiver<Outcome>) = mpsc::channel();
        let (program, inputs, interrupt) = (self.clone(), inputs.to_vec(), interrupt.clone());
        let job: Job = Box::new(move || {
            // The run's store and instance are `invoke`'s own, dropped when it returns: before the outcome is sent,
            // so nothing of this run is left on the thread when the next one is handed to it (`runtime/31` §6).
            let run = panic::catch_unwind(AssertUnwindSafe(|| {
                program.invoke(&inputs, limits, &interrupt, effects)
            }));
            let survived = run.is_ok();
            let _ = send.send(run);
            survived
        });
        let Some(thread) = self.threads.hand(job) else {
            return Run::internal();
        };
        match soon(&outcome) {
            Ok(Ok(run)) => {
                self.threads.give_back(thread);
                run
            }
            // A bug of the host, not of the module: it is not hidden as `VL0607`, and its thread is not kept.
            Ok(Err(panic)) => panic::resume_unwind(panic),
            Err(_) => Run::internal(),
        }
    }

    pub(crate) fn invoke(
        &self,
        inputs: &[Value],
        limits: Limits,
        interrupt: &Interrupt,
        effects: (Option<Arc<dyn EffectHandler>>, Vec<InvocationStep>),
    ) -> Run {
        let mut run = Run::internal();
        let Ok(image) = Image::new(&self.signature, inputs) else {
            return run;
        };
        let memory = memory_limit(limits.memory, image.len(), self.data_bytes);
        run.wasmtime_fuel.given = backstop_fuel(limits.fuel, memory);
        let host = Host {
            effects: effects.0,
            path: effects.1,
            ordinal: 0,
            staged: None,
            signature: Arc::clone(&self.signature),
            limits,
            heap_start: SCRATCH_BYTES.saturating_add(self.data_bytes).next_multiple_of(8),
            guard: Guard {
                memory: usize::try_from(memory).unwrap_or(usize::MAX),
            },
            interrupt: interrupt.clone(),
            started: false,
            map_allowance: 0,
            scan_allowance: 0,
            scan_work: None,
            #[cfg(test)]
            imports: [0; Import::ALL.len()],
        };
        let mut store = Store::new(self.pre.module().engine(), host);
        store.limiter(|host| &mut host.guard);
        store.epoch_deadline_callback(|context| {
            let host = context.data();
            Ok(if host.started && host.interrupt.stopped() {
                UpdateDeadline::Interrupt
            } else {
                UpdateDeadline::Continue(1)
            })
        });
        store.set_epoch_deadline(1);
        // The setup has a bound of its own, and what it uses comes out of the run's backstop (R-SBX-07).
        let setup_fuel = SETUP_FUEL.saturating_add(memory);
        if store.set_fuel(setup_fuel).is_err() {
            return run;
        }
        let Ok(instance) = self.pre.instantiate(&mut store) else {
            return run;
        };
        #[cfg(test)]
        for _ in 0..self.ticks_before_call {
            store.engine().increment_epoch();
        }
        let Some(exports) = Exports::of(&instance, &mut store) else {
            return run;
        };
        // What the result may take, charged or not (R-SBX-11, D-120): the inputs and the literals are nobody's
        // charge (D-53, D-83). An item of a list of `Nothing` has no size; each one a run makes costs a unit of fuel.
        let bytes = limits
            .memory
            .saturating_add(image.logical())
            .saturating_add(self.literals.bytes)
            .saturating_add(RESULT_SLACK_BYTES);
        let sizeless = image.sizeless().saturating_add(self.literals.sizeless);
        // A setup out of its fuel is a Velme bug, as any other setup failure is (`VL0607`).
        let Ok(base) = prepare(&exports, &mut store, image, limits) else {
            return run;
        };
        #[cfg(feature = "test-hooks")]
        if exports
            .memory
            .write(&mut store, abi::BASE_OPEN as usize, &self.scratch_open.to_le_bytes())
            .is_err()
        {
            return run;
        }
        let setup = setup_fuel.saturating_sub(store.get_fuel().unwrap_or(0));
        if store.set_fuel(run.wasmtime_fuel.given.saturating_sub(setup)).is_err() {
            return run;
        }
        // The first deadline is the call itself: a run that starts past its time is stopped before it runs, and from
        // then on the watchdog is asked at every tick (D-115).
        store.data_mut().started = true;
        store.set_epoch_deadline(0);
        run.started = true;
        let called = exports.run.call(&mut store, base);
        #[cfg(test)]
        {
            run.imports = store.data().imports;
        }
        run.wasmtime_fuel.map_allowance = store.data().map_allowance;
        run.wasmtime_fuel.scan_allowance = store.data().scan_allowance;
        run.wasmtime_fuel.given += run.wasmtime_fuel.map_allowance + run.wasmtime_fuel.scan_allowance;
        run.wasmtime_fuel.used = run.wasmtime_fuel.given.saturating_sub(store.get_fuel().unwrap_or(0));
        let left = |global: &Global, store: &mut Store<Host>| global.get(store).i64().map(i64::cast_unsigned);
        let fuel_left = left(&exports.fuel_left, &mut store);
        let memory_left = left(&exports.memory_left, &mut store);
        let reason = exports.reason.get(&mut store).i32();
        let depth_left = exports.depth_left.get(&mut store).i32();
        let (Some(fuel_left), Some(memory_left), Some(reason), Some(depth_left)) =
            (fuel_left, memory_left, reason, depth_left)
        else {
            return run;
        };
        // A module never has more left than it was given, nor a depth below none (R-SBX-11).
        let depth = i32::try_from(MAX_RECURSION_DEPTH).unwrap_or(i32::MAX);
        if fuel_left > limits.fuel || memory_left > limits.memory || !(0..=depth).contains(&depth_left) {
            return run;
        }
        run.spent = Spent {
            fuel: limits.fuel - fuel_left,
            memory: limits.memory - memory_left,
        };
        let memory = exports.memory.data(&store);
        match called {
            // A module that raised something does not return, and every `apply` gave its frame back (R-SBX-11).
            Ok(at)
                if reason == Reason::None.code()
                    && depth_left == depth
                    && store.data().staged.is_none()
                    && store.data().map_allowance == 0
                    && store.data().scan_allowance == 0 =>
            {
                let items = sizeless.saturating_add(run.spent.fuel);
                let mut reader = Reader::new(memory, &self.signature.types, bytes, items);
                if let Ok(value) = reader.output(&self.signature.output, at.cast_unsigned()) {
                    run.result = Ok(value);
                }
            }
            Ok(_) => {}
            Err(error) => {
                let left = (fuel_left, memory_left, depth_left);
                if let Some(kept) = error.downcast_ref::<EffectFailure>() {
                    if let Some(elements) = visiting(memory) {
                        let mut failure = kept.0.clone();
                        failure.elements.extend(elements);
                        run.result = Err(failure);
                    }
                } else if let Some((error, backstop)) = classify(&error, reason, left, limits, memory)
                    && let Some(elements) = visiting(memory)
                {
                    run.result = Err(Failure { error, elements });
                    run.backstop = backstop;
                }
            }
        }
        if run.result.is_err()
            && let Some(scan) = &store.data().scan_work
            && scan.remaining.saturating_sub(fuel_left) < scan.cost
        {
            run.wasmtime_fuel.terminal_scan_work = scan.bound;
        }
        run
    }
}

/// Room in the result's budget for an output that is a scalar, which nobody is charged for (D-89).
const RESULT_SLACK_BYTES: u64 = 64;

/// Sets the limits and writes the inputs: the address to call `velme_run` with (R-SBX-03).
fn prepare(exports: &Exports, store: &mut Store<Host>, image: Image, limits: Limits) -> wasmtime::Result<i32> {
    exports
        .fuel_left
        .set(&mut *store, Val::I64(limits.fuel.cast_signed()))?;
    exports
        .memory_left
        .set(&mut *store, Val::I64(limits.memory.cast_signed()))?;
    let depth = i32::try_from(MAX_RECURSION_DEPTH)?;
    exports.depth_left.set(&mut *store, Val::I32(depth))?;
    let corrupt = || wasmtime::Error::msg("the inputs do not fit the module's memory");
    let base = exports.alloc.call(&mut *store, image.len().cast_signed())?;
    let bytes = image.placed(base.cast_unsigned()).map_err(|_| corrupt())?;
    exports
        .memory
        .write(&mut *store, base.cast_unsigned() as usize, &bytes)?;
    Ok(base)
}

/// Why the module stopped, in the order of R-SBX-11, and the backstop that fired if one did; `None` for `VL0607`.
fn classify(
    error: &wasmtime::Error,
    reason: i32,
    (fuel_left, memory_left, depth_left): (u64, u64, i32),
    limits: Limits,
    memory: &[u8],
) -> Option<(Error, Option<Backstop>)> {
    let out_of_fuel = Error::OutOfFuel { max_fuel: limits.fuel };
    let out_of_memory = Error::OutOfMemory {
        max_memory: limits.memory,
    };
    if let Some(ImportFailure(kept)) = error.downcast_ref() {
        return Some((Error::Builtin(kept.clone()), None));
    }
    match error.downcast_ref::<Trap>()? {
        Trap::Interrupt => Some((Error::Interrupted, None)),
        Trap::OutOfFuel => Some((out_of_fuel, Some(Backstop::Fuel))),
        Trap::UnreachableCodeReached => match Reason::from_code(reason)? {
            // A limit the module hit leaves its global at 0 (R-SBX-05).
            Reason::OutOfFuel if fuel_left == 0 => Some((out_of_fuel, None)),
            Reason::OutOfMemory if memory_left == 0 => Some((out_of_memory, None)),
            Reason::GrowRefused => Some((out_of_memory, Some(Backstop::Memory))),
            // An `apply` traps on finding no frame left; the interpreter's failure, so the wording is identical.
            Reason::TooDeep if depth_left == 0 => Some((
                Error::TooDeep {
                    max_depth: MAX_RECURSION_DEPTH,
                },
                None,
            )),
            // The interpreter's failure for the same push, so the wording is identical (D-114).
            Reason::ScratchFull => Some((
                Error::ScratchFull {
                    max_bytes: SCRATCH_STACK_BYTES,
                },
                None,
            )),
            // `split`'s own failure, worded as the interpreter's (D-198).
            Reason::EmptySeparator => Some((Error::Builtin(velme_builtins::Error::empty_separator()), None)),
            // D-233 distinguishes capped text scans from exact counts of other list producers.
            Reason::ListTooLong => {
                let (length, capped) = marshalled_count(memory)?;
                let error = list_error(length, capped, u64::from(crate::list_limit()))?;
                Some((Error::Builtin(error), None))
            }
            Reason::EmptyReplacement
            | Reason::FractionalIndex
            | Reason::IndexOutOfRange
            | Reason::FractionalBound
            | Reason::InvalidPlaces
            | Reason::InvalidDate
            | Reason::InvalidAddDays
            | Reason::InvalidAddMonths
            | Reason::InvalidAddYears => {
                let word = |index: usize| -> Option<u64> {
                    let top = u32::from_le_bytes(*memory.get(BASE_TOP as usize..)?.first_chunk::<4>()?) as usize;
                    let at = top.checked_add(FRAME_MARSHAL as usize)?.checked_add(index * 8)?;
                    Some(u64::from_le_bytes(*memory.get(at..)?.first_chunk::<8>()?))
                };
                let number = |i| Number::from_bits(word(i)?, word(i + 1)?).ok();
                let op = match Reason::from_code(reason)? {
                    Reason::EmptyReplacement => "replace an empty text".into(),
                    Reason::FractionalIndex => "a list index must be a whole number".into(),
                    Reason::IndexOutOfRange => ArithmeticOp::list_index(number(0)?, word(2)?),
                    Reason::FractionalBound => "slice a list with a bound that is not a whole number".into(),
                    Reason::InvalidPlaces => ArithmeticOp::round(number(0)?, number(2)?),
                    date_reason => {
                        // Only render a trapped arithmetic error. A successful or invalidly encoded call is corrupt.
                        let (function, args) = match date_reason {
                            Reason::InvalidDate => (
                                Function::Date,
                                vec![number(0)?.into(), number(2)?.into(), number(4)?.into()],
                            ),
                            Reason::InvalidAddDays | Reason::InvalidAddMonths | Reason::InvalidAddYears => {
                                let function = match date_reason {
                                    Reason::InvalidAddDays => Function::AddDays,
                                    Reason::InvalidAddMonths => Function::AddMonths,
                                    _ => Function::AddYears,
                                };
                                let date = velme_builtins::Date::from_day_number(number(0)?.to_i64()?)?;
                                (function, vec![Value::Date(date), number(2)?.into()])
                            }
                            _ => return None,
                        };
                        let error = function.call(&args, u64::MAX, u64::MAX).err()?;
                        return matches!(error, velme_builtins::Error::Arithmetic { .. })
                            .then_some((Error::Builtin(error), None));
                    }
                };
                Some((Error::Builtin(velme_builtins::Error::Arithmetic { op }), None))
            }
            Reason::None | Reason::OutOfFuel | Reason::OutOfMemory | Reason::Internal | Reason::TooDeep => None,
        },
        _ => None,
    }
}

/// The `i64` in the marshalling bytes of the top frame, the base frame's when none is open: where a module leaves
/// the item count of a list past `max_list_size`, then 1 for a capped count or 0 for an exact one, before reason 8
/// (D-198, D-233).
fn marshalled_count(memory: &[u8]) -> Option<(u64, u64)> {
    let top = memory.get(BASE_TOP as usize..)?.first_chunk::<4>()?;
    let at = (u32::from_le_bytes(*top) as usize).checked_add(FRAME_MARSHAL as usize)?;
    // An `i64` the module wrote: a negative one is no count.
    let count = u64::try_from(i64::from_le_bytes(*memory.get(at..)?.first_chunk::<8>()?)).ok()?;
    let capped = u64::from_le_bytes(*memory.get(at.checked_add(8)?..)?.first_chunk::<8>()?);
    Some((count, capped))
}

/// The index of the element each collection node was visiting when the module stopped, innermost first
/// (R-BLT-07, R-SBX-19); `None` if a frame holds what no run leaves there.
fn visiting(memory: &[u8]) -> Option<Vec<usize>> {
    let mut elements = Vec::new();
    let mut corrupt = false;
    walk(memory, |_, visiting| {
        match u64::from(visiting) {
            0 => {}
            next if next <= MAX_LIST_SIZE => elements.extend(usize::try_from(next - 1).ok()),
            _ => corrupt = true,
        }
        corrupt
    })?;
    (!corrupt).then_some(elements)
}

/// Walks the scratch-stack frames from the top frame through their links, innermost first, giving `visit` each one's
/// address and visiting index until it says to stop (R-SBX-19). `None` if a frame is not inside the stack or its link
/// is not below it (R-SBX-11): links only go down, so the walk ends.
fn walk(memory: &[u8], mut visit: impl FnMut(u32, u32) -> bool) -> Option<()> {
    let word = |at: u32| -> Option<u32> {
        let at = at as usize;
        Some(u32::from_le_bytes(*memory.get(at..at.checked_add(4)?)?.first_chunk()?))
    };
    let mut frame = word(BASE_TOP)?;
    // The base frame, at 0, ends the chain.
    while frame != 0 {
        if !(BASE_FRAME_BYTES..=abi::SCRATCH_BYTES - FRAME_AREA).contains(&frame) {
            return None;
        }
        if visit(frame, word(frame + FRAME_VISITING)?) {
            return Some(());
        }
        let link = word(frame + FRAME_LINK)?;
        if link >= frame {
            return None;
        }
        frame = link;
    }
    Some(())
}

/// The error reason 8's count and flag name, if they can name one: a capped count is the first past the limit
/// (R-SBX-05). The module's memory is untrusted.
pub(crate) fn list_error(length: u64, capped: u64, limit: u64) -> Option<velme_builtins::Error> {
    if length <= limit {
        return None;
    }
    match capped {
        0 => Some(velme_builtins::Error::ListTooLong {
            length: Number::from(length),
        }),
        1 if length == limit + 1 => Some(velme_builtins::Error::ListCountCapped { max: limit }),
        _ => None,
    }
}
