//! Intake facts, their Markdown document and the next round of questions.

use std::{borrow::Cow, fmt::Write, num::NonZeroUsize};

use caseless::default_case_fold_str;
use indexmap::IndexSet;
use serde::{Deserialize, Deserializer, Serialize, de};

use crate::{
    cash13_exports::yaml_float,
    inputs::space,
    lineage_registry::{saved_version, scalar, version_one},
    python_text::{numeric_text, quote},
    workspace_yaml::intake_header,
};

pub const DEFAULT_INTAKE_QUESTION_LIMIT: NonZeroUsize =
    NonZeroUsize::new(3).expect("positive limit");
pub(crate) const INTAKE_FILE: &str = "intake.md";
const KNOWN_CONFIDENCE: f64 = 0.7;

/// One answer and the evidence retained with it.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct IntakeFact {
    pub key: String,
    pub topic: String,
    pub question: String,
    pub answer: String,
    pub status: String,
    #[serde(deserialize_with = "saved_confidence")]
    pub confidence: f64,
    pub source_type: String,
    #[serde(default)]
    pub sources: Vec<String>,
    #[serde(default)]
    pub alternatives: Vec<String>,
}

fn saved_confidence<'de, D: Deserializer<'de>>(input: D) -> Result<f64, D::Error> {
    use yaml_serde::Value;
    match Value::deserialize(input)? {
        Value::Number(value) => value.as_f64(),
        Value::String(value) => numeric_text(&value).and_then(|text| text.parse().ok()),
        Value::Bool(value) => Some(f64::from(u8::from(value))),
        _ => None,
    }
    .ok_or_else(|| de::Error::custom("confidence must be numeric"))
}

impl IntakeFact {
    fn add_evidence(&mut self, answer: &str, confidence: f64) {
        if default_case_fold_str(&self.answer) == default_case_fold_str(answer) {
            self.confidence = self.confidence.max(confidence);
        } else {
            self.status = "conflict".into();
            self.confidence = self.confidence.min(confidence);
            self.alternatives = unique(
                std::mem::take(&mut self.alternatives)
                    .into_iter()
                    .chain([answer.into()]),
            );
        }
    }

    pub(crate) fn known(&self) -> bool {
        self.status == "confirmed"
            || (self.status == "inferred" && self.confidence >= KNOWN_CONFIDENCE)
    }
}

/// A direct answer or a piece of evidence to add to an intake.
#[derive(Debug)]
pub struct IntakeRecord {
    pub key: String,
    pub answer: String,
    pub source_type: String,
    pub sources: Vec<String>,
    pub confidence: Option<f64>,
    pub topic: Option<String>,
    pub question: Option<String>,
}

impl IntakeRecord {
    pub const SOURCE_TYPES: &[&str] = &["user", "local_file", "external", "inference"];

    fn validated_confidence(&self) -> Result<(bool, f64), String> {
        if !IntakeRecord::SOURCE_TYPES.contains(&self.source_type.as_str()) {
            return Err(format!("invalid intake source type: {}", self.source_type));
        }
        let confirmed = self.source_type == "user";
        let confidence = if confirmed {
            1.0
        } else {
            self.confidence.unwrap_or(0.8)
        };
        if !(0.0..=1.0).contains(&confidence) {
            return Err("confidence must be between 0 and 1".into());
        }
        Ok((confirmed, confidence))
    }
}

/// One unresolved question in the next topic.
#[derive(Debug, Serialize)]
pub struct IntakeQuestion {
    pub key: &'static str,
    pub topic: &'static str,
    pub prompt: String,
    pub reason: &'static str,
    pub current_answer: String,
}

fn company() -> String {
    "Company".into()
}

/// The facts and Markdown notes recorded for a workspace.
#[derive(Debug, Deserialize)]
pub struct Intake {
    #[serde(default = "version_one", deserialize_with = "saved_version")]
    pub schema_version: i64,
    #[serde(default = "company")]
    pub business_name: String,
    #[serde(default)]
    pub facts: Vec<IntakeFact>,
    #[serde(skip)]
    pub notes: String,
}

impl Default for Intake {
    fn default() -> Self {
        Self {
            schema_version: version_one(),
            business_name: company(),
            facts: Vec::new(),
            notes: String::new(),
        }
    }
}

