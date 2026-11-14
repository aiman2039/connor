//! `ask_user`: the agent asks the user to pick one of a few answers. The turn pauses (the
//! thread is blocked: "Needs you") until the user picks; the pick, and an optional note,
//! is the tool's result. It never runs under `permissions: auto`: only the user answers.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::tools::Approval;
use crate::llm::ToolSpec;

pub const ASK_TOOL: &str = "ask_user";
/// Choices a question offers, at least and at most.
const MIN_CHOICES: usize = 2;
const MAX_CHOICES: usize = 6;
/// Characters of a choice label at most.
const MAX_LABEL: usize = 80;

/// One answer the user can pick.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct QuestionChoice {
    pub label: String,
    /// One line on what the choice means.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub detail: Option<String>,
}

/// The user's pick: the 0-based choice, and a note when the question allows one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct QuestionAnswer {
    pub choice: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub note: Option<String>,
}

/// What an `ask_user` call does now: pause on the question, or end with its result.
pub enum AskStep {
    Ask(Approval),
    Done(String, bool),
}

pub struct AskHelpers;

impl AskHelpers {
    /// The call's step: first (`first`, the gate still checks) it pauses on the question;
    /// resumed, the user's pick (taken from `answer`) is the result.
    pub fn step(input: &Value, first: bool, answer: &mut Option<QuestionAnswer>) -> AskStep {
        match Self::parse(input) {
            Ok(question) if first => AskStep::Ask(question),
            Ok(question) => {
                let (content, is_error) = Self::result(&question, answer.take().as_ref());
                AskStep::Done(content, is_error)
            }
            Err(reason) => AskStep::Done(reason, true),
        }
    }

    pub fn spec() -> ToolSpec {
        ToolSpec {
            name: ASK_TOOL.to_string(),
            description: "Ask the user to choose when a decision is theirs (a behavior, a trade-off, which of two designs), not for things you can find out yourself. Give 2 to 6 short choices; the turn pauses until the user picks, and their pick (and a note, when allow_note is true) is the result. Only in this agent loop; agent CLIs keep their own prompts.".to_string(),
            input_schema: json!({ "type": "object", "properties": {
                "question": { "type": "string", "description": "One plain sentence the user answers" },
                "choices": { "type": "array", "minItems": MIN_CHOICES, "maxItems": MAX_CHOICES, "items": { "type": "object", "properties": {
                    "label": { "type": "string", "description": "A few words" },
                    "detail": { "type": "string", "description": "Optional: one line on what it means" } },
                    "required": ["label"], "additionalProperties": false } },
                "allow_note": { "type": "boolean", "description": "Let the user add a note to the pick" } },
                "required": ["question", "choices"], "additionalProperties": false }),
        }
    }

