//! The interface of an emitted module and the layout of its memory, shared by the emitter and the host (`runtime/31`
//! §3, §5): the exports, the imports whitelist, the trap reasons and the scratch stack. Defined once (CC-CONST-01).

use velme_builtins::execution::{SCRATCH_FRAME_BYTES, SCRATCH_ITEM_BYTES};
use velme_builtins::limits::{MAX_LIST_SIZE, SCRATCH_STACK_BYTES};

use crate::code::V;

/// The export of the linear memory (R-SBX-03).
pub const MEMORY: &str = "memory";

/// The export `velme_alloc(size: i32) -> i32`: uncharged room for the host to write the inputs in (R-SBX-03).
pub const ALLOC: &str = "velme_alloc";

/// The allocator's next free address: mutable by the module, read-only to the host (R-SBX-08).
pub const HEAP: &str = "velme_heap";

/// The export `velme_run(input_ptr: i32) -> i32`: the goal body, returning the address of the output's slot, which
/// is a record's own and [`RESULT`] for any other type (R-SBX-03).
pub const RUN: &str = "velme_run";

/// The exported mutable `i64` global holding the Velme fuel left, unsigned: the host sets it before `velme_run` and
/// reads it afterwards, also after a trap (R-SBX-03, D-113).
pub const FUEL_LEFT: &str = "velme_fuel_left";

/// The exported mutable `i64` global holding the bytes left to allocate, unsigned (R-SBX-03, D-113).
pub const MEMORY_LEFT: &str = "velme_memory_left";

/// The exported mutable `i32` global holding the [`Reason`] of a trap the module raised itself (R-SBX-03, D-113).
pub const REASON: &str = "velme_reason";

/// The exported mutable `i32` global holding the frames of local recursion an `apply` may still open: the host sets
/// it to `max_recursion_depth` before `velme_run` (R-SBX-03, D-184).
pub const DEPTH_LEFT: &str = "velme_depth_left";

/// The module name of every import (`runtime/31` §5).
pub const IMPORT_MODULE: &str = "velme";

/// Why a module trapped, as `velme_reason` holds it (R-SBX-05, R-SBX-11). A failure an import raises — `VL0602`,
/// `VL0606` — is kept by the host, which has the operands its message names, and leaves the reason at `None`
/// (R-SBX-06). Emitted `split` and `decode` raise their own two, whose messages the host words (D-198).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// The module raised nothing: it finished, an import failed, or the trap is Wasmtime's own.
    None,
    /// `VL0601`: a fuel charge passed `velme_fuel_left`, which is now 0.
    OutOfFuel,
    /// `VL0604`: a memory charge passed `velme_memory_left`, which is now 0.
    OutOfMemory,
    /// `VL0607`: the module met a state its own code rules out, such as a list longer than `max_list_size`.
    Internal,
    /// The host refused to grow the linear memory: the `StoreLimits` backstop (`runtime/31` §6, R-SBX-12).
    GrowRefused,
    /// `VL0610`: an `apply` found `velme_depth_left` at 0, so its function's body would be one frame past
    /// `max_recursion_depth`, and it never ran (`runtime/31` §4, D-184).
    TooDeep,
    /// `VL0610`: a collection node's push would take the scratch stack past `SCRATCH_STACK_BYTES`, and nothing was
    /// pushed (R-SBX-19, D-184).
    ScratchFull,
    /// `VL0602`: `split` by an empty separator, worded as the interpreter's "split text by an empty separator"
    /// (D-198).
    EmptySeparator,
    /// `VL0606`: a list past `max_list_size`. The emitted code writes two `i64`s into the top frame's marshalling
    /// bytes ([`FRAME_MARSHAL`], the base frame's when none is open): the item count, then 1 for `split`/`split_csv`'s
    /// cap + 1 count or 0 for other producers' exact counts. The host words the failure from them (D-198, D-233).
    ListTooLong,
    /// `VL0602`: `replace` with an empty pattern.
    EmptyReplacement,
    /// `VL0602`: a fractional list index.
    FractionalIndex,
    /// `VL0602`: an index outside the list; marshals its Number and the item count.
    IndexOutOfRange,
    /// `VL0602`: a fractional slice bound.
    FractionalBound,
    /// `VL0602`: invalid places for `round` or `to_fixed`; marshals both Numbers.
    InvalidPlaces,
    /// `VL0602`: invalid `date` arguments; marshals year, month and day.
    InvalidDate,
    /// `VL0602`: invalid `add_days` shift; marshals the day number and shift.
    InvalidAddDays,
    /// `VL0602`: invalid `add_months` shift; marshals the day number and shift.
    InvalidAddMonths,
    /// `VL0602`: invalid `add_years` shift; marshals the day number and shift.
    InvalidAddYears,
}

