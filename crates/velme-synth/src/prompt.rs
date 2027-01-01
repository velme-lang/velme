//! The prompt (`compiler/22` §4, D-97): a `SynthRequest` rendered through the versioned template of its task kind. Both
//! LLM providers share the templates; `external` sends the request as JSON instead.

use crate::attempt::fill_text;
use std::collections::BTreeMap;
use std::sync::LazyLock;

use serde_json::{Map, Value, json};
use velme_diagnostics::Diagnostic;
use velme_ir::{Fingerprint, Type, to_canonical_string};

use crate::options::{PromptOptions, ReplyFormat, SchemaInPrompt};
use crate::request::{
    AttemptDiagnostic, BuiltinSig, Gate, GateForm, LocalBinding, RecordType, Signature, SynthRequest, TaskKind,
};
use crate::schema::{notation_reply_schema, operators, schema_summary};

/// A template's id: the task kind and the template's own version. Editing a template's text keeps its id and changes
/// its bytes, which `prompt_version` hashes.
const EARLIER_ATTEMPT: &str = "Attempt {}, whose reply is not repeated:\n{}";
const DIAGNOSTIC_CODE: &str = "- {}";
const DIAGNOSTIC_AT: &str = " at line {}, column {}";
const DIAGNOSTIC_PATH: &str = " at {}";
const DIAGNOSTIC_MESSAGE: &str = ": {}";
const DIAGNOSTIC_QUOTE: &str = "\n  | {}";
const DIAGNOSTIC_DETAIL: &str = "\n  {}";

pub(crate) const RETRY_TEXTS: &[&str] = &[
    EARLIER_ATTEMPT,
    DIAGNOSTIC_CODE,
    DIAGNOSTIC_AT,
    DIAGNOSTIC_PATH,
    DIAGNOSTIC_MESSAGE,
    DIAGNOSTIC_QUOTE,
    DIAGNOSTIC_DETAIL,
];

const LEAF_ID: &str = "leaf-3";
const COMPOSITE_ID: &str = "composite-3";

const LEAF: &str = include_str!("../prompts/leaf.txt");
const COMPOSITE: &str = include_str!("../prompts/composite.txt");

/// The JSON the templates teach with, as canonical IR.
const EXAMPLES: [(&str, &str); 6] = [
    ("example_input", r#"{"kind":"input","name":"player"}"#),
    (
        "example_field",
        r#"{"kind":"field","of":{"kind":"input","name":"player"},"field":"score"}"#,
    ),
    ("example_dotted", r#"{"kind":"local","name":"player.score"}"#),
    (
        "example_describe",
        r#"{"body":{"kind":"if","cond":{"kind":"binary","op":"gt","left":{"kind":"field","of":{"kind":"input","name":"item"},"field":"stock"},"right":{"kind":"literal","type":{"t":"Number"},"value":0}},"then":{"kind":"builtin","name":"concat","args":[{"kind":"field","of":{"kind":"input","name":"item"},"field":"title"},{"kind":"literal","type":{"t":"Text"},"value":" is in stock"}]},"else":{"kind":"builtin","name":"concat","args":[{"kind":"field","of":{"kind":"input","name":"item"},"field":"title"},{"kind":"literal","type":{"t":"Text"},"value":" is sold out"}]}}}"#,
    ),
    (
        "example_cost",
        r#"{"body":{"kind":"binary","op":"mul","left":{"kind":"field","of":{"kind":"input","name":"item"},"field":"stock"},"right":{"kind":"field","of":{"kind":"input","name":"item"},"field":"price"}}}"#,
    ),
    (
        "example_total",
        r#"{"body":{"kind":"builtin","name":"sum","args":[{"kind":"map","list":{"kind":"input","name":"items"},"fn":{"param":"i","body":{"kind":"field","of":{"kind":"local","name":"i"},"field":"stock"}}}]}}"#,
    ),
];

/// Where the fixed prefix ends and the goal's own part begins, and where the retry turn's text begins.
const TASK_MARK: &str = "\n--- task ---\n";
const RETRY_MARK: &str = "\n--- retry ---\n";

/// Who speaks a turn of the conversation (`compiler/22` R-SYNTH-11).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// Velme.
    User,
    /// The provider's earlier reply.
    Assistant,
}

/// One turn of a conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Turn {
    /// Who speaks.
    pub role: Role,
    /// What they say.
    pub text: String,
}

