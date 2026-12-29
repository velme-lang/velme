//! The `[synthesis]` settings the retry loop and the prompt read (`tooling/40` §5.1, `compiler/22` §4.1, D-44). None of
//! them changes which IR is accepted (INV-1, INV-2); the ones that change what is sent enter `input_version`
//! (R-SYNTH-40).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use velme_ir::Fingerprint;

/// How much of the reply schema the prompt carries (R-SYNTH-35).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SchemaInPrompt {
    /// One line per IR node kind and the question object; the schema itself goes only through the provider's
    /// constraint.
    #[default]
    Summary,
    /// The whole schema too.
    Full,
}

/// How a reply spells the IR (R-SYNTH-36).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ReplyFormat {
    /// Canonical IR JSON.
    IrJson,
    /// Python-shaped text lowered to canonical IR (R-SYNTH-50).
    #[default]
    Notation,
}

impl ReplyFormat {
    /// The name `[synthesis]` and the synth log spell it with.
    pub fn name(self) -> &'static str {
        match self {
            ReplyFormat::IrJson => "ir-json",
            ReplyFormat::Notation => "notation",
        }
    }

    /// The format called `name`, or `None` for a name Velme doesn't know.
    pub fn from_name(name: &str) -> Option<Self> {
        [ReplyFormat::IrJson, ReplyFormat::Notation]
            .into_iter()
            .find(|format| format.name() == name)
    }
}

/// Which earlier replies a retry turn carries (R-SYNTH-37).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RetryHistory {
    /// Only the latest failed reply, and the primary diagnostic of each earlier attempt.
    #[default]
    Latest,
    /// Every earlier reply.
    All,
}

/// The settings of one build's synthesis.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SynthOptions {
    /// The retries after the first attempt, 0..=3 (R-SYNTH-11); `external` defaults to 0 (R-SYNTH-30).
    pub max_retries: u32,
    /// The most provider calls in one build (R-SYNTH-21).
    pub max_calls_per_build: u32,
    /// Stop when two attempts in a row share a cause (R-SYNTH-37).
    pub stop_on_repeat: bool,
    /// Which earlier replies a retry carries.
    pub retry_history: RetryHistory,
    /// The examples the prompt shows, 0..=64 (R-SYNTH-38).
    pub max_prompt_examples: usize,
    /// How much of the schema the prompt shows.
    pub schema_in_prompt: SchemaInPrompt,
    /// How a reply spells the IR.
    pub reply_format: ReplyFormat,
    /// The most time one provider request may take, in seconds (`timeout_secs`); `None` uses the provider's
    /// default (D-210). This transport limit is not sent and does not enter `input_version`.
    pub timeout_secs: Option<u64>,
    /// The most tokens a reply may hold (`max_output_tokens`); `None` is the provider's default (D-110). It changes
    /// the reply, so its resolved provider value enters `input_version` (D-208).
    pub max_output_tokens: Option<u32>,
}

impl Default for SynthOptions {
    fn default() -> Self {
        SynthOptions {
            max_retries: 3,
            max_calls_per_build: 50,
            stop_on_repeat: true,
            retry_history: RetryHistory::Latest,
            max_prompt_examples: 8,
            schema_in_prompt: SchemaInPrompt::Summary,
            reply_format: ReplyFormat::Notation,
            timeout_secs: None,
            max_output_tokens: None,
        }
    }
}

impl SynthOptions {
    /// The request timeout when nothing sets one: 360 seconds for Anthropic, 60 for other providers (D-210, D-212): enough for
    /// a 16000-token reply from a slow model, so `max_output_tokens` ends a runaway before the timeout does.
    pub fn default_timeout_secs(provider: &str) -> u64 {
        if provider == "anthropic" { 360 } else { 60 }
    }

    /// The shared part of an LLM provider's `input_version` (R-SYNTH-40): `prompt_version` and the options that
    /// change what is sent. Providers add their envelope and retry recipe. These change `synthesis_key`, never
    /// `contract_key`, so they never re-synthesize a locked goal.
    pub fn input_version(&self, prompt_version: &str) -> String {
        self.input_version_with_notation(
            prompt_version,
            crate::notation::GRAMMAR_VERSION,
            crate::notation::PROMPT,
        )
    }

    #[allow(clippy::expect_used)] // These fixed JSON values contain no invalid numbers.
    fn input_version_with_notation(&self, prompt_version: &str, grammar: &str, prompt: &str) -> String {
        let mut doc = serde_json::json!({
            "schema_in_prompt": match self.schema_in_prompt {
                SchemaInPrompt::Summary => "summary",
                SchemaInPrompt::Full => "full",
            },
            "reply_format": self.reply_format.name(),
            "retry_history": match self.retry_history {
                RetryHistory::Latest => "latest",
                RetryHistory::All => "all",
            },
            "max_prompt_examples": self.max_prompt_examples,
        });
        if self.reply_format == ReplyFormat::Notation
            && let Some(members) = doc.as_object_mut()
        {
            members.insert("notation_grammar".to_owned(), grammar.into());
            members.insert(
                "notation_prompt".to_owned(),
                Fingerprint::of_bytes(prompt.as_bytes()).hex().into(),
            );
        }
        let hash = Fingerprint::of(&doc)
            .expect("fixed option values are canonical JSON")
            .to_string();
        format!("{prompt_version}+{hash}")
    }