impl Reason {
    /// Every reason, in code order.
    pub const ALL: [Reason; 18] = [
        Reason::None,
        Reason::OutOfFuel,
        Reason::OutOfMemory,
        Reason::Internal,
        Reason::GrowRefused,
        Reason::TooDeep,
        Reason::ScratchFull,
        Reason::EmptySeparator,
        Reason::ListTooLong,
        Reason::EmptyReplacement,
        Reason::FractionalIndex,
        Reason::IndexOutOfRange,
        Reason::FractionalBound,
        Reason::InvalidPlaces,
        Reason::InvalidDate,
        Reason::InvalidAddDays,
        Reason::InvalidAddMonths,
        Reason::InvalidAddYears,
    ];

    /// The value of `velme_reason`.
    pub fn code(self) -> i32 {
        match self {
            Reason::None => 0,
            Reason::OutOfFuel => 1,
            Reason::OutOfMemory => 2,
            Reason::Internal => 3,
            Reason::GrowRefused => 4,
            Reason::TooDeep => 5,
            Reason::ScratchFull => 6,
            Reason::EmptySeparator => 7,
            Reason::ListTooLong => 8,
            Reason::EmptyReplacement => 9,
            Reason::FractionalIndex => 10,
            Reason::IndexOutOfRange => 11,
            Reason::FractionalBound => 12,
            Reason::InvalidPlaces => 13,
            Reason::InvalidDate => 14,
            Reason::InvalidAddDays => 15,
            Reason::InvalidAddMonths => 16,
            Reason::InvalidAddYears => 17,
        }
    }

    /// The reason `velme_reason` holds, if `code` is one.
    pub fn from_code(code: i32) -> Option<Reason> {
        Reason::ALL.into_iter().find(|reason| reason.code() == code)
    }
}

/// A host import (`runtime/31` §5, D-112): the whitelist is this enum and nothing else. Each does a constant amount
/// of host work, and a `Number` crosses as two `i64`, `lo` then `hi` (§3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Import {
    /// `num_add: (n, n) -> n`
    NumAdd,
    /// `num_sub: (n, n) -> n`
    NumSub,
    /// `num_mul: (n, n) -> n`
    NumMul,
    /// `num_div: (n, n) -> n`
    NumDiv,
    /// `num_neg: (n) -> n`
    NumNeg,
    /// `num_cmp: (n, n) -> i32`, exactly -1, 0 or 1 as the first is below, equal to or above the second: emitted
    /// code compares the result with those three (D-119).
    NumCmp,
    /// `abs: (n) -> n`
    Abs,
    /// `floor: (n) -> n`
    Floor,
    /// `ceil: (n) -> n`
    Ceil,
    /// `round: (n) -> n`
    Round,
    /// `clamp: (n, n, n) -> n`
    Clamp,
    /// `pow: (n, n) -> n`
    Pow,
    /// `random: (n, n) -> n`
    Random,
    /// `to_text: (n, ptr: i32) -> i32`: writes the text at `ptr`, at most [`MARSHAL_BYTES`], and returns its length.
    ToText,
    /// `range_len: (n) -> i32`: the length of `range(n)`.
    RangeLen,
    /// The frozen clock: `() -> n`.
    EffectNowMs,
    /// The frozen clock as a Date (R-BLT-38).
    EffectToday,
    /// A derived seed: `() -> n`.
    EffectFreshSeed,
    /// Stage an optional Text: `(slot: i32) -> i32`.
    EffectReadText,
    /// Stage a list of Text: `(slot: i32) -> i32`.
    EffectListFiles,
    /// Stage an optional Text: `(slot: i32) -> i32`.
    EffectFetchText,
    /// Stage an HttpResponse: `(slot: i32) -> i32`.
    EffectFetch,
    /// Write the staged result: `(dst: i32, size: i32) -> i32` (D-204).
    EffectTake,
    /// Terminal map comparison work: `(n: i32, weights: i64) -> ()` (D-222).
    MapWork,
    /// Pre-size text scan work: `(bytes: i32) -> ()` (D-234).
    ScanWork,
    /// Prepare a JSON POST, returning true.
    EffectPostJson,
    /// Prepare a text POST, returning true.
    EffectNotify,
    /// Prepare a JSON PUT, returning true.
    EffectPutJson,
    /// Prepare a JSON PATCH, returning true.
    EffectPatchJson,
    /// Prepare a bodyless DELETE, returning true.
    EffectDelete,
    /// Stage an HttpResponse and return its ABI size.
    EffectRequest,
}

