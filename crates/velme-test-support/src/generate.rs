//! The typed valid-IR generator (`runtime/31` R-SBX-15, `delivery/51` §2, D-118): from a fuzzer's or a property
//! test's bytes, a leaf goal, its IR and inputs for it, well typed and within the validator's limits (`compiler/21`
//! §7), using every node kind, operator and value built-in there is. [`check`] runs it on both backends, also within
//! limits cut short, so the failures are compared as well as the values. The same bytes give the same goal.

use std::collections::BTreeMap;
use std::sync::Arc;

use arbitrary::Unstructured;
use serde_json::Value as Json;
use velme_builtins::execution::{Limits, Spent};
use velme_builtins::{API_BUILTINS_VERSION, BUILTINS_VERSION};
use velme_diagnostics::Code;
use velme_ir::limits::{MAX_COLLECTION_NESTING, MAX_LIST_ITEMS};
use velme_ir::{
    API_IR_VERSION, BinaryOperator, Goal, IR_VERSION, ItemShape, Lambda, LiteralValue, Node, RecordField, RecordType,
    ReduceLambda, Type, UnaryOperator, decode_str,
};
use velme_runtime::Wasm;

use crate::differential::{Leaf, compare, differential};
use crate::{goal_id, program, valid_ir};

/// The generated goal's name.
const GOAL: &str = "G";

/// How deep an expression grows before its branches end in an input, a local or a literal.
const DEPTH: usize = 8;

/// How many expressions a body grows before the rest end like that.
const BUDGET: usize = 96;

/// Numbers a literal or an input may be: ties to round, values only an exact decimal gets right, and the spellings
/// JSON allows (D-23, D-36).
const NUMBERS: [&str; 18] = [
    "0", "1", "-1", "2", "3", "7", "100", "0.1", "0.2", "0.3", "0.5", "-0.5", "2.4", "2.5", "-2.5", "2.50", "-0", "1e2",
];

/// Numbers at the edges, taken less often since most arithmetic on them fails: of the `Number` range, of its scale,
/// of the 64-bit integers `random` takes (R-TYP-07), and of the common case WASM adds itself (D-126).
const EDGES: [&str; 11] = [
    "123.456",
    "1000000",
    "0.0000000000000000000000000001",
    "3.3333333333333333333333333333",
    "79228162514264337593543950335",
    "-79228162514264337593543950335",
    "9223372036854775807",
    "-9223372036854775808",
    "4611686018427387903",
    "-4611686018427387904",
    "461168601842738790.3",
];

/// Texts a literal or an input may be: empty, multi-byte, escaped, and one long enough to be shown cut short.
const TEXTS: [&str; 10] = [
    "",
    "a",
    "abc",
    "héllo",
    "日本語",
    "🙂",
    "a\"b\\c",
    "line\nbreak\t\u{0}",
    "Lina",
    "the quick brown fox jumps over the lazy dog, and then the quick brown fox jumps over the lazy dog again",
];

/// The `range` counts past a small one: the most a list may hold, one more, and more than a `Number` makes a list of.
const RANGES: [&str; 3] = ["10000", "10001", "1.5"];

/// A generated leaf goal: the program declaring it, its IR, inputs to run it on, and where to cut its limits short.
#[derive(Debug, Clone)]
pub struct Generated {
    /// The Velme source of its record types and signature.
    pub source: String,
    /// Its IR document.
    pub document: String,
    /// Each case's inputs as JSON, one per input in declared order.
    pub inputs: Vec<Vec<String>>,
    /// Eighths of the fuel, then of the memory, a case spent within the system limits, each run within again.
    pub cuts: (u64, u64),
}

impl Generated {
    /// The goal checked and its IR validated, with each case's inputs decoded.
    pub fn leaf(&self) -> Leaf {
        let program = program(&self.source);
        let goal = goal_id(&program, GOAL);
        let ir = valid_ir(&program, &self.document);
        let params = &program.goals[goal.0].params;
        let cases = self
            .inputs
            .iter()
            .map(|case| {
                case.iter()
                    .zip(params)
                    .map(|(text, param)| {
                        decode_str(text, &param.ty, &program).unwrap_or_else(|e| panic!("{text} doesn't decode: {e:?}"))
                    })
                    .collect()
            })
            .collect();
        Leaf {
            name: GOAL.to_owned(),
            program,
            goal,
            ir,
            cases,
        }
    }

    /// The limits cut short from what a case spent within the system's, a fraction of its fuel and then of its
    /// memory, each with the failure it must stop the run with when it is strictly below the figure spent.
    fn cut(&self, spent: Spent) -> impl Iterator<Item = (Limits, Option<Code>)> {
        let fuel = spent.fuel.saturating_mul(self.cuts.0) / 8;
        let memory = spent.memory.saturating_mul(self.cuts.1) / 8;
        [
            (
                Limits { fuel, ..Limits::SYSTEM },
                (fuel < spent.fuel).then_some(Code::BudgetExceeded),
            ),
            (
                Limits {
                    memory,
                    ..Limits::SYSTEM
                },
                (memory < spent.memory).then_some(Code::MemoryLimitExceeded),
            ),
        ]
        .into_iter()
        .filter(|(limits, _)| limits.fuel > 0 && limits.memory > 0)
    }
}

/// `generated` on both backends, case by case: [`differential`], then [`compare`] within each of its cut limits, each
/// cut below what the case spent failing with its limit's code. What differs, with the goal and the inputs, if
/// anything does.
pub fn check(wasm: &Arc<Wasm>, generated: &Generated) -> Result<(), String> {
    let leaf = generated.leaf();
    for inputs in &leaf.cases {
        let shown = |e: String| {
            let document = &generated.document;
            format!(
                "{e}\n  source: {}\n  IR: {document}\n  inputs: {inputs:?}",
                generated.source
            )
        };
        let (_, spent) = differential(wasm, &leaf.program, leaf.goal, &leaf.ir, inputs).map_err(shown)?;
        for (limits, code) in generated.cut(spent) {
            let (result, _) = compare(wasm, &leaf.program, leaf.goal, &leaf.ir, inputs, limits)
                .map_err(|e| shown(format!("within {limits:?}: {e}")))?;
            match (code, result) {
                (None, _) => {}
                (Some(code), Err(diagnostic)) if diagnostic.code == code => {}
                (Some(code), other) => {
                    return Err(shown(format!("within {limits:?}: expected {code:?}, got {other:?}")));
                }
            }
        }
    }
    Ok(())
}

/// A generated leaf goal from fuzz input or a saved corpus entry.
pub fn generate_from_bytes(bytes: &[u8]) -> Generated {
    generate(&mut Unstructured::new(bytes))
}

/// A leaf goal made from `u`'s bytes; fewer bytes make a smaller one, and none a literal of a scalar.
pub fn generate(u: &mut Unstructured<'_>) -> Generated {
    if u.peek_bytes(4) == Some(b"Json") {
        u.bytes(4).expect("the prefix was present");
        return generate_json(u);
    }
    if u.peek_bytes(4) == Some(b"Date") {
        u.bytes(4).expect("the prefix was present");
        return generate_dates(u);
    }

    // A `Keys` prefix makes a `velme/0.6` goal with aliased record fields; without it, as it always generated.
    let keyed = u.peek_bytes(4) == Some(b"Keys");
    if keyed {
        u.bytes(4).expect("the prefix was present");
    }

    let mut g = Generator {
        u,
        keyed,
        keys: Vec::new(),
        records: Vec::new(),
        usable: Vec::new(),
        inputs: Vec::new(),
        scope: Vec::new(),
        fresh: 0,
        depth: 0,
        nesting: 0,
        budget: BUDGET,
        effects: Vec::new(),
    };
    for index in 0..g.pick(4) {
        let earlier: Vec<usize> = (0..index).collect();
        let fields = (0..=g.pick(3)).map(|f| (format!("f{f}"), g.ty(2, &earlier))).collect();
        g.records.push(fields);
    }
    if keyed {
        g.keys = (0..g.records.len()).map(|r| g.aliases(r)).collect();
    }
    let all: Vec<usize> = (0..g.records.len()).collect();
    for i in 0..g.pick(4) {
        let ty = g.ty(2, &all);
        g.inputs.push((format!("i{i}"), ty));
    }
    let output = g.ty(2, &all);
    g.usable = g.reached(&output);
    let body = g.expr(&output);
    let cases = (0..=g.pick(2))
        .map(|_| {
            let inputs = g.inputs.clone();
            inputs.iter().map(|(_, ty)| g.json(ty, 6).to_string()).collect()
        })
        .collect();
    let cuts = (1 + g.pick(7) as u64, 1 + g.pick(7) as u64);
    Generated {
        source: g.source(&output),
        document: g.document(&output, body),
        inputs: cases,
        cuts,
    }
}