/// A rendered request: the first turn in two parts, then a turn pair per earlier attempt (R-SYNTH-11).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prompt {
    /// The header, output contract and allowed builtins: the same for every goal of one task kind (R-SYNTH-34), so the
    /// end of it is where `anthropic` puts a cache breakpoint.
    pub prefix: String,
    /// The rest of the first turn: what is specific to this goal.
    pub task: String,
    /// One assistant turn (the earlier reply) and one user turn (its diagnostics) for each earlier attempt.
    pub retries: Vec<Turn>,
}

impl Prompt {
    /// The whole first turn.
    pub fn first_turn(&self) -> String {
        format!("{}{}", self.prefix, self.task)
    }

    /// The conversation: the first turn, then the retry turns.
    pub fn turns(&self) -> Vec<Turn> {
        let mut turns = vec![Turn {
            role: Role::User,
            text: self.first_turn(),
        }];
        turns.extend(self.retries.iter().cloned());
        turns
    }
}

/// The version of everything that shapes the text sent (D-97): each template's id and bytes, and the schema summary
/// lines. `input_version` of an LLM provider starts with it (R-SYNTH-40). Editing any of them changes every
/// synthesis key.
pub fn prompt_version() -> String {
    static VERSION: LazyLock<String> = LazyLock::new(compute_version);
    VERSION.clone()
}

/// Only the 0.5 catalog uses the historical per-goal suffix. Prompt 4 already hashes the outbound rules.
pub fn goal_input_version(base: &str, builtins_version: &str) -> String {
    if builtins_version == velme_builtins::SEND_BUILTINS_VERSION {
        format!("{base}+{}", *SEND_VERSION)
    } else {
        base.to_owned()
    }
}

#[allow(clippy::expect_used)] // Fixed outbound policy and signatures are canonical JSON.
static SEND_VERSION: LazyLock<String> = LazyLock::new(|| {
    let operations: BTreeMap<_, _> = velme_builtins::send::OPERATIONS
        .iter()
        .map(|op| (op.name, send_signature(op.name)))
        .collect();
    let hash = Fingerprint::of(&json!({
        "rules": SEND_RULES,
        "operations": operations,
        "fixtures": "structural-only-v1",
    }))
    .expect("fixed outbound prompt values are canonical JSON")
    .hex();
    format!("send-1:{hash}")
});

pub(crate) fn send_signature(op: &str) -> Option<&'static str> {
    Some(match op {
        "notify" => "(dest: Text, path_args: Text, message: Text) -> Boolean [stages POST with a nonempty message]",
        "post_json" => "(dest: Text, path_args: Text, body: Text) -> Boolean [stages POST]",
        "put_json" => "(dest: Text, path_args: Text, body: Text) -> Boolean [stages PUT]",
        "patch_json" => "(dest: Text, path_args: Text, body: Text) -> Boolean [stages PATCH]",
        "delete" => "(dest: Text, path_args: Text) -> Boolean [stages DELETE without a body]",
        "request" => {
            "(dest: Text, method: Text, path_args: Text, body: Text) -> HttpResponse [immediate POST, PUT, PATCH or DELETE with an empty body]"
        }
        _ => return None,
    })
}

const SEND_RULES: &str = "Use a lowercase destination label and a JSON object for path_args. Bodies are JSON except the notify message and the empty DELETE body. Staged operations return true when prepared. Use author fixtures to verify outbound operations.";

/// The line after the Types section of a goal that reaches a domain (R-SYNTH-60); part of [`prompt_version`].
const DOMAIN_RULE: &str = "\nDeclared types are their base in the body.";

/// The rule lines closing the Effects section of a goal that declares effects (R-SYNTH-68); part of [`prompt_version`].
const EFFECT_RULES: &str = "tests give made-up results of these types: handle `nothing`, any text and any HTTP status\n\
                            save a file by returning `OutputFile`";

fn compute_version() -> String {
    version_with_templates(LEAF, COMPOSITE)
}