const N: [V; 2] = [V::I64; 2];
const NN: [V; 4] = [V::I64; 4];
const NNN: [V; 6] = [V::I64; 6];

impl Import {
    /// Every import in emitter index order. Unused effect imports are removed when the module is encoded.
    pub const ALL: [Import; 31] = [
        Import::NumAdd,
        Import::NumSub,
        Import::NumMul,
        Import::NumDiv,
        Import::NumNeg,
        Import::NumCmp,
        Import::Abs,
        Import::Floor,
        Import::Ceil,
        Import::Round,
        Import::Clamp,
        Import::Pow,
        Import::Random,
        Import::ToText,
        Import::RangeLen,
        Import::EffectNowMs,
        Import::EffectToday,
        Import::EffectFreshSeed,
        Import::EffectReadText,
        Import::EffectListFiles,
        Import::EffectFetchText,
        Import::EffectFetch,
        Import::EffectTake,
        Import::MapWork,
        Import::ScanWork,
        Import::EffectPostJson,
        Import::EffectNotify,
        Import::EffectPutJson,
        Import::EffectPatchJson,
        Import::EffectDelete,
        Import::EffectRequest,
    ];

    /// The import's name under [`IMPORT_MODULE`].
    pub fn name(self) -> &'static str {
        match self {
            Import::NumAdd => "num_add",
            Import::NumSub => "num_sub",
            Import::NumMul => "num_mul",
            Import::NumDiv => "num_div",
            Import::NumNeg => "num_neg",
            Import::NumCmp => "num_cmp",
            Import::Abs => "abs",
            Import::Floor => "floor",
            Import::Ceil => "ceil",
            Import::Round => "round",
            Import::Clamp => "clamp",
            Import::Pow => "pow",
            Import::Random => "random",
            Import::ToText => "to_text",
            Import::RangeLen => "range_len",
            Import::EffectToday => "effect_today",
            Import::EffectNowMs => "effect_now_ms",
            Import::EffectFreshSeed => "effect_fresh_seed",
            Import::EffectReadText => "effect_read_text",
            Import::EffectListFiles => "effect_list_files",
            Import::EffectFetchText => "effect_fetch_text",
            Import::EffectFetch => "effect_fetch",
            Import::EffectTake => "effect_take",
            Import::MapWork => "map_work",
            Import::ScanWork => "scan_work",
            Import::EffectPostJson => concat!("effect_", "post_json"),
            Import::EffectNotify => concat!("effect_", "notify"),
            Import::EffectPutJson => concat!("effect_", "put_json"),
            Import::EffectPatchJson => concat!("effect_", "patch_json"),
            Import::EffectDelete => concat!("effect_", "delete"),
            Import::EffectRequest => concat!("effect_", "request"),
        }
    }

    /// The effect operation catalog entry, if this import performs an operation (R-SBX-09).
    pub(crate) fn operation(self) -> Option<&'static velme_builtins::EffectOperation> {
        let name = self.name().strip_prefix("effect_")?;
        velme_builtins::EFFECT_OPERATIONS
            .iter()
            .chain(velme_builtins::send::OPERATIONS)
            .find(|op| op.name == name)
    }

    /// Whether the validated goal authorizes this import (D-204).
    pub(crate) fn allowed(self, effects: &[String], has_request: bool) -> bool {
        if self == Import::EffectTake {
            has_request || effects.iter().any(|e| e == "read" || e == "fetch")
        } else {
            self.operation()
                .is_none_or(|op| effects.iter().any(|e| e == op.capability))
        }
    }

    /// Its parameter and result types.
    pub(crate) fn signature(self) -> (&'static [V], &'static [V]) {
        match self {
            Import::NumAdd | Import::NumSub | Import::NumMul | Import::NumDiv | Import::Pow | Import::Random => {
                (&NN, &N)
            }
            Import::NumNeg | Import::Abs | Import::Floor | Import::Ceil | Import::Round => (&N, &N),
            Import::NumCmp => (&NN, &[V::I32]),
            Import::Clamp => (&NNN, &N),
            Import::ToText => (&[V::I64, V::I64, V::I32], &[V::I32]),
            Import::RangeLen => (&N, &[V::I32]),
            Import::EffectNowMs | Import::EffectToday | Import::EffectFreshSeed => (&[], &N),
            Import::EffectReadText | Import::EffectListFiles | Import::EffectFetchText | Import::EffectFetch => {
                (&[V::I32], &[V::I32])
            }
            Import::EffectTake | Import::EffectDelete => (&[V::I32; 2], &[V::I32]),
            Import::EffectPostJson | Import::EffectNotify | Import::EffectPutJson | Import::EffectPatchJson => {
                (&[V::I32; 3], &[V::I32])
            }
            Import::EffectRequest => (&[V::I32; 4], &[V::I32]),
            Import::MapWork => (&[V::I32, V::I64], &[]),
            Import::ScanWork => (&[V::I32], &[]),
        }
    }

    /// Its function index.
    pub(crate) fn index(self) -> u32 {
        self as u32
    }
}