struct Template {
    key: &'static str,
    topic: &'static str,
    prompt: &'static str,
}

const QUESTION_BANK: &[Template] = &[
    Template {
        key: "business_model",
        topic: "business",
        prompt: "What does the company sell, and who are the primary customers?",
    },
    Template {
        key: "revenue_model",
        topic: "business",
        prompt: "How is revenue earned and billed, including pricing and payment terms?",
    },
    Template {
        key: "customer_channels",
        topic: "business",
        prompt: "Which channels, products, or segments should the model distinguish?",
    },
    Template {
        key: "collections",
        topic: "cash_cycle",
        prompt: "When do customers usually pay, and what causes collections to vary?",
    },
    Template {
        key: "supplier_payments",
        topic: "cash_cycle",
        prompt: "When are suppliers, payroll, inventory, and other major obligations paid?",
    },
    Template {
        key: "seasonality",
        topic: "cash_cycle",
        prompt: "What is seasonal or lumpy across revenue, costs, inventory, and cash?",
    },
    Template {
        key: "entities",
        topic: "finance_structure",
        prompt: "Which legal entities, currencies, and intercompany relationships matter?",
    },
    Template {
        key: "financing",
        topic: "finance_structure",
        prompt: "What debt, credit lines, covenants, or other financing is in place?",
    },
    Template {
        key: "data_sources",
        topic: "finance_structure",
        prompt: "Which systems and files contain the financial and operating actuals?",
    },
    Template {
        key: "planning_cadence",
        topic: "planning",
        prompt: "How often do you close, reforecast, report, and make planning decisions?",
    },
    Template {
        key: "cfo_priorities",
        topic: "planning",
        prompt: "Which decisions, risks, or questions matter most to the CFO right now?",
    },
];

fn unique(values: impl IntoIterator<Item = String>) -> Vec<String> {
    values
        .into_iter()
        .collect::<IndexSet<_>>()
        .into_iter()
        .collect()
}

impl Intake {
    pub(crate) fn from_markdown(text: &str) -> Result<Self, String> {
        let text = if text.contains('\r') {
            Cow::Owned(text.replace("\r\n", "\n").replace('\r', "\n"))
        } else {
            Cow::Borrowed(text)
        };
        let (opening, rest) = text.split_once('\n').unwrap_or((&text, ""));
        if opening.trim_end_matches(space) != "---" {
            return Ok(Self {
                notes: text.trim_matches(space).into(),
                ..Self::default()
            });
        }
        let mut offset = 0;
        for line in rest.split_inclusive('\n') {
            if line.trim_end_matches(space) == "---" {
                let mut intake = intake_header(&rest[..offset])?;
                intake.notes = rest[offset + line.len()..].trim_matches(space).into();
                for fact in &intake.facts {
                    if !matches!(fact.status.as_str(), "confirmed" | "inferred" | "conflict")
                        || !(0.0..=1.0).contains(&fact.confidence)
                        || !IntakeRecord::SOURCE_TYPES.contains(&fact.source_type.as_str())
                    {
                        return Err(format!("invalid intake fact: {}", fact.key));
                    }
                }
                return Ok(intake);
            }
            offset += line.len();
        }
        Err("missing closing frontmatter delimiter".into())
    }

    pub(crate) fn to_markdown(&self) -> String {
        let mut out = format!(
            "---\nschema_version: {}\nbusiness_name: {}\nfacts:",
            self.schema_version,
            scalar(&self.business_name)
        );
        if self.facts.is_empty() {
            out.push_str(" []");
        }
        out.push('\n');
        for fact in &self.facts {
            writeln!(out, "- key: {}", scalar(&fact.key)).expect("write to String");
            for (key, value) in [
                ("topic", &fact.topic),
                ("question", &fact.question),
                ("answer", &fact.answer),
                ("status", &fact.status),
            ] {
                writeln!(out, "  {key}: {}", scalar(value)).expect("write to String");
            }
            writeln!(out, "  confidence: {}", yaml_float(fact.confidence))
                .expect("write to String");
            writeln!(out, "  source_type: {}", fact.source_type).expect("write to String");
            for (key, values) in [
                ("sources", &fact.sources),
                ("alternatives", &fact.alternatives),
            ] {
                let items = values
                    .iter()
                    .map(|value| scalar(value))
                    .collect::<Vec<_>>()
                    .join(", ");
                writeln!(out, "  {key}: [{items}]").expect("write to String");
            }
        }
        out.push_str("---\n");
        if !self.notes.is_empty() {
            out.push_str(self.notes.trim_end_matches(space));
            out.push('\n');
        }
        out
    }