pub(crate) fn prompt_for(recipe: crate::recipe::Recipe) -> String {
    static API: LazyLock<String> = LazyLock::new(|| template_version(LEAF, COMPOSITE, crate::recipe::Recipe::API));
    if recipe == crate::recipe::Recipe::API {
        API.clone()
    } else {
        prompt_version()
    }
}

pub(crate) fn version_with_templates(leaf: &str, composite: &str) -> String {
    template_version(leaf, composite, crate::recipe::Recipe::LEGACY)
}

/// The 0.6 JSON line, shown after the built-ins and part of the prompt version (R-SYNTH-92).
const API_JSON: &str = r#"- encode_json(v, "omit_nothing") skips record fields set to nothing. decode_json fills missing optionals.
- json_items(s) returns exact array pieces, json_field(s,k) one field, as JSON text, or None. Decode string tags."#;

#[allow(clippy::expect_used)] // Fixed template and schema values are canonical JSON.
fn template_version(leaf: &str, composite: &str, recipe: crate::recipe::Recipe) -> String {
    let mut doc = json!({
        "leaf": {"id": LEAF_ID, "template": leaf},
        "composite": {"id": COMPOSITE_ID, "template": composite},
        "schema_summary": schema_summary(),
        "examples": EXAMPLES,
        "operators": operators(),
        "domain_rule": DOMAIN_RULE,
        "effect_rules": EFFECT_RULES,
    });
    if recipe == crate::recipe::Recipe::API {
        let fields = doc.as_object_mut().expect("prompt document");
        fields.insert("json".to_owned(), API_JSON.into());
        fields.insert("outbound".to_owned(), SEND_VERSION.as_str().into());
    }
    let hash = Fingerprint::of(&doc)
        .expect("fixed prompt values are canonical JSON")
        .hex();
    format!("{}:{hash}", recipe.prompt)
}

/// `request` rendered through its task kind's template with the default options.
pub fn render(request: &SynthRequest) -> Result<Prompt, Diagnostic> {
    render_with(request, &PromptOptions::default())
}

/// `request` rendered through its task kind's template, as `options` say (R-SYNTH-34..38). The header, output contract
/// and allowed builtins stay the same for every goal rendered with the same options (R-SYNTH-34).
pub fn render_with(request: &SynthRequest, options: &PromptOptions) -> Result<Prompt, Diagnostic> {
    render_contract(request, options, None)
}