/// The items a list may hold, as the `i32` emitted code counts in.
pub(crate) const LIST_ITEMS: u32 = MAX_LIST_SIZE as u32;

// The scratch region (R-SBX-19, D-184): at address 0 a base frame of `BASE_FRAME_BYTES`, then the scratch stack of
// `SCRATCH_STACK_BYTES`, never bump-allocated. Every collection node pushes a frame there of a `FRAME_AREA` header
// and `AREA_ITEM_BYTES` per item of its list, the interpreter's 64 + 24 × n, and pops it when it ends.

/// Offset in the base frame of the `i32` address of the top frame: 0, the base frame itself, while none is open.
pub const BASE_TOP: u32 = 0;

/// Offset in the base frame of the `i32` count of bytes the open frames take, which is where the next one starts:
/// the interpreter's counter (`runtime/30` R-RUN-39). The memory starts zeroed, so the stack starts empty.
pub const BASE_OPEN: u32 = 8;

/// Size of the base frame: the top frame, the open bytes, the marshalling bytes of code outside any collection node
/// at [`FRAME_MARSHAL`], and the result slot at [`RESULT`]. It is outside the stack's budget.
pub const BASE_FRAME_BYTES: u32 = 88;

/// Where `velme_run` leaves the slot of an output that isn't a record, in the base frame: 24 bytes, the slot and,
/// for a present `T?` other than a record, its `T` right after it at [`RESULT`] + 8 (R-SBX-03).
pub const RESULT: u32 = 64;