    /// The question of an `ask_user` call, as the approval the turn pauses on.
    pub fn parse(input: &Value) -> Result<Approval, String> {
        let question = input
            .get("question")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|q| !q.is_empty())
            .ok_or("ask_user needs a question")?
            .to_string();
        let choices: Vec<QuestionChoice> = input
            .get("choices")
            .and_then(Value::as_array)
            .ok_or("ask_user needs choices")?
            .iter()
            .map(|c| {
                let label = c
                    .get("label")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or_default();
                let detail = c
                    .get("detail")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|d| !d.is_empty())
                    .map(str::to_string);
                (label.to_string(), detail)
            })
            .map(|(label, detail)| {
                if label.is_empty() || label.chars().count() > MAX_LABEL {
                    Err(format!(
                        "each choice needs a label of 1 to {MAX_LABEL} characters"
                    ))
                } else {
                    Ok(QuestionChoice { label, detail })
                }
            })
            .collect::<Result<_, _>>()?;
        if !(MIN_CHOICES..=MAX_CHOICES).contains(&choices.len()) {
            return Err(format!(
                "ask_user needs {MIN_CHOICES} to {MAX_CHOICES} choices"
            ));
        }
        let allow_note = input
            .get("allow_note")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        Ok(Approval::Question {
            question,
            choices,
            allow_note,
        })
    }

    /// Why `answer` does not fit the question (a choice out of range), or `None`.
    pub fn refusal(approval: &Approval, answer: &QuestionAnswer) -> Option<String> {
        let Approval::Question { choices, .. } = approval else {
            return Some("nothing asks the user a question".to_string());
        };
        (answer.choice >= choices.len()).then(|| {
            format!(
                "choice {} is not one of the {} choices",
                answer.choice + 1,
                choices.len()
            )
        })
    }

    /// The tool result: the user's pick, or that they gave none.
    pub fn result(approval: &Approval, answer: Option<&QuestionAnswer>) -> (String, bool) {
        let Approval::Question {
            choices,
            allow_note,
            ..
        } = approval
        else {
            return ("not a question".to_string(), true);
        };
        let Some(answer) = answer else {
            return (
                "The user did not pick an answer; decide yourself and say what you chose."
                    .to_string(),
                false,
            );
        };
        let Some(choice) = choices.get(answer.choice) else {
            return ("The user's answer matched no choice.".to_string(), true);
        };
        let note = answer
            .note
            .as_deref()
            .map(str::trim)
            .filter(|n| *allow_note && !n.is_empty())
            .map(|n| format!(" Their note: {n}"))
            .unwrap_or_default();
        (format!("The user chose: {}.{note}", choice.label), false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn question() -> Approval {
        AskHelpers::parse(&json!({ "question": " Remember the folder for whom? ", "choices": [
            { "label": "Just me", "detail": "Saved in this browser" }, { "label": "Everyone" } ], "allow_note": true }))
        .unwrap()
    }

    #[test]
    fn ask_user_parses_a_question_with_two_to_six_choices() {
        assert_eq!(
            question(),
            Approval::Question {
                question: "Remember the folder for whom?".into(),
                choices: vec![
                    QuestionChoice {
                        label: "Just me".into(),
                        detail: Some("Saved in this browser".into())
                    },
                    QuestionChoice {
                        label: "Everyone".into(),
                        detail: None
                    },
                ],
                allow_note: true,
            }
        );
        for bad in [
            json!({ "question": "", "choices": [{ "label": "a" }, { "label": "b" }] }),
            json!({ "question": "q", "choices": [{ "label": "only" }] }),
            json!({ "question": "q", "choices": [{ "label": "a" }, { "label": " " }] }),
            json!({ "question": "q", "choices": (0..7).map(|i| json!({ "label": format!("c{i}") })).collect::<Vec<_>>() }),
        ] {
            assert!(AskHelpers::parse(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn ask_user_result_is_the_pick_and_refuses_an_unknown_choice() {
        let q = question();
        let pick = QuestionAnswer {
            choice: 1,
            note: Some(" use the project file ".into()),
        };
        assert_eq!(
            AskHelpers::result(&q, Some(&pick)),
            (
                "The user chose: Everyone. Their note: use the project file".into(),
                false
            )
        );
        assert_eq!(AskHelpers::refusal(&q, &pick), None);
        let out = QuestionAnswer {
            choice: 2,
            note: None,
        };
        assert_eq!(
            AskHelpers::refusal(&q, &out).as_deref(),
            Some("choice 3 is not one of the 2 choices")
        );
        assert!(
            !AskHelpers::result(&q, None).1,
            "no pick: the agent decides"
        );
        let no_note = AskHelpers::parse(
            &json!({ "question": "q", "choices": [{ "label": "a" }, { "label": "b" }] }),
        )
        .unwrap();
        assert_eq!(
            AskHelpers::result(
                &no_note,
                Some(&QuestionAnswer {
                    choice: 0,
                    note: Some("x".into())
                })
            )
            .0,
            "The user chose: a."
        );
    }
}