/// The 0.6 JSON readers, absent optional fields and omission, on whole, cut, spliced and random texts within cut
/// budgets (R-BLT-41, R-BLT-42, R-BLT-48).
fn generate_json(u: &mut Unstructured<'_>) -> Generated {
    use crate::ir_json::{builtin, decode, input};
    use serde_json::json;
    const DOCS: [&str; 4] = [
        r#"[null, {"x":"é"} ,"\u0063", 1e999, [[],{}], "🙂"]"#,
        r#"{"x":[1,{"x":2}],"":null,"a\"b":"🙂","é":{"\u0078":"\ud83d\ude00"},"z":true}"#,
        r#"{"X":"é","b":[null,{},{"x":null},{"x":"y","k":[1,2]}],"more":{"deep":["\ud83d\ude00"]}}"#,
        r#"{"b":[],"X":null,"c":1.50}"#,
    ];
    const SPLICES: [&str; 12] = [
        "", ",", "]", "}", "\"", "\\", "\\ud800", "null", " \r\n\t", "[", "{", ":",
    ];
    const KEYS: [&str; 5] = ["x", "", "a\"b", "é", "absent"];
    let literal = |s: &str| json!({"kind":"literal","type":{"t":"Text"},"value":s});
    let text = json!({"t":"Text"});
    let optional = |ty: Json| json!({"t":"Optional","of":ty});
    let record = |name: &str| json!({"t":"Record","name":name});
    let list = |ty: Json| json!({"t":"List","of":ty});
    let mut source = format!("language: velme/0.6\ngoal {GOAL}(s: Text) -> ");
    let mut inputs = vec![("s", text.clone())];
    let mut types = serde_json::Map::new();
    let (output, ty, body) = match u.arbitrary::<u8>().unwrap_or(0) % 3 {
        0 => {
            source.push_str("List<Text>?");
            ("", optional(list(text.clone())), builtin("json_items", &[input("s")]))
        }
        1 => {
            source.push_str("Text?");
            let key = u.choose(&KEYS).copied().unwrap_or("x");
            (
                "",
                optional(text.clone()),
                builtin("json_field", &[input("s"), literal(key)]),
            )
        }
        _ => {
            // `R` is in the signature, so `decode` may read into it (D-84).
            source = format!(
                "language: velme/0.6\ntype P:\n    x: Text?\ntype R:\n    a as \"X\": Text?\n    b: List<P?>\n    c: Number?\n\
                 goal {GOAL}(s: Text, r: R?) -> Text"
            );
            inputs.push(("r", optional(record("R"))));
            types.insert("P".into(), json!({"fields":[["x", optional(text.clone())]]}));
            types.insert(
                "R".into(),
                json!({"fields":[["a", optional(text.clone()), "X"], ["b", list(optional(record("P")))],
                    ["c", optional(json!({"t":"Number"}))]]}),
            );
            let mut args = vec![decode(input("s"), record("R"))];
            if u.arbitrary().unwrap_or(true) {
                args.push(literal("omit_nothing"));
            }
            ("", text.clone(), builtin("encode_json", &args))
        }
    };
    source.push_str(output);
    source.push_str(":\n    plan: \"JSON.\"\n");
    let document = json!({"ir_version":API_IR_VERSION,"builtins_version":API_BUILTINS_VERSION,"goal":GOAL,"effects":[],
        "types":types,"domains":{},"inputs":inputs,"output":ty,"body":body});
    let mut cut = || u64::from(u.arbitrary::<u8>().unwrap_or(0) % 8);
    let cuts = (cut(), cut());
    let whole = u.choose(&DOCS).copied().unwrap_or("[]");
    let mut spliced = whole.to_owned();
    let mut at = u.int_in_range(0..=whole.len()).unwrap_or(0);
    while !whole.is_char_boundary(at) {
        at -= 1;
    }
    spliced.insert_str(at, u.choose(&SPLICES).copied().unwrap_or(""));
    let cut_short = whole.get(..at).unwrap_or("").to_owned();
    let raw = String::from_utf8_lossy(u.bytes(u.len()).unwrap_or_default()).into_owned();
    let cases = [whole.to_owned(), spliced, cut_short, raw]
        .into_iter()
        .map(|s| {
            let mut case = vec![json!(s).to_string()];
            case.extend(inputs.iter().skip(1).map(|_| "null".to_owned()));
            case
        })
        .collect();
    Generated {
        source,
        document: document.to_string(),
        inputs: cases,
        cuts,
    }
}

/// Typed 0.4 leaves over Date inputs, literals, collections and effects.
fn generate_dates(u: &mut Unstructured<'_>) -> Generated {
    use serde_json::json;

    let input = |name: &str| json!({"kind":"input","name":name});
    let call = |name: &str, args: Vec<Json>| json!({"kind":"builtin","name":name,"args":args});
    let text = |s: &str| json!({"kind":"literal","type":{"t":"Text"},"value":s});
    let selector = u.arbitrary::<u8>().unwrap_or(0) % 21;
    let patterns = ["%Y-%m-%d", "%d/%m/%Y", "%Y%-m%%%d", "%Y年%-m月%-d日"];
    let pattern = *u.choose(&patterns).unwrap_or(&patterns[0]);
    let a = input("a");
    let b = input("b");
    let n = input("n");
    let s = input("s");
    let days = json!({"kind":"list","of":{"t":"Date"},"items":[a,b]});
    let (output, body) = match selector {
        0 => ("Date", json!({"kind":"effect","op":"today","args":[]})),
        1 => ("Date", call("date", vec![n, input("m"), input("d")])),
        2 => ("Date?", call("parse_date", vec![s])),
        3 => ("Date?", call("parse_date", vec![s, text(pattern)])),
        4 => ("Text", call("format_date", vec![a, text(pattern)])),
        5..=7 => (
            "Date",
            call(
                ["add_days", "add_months", "add_years"][(selector - 5) as usize],
                vec![a, n],
            ),
        ),
        8..=10 => (
            "Number",
            call(
                ["days_between", "months_between", "years_between"][(selector - 8) as usize],
                vec![a, b],
            ),
        ),
        11 => ("Number", call("weekday", vec![a])),
        12 => ("Date", call("end_of_month", vec![a])),
        13 => ("Date?", call("minimum", vec![days])),
        14 => ("Date?", call("maximum", vec![days])),
        15 => ("Text", call("to_text", vec![a])),
        16 => ("Text", call("encode_json", vec![days])),
        17 => ("Date?", json!({"kind":"decode","text":s,"as":{"t":"Date"}})),
        18 => (
            "List<Date>",
            json!({"kind":"sort_by","list":days,"key":{"param":"x","body":{"kind":"local","name":"x"}},
            "descending":u.arbitrary::<bool>().unwrap_or(false)}),
        ),
        19 => (
            "Number",
            json!({"kind":"field","of":a,"field":*u.choose(&["year","month","day"]).unwrap_or(&"year")}),
        ),
        _ => (
            "Date",
            json!({"kind":"literal","type":{"t":"Date"},"value":"2000-02-29"}),
        ),
    };
    let (clock, effects) = if selector == 0 {
        ("    effects clock\n", vec!["clock"])
    } else {
        ("", vec![])
    };
    let dates = [
        "0001-01-01",
        "1900-02-28",
        "1969-12-31",
        "1970-01-01",
        "2000-02-29",
        "2026-01-31",
        "9999-12-31",
    ];
    let numbers = ["1", "-1", "0", "2.5", "2000", "1e27", "-1e27"];
    let texts = [
        "  2000-02-29  ",
        "29/02/2000",
        "200002%29",
        "2000年2月29日",
        "\"9999-12-31\"",
        "1900-02-29",
    ];
    let choices = |values: &[&str], u: &mut Unstructured<'_>| u.choose(values).copied().unwrap_or(values[0]).to_owned();
    let cases = (0..2)
        .map(|_| {
            vec![
                json!(choices(&dates, u)).to_string(),
                json!(choices(&dates, u)).to_string(),
                choices(&numbers, u),
                "2".into(),
                "29".into(),
                json!(choices(&texts, u)).to_string(),
            ]
        })
        .collect();
    let output_type = match output {
        "Date?" => json!({"t":"Optional","of":{"t":"Date"}}),
        "List<Date>" => json!({"t":"List","of":{"t":"Date"}}),
        name => json!({"t":name}),
    };
    let document = json!({"ir_version":IR_VERSION,"builtins_version":BUILTINS_VERSION,"goal":GOAL,
        "effects":effects,"types":{},"domains":{},"inputs":[["a",{"t":"Date"}],["b",{"t":"Date"}],
        ["n",{"t":"Number"}],["m",{"t":"Number"}],["d",{"t":"Number"}],["s",{"t":"Text"}]],
        "output":output_type,"body":body});
    let source = format!(
        "language: velme/0.4\n\ngoal {GOAL}(a: Date, b: Date, n: Number, m: Number, d: Number, s: Text) -> {output}:\n{clock}    plan: \"Dates.\"\n"
    );
    Generated {
        source,
        document: document.to_string(),
        inputs: cases,
        cuts: (3, 5),
    }
}

