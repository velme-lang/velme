//! Values of the model-visible synthesis recipe (D-209); Rust source is never hashed.

use serde_json::{Value, json};

use crate::{ReplyFormat, attempt, notation, prompt, provider::MalformedReason, verify};

/// Bump for retry assembly, provider message mapping, quoting and rule-selection logic.
/// First-turn rendering logic uses the `prompt-N` id instead.
pub(crate) const RECIPE_ID: &str = "recipe-11";

/// The model-visible identities move together under R-SYNTH-92.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Recipe {
    pub(crate) id: &'static str,
    pub(crate) grammar: &'static str,
    pub(crate) prompt: &'static str,
}

impl Recipe {
    pub(crate) const LEGACY: Self = Self {
        id: RECIPE_ID,
        grammar: notation::GRAMMAR_VERSION,
        prompt: "prompt-3",
    };
    pub(crate) const API: Self = Self {
        id: "recipe-12",
        grammar: "8",
        prompt: "prompt-4",
    };

    pub(crate) fn for_language(version: velme_sema::LanguageVersion) -> Self {
        Self::for_ir(velme_ir::Versions::select(version, &[]).ir)
    }

    pub(crate) fn for_ir(ir: &str) -> Self {
        if ir == velme_ir::API_IR_VERSION {
            Self::API
        } else {
            Self::LEGACY
        }
    }
}

#[cfg(test)]
fn retry(format: ReplyFormat) -> Value {
    retry_for(format, Recipe::LEGACY)
}

pub(crate) fn retry_for(format: ReplyFormat, recipe: Recipe) -> Value {
    json!({
        "id": recipe.id,
        "feedback": attempt::COMMON_TEXTS,
        "not_a_reply": attempt::NotAReply::ALL.map(attempt::NotAReply::words),
        "malformed": MalformedReason::ALL.map(MalformedReason::words),
        "verification": verify::FEEDBACK_TEXTS,
        "retry_rendering": prompt::RETRY_TEXTS,
        "ir_hints": (format == ReplyFormat::IrJson).then_some(attempt::IR_HINTS),
        "notation": (format == ReplyFormat::Notation).then(|| json!({
            "rules": notation::recipe(recipe),
            "validation": attempt::NOTATION_VALIDATION_HINTS,
            "builtins": attempt::NOTATION_BUILTIN_HINTS,
            "record_fields": attempt::RECORD_HINTS,
        })),
    })
}

#[cfg(test)]
pub(crate) fn assert_rekeys(
    options: &crate::SynthOptions,
    envelope: &Value,
    variants: impl IntoIterator<Item = Value>,
) {
    let retry = retry(options.reply_format);
    assert_versions_rekey(
        options,
        envelope,
        &retry,
        variants.into_iter().map(|v| (v, retry.clone())),
    );
}

#[cfg(test)]
pub(crate) fn assert_construction_rekeys(options: &crate::SynthOptions, envelope: &Value) {
    let baseline = retry(options.reply_format);
    let mut changed = baseline.clone();
    changed["id"] = format!("{RECIPE_ID}-changed").into();
    assert_versions_rekey(options, envelope, &baseline, [(envelope.clone(), changed)]);
}

#[cfg(test)]
fn assert_versions_rekey(
    options: &crate::SynthOptions,
    envelope: &Value,
    retry: &Value,
    variants: impl IntoIterator<Item = (Value, Value)>,
) {
    let version = options.version_with_recipe(envelope, retry);
    assert_input_versions_rekey(
        &version,
        variants
            .into_iter()
            .map(|(envelope, retry)| options.version_with_recipe(&envelope, &retry)),
    );
}