    /// Adds only the envelope this provider sends and the shared retry recipe (D-208).
    pub(crate) fn input_version_with_recipe(&self, envelope: &serde_json::Value) -> String {
        self.input_version_for(envelope, velme_sema::LanguageVersion::DEFAULT)
    }

    pub(crate) fn input_version_for(
        &self,
        envelope: &serde_json::Value,
        version: velme_sema::LanguageVersion,
    ) -> String {
        let recipe = crate::recipe::Recipe::for_language(version);
        self.compose_version(envelope, &crate::recipe::retry_for(self.reply_format, recipe), recipe)
    }

    #[cfg(test)]
    pub(crate) fn version_with_recipe(&self, envelope: &serde_json::Value, retry: &serde_json::Value) -> String {
        self.compose_version(envelope, retry, crate::recipe::Recipe::LEGACY)
    }

    #[allow(clippy::expect_used)] // These fixed JSON values contain no invalid numbers.
    fn compose_version(
        &self,
        envelope: &serde_json::Value,
        retry: &serde_json::Value,
        selected: crate::recipe::Recipe,
    ) -> String {
        let base = self.input_version_with_notation(
            &crate::prompt::prompt_for(selected),
            selected.grammar,
            crate::notation::PROMPT,
        );
        let recipe = serde_json::json!({"envelope": envelope, "retry": retry});
        let hash = Fingerprint::of(&recipe)
            .expect("fixed recipe values are canonical JSON")
            .to_string();
        let mut version = format!("{base}+{hash}");
        if self.reply_format == ReplyFormat::Notation {
            version.push_str(&format!("+reply_format=notation@{}", selected.grammar));
        }
        version
    }

    /// The prompt's settings.
    pub fn prompt(&self) -> PromptOptions {
        PromptOptions {
            schema_in_prompt: self.schema_in_prompt,
            reply_format: self.reply_format,
            max_prompt_examples: self.max_prompt_examples,
        }
    }
}

/// The settings that shape the text a request renders to (R-SYNTH-34..38).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PromptOptions {
    /// How much of the schema the prompt shows.
    pub schema_in_prompt: SchemaInPrompt,
    /// How a reply spells the IR.
    pub reply_format: ReplyFormat,
    /// The examples the prompt shows.
    pub max_prompt_examples: usize,
}

impl Default for PromptOptions {
    fn default() -> Self {
        SynthOptions::default().prompt()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ac_synth_54_notation_versions_rekey_only_notation_synthesis() {
        let program = velme_test_support::program(
            "language: velme/0.3\n\ngoal G(x: Number) -> Number:\n    plan: \"Return x.\"\n",
        );
        let goal = velme_sema::hir::GoalId(0);
        let contract = velme_ir::contract_key(&program, goal).expect("contract");
        let key = |input_version: &str| {
            velme_ir::synthesis_key(
                contract,
                &velme_ir::Synthesis {
                    input_version,
                    compiler_version: "0.1",
                    provider: "anthropic",
                    model: "test",
                },
            )
            .expect("key")
        };
        let prompt_version = crate::prompt_version();
        for format in [ReplyFormat::IrJson, ReplyFormat::Notation] {
            let options = SynthOptions {
                reply_format: format,
                ..SynthOptions::default()
            };
            let baseline = options.input_version_with_notation(&prompt_version, "1", "one");
            let grammar = options.input_version_with_notation(&prompt_version, "2", "one");
            let prompt = options.input_version_with_notation(&prompt_version, "1", "two");
            assert_eq!(key(&baseline) == key(&grammar), format != ReplyFormat::Notation);
            assert_eq!(key(&baseline) == key(&prompt), format != ReplyFormat::Notation);
            assert_eq!(velme_ir::contract_key(&program, goal).expect("contract"), contract);
            assert_eq!(crate::prompt_version(), prompt_version);
        }
    }

    #[test]
    fn ac_synth_78_grammar_version_rekeys_notation_builds_and_the_external_version() {
        assert_eq!(crate::notation::GRAMMAR_VERSION, "7");
        assert_eq!(
            crate::request::external_input_version(ReplyFormat::Notation, crate::notation::GRAMMAR_VERSION),
            "0.2+reply_format=notation@7"
        );
        let program = velme_test_support::program(
            "language: velme/0.3\n\ngoal G(x: Number) -> Number:\n    plan: \"Return x.\"\n",
        );
        let contract = velme_ir::contract_key(&program, velme_sema::hir::GoalId(0)).expect("contract");
        let key = |input_version: &str| {
            velme_ir::synthesis_key(
                contract,
                &velme_ir::Synthesis {
                    input_version,
                    compiler_version: "0.1",
                    provider: "anthropic",
                    model: "test",
                },
            )
            .expect("key")
        };
        let prompt_version = crate::prompt_version();
        let options = SynthOptions {
            reply_format: ReplyFormat::Notation,
            ..SynthOptions::default()
        };
        let current = options.input_version(&prompt_version);
        let grammar_three = options.input_version_with_notation(&prompt_version, "3", crate::notation::PROMPT);
        assert_ne!(key(&current), key(&grammar_three));
    }
}