/// Body-only dictionary types and nodes, for validator fuzzing before backend execution support (P6m2/P6m4).
/// This companion to [`generate`] always includes all readers and samples each construction and value type.
/// Callers validate it; they must not pass it to [`check`] until both backends implement these nodes.
pub fn generate_maps(u: &mut Unstructured<'_>) -> Generated {
    use velme_ir::MapLambda;
    let number = |n: i32| Node::Literal {
        ty: Type::Number {},
        value: LiteralValue::from(serde_json::json!(n)),
    };
    let builtin = |name: &str, args| Node::Builtin {
        name: name.to_owned(),
        args,
    };
    let local = |name: &str| Node::Local { name: name.to_owned() };
    let text_key = u.arbitrary::<bool>().unwrap_or(false);
    let (key, sample) = if text_key {
        (
            Type::Text {},
            Node::Literal {
                ty: Type::Text {},
                value: LiteralValue::from(serde_json::json!("é")),
            },
        )
    } else {
        (Type::Number {}, number(1))
    };
    let (mut value, mut example, mut other) = match u.int_in_range(0..=2).unwrap_or(0) {
        0 => (Type::Number {}, number(1), number(7)),
        1 => (
            Type::Optional {
                of: Box::new(Type::Number {}),
            },
            Node::Literal {
                ty: Type::Optional {
                    of: Box::new(Type::Number {}),
                },
                value: LiteralValue::from(serde_json::Value::Null),
            },
            Node::Literal {
                ty: Type::Optional {
                    of: Box::new(Type::Number {}),
                },
                value: LiteralValue::from(serde_json::json!(7)),
            },
        ),
        _ => (
            Type::List {
                of: Box::new(Type::Number {}),
            },
            Node::List {
                of: Type::Number {},
                items: vec![number(1)],
            },
            Node::List {
                of: Type::Number {},
                items: vec![number(7)],
            },
        ),
    };
    // Maps inside values exercise recursive widening, schema serialization and validation.
    for _ in 0..u.int_in_range(0..=2).unwrap_or(0) {
        other = Node::MapLit {
            key: key.clone(),
            value: value.clone(),
            entries: vec![(sample.clone(), other)],
            values: Default::default(),
        };
        example = Node::MapLit {
            key: key.clone(),
            value: value.clone(),
            entries: vec![(sample.clone(), example)],
            values: Default::default(),
        };
        value = Type::Map {
            key: Box::new(key.clone()),
            value: Box::new(value),
        };
    }
    let alternative = Node::Literal {
        ty: key.clone(),
        value: LiteralValue::from(if text_key {
            serde_json::json!("")
        } else {
            serde_json::from_str::<Json>("2.5").expect("constant Number literal")
        }),
    };
    let equal_alternative = if text_key {
        alternative.clone()
    } else {
        Node::Literal {
            ty: key.clone(),
            value: LiteralValue::from(serde_json::from_str::<Json>("2.50").expect("constant Number literal")),
        }
    };
    let items: Vec<_> = (0..u.int_in_range(0..=4).unwrap_or(0))
        .map(|i| match i % 4 {
            1 => alternative.clone(),
            2 => equal_alternative.clone(),
            _ => sample.clone(),
        })
        .collect();
    let count = items.len();
    let list = Node::List { of: key.clone(), items };
    let kind = u.int_in_range(0..=2).unwrap_or(0);
    let annotation = if matches!(value, Type::Number {} | Type::List { .. }) && u.arbitrary().unwrap_or(false) {
        Type::Optional {
            of: Box::new(value.clone()),
        }
    } else {
        value.clone()
    };
    let node = match kind {
        0 => {
            value = Type::List {
                of: Box::new(key.clone()),
            };
            example = list.clone();
            Node::GroupBy {
                list: Box::new(list),
                func: Lambda {
                    param: "x".to_owned(),
                    body: Box::new(local("x")),
                },
            }
        }
        1 => Node::ToMap {
            list: Box::new(Node::List {
                of: Type::Number {},
                items: (0..count).map(|i| number(i as i32)).collect(),
            }),
            values: Default::default(),
            func: MapLambda {
                param: "x".to_owned(),
                key: Box::new(Node::Condition {
                    cond: Box::new(Node::BinaryOp {
                        op: BinaryOperator::Eq,
                        left: Box::new(local("x")),
                        right: Box::new(number(1)),
                    }),
                    then: Box::new(alternative.clone()),
                    otherwise: Box::new(Node::Condition {
                        cond: Box::new(Node::BinaryOp {
                            op: BinaryOperator::Eq,
                            left: Box::new(local("x")),
                            right: Box::new(number(2)),
                        }),
                        then: Box::new(equal_alternative.clone()),
                        otherwise: Box::new(sample.clone()),
                    }),
                }),
                value: Box::new(Node::Condition {
                    cond: Box::new(Node::BinaryOp {
                        op: BinaryOperator::Eq,
                        left: Box::new(local("x")),
                        right: Box::new(number(1)),
                    }),
                    then: Box::new(example.clone()),
                    otherwise: Box::new(other.clone()),
                }),
            },
        },
        _ => Node::MapLit {
            key: key.clone(),
            value: annotation,
            entries: (0..=u.int_in_range(0..=4).unwrap_or(0))
                .map(|i| {
                    (
                        match i % 4 {
                            1 => alternative.clone(),
                            2 => equal_alternative.clone(),
                            _ => sample.clone(),
                        },
                        if i % 2 == 1 { example.clone() } else { other.clone() },
                    )
                })
                .collect(),
            values: Default::default(),
        },
    };
    let body = Node::Let {
        bind: vec![
            ("m".to_owned(), node),
            ("ks".to_owned(), builtin("keys", vec![local("m")])),
            ("vs".to_owned(), builtin("values", vec![local("m")])),
            ("es".to_owned(), builtin("entries", vec![local("m")])),
            (
                "present".to_owned(),
                builtin("contains", vec![local("m"), sample.clone()]),
            ),
            ("found".to_owned(), builtin("get", vec![local("m"), sample.clone()])),
            (
                "defaulted".to_owned(),
                builtin("get", vec![local("m"), sample, example.clone()]),
            ),
            (
                "typed".to_owned(),
                Node::List {
                    of: Type::Entry {
                        key: Box::new(key.clone()),
                        value: Box::new(value.clone()),
                    },
                    items: vec![],
                },
            ),
        ],
        body: Box::new(builtin(
            "encode_json",
            vec![Node::List {
                of: Type::Text {},
                items: vec![
                    builtin("encode_json", vec![local("ks")]),
                    builtin("encode_json", vec![local("present")]),
                    if matches!(value, Type::Map { .. }) {
                        Node::Condition {
                            cond: Box::new(builtin("is_empty", vec![local("found")])),
                            then: Box::new(Node::Literal {
                                ty: Type::Text {},
                                value: LiteralValue::from(serde_json::json!("null")),
                            }),
                            otherwise: Box::new(observe_map_value(
                                Node::Narrow {
                                    of: Box::new(local("found")),
                                    default: Box::new(example),
                                },
                                &value,
                                0,
                            )),
                        }
                    } else {
                        builtin("encode_json", vec![local("found")])
                    },
                    observe_map_value(local("defaulted"), &value, 0),
                    observe_map_value(
                        local("vs"),
                        &Type::List {
                            of: Box::new(value.clone()),
                        },
                        0,
                    ),
                    observe_map_value(
                        local("es"),
                        &Type::List {
                            of: Box::new(Type::Entry {
                                key: Box::new(key),
                                value: Box::new(value),
                            }),
                        },
                        0,
                    ),
                ],
            }],
        )),
    };
    Generated {
        source:"language: velme/0.3\n\ngoal G() -> Text:\n    plan: \"Read maps.\"\n".to_owned(),
        document:serde_json::json!({"ir_version":IR_VERSION,"builtins_version":BUILTINS_VERSION,"goal":"G","effects":[],"types":{},"domains":{},"inputs":[],"output":{"t":"Text"},"body":body}).to_string(),
        inputs:vec![vec![]], cuts:(1,1),
    }
}