/// Paste accepts only bodies. Specialize the shared reference before interpolating any task text.
pub(crate) fn render_contract(
    request: &SynthRequest,
    options: &PromptOptions,
    body_schema: Option<&serde_json::Value>,
) -> Result<Prompt, Diagnostic> {
    let template = match request.task {
        TaskKind::Leaf => LEAF,
        TaskKind::Composite => COMPOSITE,
    };
    let notation_template;
    let mut notation_reference = None;
    let template = if options.reply_format == ReplyFormat::Notation {
        let (reference, rest) = crate::notation::PROMPT
            .split_once("--- composite task ---\n")
            .ok_or_else(Diagnostic::internal_error)?;
        let (composite, retry) = rest
            .split_once("--- retry ---\n")
            .ok_or_else(Diagnostic::internal_error)?;
        let (header, rest) = template
            .split_once("Output contract\n")
            .ok_or_else(Diagnostic::internal_error)?;
        let (_, rest) = rest
            .split_once("Allowed builtins:\n")
            .ok_or_else(Diagnostic::internal_error)?;
        let (front, old_retry) = rest.split_once(RETRY_MARK).ok_or_else(Diagnostic::internal_error)?;
        let front = if request.task == TaskKind::Composite {
            let (before, task) = front.split_once("Task:").ok_or_else(Diagnostic::internal_error)?;
            let (_, goal) = task.split_once("Goal:").ok_or_else(Diagnostic::internal_error)?;
            format!("{before}{}Goal:{goal}", composite.trim_start())
        } else {
            front.to_owned()
        };
        let (retry_header, _) = old_retry
            .rsplit_once("Return the corrected")
            .ok_or_else(Diagnostic::internal_error)?;
        notation_reference = Some(if body_schema.is_some() {
            reference
                .trim_end()
                .lines()
                .filter(|line| !line.contains(r#"{"question":"#))
                .collect::<Vec<_>>()
                .join(
                    "
",
                )
        } else {
            reference.trim_end().to_owned()
        });
        notation_template = format!(
            "{header}{{{{notation_reference}}}}{{{{format_notes}}}}\n\nAllowed builtins:\n{front}{RETRY_MARK}{retry_header}{retry}"
        );
        &notation_template
    } else {
        template
    };
    let (front, retry) = template.split_once(RETRY_MARK).ok_or_else(Diagnostic::internal_error)?;
    let (prefix, task) = front.split_once(TASK_MARK).ok_or_else(Diagnostic::internal_error)?;
    let mut fields = fields(request, options, body_schema)?;
    if let Some(reference) = notation_reference {
        fields.insert("notation_reference", reference);
    }
    let prefix = format!("{}\n", fill(prefix, &fields)?);
    let task = format!("{}\n", fill(task, &fields)?);
    let mut retries = Vec::new();
    let retry_vars = |diagnostics: String| {
        let mut own = BTreeMap::new();
        own.insert("diagnostics", shown(diagnostics, &request.ir_version));
        own
    };
    // An earlier attempt whose reply is not repeated (`retry_history = "latest"`, R-SYNTH-37) is a line in the next user
    // turn instead: its primary diagnostic.
    let mut earlier: Vec<String> = Vec::new();
    for (n, attempt) in request.attempts.iter().enumerate() {
        if attempt.reply.is_empty() {
            let primary = attempt
                .diagnostics
                .first()
                .map(|d| diagnostics(std::slice::from_ref(d)));
            earlier.push(fill_text(
                EARLIER_ATTEMPT,
                &[&(n + 1).to_string(), &primary.unwrap_or_default()],
            ));
            continue;
        }
        retries.push(Turn {
            role: Role::Assistant,
            // Exactly as received, never compressed again (R-SYNTH-37, D-153).
            text: attempt.reply.clone(),
        });
        let mut found = std::mem::take(&mut earlier);
        found.push(diagnostics(&attempt.diagnostics));
        retries.push(Turn {
            role: Role::User,
            text: fill(retry, &retry_vars(found.join("\n")))?,
        });
    }
    // Attempts with no reply of their own at the end (a refusal, or `latest` dropping replies) still owe their
    // diagnostics: they join the turn before them, so the conversation keeps alternating.
    let mut task = task;
    if !earlier.is_empty() {
        let text = fill(retry, &retry_vars(earlier.join("\n")))?;
        match retries.last_mut() {
            Some(last) if last.role == Role::User => {
                last.text.push('\n');
                last.text.push_str(&text);
            }
            Some(_) => retries.push(Turn { role: Role::User, text }),
            None => {
                task.push('\n');
                task.push_str(&text);
                task.push('\n');
            }
        }
    }
    Ok(Prompt { prefix, task, retries })
}

/// `template` with each `{{name}}` replaced by its field. One pass: what a field holds is never read as a placeholder.
fn fill(template: &str, fields: &BTreeMap<&str, String>) -> Result<String, Diagnostic> {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some((before, after)) = rest.split_once("{{") {
        let (name, tail) = after.split_once("}}").ok_or_else(Diagnostic::internal_error)?;
        out.push_str(before);
        out.push_str(fields.get(name).ok_or_else(Diagnostic::internal_error)?);
        rest = tail;
    }
    out.push_str(rest);
    Ok(out)
}

fn fields(
    request: &SynthRequest,
    options: &PromptOptions,
    body_schema: Option<&serde_json::Value>,
) -> Result<BTreeMap<&'static str, String>, Diagnostic> {
    let mut fields = BTreeMap::new();
    let mut notes = String::new();
    if options.schema_in_prompt == SchemaInPrompt::Full {
        let schema = match options.reply_format {
            ReplyFormat::IrJson => canonical(&request.output_schema)?,
            ReplyFormat::Notation => canonical(body_schema.unwrap_or(&notation_reply_schema()))?,
        };
        notes.push_str(&format!("\nThe reply schema, as JSON Schema:\n{schema}"));
    }
    fields.insert("format_notes", notes);
    let (binary, unary) = operators();
    fields.insert("binary_ops", binary.join(", "));
    fields.insert("unary_ops", unary.join(", "));
    for (name, text) in EXAMPLES {
        let value: Value = velme_ir::from_json_str(text, velme_ir::ReservedKeys::for_ir(&request.ir_version))
            .map_err(|_| Diagnostic::internal_error())?;
        fields.insert(name, canonical(&value)?);
    }
    fields.insert(
        "prompt_version",
        goal_input_version(
            &prompt_for(crate::recipe::Recipe::for_ir(&request.ir_version)),
            &request.builtins_version,
        ),
    );
    fields.insert("ir_version", request.ir_version.clone());
    fields.insert("builtins_version", request.builtins_version.clone());
    // The `effect` node's line is never in the fixed prefix, which is then the same for every goal (R-SYNTH-34): an
    // effectful goal gets it in its Effects section instead (D-199).
    let (effect_node, summary): (Vec<String>, Vec<String>) = schema_summary()
        .iter()
        .cloned()
        .partition(|line| line.starts_with("- effect "));
    fields.insert("schema_summary", summary.join("\n"));
    fields.insert(
        "builtins",
        request
            .builtins
            .iter()
            .filter_map(|b| {
                // The 0.6 JSON rows, `encode_json`'s two-argument form included, aren't in the shared list (R-SYNTH-92).
                if options.reply_format == ReplyFormat::IrJson && api_json_row(&b.name) {
                    Some(b)
                } else {
                    SHARED_BUILTINS.iter().find(|shared| shared.name == b.name)
                }
            })
            .filter(|b| {
                options.reply_format != ReplyFormat::Notation
                    || (b.name == "group_by"
                        || (!matches!(
                            b.name.as_str(),
                            "get"
                                | "keys"
                                | "values"
                                | "entries"
                                | "trim"
                                | "lower"
                                | "upper"
                                | "replace"
                                | "starts_with"
                                | "ends_with"
                                | "join"
                                | "at"
                                | "slice"
                        ) && velme_builtins::Builtin::find(&b.name).is_some_and(|b| b.function.is_some())))
            })
            .map(|b| {
                if options.reply_format == ReplyFormat::Notation && b.name == "group_by" {
                    "- group_by: group_by(xs, lambda x: key)".to_owned()
                } else if options.reply_format == ReplyFormat::Notation {
                    format!("- {}: {}", b.name, b.signatures.first().map_or("", String::as_str))
                } else {
                    format!("- {}: {}", b.name, b.signatures.join(" | "))
                }
            })
            .chain((request.ir_version == velme_ir::API_IR_VERSION).then(|| API_JSON.to_owned()))
            .collect::<Vec<_>>()
            .join("\n"),
    );
    fields.insert("signature", signature(&request.signature));
    fields.insert("types", or_none(types(request, options.reply_format)));
    // Rendered from the request, so the prompt stays a function of it (D-166, D-199).
    let effects = if request.effects.is_empty() {
        String::new()
    } else {
        let mut lines = if options.reply_format == ReplyFormat::Notation {
            Vec::new()
        } else {
            effect_node
        };
        // A goal declaring only `write` has no operation, only the rule lines.
        lines.extend(
            request
                .effect_operations
                .iter()
                .flat_map(|op| op.signatures.iter().map(move |sig| format!("- {}{sig}", op.name))),
        );
        lines.push(EFFECT_RULES.to_owned());
        if request
            .effects
            .iter()
            .any(|effect| effect == velme_builtins::send::CAPABILITY)
        {
            lines.push(SEND_RULES.to_owned());
        }
        format!("\n\nEffects:\n{}", lines.join("\n"))
    };
    fields.insert("effects", effects);
    // Only a goal that reaches a domain gets the rule (R-SYNTH-60).
    let rule = if request.declarations.is_empty() {
        ""
    } else {
        DOMAIN_RULE
    };
    fields.insert("domain_rule", rule.to_owned());
    fields.insert("locals", or_none(locals(request)));
    fields.insert("plan", fenced(&shown_source(&request.plan, request)));
    // A check is shown as written: its lowered form reads like a body, and models copy it (D-104).
    fields.insert(
        "checks",
        fenced(&or_none(
            request
                .checks
                .iter()
                .map(|c| shown_source(&c.source, request))
                .collect(),
        )),
    );
    let examples: Result<Vec<String>, Diagnostic> = request
        .examples
        .iter()
        .take(options.max_prompt_examples)
        .map(|e| {
            let input: Map<String, Value> = request
                .signature
                .params
                .iter()
                .zip(&e.args)
                .map(|(p, v)| (p.name.clone(), v.clone()))
                .collect();
            let given = crate::given::render(&e.given, &request.ir_version)?;
            let given = if given.is_empty() {
                String::new()
            } else {
                format!("\n  given:\n{given}")
            };
            Ok(format!(
                "{}\n  input: {}  expected: {}{given}",
                shown_source(&e.source, request),
                shown(canonical(&Value::Object(input))?, &request.ir_version),
                shown(canonical(&e.expected)?, &request.ir_version)
            ))
        })
        .collect();
    fields.insert("examples", fenced(&or_none(examples?)));
    let budget = &request.budget;
    fields.insert(
        "budget",
        format!(
            "fuel {}, memory {} bytes, {} goal calls, depth {}, lists of at most {} items, output of at most {} bytes",
            budget.max_fuel,
            budget.max_memory,
            budget.max_goal_calls,
            budget.max_call_depth,
            budget.max_list_size,
            budget.max_output_bytes
        ),
    );
    Ok(fields)
}

/// The diagnostics of one failed attempt as the retry turn lists them.
fn diagnostics(found: &[AttemptDiagnostic]) -> String {
    found
        .iter()
        .map(|d| {
            let mut line = fill_text(DIAGNOSTIC_CODE, &[&d.code]);
            if let Some(at) = &d.at {
                line.push_str(&fill_text(
                    DIAGNOSTIC_AT,
                    &[&at.line.to_string(), &at.column.to_string()],
                ));
            } else if let Some(path) = &d.path {
                line.push_str(&fill_text(DIAGNOSTIC_PATH, &[path]));
            }
            line.push_str(&fill_text(DIAGNOSTIC_MESSAGE, &[&d.message]));
            for quote in &d.quote {
                line.push_str(&fill_text(DIAGNOSTIC_QUOTE, &[quote]));
            }
            if let Some(detail) = &d.detail {
                line.push_str(&fill_text(DIAGNOSTIC_DETAIL, &[detail]));
            }
            line
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The Locals section in source order (D-193): each call binding `name: Type = Child(args)`, a `for` binding with its
/// `for item in list:` before the call, and each conditional block
/// where it stands, as its condition lines with its arms' bindings beneath, each typed by its join (`compiler/22`
/// R-SYNTH-61, D-190). A block stands after the first `after` bindings; blocks at the same place keep their order.
fn locals(request: &SynthRequest) -> Vec<String> {
    // A `for` binding reads `reports: List<Report> = for c in cities: CityReport(c)` (D-190).
    let line = |indent: &str, l: &LocalBinding| {
        let each = l
            .each
            .as_ref()
            .map(|each| format!("for {} in {}: ", each.item, shown_source(&each.list, request)))
            .unwrap_or_default();
        format!(
            "{indent}{}: {} = {each}{}({})",
            l.name,
            type_name(&l.ty),
            l.child.name,
            shown_source(&l.args.join(", "), request)
        )
    };
    let block = |lines: &mut Vec<String>, gate: &Gate| {
        let indent = match gate.form {
            GateForm::When => "",
            GateForm::Choose => {
                lines.push("choose:".to_owned());
                "    "
            }
        };
        let arms = gate
            .arms
            .iter()
            .map(|arm| (format!("when {}:", shown_source(&arm.cond, request)), &arm.locals));
        for (head, locals) in arms.chain(gate.otherwise.iter().map(|o| ("otherwise:".to_owned(), o))) {
            lines.push(format!("{indent}{head}"));
            lines.extend(locals.iter().map(|l| line(&format!("{indent}    "), l)));
        }
    };
    let mut lines = Vec::new();
    let mut gates = request.gates.iter().peekable();
    for (before, local) in request.locals.iter().enumerate() {
        while let Some(gate) = gates.next_if(|g| usize::try_from(g.after).is_ok_and(|after| after <= before)) {
            block(&mut lines, gate);
        }
        lines.push(line("", local));
    }
    for gate in gates {
        block(&mut lines, gate);
    }
    lines
}

fn canonical(value: &Value) -> Result<String, Diagnostic> {
    to_canonical_string(value).map_err(|_| Diagnostic::internal_error())
}

/// JSON, or a diagnostic quoting it, as the model of a `velme/0.6` goal is shown it (R-SYNTH-92): a bidi control or a
/// line separator that a key or value holds reads `\uXXXX`. Only the rendered prompt changes, never hashed text, and an
/// older goal's prompt keeps its bytes.
pub(crate) fn shown(text: String, ir_version: &str) -> String {
    escape_prompt(text, ir_version, false)
}

fn shown_source(source: &str, request: &SynthRequest) -> String {
    escape_prompt(source.to_owned(), &request.ir_version, true)
}

// Velme source spells escapes with braces, JSON uses exactly four digits.
fn escape_prompt(text: String, ir_version: &str, source: bool) -> String {
    use std::fmt::Write as _;
    if ir_version != velme_ir::API_IR_VERSION || !text.contains(is_hidden_break) {
        return text;
    }
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if !is_hidden_break(c) {
            out.push(c);
        } else if source {
            let _ = write!(out, "\\u{{{:x}}}", u32::from(c));
        } else {
            let _ = write!(out, "\\u{:04x}", u32::from(c));
        }
    }
    out
}

/// A character that reorders or breaks a line without being a control character: the bidi controls, U+2028, U+2029.
fn is_hidden_break(c: char) -> bool {
    velme_diagnostics::is_bidi_control(c) || matches!(c, '\u{2028}' | '\u{2029}')
}

fn or_none(lines: Vec<String>) -> String {
    if lines.is_empty() {
        "(none)".to_owned()
    } else {
        lines.join("\n")
    }
}

/// `text` in a fenced block whose fence is longer than any run of backticks inside it, so the text cannot close it
/// (`compiler/22` R-SYNTH-22).
pub(crate) fn fenced(text: &str) -> String {
    let mut longest = 0;
    let mut run = 0;
    for c in text.chars() {
        run = if c == '`' { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}\n{text}\n{fence}")
}

fn signature(signature: &Signature) -> String {
    let params: Vec<String> = signature
        .params
        .iter()
        .map(|p| format!("{}: {}", p.name, type_name(&p.ty)))
        .collect();
    format!(
        "{}({}) -> {}",
        signature.name,
        params.join(", "),
        type_name(&signature.output)
    )
}

/// The Types section (`compiler/22` R-SYNTH-60): each record as its fields, then each full declaration as written,
/// comments stripped. A record domain is shown once, in declaration form, not again as its underlying record, which
/// `domains` names (D-166).
// R-SYNTH-84: the Date reference is a per-goal addition, so the shared catalog stays at its grammar 4 shape.
static SHARED_BUILTINS: LazyLock<Vec<BuiltinSig>> = LazyLock::new(|| crate::request::available_builtins(false, false));

const DATE_TYPE: &str =
    "`Date`: a calendar day, \"YYYY-MM-DD\" in JSON; `d.year`, `d.month`, `d.day`; compare with `<` and `==`.";
const DATE_ARITHMETIC: &str = "`d + timedelta(days=n)`, `(b - a).days`; `add_months(d, n)` clamps to the month end, `years_between(a, b)` gives an age, and `d.weekday()` is 0 for Monday.";
const DATE_PATTERNS: &str = "`parse_date(s, \"%d/%m/%Y\")` gives Date or None (use `unwrap_or`); `format_date(d, \"%d/%m/%Y\")` or `d.strftime(\"%d/%m/%Y\")` formats it.";

fn mentions_date(ty: &Type) -> bool {
    match ty {
        Type::Date {} => true,
        Type::List { of } | Type::Optional { of } => mentions_date(of),
        Type::Map { key, value } | Type::Entry { key, value } => mentions_date(key) || mentions_date(value),
        _ => false,
    }
}

/// A built-in whose row the 0.6 catalog adds or changes; for older goals `encode_json`'s row is the shared one.
fn api_json_row(name: &str) -> bool {
    matches!(name, "encode_json" | "json_items" | "json_field")
}

fn date_reference(request: &SynthRequest, format: ReplyFormat) -> impl Iterator<Item = String> + '_ {
    let signature_has_date = |signature: &Signature| {
        mentions_date(&signature.output) || signature.params.iter().any(|p| mentions_date(&p.ty))
    };
    let gate_bindings = request.gates.iter().flat_map(|gate| {
        gate.arms
            .iter()
            .flat_map(|arm| &arm.locals)
            .chain(gate.otherwise.iter().flatten())
    });
    let reachable = signature_has_date(&request.signature)
        || request
            .locals
            .iter()
            .chain(gate_bindings)
            .any(|binding| signature_has_date(&binding.child))
        || request
            .types
            .iter()
            .flat_map(|r| &r.fields)
            .any(|f| mentions_date(&f.ty))
        || request.domains.values().any(|d| mentions_date(&d.base));
    reachable
        .then(|| match format {
            ReplyFormat::Notation => {
                let names = ["date", "parse_date", "end_of_month", "months_between"];
                [DATE_TYPE, DATE_ARITHMETIC]
                    .into_iter()
                    .map(str::to_owned)
                    .chain(names.into_iter().filter_map(|name| {
                        let builtin = request.builtins.iter().find(|b| b.name == name)?;
                        Some(format!("- {name}: {}", builtin.signatures.join(" | ")))
                    }))
                    .chain([DATE_PATTERNS.to_owned()])
                    .collect::<Vec<_>>()
            }
            // The shared builtins list is the velme/0.3 one: the Date builtins and the Date overloads of the others
            // go here, after the cache breakpoint, in the IR's own signatures (P6d2 fix 1).
            ReplyFormat::IrJson => std::iter::once(DATE_TYPE.to_owned())
                .chain(request.builtins.iter().filter_map(|b| {
                    if api_json_row(&b.name) {
                        return None;
                    }
                    let shared = SHARED_BUILTINS.iter().find(|shared| shared.name == b.name);
                    let added: Vec<&str> = b
                        .signatures
                        .iter()
                        .filter(|s| shared.is_none_or(|shared| !shared.signatures.contains(s)))
                        .map(String::as_str)
                        .collect();
                    (!added.is_empty()).then(|| format!("- {}: {}", b.name, added.join(" | ")))
                }))
                .collect(),
        })
        .into_iter()
        .flatten()
}

fn types(request: &SynthRequest, format: ReplyFormat) -> Vec<String> {
    request
        .types
        .iter()
        .filter(|r| !request.domains.contains_key(&r.name))
        .map(record)
        .chain(request.declarations.values().map(|s| shown_source(s, request)))
        .chain(date_reference(request, format))
        .collect()
}

fn record(record: &RecordType) -> String {
    let fields: Vec<String> = record
        .fields
        .iter()
        .map(|f| match &f.json_key {
            Some(key) => format!("{} as {}: {}", f.name, quote_text(key), type_name(&f.ty)),
            None => format!("{}: {}", f.name, type_name(&f.ty)),
        })
        .collect();
    format!("type {} = {{ {} }}", record.name, fields.join(", "))
}

/// `value` as a single-line Velme Text literal (R-SYN-07, R-SYNTH-92), escaping quotes, backslashes, line breaks,
/// tabs, control and bidi characters and line separators so untrusted keys can never add a prompt line.
fn quote_text(value: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() || is_hidden_break(c) => {
                let _ = write!(out, "\\u{{{:x}}}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `ty` as a learner writes it: `List<Player?>`.
pub(crate) fn type_name(ty: &Type) -> String {
    match ty {
        Type::Number {} => "Number".to_owned(),
        Type::Date {} => "Date".to_owned(),
        Type::Text {} => "Text".to_owned(),
        Type::Boolean {} => "Boolean".to_owned(),
        Type::Nothing {} => "Nothing".to_owned(),
        Type::Optional { of } => format!("{}?", type_name(of)),
        Type::List { of } => format!("List<{}>", type_name(of)),
        Type::Map { key, value } => format!("dict[{}, {}]", type_name(key), type_name(value)),
        Type::Entry { .. } => "a dict item".to_owned(),
        Type::Record { name } | Type::Domain { name } => name.clone(),
    }
}