#[cfg(test)]
fn assert_input_versions_rekey(version: &str, variants: impl IntoIterator<Item = String>) {
    let program =
        velme_test_support::program("language: velme/0.3\n\ngoal G(x: Number) -> Number:\n    plan: \"Return x.\"\n");
    let goal = velme_sema::hir::GoalId(0);
    let contract = velme_ir::contract_key(&program, goal).expect("contract");
    let key = |version: &str| {
        velme_ir::synthesis_key(
            contract,
            &velme_ir::Synthesis {
                input_version: version,
                compiler_version: "0.3",
                provider: "offline",
                model: "test",
            },
        )
        .expect("synthesis key")
    };
    for changed in variants {
        assert_ne!(changed, version);
        assert_ne!(key(&changed), key(version));
        assert_eq!(velme_ir::contract_key(&program, goal).expect("contract"), contract);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SynthOptions;

    #[test]
    fn ac_synth_89_retry_rendering_and_hint_edits_rekey_without_staling_locks() {
        assert_retry_rekeys();
    }

    #[test]
    fn ac_rel_07_recipe_corrections_preserve_current_contract_keys() {
        assert_retry_rekeys();
    }

    // Exercise every text leaf, so no newly enumerated value can silently stop being keyed.
    fn edits(value: &Value) -> Vec<Value> {
        match value {
            Value::String(text) => vec![json!(format!("{text} changed"))],
            Value::Array(items) => items
                .iter()
                .enumerate()
                .flat_map(|(index, item)| {
                    edits(item).into_iter().map(move |changed| {
                        let mut result = items.clone();
                        result[index] = changed;
                        Value::Array(result)
                    })
                })
                .collect(),
            Value::Object(items) => items
                .iter()
                .flat_map(|(key, item)| {
                    edits(item).into_iter().map(move |changed| {
                        let mut result = items.clone();
                        result.insert(key.clone(), changed);
                        Value::Object(result)
                    })
                })
                .collect(),
            _ => Vec::new(),
        }
    }

    fn assert_retry_rekeys() {
        let envelope = json!({"provider": "offline"});
        for format in [ReplyFormat::IrJson, ReplyFormat::Notation] {
            let options = SynthOptions {
                reply_format: format,
                ..SynthOptions::default()
            };
            let leaf = include_str!("../prompts/leaf.txt");
            let composite = include_str!("../prompts/composite.txt");
            let edit_retry = |template: &str| {
                let (front, retry) = template.split_once("--- retry ---").expect("retry section");
                format!("{front}--- retry ---{retry}\nTry again.\n")
            };
            let version = options.input_version(&crate::prompt_version());
            assert_input_versions_rekey(
                &version,
                [
                    options.input_version(&prompt::version_with_templates(&edit_retry(leaf), composite)),
                    options.input_version(&prompt::version_with_templates(leaf, &edit_retry(composite))),
                ],
            );
            let baseline = retry(format);
            let variants = edits(&baseline);
            assert!(variants.len() > 30);
            assert_versions_rekey(
                &options,
                &envelope,
                &baseline,
                variants.into_iter().map(|changed| (envelope.clone(), changed)),
            );
            assert_eq!(baseline["notation"].is_null(), format == ReplyFormat::IrJson);
            assert_eq!(baseline["ir_hints"].is_null(), format == ReplyFormat::Notation);
        }
    }

    #[test]
    fn recipe_enumerates_every_reply_and_malformed_clause() {
        use attempt::NotAReply;
        let replies = NotAReply::ALL.map(|clause| match clause {
            NotAReply::NotJson => 0,
            NotAReply::Refused => 1,
            NotAReply::BodyAndQuestion => 2,
            NotAReply::BadQuestion => 3,
            NotAReply::NoBody => 4,
            NotAReply::BodyNotString => 5,
            NotAReply::BadNumber => 6,
        });
        assert_eq!(replies, [0, 1, 2, 3, 4, 5, 6]);
        let malformed = MalformedReason::ALL.map(|clause| match clause {
            MalformedReason::TooLarge => 0,
            MalformedReason::ResponseNotJson => 1,
            MalformedReason::CutOff => 2,
            MalformedReason::NotOneTool => 3,
            MalformedReason::UnknownTool => 4,
            MalformedReason::NoMessage => 5,
            MalformedReason::ReplyNotJson => 6,
            MalformedReason::ReplyNotObject => 7,
        });
        assert_eq!(malformed, [0, 1, 2, 3, 4, 5, 6, 7]);
    }

    #[test]
    fn feedback_substitution_does_not_interpret_inserted_placeholders() {
        assert_eq!(attempt::fill_text("{} / {}", &["{}", "{name}"]), "{} / {name}");
    }
}

#[cfg(all(test, feature = "provider-anthropic", feature = "provider-ollama"))]
mod probes;
