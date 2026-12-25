//! Puts a program's question to the person, and gives the answer back in a program's terms.

use std::sync::Arc;

use engine_port::{EngineTurn, TurnLinks};
use serde_json::{Map, Value};
use turn_port::{ApprovalAnswer, ApprovalAsk, ApprovalAskPort};
use uuid::Uuid;

/// What a bot is told after a refusal, so it explains instead of looking for a way around.
pub const REFUSED_NEXT_STEP: &str = " Do not try another way to do the same thing. Say in your reply what you wanted to do and why, and ask how the person would like to proceed.";

#[derive(Debug, Clone, PartialEq)]
pub enum Decision {
    Allow,
    /// Refused, with what the person said.
    Deny(String),
    /// Questions answered: each question's text and its answer.
    Answer(Value),
}

#[derive(Clone)]
pub struct Asker {
    asks: Arc<dyn ApprovalAskPort>,
    turn_id: Uuid,
    thread_id: Option<Uuid>,
    bot_id: String,
}

impl Asker {
    pub fn new(turn: &EngineTurn, links: &TurnLinks) -> Self {
        Self { asks: links.asks.clone(), turn_id: turn.turn_id, thread_id: turn.thread_id, bot_id: turn.bot_id.clone() }
    }

    /// Asks whether a step may run, and waits. Claude's own questions (`AskUserQuestion`) come
    /// this way too: a yes is no answer to those, only a choice is.
    pub async fn ask(&self, tool: &str, input: &Value) -> Decision {
        if tool == "AskUserQuestion" && input["questions"].is_array() {
            return self.questions(input).await;
        }
        let detail = match input["command"].as_str() {
            Some(command) => match input["description"].as_str() {
                Some(why) => format!("{command}\n\n{why}"),
                None => command.to_string(),
            },
            None => serde_json::to_string_pretty(input).unwrap_or_default(),
        };
        match self.put(kind_of(tool), crate::summary(tool, input), detail, Vec::new()).await {
            answer if answer.allows() => Decision::Allow,
            ApprovalAnswer::Deny { reason } => Decision::Deny(reason.filter(|r| !r.trim().is_empty()).unwrap_or_else(|| "The person refused this step.".into())),
            // Words instead of a yes: they reach the bot, and the step doesn't run.
            ApprovalAnswer::Choice { text } => Decision::Deny(format!("The person answered: {text}")),
            _ => Decision::Deny("The person refused this step.".into()),
        }
    }

    async fn questions(&self, input: &Value) -> Decision {
        let mut answers = Map::new();
        for question in input["questions"].as_array().into_iter().flatten() {
            let text = question["question"].as_str().unwrap_or("Which would you like?").to_string();
            let options = question["options"].as_array().cloned().unwrap_or_default();
            let choices: Vec<String> = options.iter().filter_map(|o| o["label"].as_str().map(str::to_string)).collect();
            let mut detail = text.clone();
            for option in &options {
                if let (Some(label), Some(about)) = (option["label"].as_str(), option["description"].as_str().filter(|d| !d.is_empty())) {
                    detail.push_str(&format!("\n{label}: {about}"));
                }
            }
            if question["multiSelect"] == true {
                detail.push_str("\nYou may choose more than one.");
            }
            match self.put("question".into(), text.clone(), detail, choices).await {
                ApprovalAnswer::Choice { text: answer } => answers.insert(text, Value::String(answer)),
                ApprovalAnswer::Deny { reason: Some(why) } if !why.trim().is_empty() => return Decision::Deny(why),
                _ => return Decision::Deny("The person skipped the question.".into()),
            };
        }
        Decision::Answer(Value::Object(answers))
    }

    async fn put(&self, action_kind: String, summary: String, detail: String, choices: Vec<String>) -> ApprovalAnswer {
        let ask = ApprovalAsk { ask_id: Uuid::new_v4(), turn_id: self.turn_id, thread_id: self.thread_id, bot_id: self.bot_id.clone(), action_kind, summary, detail, choices };
        self.asks.ask(ask).await
    }
}

/// The kind an "Always allow" would allow. Files and commands have the same kinds on every AI.
fn kind_of(tool: &str) -> String {
    match tool {
        "Bash" | "shell" | "Shell" | "run_command" => "shell.run".into(),
        "Write" | "Edit" | "MultiEdit" | "NotebookEdit" | "write_file" | "edit_file" | "apply_patch" => "fs.write".into(),
        "Delete" => "fs.delete".into(),
        other => format!("tool.{other}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use serde_json::json;
    use std::sync::Mutex;

    struct Says(Mutex<Vec<ApprovalAnswer>>, Mutex<Vec<ApprovalAsk>>);
    #[async_trait]
    impl ApprovalAskPort for Says {
        async fn ask(&self, ask: ApprovalAsk) -> ApprovalAnswer {
            self.1.lock().unwrap().push(ask);
            self.0.lock().unwrap().remove(0)
        }
    }

    fn asker(answers: Vec<ApprovalAnswer>) -> (Asker, Arc<Says>) {
        let says = Arc::new(Says(Mutex::new(answers), Mutex::default()));
        (Asker { asks: says.clone(), turn_id: Uuid::new_v4(), thread_id: None, bot_id: "bot".into() }, says)
    }

    #[tokio::test]
    async fn a_step_shows_everything_it_would_do() {
        let (asker, says) = asker(vec![ApprovalAnswer::AllowOnce, ApprovalAnswer::Choice { text: "yes please".into() }]);
        assert_eq!(asker.ask("Bash", &json!({ "command": "ls\nrm -rf x" })).await, Decision::Allow);
        assert!(matches!(asker.ask("Edit", &json!({ "file_path": "a.md", "new_string": "words" })).await, Decision::Deny(_)), "words are no yes");
        let asked = says.1.lock().unwrap();
        assert_eq!((asked[0].action_kind.as_str(), asked[0].detail.as_str(), asked[0].summary.as_str()), ("shell.run", "ls\nrm -rf x", "Run ls…"));
        assert!(asked[1].action_kind == "fs.write" && asked[1].detail.contains("words"));
    }

    #[tokio::test]
    async fn a_yes_is_no_answer_to_a_question() {
        let asked = json!({ "questions": [{ "question": "Which colour?", "options": [{ "label": "Red" }, { "label": "Blue" }] }] });
        let (asker_, says) = asker(vec![ApprovalAnswer::Choice { text: "Blue".into() }]);
        assert_eq!(asker_.ask("AskUserQuestion", &asked).await, Decision::Answer(json!({ "Which colour?": "Blue" })));
        assert_eq!(says.1.lock().unwrap()[0].choices, ["Red", "Blue"]);
        assert!(matches!(asker(vec![ApprovalAnswer::AllowTurn]).0.ask("AskUserQuestion", &asked).await, Decision::Deny(_)));
    }
}