// Map/Entry cannot cross encode_json directly; project every key and value before encoding.
fn observe_map_value(node: Node, ty: &Type, depth: usize) -> Node {
    let builtin = |name: &str, args| Node::Builtin {
        name: name.to_owned(),
        args,
    };
    let param = format!("observed{depth}");
    let local = || Node::Local { name: param.clone() };
    let projected = match ty {
        Type::Map { key, value } => {
            return observe_map_value(
                builtin("entries", vec![node]),
                &Type::List {
                    of: Box::new(Type::Entry {
                        key: key.clone(),
                        value: value.clone(),
                    }),
                },
                depth,
            );
        }
        Type::List { of } => Node::Map {
            list: Box::new(node),
            func: Lambda {
                param: param.clone(),
                body: Box::new(observe_map_value(local(), of, depth + 1)),
            },
            items: Default::default(),
        },
        Type::Entry { key, value } => Node::List {
            of: Type::Text {},
            items: vec![
                observe_map_value(
                    Node::FieldGet {
                        of: Box::new(node.clone()),
                        field: "key".to_owned(),
                    },
                    key,
                    depth + 1,
                ),
                observe_map_value(
                    Node::FieldGet {
                        of: Box::new(node),
                        field: "value".to_owned(),
                    },
                    value,
                    depth + 1,
                ),
            ],
        },
        _ => node,
    };
    builtin("encode_json", vec![projected])
}

/// A value type of the generator: `Nothing` only ever appears as the literal `nothing`, which the emitter takes only
/// where a `T?` is wanted.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Ty {
    Number,
    Text,
    Boolean,
    Optional(Box<Ty>),
    List(Box<Ty>),
    /// The record type `R<n>`.
    Record(usize),
}

impl Ty {
    /// `T?`, where `T??` is `T?`.
    fn optional(self) -> Ty {
        match self {
            Ty::Optional(_) => self,
            other => Ty::Optional(Box::new(other)),
        }
    }

    fn list(self) -> Ty {
        Ty::List(Box::new(self))
    }

    fn ir(&self) -> Type {
        match self {
            Ty::Number => Type::Number {},
            Ty::Text => Type::Text {},
            Ty::Boolean => Type::Boolean {},
            Ty::Optional(of) => Type::Optional { of: Box::new(of.ir()) },
            Ty::List(of) => Type::List { of: Box::new(of.ir()) },
            Ty::Record(r) => Type::Record { name: format!("R{r}") },
        }
    }

    fn spelled(&self) -> String {
        match self {
            Ty::Number => "Number".to_owned(),
            Ty::Text => "Text".to_owned(),
            Ty::Boolean => "Boolean".to_owned(),
            Ty::Optional(of) => format!("{}?", of.spelled()),
            Ty::List(of) => format!("List<{}>", of.spelled()),
            Ty::Record(r) => format!("R{r}"),
        }
    }
}

