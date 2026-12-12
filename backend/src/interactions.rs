//! Live, turn-owned approval state. Transcript replay never authorizes an action.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Choice {
    pub id: String,
    pub label: String,
    pub scope: String,
    pub decision: String,
    pub accepts_feedback: bool,
    pub rule: Option<Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Question {
    pub id: String,
    pub header: String,
    pub question: String,
    pub options: Vec<QuestionOption>,
    pub multiple: bool,
    pub free_text: bool,
    pub secret: bool,
    pub min: usize,
    pub max: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct QuestionOption {
    pub label: String,
    pub description: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Request {
    pub id: String,
    pub revision: u64,
    pub kind: String,
    pub title: String,
    pub tool: String,
    pub details: String,
    pub choices: Vec<Choice>,
    pub questions: Vec<Question>,
    pub status: String,
    pub message: Option<String>,
    pub source: Option<String>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Snapshot {
    pub generation: String,
    pub revision: u64,
    pub active: bool,
    pub requests: Vec<Request>,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Answer {
    pub question_id: String,
    #[serde(default)]
    pub selected: Vec<String>,
    pub text: Option<String>,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Decision {
    pub generation: String,
    pub id: String,
    pub revision: u64,
    pub choice_id: Option<String>,
    pub feedback: Option<String>,
    #[serde(default)]
    pub answers: Vec<Answer>,
    #[serde(default)]
    pub cancel: bool,
}

pub struct Command {
    pub decision: Decision,
    /// Constructed by the provider adapter, never supplied by a web client.
    pub binding: Value,
}

struct Entry {
    request: Request,
    binding: Value,
}
struct State {
    generation: String,
    revision: u64,
    active: bool,
    entries: BTreeMap<String, Entry>,
    waiting_since: Option<Instant>,
    waited: Duration,
}
pub struct Broker {
    state: Mutex<State>,
    commands: mpsc::SyncSender<Command>,
}

impl Broker {
    pub fn new(generation: String) -> (Arc<Self>, mpsc::Receiver<Command>) {
        let (commands, receiver) = mpsc::sync_channel(32);
        (
            Arc::new(Self {
                state: Mutex::new(State {
                    generation,
                    revision: 0,
                    active: true,
                    entries: BTreeMap::new(),
                    waiting_since: None,
                    waited: Duration::ZERO,
                }),
                commands,
            }),
            receiver,
        )
    }

    pub fn snapshot(&self) -> Snapshot {
        let state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Self::snapshot_locked(&state)
    }

    fn snapshot_locked(state: &State) -> Snapshot {
        Snapshot {
            generation: state.generation.clone(),
            revision: state.revision,
            active: state.active,
            requests: state
                .entries
                .values()
                .map(|entry| entry.request.clone())
                .collect(),
        }
    }

    pub fn waiting(&self) -> bool {
        let state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.active
            && state
                .entries
                .values()
                .any(|e| matches!(e.request.status.as_str(), "pending" | "submitting"))
    }

    pub fn waited_seconds(&self) -> u64 {
        let state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        (state.waited
            + state
                .waiting_since
                .map(|since| since.elapsed())
                .unwrap_or_default())
        .as_secs()
    }

    fn update_waiting(state: &mut State) {
        let waiting = state.active
            && state
                .entries
                .values()
                .any(|e| matches!(e.request.status.as_str(), "pending" | "submitting"));
        if waiting && state.waiting_since.is_none() {
            state.waiting_since = Some(Instant::now());
        }
        if !waiting {
            if let Some(since) = state.waiting_since.take() {
                state.waited += since.elapsed();
            }
        }
    }

    pub fn present(&self, mut request: Request, binding: Value) -> Result<(), String> {
        if request.details.len() > 256_000
            || request.choices.len() > 64
            || request.questions.len() > 32
            || serde_json::to_vec(&request)
                .map_err(|e| e.to_string())?
                .len()
                > 512_000
        {
            return Err(
                "The provider sent an approval request too large to display safely.".into(),
            );
        }
        let mut ids = HashSet::new();
        if request.id.is_empty()
            || request
                .choices
                .iter()
                .any(|choice| choice.id.is_empty() || !ids.insert(&choice.id))
        {
            return Err("The provider sent an invalid permission identity.".into());
        }
        ids.clear();
        if request.questions.iter().any(|q| {
            q.id.is_empty()
                || !ids.insert(&q.id)
                || q.min > q.max
                || q.options.len() > 64
                || q.options.iter().any(|o| o.label.is_empty())
                || q.options
                    .iter()
                    .map(|o| &o.label)
                    .collect::<HashSet<_>>()
                    .len()
                    != q.options.len()
        }) {
            return Err("The provider sent an invalid question.".into());
        }
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !state.active {
            return Err("This turn has stopped.".into());
        }
        if let Some(previous) = state.entries.get(&request.id) {
            // Receipt requests and mirrored view notifications describe the same stage.
            if previous.binding == binding
                && previous.request.choices == request.choices
                && previous.request.questions == request.questions
                && previous.request.title == request.title
                && previous.request.tool == request.tool
                && previous.request.details == request.details
            {
                return Ok(());
            }
        }
        if state.entries.len() >= 128 && !state.entries.contains_key(&request.id) {
            let retired = state
                .entries
                .iter()
                .find(|(_, e)| !matches!(e.request.status.as_str(), "pending" | "submitting"))
                .map(|(id, _)| id.clone());
            if let Some(id) = retired {
                state.entries.remove(&id);
            } else {
                return Err(
                    "Too many simultaneous permission requests. Stop this turn and retry.".into(),
                );
            }
        }
        state.revision += 1;
        request.revision = state.revision;
        request.status = "pending".into();
        state
            .entries
            .insert(request.id.clone(), Entry { request, binding });
        Self::update_waiting(&mut state);
        Ok(())
    }

    pub fn respond(&self, decision: Decision, source: &str) -> Result<Snapshot, String> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| "Approval state unavailable.")?;
        if !state.active || state.generation != decision.generation {
            return Err("This permission request belongs to a turn that has ended.".into());
        }
        let entry = state
            .entries
            .get(&decision.id)
            .ok_or("This permission request is no longer pending.")?;
        if entry.request.revision != decision.revision || entry.request.status != "pending" {
            return Err(
                "This request changed or already received a response. Review its current state."
                    .into(),
            );
        }
        Self::validate(&entry.request, &decision)?;
        let command = Command {
            binding: entry.binding.clone(),
            decision: decision.clone(),
        };
        self.commands.try_send(command).map_err(|_| {
            "The provider is not accepting decisions. Refresh the request or stop the turn."
        })?;
        let entry = state
            .entries
            .get_mut(&decision.id)
            .ok_or("The request is no longer pending.")?;
        entry.request.status = "submitting".into();
        entry.request.message = None;
        entry.request.source = Some(source.into());
        state.revision += 1;
        Ok(Self::snapshot_locked(&state))
    }

    fn validate(request: &Request, decision: &Decision) -> Result<(), String> {
        if request.kind == "approval" {
            if decision.cancel || !decision.answers.is_empty() {
                return Err("Choose one of the offered permission decisions.".into());
            }
            let choice = request
                .choices
                .iter()
                .find(|choice| Some(&choice.id) == decision.choice_id.as_ref())
                .ok_or("That permission choice is no longer available.")?;
            if let Some(feedback) = &decision.feedback {
                if !choice.accepts_feedback || feedback.chars().count() > 2000 {
                    return Err("This choice does not accept that feedback.".into());
                }
            }
            return Ok(());
        }
        if request.kind != "question" || decision.choice_id.is_some() || decision.feedback.is_some()
        {
            return Err("Unsupported response for this request.".into());
        }
        if decision.cancel {
            return if decision.answers.is_empty() {
                Ok(())
            } else {
                Err("A cancelled question cannot also contain answers.".into())
            };
        }
        if decision.answers.len() != request.questions.len() {
            return Err("Answer every question before continuing.".into());
        }
        let mut seen = HashSet::new();
        for answer in &decision.answers {
            if !seen.insert(&answer.question_id) {
                return Err("A question was answered more than once.".into());
            }
            let question = request
                .questions
                .iter()
                .find(|q| q.id == answer.question_id)
                .ok_or("That question is no longer available.")?;
            if let Some(text) = &answer.text {
                if !question.free_text
                    || text.trim().is_empty()
                    || text.chars().count() > 500
                    || !answer.selected.is_empty()
                {
                    return Err(
                        "Enter an answer of 1 to 500 characters or select the offered options."
                            .into(),
                    );
                }
            } else {
                let distinct: HashSet<_> = answer.selected.iter().collect();
                if distinct.len() != answer.selected.len()
                    || answer.selected.len() < question.min
                    || answer.selected.len() > question.max
                    || (!question.multiple && answer.selected.len() != 1)
                    || answer
                        .selected
                        .iter()
                        .any(|label| !question.options.iter().any(|o| &o.label == label))
                {
                    return Err("Select valid options for each question.".into());
                }
            }
        }
        Ok(())
    }

    pub fn dispatch(
        &self,
        command: &Command,
        send: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        let state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.active
            && state.generation == command.decision.generation
            && state
                .entries
                .get(&command.decision.id)
                .is_some_and(|entry| {
                    entry.request.revision == command.decision.revision
                        && entry.request.status == "submitting"
                        && entry.binding == command.binding
                })
        {
            // Serialize the nonblocking transport enqueue with Stop and stage changes.
            send()?;
        }
        Ok(())
    }

    pub fn settle(&self, id: &str, status: &str, message: Option<String>) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(entry) = state.entries.get_mut(id) {
            if entry.request.status != status || entry.request.message != message {
                entry.request.status = status.into();
                entry.request.message = message;
                state.revision += 1;
            }
        }
        Self::update_waiting(&mut state);
    }

    pub fn close(&self, reason: &str) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !state.active {
            return;
        }
        state.active = false;
        state.revision += 1;
        for entry in state.entries.values_mut() {
            if matches!(entry.request.status.as_str(), "pending" | "submitting") {
                entry.request.status = "expired".into();
                entry.request.message = Some(reason.into());
            }
        }
        Self::update_waiting(&mut state);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn test_binding() -> Value {
        json!({"session": "s1", "adapter": "test"})
    }

    fn approval_request(id: &str) -> Request {
        Request {
            id: id.into(),
            revision: 0,
            kind: "approval".into(),
            title: "Run command".into(),
            tool: "exec".into(),
            details: "ls".into(),
            choices: vec![
                Choice {
                    id: "allow".into(),
                    label: "Allow".into(),
                    scope: "turn".into(),
                    decision: "allow".into(),
                    accepts_feedback: false,
                    rule: None,
                },
                Choice {
                    id: "deny".into(),
                    label: "Deny".into(),
                    scope: "turn".into(),
                    decision: "deny".into(),
                    accepts_feedback: true,
                    rule: None,
                },
            ],
            questions: vec![],
            status: String::new(),
            message: None,
            source: None,
        }
    }

    fn decision_for(broker: &Broker, id: &str, choice_id: Option<&str>) -> Decision {
        let snapshot = broker.snapshot();
        let request = snapshot
            .requests
            .iter()
            .find(|request| request.id == id)
            .expect("request presented");
        Decision {
            generation: snapshot.generation.clone(),
            id: id.into(),
            revision: request.revision,
            choice_id: choice_id.map(str::to_owned),
            feedback: None,
            answers: Vec::new(),
            cancel: false,
        }
    }

    #[test]
    fn allow_choice_enqueues_command_with_provider_binding() {
        let (broker, receiver) = Broker::new("gen-1".into());
        let binding = test_binding();
        broker
            .present(approval_request("r1"), binding.clone())
            .unwrap();
        let decision = decision_for(&broker, "r1", Some("allow"));
        let snapshot = broker.respond(decision, "ui").expect("allow responds");
        let pending = snapshot
            .requests
            .iter()
            .find(|request| request.id == "r1")
            .unwrap();
        assert_eq!(pending.status, "submitting");
        assert_eq!(pending.source.as_deref(), Some("ui"));
        let command = receiver.try_recv().expect("command enqueued");
        assert_eq!(command.binding, binding);
        assert_eq!(command.decision.choice_id.as_deref(), Some("allow"));
    }

    #[test]
    fn stop_before_dispatch_suppresses_send() {
        let (broker, receiver) = Broker::new("gen-1".into());
        broker
            .present(approval_request("r1"), test_binding())
            .unwrap();
        let decision = decision_for(&broker, "r1", Some("allow"));
        broker.respond(decision, "ui").expect("responds");
        let command = receiver.try_recv().expect("command enqueued");
        broker.close("Stop requested");
        let mut sent = false;
        broker
            .dispatch(&command, || {
                sent = true;
                Ok(())
            })
            .expect("dispatch tolerates stop");
        assert!(!sent, "stopped turn must not dispatch");
        assert!(!broker.waiting());
        let snapshot = broker.snapshot();
        assert!(!snapshot.active);
        let expired = snapshot
            .requests
            .iter()
            .find(|request| request.id == "r1")
            .unwrap();
        assert_eq!(expired.status, "expired");
    }
}