    fn fact(&self, key: &str) -> Option<&IntakeFact> {
        self.facts.iter().rev().find(|fact| fact.key == key)
    }

    fn round(&self) -> impl Iterator<Item = (&'static Template, Option<&IntakeFact>)> {
        let mut pending = QUESTION_BANK.iter().filter_map(|template| {
            let fact = self.fact(template.key);
            (!fact.is_some_and(IntakeFact::known)).then_some((template, fact))
        });
        let first = pending.next();
        first
            .into_iter()
            .chain(pending.filter(move |(template, _)| {
                first.is_some_and(|(first, _)| first.topic == template.topic)
            }))
    }

    pub(crate) fn round_summary(&self) -> Option<(&'static str, usize)> {
        let mut round = self.round().take(DEFAULT_INTAKE_QUESTION_LIMIT.get());
        let topic = round.next()?.0.topic;
        Some((topic, 1 + round.count()))
    }

    /// Return missing answers and requests for confirmation in the next topic.
    pub fn next_questions(&self, limit: NonZeroUsize) -> Vec<IntakeQuestion> {
        self.round().take(limit.get()).map(|(template, fact)| {
            let (reason, prompt, current_answer) = match fact {
                None => ("missing", template.prompt.into(), String::new()),
                Some(fact) if fact.status == "conflict" => {
                    let alternatives = fact.alternatives.iter().map(|value| quote(value)).collect::<Vec<_>>().join(", ");
                    let prompt = format!(
                        "I found conflicting answers for this: {} and {alternatives}. Which is correct?",
                        quote(&fact.answer),
                    );
                    ("conflict", prompt, fact.answer.clone())
                }
                Some(fact) => ("confirm", format!("I inferred {}. Is that accurate?", quote(&fact.answer)), fact.answer.clone()),
            };
            IntakeQuestion { key: template.key, topic: template.topic, prompt, reason, current_answer }
        }).collect()
    }

    /// Record one fact. A direct answer confirms it, while conflicting
    /// evidence is retained for the next confirmation round.
    ///
    /// # Errors
    ///
    /// Returns an error for an empty answer, unknown source or invalid inferred confidence.
    pub fn record(&mut self, input: IntakeRecord) -> Result<(), String> {
        let answer = input.answer.trim_matches(space);
        if answer.is_empty() {
            return Err("intake answer must not be empty".into());
        }
        let (confirmed, confidence) = input.validated_confidence()?;
        // Validate before extracting. For legacy duplicate keys the last fact
        // supplies the evidence, just as it does when reading the intake.
        let mut prior = self
            .facts
            .extract_if(.., |fact| fact.key == input.key)
            .last();
        let previous = prior
            .as_mut()
            .map(|fact| std::mem::take(&mut fact.sources))
            .unwrap_or_default();
        let sources = unique(previous.into_iter().chain(input.sources));
        let fact = if let Some(mut fact) = prior.filter(|_| !confirmed) {
            fact.sources = sources;
            fact.add_evidence(answer, confidence);
            fact
        } else {
            let template = QUESTION_BANK.iter().find(|item| item.key == input.key);
            let topic = input
                .topic
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| template.map_or("other", |item| item.topic).into());
            let question = input
                .question
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| {
                    template
                        .map_or(input.key.as_str(), |item| item.prompt)
                        .into()
                });
            IntakeFact {
                key: input.key,
                topic,
                question,
                answer: answer.into(),
                status: if confirmed { "confirmed" } else { "inferred" }.into(),
                confidence,
                source_type: input.source_type,
                sources,
                alternatives: Vec::new(),
            }
        };
        self.facts.push(fact);
        Ok(())
    }
}