/// The bytes of the scratch stack, `SCRATCH_STACK_BYTES`, as the `i32` emitted code counts in.
pub const STACK_BYTES: u32 = SCRATCH_STACK_BYTES as u32;

/// S: the size of the whole region, which starts at address 0 (R-SBX-19).
pub const SCRATCH_BYTES: u32 = BASE_FRAME_BYTES + STACK_BYTES;

/// Offset in a frame of the `i32` that is 0, or 1 + the index of the element the collection node is running its
/// lambda on: the host reads the frames from the top through their links to name the items of a failure (R-BLT-07,
/// D-118).
pub const FRAME_VISITING: u32 = 0;

/// Offset in a frame of the `i32` address of the frame below it, 0 for the base frame.
pub const FRAME_LINK: u32 = 8;

/// Offset in a frame, and in the base frame, of the bytes an import writes into (`to_text`).
pub const FRAME_MARSHAL: u32 = 16;

/// A Text slot has a pointer and length, each one i32.
pub(crate) const TEXT_SLOT_BYTES: u32 = 8;

/// Size of a frame's marshalling bytes: the longest `Number` as text is 31 bytes.
pub const MARSHAL_BYTES: u32 = 48;

/// Size of a frame's header, and the offset of its item area: what the collection node holds while it runs.
pub const FRAME_AREA: u32 = FRAME_MARSHAL + MARSHAL_BYTES;

/// Bytes of the item area per item of the list: a `map` result before it is stored in its list (a `Number?` is the
/// largest, as its tag and its value; a record is a pointer), a `filter` index, or a `sort_by` key of 16 with two
/// `i32` of its order, at `sort_order` and `sort_spare`.
pub const AREA_ITEM_BYTES: u32 = 24;

/// Offset in the item area of `n` items of the `i32` order `sort_by` sorts, after its keys.
pub(crate) const fn sort_order(n: u32) -> u32 {
    16 * n
}

/// Offset in the item area of `n` items of the second `i32` buffer of the merge sort.
pub(crate) const fn sort_spare(n: u32) -> u32 {
    20 * n
}

/// Bytes before a list's items holding its logical size (`runtime/30` §7.1) as an `i64`, so charging a value that
/// holds the list never walks it. Every list has them, the empty one too, so no list's address is 0 (D-119).
pub const LIST_PREFIX: u32 = 8;

/// Bytes at the start of a record's slot holding its logical size as an `i64`, before its fields: charging a value
/// that holds the record reads it, whatever the record's width (D-119).
pub const RECORD_PREFIX: u32 = 8;

// The frames are the interpreter's (R-RUN-39), the region fits an `i32` address, the base frame ends with the
// result slot, and every frame starts 8-aligned.
const _: () = assert!(FRAME_AREA as u64 == SCRATCH_FRAME_BYTES && AREA_ITEM_BYTES as u64 == SCRATCH_ITEM_BYTES);
const _: () = assert!(SCRATCH_STACK_BYTES <= i32::MAX as u64 / 2);
const _: () = assert!(RESULT + 24 == BASE_FRAME_BYTES && BASE_OPEN + 4 <= FRAME_MARSHAL);
const _: () = assert!(BASE_FRAME_BYTES.is_multiple_of(8) && AREA_ITEM_BYTES.is_multiple_of(8));

/// Map header: logical size, count, and padding (runtime/31 §3, D-219).
pub(crate) const MAP_PREFIX: u32 = 16;
/// Entry prefix, followed by its inline key and value slots.
pub(crate) const ENTRY_PREFIX: u32 = 8;
/// Map-builder rows keep a key and a flat value; two i32 position arrays follow the rows.
pub(crate) const MAP_ROW: u32 = 40;
/// Grouping rows keep a key and the sorted start of its group.
pub(crate) const GROUP_ROW: u32 = 24;
/// Offset of a flat value (or a group's sorted start) in a builder row.
pub(crate) const MAP_VALUE: u32 = 16;
/// Each merge position takes four bytes, in each of two buffers.
pub(crate) const MAP_POSITION: u32 = 4;