/// One way to grow an expression of a wanted type.
enum Move {
    Leaf,
    If,
    Let,
    Unwrap,
    Field(usize, String),
    Reduce,
    Binary(BinaryOperator),
    Equal(BinaryOperator),
    Unary(UnaryOperator),
    Builtin(&'static str),
    All,
    Any,
    List,
    Map,
    Filter,
    Sort,
    Record,
    Find,
    OrNothing,
    Deep,
    Decode,
    Effect(&'static str),
    FetchField(&'static str),
}

/// The JSON keys an aliased field may take: blank, the prefix serde_json reserves, characters past the BMP, ones that
/// need escapes, and a keyword.
const KEYS: [&str; 6] = [
    "",
    "$serde_json::private::Number",
    "é😀",
    "a \"b\"\\",
    "line\nbreak",
    "type",
];

struct Generator<'u, 'd> {
    u: &'u mut Unstructured<'d>,
    /// Whether this is a `velme/0.6` goal whose fields may have JSON keys of their own.
    keyed: bool,
    /// Each record type's explicit JSON keys, field by field, when `keyed`.
    keys: Vec<Vec<Option<String>>>,
    /// Each record type's fields; `R<n>` refers only to records before it.
    records: Vec<Vec<(String, Ty)>>,
    /// The records the goal's signature reaches, which alone its body may use (R-IR-01).
    usable: Vec<usize>,
    inputs: Vec<(String, Ty)>,
    /// The locals in scope; every name is fresh, so none shadows another (R-IR-12).
    scope: Vec<(String, Ty)>,
    fresh: usize,
    depth: usize,
    /// Collection nodes around the current expression's lambda (R-IR-17, D-79).
    nesting: usize,
    budget: usize,
    effects: Vec<String>,
}

impl Generator<'_, '_> {
    /// A choice among `n`: `0` once the bytes run out, so a generator short of bytes ends every branch.
    fn pick(&mut self, n: usize) -> usize {
        match n.checked_sub(1) {
            None | Some(0) => 0,
            Some(last) => self.u.int_in_range(0..=last).unwrap_or(0),
        }
    }

    /// True one time in `n`, and never once the bytes run out.
    fn rarely(&mut self, n: usize) -> bool {
        n > 1 && self.pick(n) == n - 1
    }

    fn coin(&mut self) -> bool {
        self.pick(2) == 1
    }

    /// The explicit JSON keys of record `r`'s fields, distinct as effective keys: the names passed on to the next
    /// field, or some of [`KEYS`].
    fn aliases(&mut self, r: usize) -> Vec<Option<String>> {
        let names: Vec<String> = self.records[r].iter().map(|(name, _)| name.clone()).collect();
        if names.len() > 1 && self.rarely(3) {
            let next = names.iter().cycle().skip(1).take(names.len());
            return next.cloned().map(Some).collect();
        }
        let mut spare = KEYS.to_vec();
        names
            .iter()
            .map(|_| (self.coin() && !spare.is_empty()).then(|| spare.remove(self.pick(spare.len())).to_owned()))
            .collect()
    }

    /// The explicit JSON key of record `r`'s `f`th field.
    fn alias(&self, r: usize, f: usize) -> Option<&String> {
        self.keys.get(r)?.get(f)?.as_ref()
    }

    /// A type nesting at most `depth` lists and optionals, whose records are among `records`.
    fn ty(&mut self, depth: usize, records: &[usize]) -> Ty {
        let composite = if depth > 0 { 2 } else { 0 };
        let record = usize::from(!records.is_empty());
        let k = self.pick(3 + composite + record);
        match k {
            0 => Ty::Number,
            1 => Ty::Text,
            2 => Ty::Boolean,
            3 | 4 if composite > 0 => {
                let inner = self.ty(depth - 1, records);
                if k == 3 { inner.optional() } else { inner.list() }
            }
            _ => {
                let at = self.pick(records.len());
                records.get(at).map_or(Ty::Number, |r| Ty::Record(*r))
            }
        }
    }

    /// A type for a local, a lambda's element or an operand: its records among those the body may use.
    fn local_ty(&mut self) -> Ty {
        let usable = self.usable.clone();
        self.ty(2, &usable)
    }

    /// The records the inputs and `output` reach, through fields too.
    fn reached(&self, output: &Ty) -> Vec<usize> {
        fn walk(ty: &Ty, records: &[Vec<(String, Ty)>], out: &mut Vec<usize>) {
            match ty {
                Ty::Optional(of) | Ty::List(of) => walk(of, records, out),
                Ty::Record(r) if !out.contains(r) => {
                    out.push(*r);
                    for (_, field) in &records[*r] {
                        walk(field, records, out);
                    }
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        for ty in self.inputs.iter().map(|(_, ty)| ty).chain([output]) {
            walk(ty, &self.records, &mut out);
        }
        out.sort_unstable();
        out
    }

    fn name(&mut self) -> String {
        self.fresh += 1;
        format!("v{}", self.fresh)
    }

    fn number(&mut self) -> Json {
        let text = if self.rarely(6) {
            EDGES[self.pick(EDGES.len())]
        } else if self.coin() {
            return Json::from(self.small(-20, 20));
        } else {
            NUMBERS[self.pick(NUMBERS.len())]
        };
        serde_json::from_str(text).expect("each of NUMBERS and EDGES is JSON")
    }

    /// A whole number from `low` to `high`.
    fn small(&mut self, low: i64, high: i64) -> i64 {
        let span = usize::try_from(high - low).unwrap_or(0);
        low + i64::try_from(self.pick(span + 1)).unwrap_or(0)
    }

    /// The literal `n`.
    fn whole(n: i64) -> Node {
        Node::Literal {
            ty: Type::Number {},
            value: LiteralValue::from(Json::from(n)),
        }
    }

    /// A JSON value of `ty`, whose lists have at most `items` items.
    fn json(&mut self, ty: &Ty, items: usize) -> Json {
        match ty {
            Ty::Number => self.number(),
            Ty::Text => Json::from(TEXTS[self.pick(TEXTS.len())]),
            Ty::Boolean => Json::from(self.coin()),
            Ty::Optional(of) => {
                if self.pick(3) == 0 {
                    Json::Null
                } else {
                    self.json(of, items)
                }
            }
            Ty::List(of) => (0..self.pick(items + 1)).map(|_| self.json(of, items)).collect(),
            Ty::Record(r) => {
                let fields = self.records[*r].clone();
                let object = fields.iter().enumerate().map(|(f, (name, ty))| {
                    let key = self.alias(*r, f).unwrap_or(name).clone();
                    (key, self.json(ty, items))
                });
                Json::Object(object.collect())
            }
        }
    }

    /// `json` as text the way a hand or another program might write it: sometimes with space between the tokens,
    /// characters as `\u` escapes (a pair of surrogates past the BMP), numbers with an exponent, and objects with
    /// members no type declares, holding nested lists and objects, whose brackets rarely don't match.
    fn spell(&mut self, json: &Json) -> String {
        let mut out = String::new();
        self.spell_into(json, &mut out);
        out
    }

    fn space(&mut self, out: &mut String) {
        if self.rarely(4) {
            out.push_str([" ", "\n", "\t ", "\r\n  "][self.pick(4)]);
        }
    }

    fn spell_into(&mut self, json: &Json, out: &mut String) {
        self.space(out);
        match json {
            Json::String(text) => self.spell_string(text, out),
            Json::Number(number) => {
                let text = number.to_string();
                if self.rarely(3) && !text.contains(['e', 'E']) {
                    out.push_str(&Self::with_exponent(&text, self.coin(), self.coin()));
                } else {
                    out.push_str(&text);
                }
            }
            Json::Array(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    self.spell_into(item, out);
                }
                self.space(out);
                out.push(']');
            }
            Json::Object(members) => {
                out.push('{');
                let mut first = true;
                for (name, value) in members {
                    if self.pick(3) == 0 {
                        self.unknown_member(&mut first, out);
                    }
                    if !first {
                        out.push(',');
                    }
                    first = false;
                    self.spell_string(name, out);
                    self.space(out);
                    out.push(':');
                    self.spell_into(value, out);
                }
                if self.pick(3) == 0 {
                    self.unknown_member(&mut first, out);
                }
                self.space(out);
                out.push('}');
            }
            other => out.push_str(&other.to_string()),
        }
    }

    /// `text` as a JSON string, some characters as `\u` escapes.
    fn spell_string(&mut self, text: &str, out: &mut String) {
        out.push('"');
        for c in text.chars() {
            if self.rarely(3) {
                let mut units = [0u16; 2];
                for unit in c.encode_utf16(&mut units) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
                continue;
            }
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                c if u32::from(c) < 0x20 => out.push_str(&format!("\\u{:04X}", u32::from(c))),
                c => out.push(c),
            }
        }
        out.push('"');
    }

    /// The number `text`, which has no exponent, the same value with one: its digits as `d.ddd` and the exponent
    /// that makes up for it, `E` or `e`, with a `+` or not.
    fn with_exponent(text: &str, upper: bool, plus: bool) -> String {
        let (sign, digits) = text.strip_prefix('-').map_or(("", text), |rest| ("-", rest));
        let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
        let all = format!("{whole}{fraction}");
        let exponent = i64::try_from(whole.len()).unwrap_or(0) - 1;
        let (first, rest) = all.split_at(1);
        let rest = if rest.is_empty() {
            String::new()
        } else {
            format!(".{rest}")
        };
        let e = if upper { "E" } else { "e" };
        let plus = if plus && exponent >= 0 { "+" } else { "" };
        format!("{sign}{first}{rest}{e}{plus}{exponent}")
    }

    /// A member no type declares, before the next one: its value a few levels of lists and objects, whose closing
    /// bracket is rarely the other kind, so the text is no value at all.
    fn unknown_member(&mut self, first: &mut bool, out: &mut String) {
        if !*first {
            out.push(',');
        }
        *first = false;
        let name = ["zz", "extra", "é\n", ""][self.pick(4)].to_owned();
        self.spell_string(&name, out);
        out.push(':');
        self.nested(3, out);
    }

    fn nested(&mut self, depth: usize, out: &mut String) {
        self.space(out);
        match self.pick(5) {
            2 => {
                let number = self.number();
                out.push_str(&number.to_string());
            }
            3 => {
                let text = TEXTS[self.pick(TEXTS.len())];
                self.spell_string(text, out);
            }
            _ if depth == 0 => out.push_str(["null", "true", "false"][self.pick(3)]),
            4 => out.push_str(["null", "true", "false"][self.pick(3)]),
            0 => {
                out.push('[');
                for i in 0..self.pick(3) {
                    if i > 0 {
                        out.push(',');
                    }
                    self.nested(depth - 1, out);
                }
                out.push(if self.rarely(4) { '}' } else { ']' });
            }
            _ => {
                out.push('{');
                for i in 0..self.pick(3) {
                    if i > 0 {
                        out.push(',');
                    }
                    let name = ["a", "b", "\\"][self.pick(3)];
                    self.spell_string(name, out);
                    out.push(':');
                    self.nested(depth - 1, out);
                }
                out.push(if self.rarely(4) { ']' } else { '}' });
            }
        }
    }

    fn literal(&mut self, ty: &Ty) -> Node {
        let value = self.json(ty, 3);
        Node::Literal {
            ty: ty.ir(),
            value: LiteralValue::from(value),
        }
    }

    /// The text literal `text`.
    fn text(text: &str) -> Node {
        Node::Literal {
            ty: Type::Text {},
            value: LiteralValue::from(Json::from(text)),
        }
    }

    /// The literal `nothing`, of type `Nothing`.
    fn nothing() -> Node {
        Node::Literal {
            ty: Type::Nothing {},
            value: LiteralValue::from(Json::Null),
        }
    }

    /// An input, a local or a literal of `ty`.
    fn leaf(&mut self, ty: &Ty) -> Node {
        let inputs = self
            .inputs
            .iter()
            .filter(|(_, t)| t == ty)
            .map(|(n, _)| Node::Input { name: n.clone() });
        let locals = self
            .scope
            .iter()
            .filter(|(_, t)| t == ty)
            .map(|(n, _)| Node::Local { name: n.clone() });
        let mut named: Vec<Node> = inputs.chain(locals).collect();
        match self.pick(named.len() + 1) {
            0 => self.literal(ty),
            k => named.swap_remove(k - 1),
        }
    }

    /// An expression whose type is exactly `ty`.
    fn expr(&mut self, ty: &Ty) -> Node {
        self.budget = self.budget.saturating_sub(1);
        if self.depth >= DEPTH || self.budget == 0 {
            return self.leaf(ty);
        }
        self.depth += 1;
        let node = self.grow(ty);
        self.depth -= 1;
        node
    }

    /// A body run inside a collection node's function, with `params` bound.
    fn inside(&mut self, params: Vec<(String, Ty)>, ty: &Ty) -> Node {
        let mark = self.scope.len();
        self.scope.extend(params);
        self.nesting += 1;
        let body = self.expr(ty);
        self.nesting -= 1;
        self.scope.truncate(mark);
        body
    }

    fn lambda(&mut self, element: Ty, ty: &Ty) -> Lambda {
        let param = self.name();
        let body = self.inside(vec![(param.clone(), element)], ty);
        Lambda {
            param,
            body: Box::new(body),
        }
    }

    fn moves(&mut self, ty: &Ty) -> Vec<Move> {
        let mut moves = vec![Move::Leaf, Move::If, Move::Let];
        moves.push(Move::Builtin("at"));
        match ty {
            Ty::Number => moves.extend([
                Move::Effect("now_ms"),
                Move::Effect("fresh_seed"),
                Move::FetchField("status"),
                Move::FetchField("headers"),
            ]),
            Ty::Text => moves.push(Move::FetchField("body")),
            Ty::Optional(of) if **of == Ty::Text => {
                moves.extend([Move::Effect("read_text"), Move::Effect("fetch_text")])
            }
            Ty::List(of) if **of == Ty::Text => moves.push(Move::Effect("list_files")),
            _ => {}
        }
        let collections = self.nesting < MAX_COLLECTION_NESTING;
        if collections {
            moves.push(Move::Reduce);
        }
        if !matches!(ty, Ty::Optional(_)) {
            moves.push(Move::Unwrap);
        }
        for r in self.usable.clone() {
            for (name, field) in &self.records[r] {
                if field == ty {
                    moves.push(Move::Field(r, name.clone()));
                }
            }
        }
        match ty {
            Ty::Number => {
                use BinaryOperator::{Add, Div, Mul, Sub};
                moves.extend([Add, Sub, Mul, Div].map(Move::Binary));
                moves.push(Move::Unary(UnaryOperator::Neg));
                let builtins = [
                    "length", "sum", "abs", "floor", "ceil", "round", "clamp", "pow", "random",
                ];
                moves.extend(builtins.map(Move::Builtin));
                moves.push(Move::Deep);
            }
            Ty::Boolean => {
                use BinaryOperator::{And, Eq, Ge, Gt, Le, Lt, Ne, Or};
                moves.extend([Lt, Le, Gt, Ge, And, Or].map(Move::Binary));
                moves.extend([Eq, Ne].map(Move::Equal));
                moves.extend([UnaryOperator::Not, UnaryOperator::IsEmpty].map(Move::Unary));
                moves.extend(["is_empty", "contains", "starts_with", "ends_with"].map(Move::Builtin));
                if collections {
                    moves.extend([Move::All, Move::Any]);
                }
            }
            Ty::Text => moves.extend(
                [
                    "concat",
                    "to_text",
                    "encode_json",
                    "trim",
                    "lower",
                    "upper",
                    "replace",
                    "join",
                    "to_fixed",
                ]
                .map(Move::Builtin),
            ),
            Ty::List(of) => {
                moves.push(Move::List);
                moves.push(Move::Builtin("slice"));
                if collections {
                    moves.extend([Move::Map, Move::Filter, Move::Sort]);
                }
                if **of == Ty::Number {
                    moves.push(Move::Builtin("range"));
                }
                if **of == Ty::Text {
                    moves.extend(["split", "split_csv"].map(Move::Builtin));
                }
            }
            Ty::Record(_) => moves.push(Move::Record),
            Ty::Optional(of) => {
                moves.extend([Move::OrNothing, Move::Decode]);
                if collections {
                    moves.push(Move::Find);
                }
                if **of == Ty::Number {
                    moves.extend(["maximum", "minimum", "to_number", "parse_number"].map(Move::Builtin));
                }
            }
        }
        moves
    }

    fn effect(&mut self, op: &str) -> Node {
        let capability = velme_builtins::EFFECT_OPERATIONS
            .iter()
            .find(|o| o.name == op)
            .expect("catalog")
            .capability
            .to_owned();
        if !self.effects.contains(&capability) {
            self.effects.push(capability);
            self.effects.sort();
        }
        let args = if matches!(op, "now_ms" | "fresh_seed") {
            Vec::new()
        } else {
            let selector = self.pick(8);
            vec![Node::Literal {
                ty: Type::Text {},
                value: LiteralValue::from(Json::from(format!("case:{selector}"))),
            }]
        };
        Node::Effect {
            op: op.to_owned(),
            args,
        }
    }

    fn grow(&mut self, ty: &Ty) -> Node {
        let mut moves = self.moves(ty);
        let at = self.pick(moves.len());
        match moves.swap_remove(at) {
            Move::Effect(op) => self.effect(op),
            Move::FetchField(field) => {
                // P4p R1 finding 3: exercise HttpResponse marshalling wherever a number or text can grow.
                let value = Node::FieldGet {
                    of: Box::new(self.effect("fetch")),
                    field: field.to_owned(),
                };
                if field == "headers" {
                    Node::Builtin {
                        name: "length".to_owned(),
                        args: vec![value],
                    }
                } else {
                    value
                }
            }
            Move::Leaf => self.leaf(ty),
            Move::If => Node::Condition {
                cond: Box::new(self.expr(&Ty::Boolean)),
                then: Box::new(self.expr(ty)),
                otherwise: Box::new(self.expr(ty)),
            },
            Move::Let => {
                let mark = self.scope.len();
                let mut bind = Vec::new();
                for _ in 0..=self.pick(3) {
                    let local = self.local_ty();
                    let value = self.expr(&local);
                    let name = self.name();
                    self.scope.push((name.clone(), local));
                    bind.push((name, value));
                }
                let body = Box::new(self.expr(ty));
                self.scope.truncate(mark);
                Node::Let { bind, body }
            }
            Move::Unwrap => {
                let of = if self.rarely(8) {
                    Self::nothing()
                } else {
                    self.expr(&ty.clone().optional())
                };
                Node::Narrow {
                    of: Box::new(of),
                    default: Box::new(self.expr(ty)),
                }
            }
            Move::Field(r, field) => Node::FieldGet {
                of: Box::new(self.expr(&Ty::Record(r))),
                field,
            },
            Move::Reduce => {
                let element = self.local_ty();
                let list = Box::new(self.expr(&element.clone().list()));
                self.nesting += 1;
                let init = Box::new(self.expr(ty));
                self.nesting -= 1;
                let (acc, param) = (self.name(), self.name());
                let params = vec![(acc.clone(), ty.clone()), (param.clone(), element)];
                let body = Box::new(self.inside(params, ty));
                Node::Reduce {
                    list,
                    init,
                    func: ReduceLambda { acc, param, body },
                }
            }
            Move::Binary(op) => {
                let operand = match op {
                    BinaryOperator::And | BinaryOperator::Or => Ty::Boolean,
                    _ => Ty::Number,
                };
                Node::BinaryOp {
                    op,
                    left: Box::new(self.expr(&operand)),
                    right: Box::new(self.expr(&operand)),
                }
            }
            Move::Equal(op) => {
                let operand = self.local_ty();
                let left = Box::new(self.expr(&operand));
                let right = if matches!(operand, Ty::Optional(_)) && self.rarely(4) {
                    Self::nothing()
                } else {
                    self.expr(&operand)
                };
                Node::BinaryOp {
                    op,
                    left,
                    right: Box::new(right),
                }
            }
            Move::Unary(op) => {
                let arg = match op {
                    UnaryOperator::Neg => self.expr(&Ty::Number),
                    UnaryOperator::Not => self.expr(&Ty::Boolean),
                    UnaryOperator::IsEmpty if self.rarely(8) => Self::nothing(),
                    UnaryOperator::IsEmpty => {
                        let arg = self.emptiable();
                        self.expr(&arg)
                    }
                };
                Node::UnaryOp { op, arg: Box::new(arg) }
            }
            Move::Builtin(name) => {
                let args = self.args(name, ty);
                Node::Builtin {
                    name: name.to_owned(),
                    args,
                }
            }
            Move::All => {
                let (list, func) = self.predicate();
                Node::All { list, func }
            }
            Move::Any => {
                let (list, func) = self.predicate();
                Node::Any { list, func }
            }
            Move::List => {
                let Ty::List(of) = ty else { return self.leaf(ty) };
                let items = if self.rarely(64) {
                    (0..MAX_LIST_ITEMS).map(|_| self.literal(of)).collect()
                } else {
                    (0..self.pick(5)).map(|_| self.expr(of)).collect()
                };
                Node::List { of: of.ir(), items }
            }
            Move::Map => {
                let Ty::List(of) = ty else { return self.leaf(ty) };
                let element = self.local_ty();
                let list = Box::new(self.expr(&element.clone().list()));
                Node::Map {
                    list,
                    func: self.lambda(element, of),
                    items: ItemShape::default(),
                }
            }
            Move::Filter => {
                let Ty::List(of) = ty else { return self.leaf(ty) };
                Node::Filter {
                    list: Box::new(self.expr(ty)),
                    func: self.lambda((**of).clone(), &Ty::Boolean),
                }
            }
            Move::Sort => {
                let Ty::List(of) = ty else { return self.leaf(ty) };
                Node::Sort {
                    list: Box::new(self.expr(ty)),
                    key: self.lambda((**of).clone(), &Ty::Number),
                    descending: self.coin(),
                }
            }
            Move::Record => {
                let Ty::Record(r) = ty else { return self.leaf(ty) };
                let fields = self.records[*r].clone();
                let fields: BTreeMap<String, Node> = fields
                    .iter()
                    .map(|(name, field)| (name.clone(), self.expr(field)))
                    .collect();
                Node::Record {
                    ty: format!("R{r}"),
                    fields,
                }
            }
            Move::Find => {
                let Ty::Optional(of) = ty else { return self.leaf(ty) };
                // Over a `List<T?>` too: `find` of one is `T?`, not `T??`.
                let element = if self.coin() { ty.clone() } else { (**of).clone() };
                Node::Find {
                    list: Box::new(self.expr(&element.clone().list())),
                    func: self.lambda(element, &Ty::Boolean),
                }
            }
            Move::OrNothing => {
                let Ty::Optional(of) = ty else { return self.leaf(ty) };
                let cond = Box::new(self.expr(&Ty::Boolean));
                let present = Box::new(self.expr(of));
                let nothing = Box::new(Self::nothing());
                if self.coin() {
                    Node::Condition {
                        cond,
                        then: present,
                        otherwise: nothing,
                    }
                } else {
                    Node::Condition {
                        cond,
                        then: nothing,
                        otherwise: present,
                    }
                }
            }
            Move::Decode => {
                let Ty::Optional(of) = ty else { return self.leaf(ty) };
                // Mostly the JSON of a value of the type, so most decodes have a value; sometimes any text.
                let text = if self.rarely(4) {
                    self.expr(&Ty::Text)
                } else {
                    let json = self.json(of, 3);
                    let json = self.spell(&json);
                    Node::Literal {
                        ty: Type::Text {},
                        value: LiteralValue::from(Json::from(json)),
                    }
                };
                Node::Decode {
                    text: Box::new(text),
                    ty: of.ir(),
                }
            }
            Move::Deep => {
                let mut node = self.leaf(&Ty::Number);
                for _ in 0..=self.pick(48) {
                    node = Node::UnaryOp {
                        op: UnaryOperator::Neg,
                        arg: Box::new(node),
                    };
                }
                node
            }
        }
    }

    /// A list of some type and a `Boolean` function of its items, for `all` and `any`.
    fn predicate(&mut self) -> (Box<Node>, Lambda) {
        let element = self.local_ty();
        let list = Box::new(self.expr(&element.clone().list()));
        (list, self.lambda(element, &Ty::Boolean))
    }

    /// A type `is_empty` takes: an optional, a list or text.
    fn emptiable(&mut self) -> Ty {
        match self.pick(3) {
            0 => Ty::Text,
            1 => self.local_ty().list(),
            _ => self.local_ty().optional(),
        }
    }

    /// Arguments for the value built-in `name`, in the types of one of its signatures (`language/14`).
    fn args(&mut self, name: &str, output: &Ty) -> Vec<Node> {
        let numbers = Ty::Number.list();
        match name {
            "length" => {
                let arg = if self.coin() { Ty::Text } else { self.local_ty().list() };
                vec![self.expr(&arg)]
            }
            "is_empty" => {
                let arg = self.emptiable();
                vec![self.expr(&arg)]
            }
            "sum" | "maximum" | "minimum" => vec![self.expr(&numbers)],
            "contains" => {
                if self.coin() {
                    return vec![self.expr(&Ty::Text), self.expr(&Ty::Text)];
                }
                let element = self.local_ty();
                vec![self.expr(&element.clone().list()), self.expr(&element)]
            }
            "at" => vec![self.expr(&output.clone().list()), Self::whole(0)],
            "slice" => {
                // Vary the arity without shifting the bytes used to generate the list expression.
                let with_end = self.u.peek_bytes(1).is_none_or(|bytes| bytes[0].is_multiple_of(2));
                let mut args = vec![self.expr(output), Self::whole(-1)];
                if with_end {
                    args.push(Self::whole(3));
                }
                args
            }
            "trim" | "lower" | "upper" | "split_csv" | "parse_number" => vec![self.expr(&Ty::Text)],
            "starts_with" | "ends_with" => vec![self.expr(&Ty::Text), self.expr(&Ty::Text)],
            "replace" => vec![self.expr(&Ty::Text), self.expr(&Ty::Text), self.expr(&Ty::Text)],
            "join" => vec![self.expr(&Ty::Text.list()), self.expr(&Ty::Text)],
            "to_fixed" => vec![self.expr(&Ty::Number), Self::whole(2)],
            "round" => {
                let extra = self.pick(3);
                let mut args = vec![self.expr(&Ty::Number)];
                args.extend([Self::whole(2), Self::text("half_even")].into_iter().take(extra));
                args
            }
            "to_text" if self.coin() => vec![self.expr(&Ty::Text)],
            "concat" => (0..2).map(|_| self.expr(&Ty::Text)).collect(),
            "encode_json" => {
                let arg = self.local_ty();
                vec![self.expr(&arg)]
            }
            // Mostly a separator of one or two characters, sometimes any text, the empty one among them (R-BLT-16, D-198).
            "split" if !self.rarely(4) => {
                let separator = [",", " ", "a", "ab", "\n"][self.pick(5)];
                vec![self.expr(&Ty::Text), Self::text(separator)]
            }
            "split" => (0..2).map(|_| self.expr(&Ty::Text)).collect(),
            // Mostly a number's text, sometimes any.
            "to_number" if !self.rarely(4) => {
                let number = if self.coin() {
                    NUMBERS[self.pick(NUMBERS.len())]
                } else {
                    EDGES[self.pick(EDGES.len())]
                };
                vec![Self::text(number)]
            }
            "to_number" => vec![self.expr(&Ty::Text)],
            // Mostly bounds in order and a whole seed and index, which have an answer; sometimes any (R-BLT-02).
            "clamp" if !self.rarely(4) => {
                let low = self.small(-10, 10);
                let high = low + self.small(0, 10);
                vec![self.expr(&Ty::Number), Self::whole(low), Self::whole(high)]
            }
            "pow" if !self.rarely(4) => vec![self.expr(&Ty::Number), Self::whole(self.small(-10, 10))],
            "random" if !self.rarely(4) => vec![Self::whole(self.small(-50, 50)), Self::whole(self.small(0, 50))],
            "clamp" => (0..3).map(|_| self.expr(&Ty::Number)).collect(),
            "pow" => (0..2).map(|_| self.expr(&Ty::Number)).collect(),
            "random" => (0..2).map(|_| self.expr(&Ty::Number)).collect(),
            // Mostly a small count, sometimes any, or one at or past the most a list may hold (R-TYP-24).
            "range" if self.rarely(12) => {
                let count = RANGES[self.pick(RANGES.len())];
                let value: Json = serde_json::from_str(count).expect("each of RANGES is JSON");
                vec![Node::Literal {
                    ty: Type::Number {},
                    value: LiteralValue::from(value),
                }]
            }
            "range" if !self.rarely(4) => vec![Self::whole(self.small(0, 8))],
            // `abs`, `floor`, `ceil`, `to_text` and a small `range`.
            _ => vec![self.expr(&Ty::Number)],
        }
    }

    /// The program: its record types and the goal's signature.
    fn source(&self, output: &Ty) -> String {
        let version = if self.keyed { "0.6" } else { "0.3" };
        let mut source = format!("language: velme/{version}\n\n");
        for (r, fields) in self.records.iter().enumerate() {
            source.push_str(&format!("type R{r}:\n"));
            for (f, (name, ty)) in fields.iter().enumerate() {
                // The pool's keys escape in a Velme Text literal as they do in JSON.
                let alias = self
                    .alias(r, f)
                    .map_or_else(String::new, |key| format!(" as {}", Json::from(key.as_str())));
                source.push_str(&format!("    {name}{alias}: {}\n", ty.spelled()));
            }
            source.push('\n');
        }
        let params: Vec<String> = self
            .inputs
            .iter()
            .map(|(n, ty)| format!("{n}: {}", ty.spelled()))
            .collect();
        source.push_str(&format!(
            "goal {GOAL}({}) -> {}:\n{}    plan: \"Generated.\"\n",
            params.join(", "),
            output.spelled(),
            if self.effects.is_empty() {
                String::new()
            } else {
                format!("    effects {}\n", self.effects.join(", "))
            }
        ));
        source
    }

    fn document(&self, output: &Ty, body: Node) -> String {
        let types = self.usable.iter().map(|r| {
            let fields = self.records[*r].iter().enumerate().map(|(f, (name, ty))| RecordField {
                name: name.clone(),
                ty: ty.ir(),
                json_key: self.alias(*r, f).cloned(),
            });
            (format!("R{r}"), RecordType::new(fields.collect()))
        });
        let mut types: BTreeMap<_, _> = types.collect();
        if self.effects.iter().any(|e| e == "fetch") {
            types.insert(
                "HttpHeader".into(),
                RecordType::new(
                    [
                        RecordField::new("name".into(), Type::Text {}),
                        RecordField::new("value".into(), Type::Text {}),
                    ]
                    .into(),
                ),
            );
            types.insert(
                "HttpResponse".into(),
                RecordType::new(
                    [
                        RecordField::new("status".into(), Type::Number {}),
                        RecordField::new(
                            "headers".into(),
                            Type::List {
                                of: Box::new(Type::Record {
                                    name: "HttpHeader".into(),
                                }),
                            },
                        ),
                        RecordField::new("body".into(), Type::Text {}),
                    ]
                    .into(),
                ),
            );
        }
        let goal = Goal {
            ir_version: if self.keyed { API_IR_VERSION } else { IR_VERSION }.to_owned(),
            builtins_version: if self.keyed {
                API_BUILTINS_VERSION
            } else {
                BUILTINS_VERSION
            }
            .to_owned(),
            goal: GOAL.to_owned(),
            effects: self.effects.clone(),
            types,
            domains: BTreeMap::new(),
            inputs: self.inputs.iter().map(|(n, ty)| (n.clone(), ty.ir())).collect(),
            output: output.ir(),
            calls: Vec::new(),
            body,
        };
        serde_json::to_string(&goal).expect("IR serializes")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn map_bytes(seed: u64) -> Vec<u8> {
        let mut state = seed + 1;
        (0..128)
            .map(|_| {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
                (state >> 32) as u8
            })
            .collect()
    }

    #[test]
    fn ac_sbx_34_generated_text_csv_calls_run_on_both_backends() {
        let wasm = Arc::new(Wasm::new(None));
        let mut seen = BTreeSet::new();
        for seed in 0..512_u64 {
            let mut state = seed + 1;
            let bytes: Vec<u8> = (0..1024)
                .map(|_| {
                    state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
                    (state >> 32) as u8
                })
                .collect();
            let generated = generate(&mut Unstructured::new(&bytes));
            for node in generated.leaf().ir.goal().body.preorder() {
                if let Node::Builtin { name, args } = node {
                    seen.insert((name.clone(), args.len()));
                }
            }
            check(&wasm, &generated).unwrap_or_else(|e| panic!("seed {seed}: {e}"));
        }
        let required = [
            ("trim", 1),
            ("lower", 1),
            ("upper", 1),
            ("replace", 3),
            ("starts_with", 2),
            ("ends_with", 2),
            ("contains", 2),
            ("to_text", 1),
            ("join", 2),
            ("split_csv", 1),
            ("parse_number", 1),
            ("at", 2),
            ("slice", 2),
            ("slice", 3),
            ("round", 1),
            ("round", 2),
            ("round", 3),
            ("to_fixed", 2),
        ];
        let missing: Vec<_> = required
            .into_iter()
            .filter(|&(name, arity)| !seen.contains(&(name.to_owned(), arity)))
            .collect();
        assert!(missing.is_empty(), "missing builtin arities: {missing:?}");
    }

    // Gate arch P2: compare the encoded observations with an independent last-value-wins model.
    #[test]
    fn gate_arch_p2_generated_maps_observe_lookup_values_and_both_entry_fields() {
        let wasm = Arc::new(Wasm::new(None));
        let (mut observed, mut varied_duplicates, mut wider, mut equal_spellings) = (0, false, false, false);
        for seed in 0..1024 {
            let generated = generate_maps(&mut Unstructured::new(&map_bytes(seed)));
            let document: Json = serde_json::from_str(&generated.document).expect("document");
            let map = &document["body"]["bind"][0][1];
            if map["kind"] != "map_lit" || map["key"]["t"] != "Number" {
                continue;
            }
            let entries = map["entries"].as_array().expect("entries");
            if entries.iter().any(|pair| pair[1]["type"]["t"] != "Number") {
                continue;
            }
            let mut expected = BTreeMap::new();
            for pair in entries {
                let spelling = pair[0]["value"].to_string();
                let key = if spelling == "2.50" { "2.5".to_owned() } else { spelling };
                let value = pair[1]["value"].to_string();
                if let Some(previous) = expected.insert(key, value.clone()) {
                    varied_duplicates |= previous != value;
                }
            }
            wider |= map["value"]["t"] == "Optional";
            equal_spellings |= entries
                .iter()
                .any(|pair| pair[0]["value"].as_number().expect("number key").as_str() == "2.5")
                && entries
                    .iter()
                    .any(|pair| pair[0]["value"].as_number().expect("number key").as_str() == "2.50");
            let leaf = generated.leaf();
            let (result, _) = differential(&wasm, &leaf.program, leaf.goal, &leaf.ir, &[]).expect("map parity");
            let velme_builtins::Value::Text(encoded) = result.expect("success") else {
                panic!("Text output")
            };
            let output: Vec<String> = serde_json::from_str(&encoded).expect("observations");
            let keys: Vec<Json> = expected
                .keys()
                .map(|key| serde_json::from_str(key).expect("key"))
                .collect();
            let encode = |value: &Vec<String>| serde_json::to_string(value).expect("encode");
            assert_eq!(
                output,
                vec![
                    serde_json::to_string(&keys).expect("keys"),
                    expected.contains_key("1").to_string(),
                    expected.get("1").cloned().unwrap_or_else(|| "null".to_owned()),
                    expected.get("1").cloned().unwrap_or_else(|| "1".to_owned()),
                    encode(&expected.values().cloned().collect()),
                    encode(
                        &expected
                            .iter()
                            .map(|(key, value)| encode(&vec![key.clone(), value.clone()]))
                            .collect()
                    ),
                ],
                "seed {seed}"
            );
            observed += 1;
        }
        assert!(
            observed > 0 && varied_duplicates && wider && equal_spellings,
            "observed={observed}, varied_duplicates={varied_duplicates}, wider={wider}, equal_spellings={equal_spellings}"
        );
    }

    #[test]
    fn ac_sbx_30_generated_maps_run_differentially_with_duplicates_and_empty_results() {
        let wasm = Arc::new(Wasm::new(None));
        let mut builders = BTreeSet::new();
        let mut readers = BTreeSet::new();
        let (mut empty, mut repeated, mut nested) = (false, false, false);
        for seed in 0..128_u64 {
            let bytes = map_bytes(seed);
            let generated = generate_maps(&mut Unstructured::new(&bytes));
            let again = generate_maps(&mut Unstructured::new(&bytes));
            assert_eq!(generated.source, again.source);
            assert_eq!(generated.document, again.document);
            assert_eq!(generated.inputs, again.inputs);
            assert_eq!(generated.cuts, again.cuts);
            let leaf = generated.leaf();
            let mut maps = 0;
            for node in leaf.ir.goal().body.preorder() {
                match node {
                    Node::GroupBy { list, .. } | Node::ToMap { list, .. } => {
                        builders.insert(if matches!(node, Node::GroupBy { .. }) {
                            "group_by"
                        } else {
                            "to_map"
                        });
                        maps += 1;
                        if let Node::List { items, .. } = &**list {
                            empty |= items.is_empty();
                            repeated |= items.iter().enumerate().any(|(i, item)| items[..i].contains(item));
                        }
                    }
                    Node::MapLit { entries, .. } => {
                        builders.insert("map_lit");
                        maps += 1;
                        repeated |= entries
                            .iter()
                            .enumerate()
                            .any(|(i, (key, _))| entries[..i].iter().any(|(earlier, _)| earlier == key));
                    }
                    Node::Builtin { name, .. } => {
                        readers.insert(name.clone());
                    }
                    _ => {}
                }
            }
            nested |= maps > 1;
            check(&wasm, &generated).unwrap_or_else(|e| panic!("seed {seed}: {e}"));
        }
        assert_eq!(builders, BTreeSet::from(["group_by", "map_lit", "to_map"]));
        assert_eq!(
            readers,
            BTreeSet::from(
                [
                    "contains",
                    "encode_json",
                    "entries",
                    "get",
                    "is_empty",
                    "keys",
                    "values"
                ]
                .map(str::to_owned)
            )
        );
        assert!(empty && repeated && nested);
    }
}
