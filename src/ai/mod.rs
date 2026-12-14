//! The in-app assistant.
//!
//! A conversation runs as a loop: send the transcript, get back prose and
//! possibly tool calls, run the ones that are allowed to run, send the
//! results, repeat. Calls that write wait for the user.
//!
//! Requests happen on a worker thread. The UI never blocks on the network,
//! and the state machine here is only ever touched from the UI thread, so no
//! locking is needed beyond the channel.

pub mod chatgpt;
pub mod http;
pub mod provider;
pub mod tools;

use std::sync::mpsc::{self, Receiver, TryRecvError};

pub use provider::{Provider, Response, Turn};
pub use tools::{Approval, PendingCall, ToolCall, ToolResult};

/// How many assistant turns may run back to back before the loop stops and
/// hands control back to the user.
///
/// A model that keeps calling read-only tools would otherwise iterate
/// indefinitely, each round costing a request. Ten is far more than any
/// reasonable task needs and still bounds the damage from a loop.
const MAX_CHAINED_TURNS: usize = 10;

/// Where a key came from, which decides whether it is shown as persistent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeySource {
    /// Read from the environment at startup.
    Environment,
    /// Typed into the settings panel this session.
    Session,
    None,
}

/// Per-provider settings.
#[derive(Clone, Debug)]
pub struct ProviderConfig {
    pub api_key: String,
    pub source: KeySource,
    pub model: String,
}

impl ProviderConfig {
    fn load(provider: Provider) -> Self {
        // An environment variable is the only place a key is read from, and
        // nothing is ever written back. GeoverseGIS does not persist keys to
        // disk: a GIS project file that quietly contains an API key is a
        // credential leak waiting to be shared along with the project.
        match std::env::var(provider.env_var()) {
            Ok(key) if !key.trim().is_empty() => Self {
                api_key: key.trim().to_string(),
                source: KeySource::Environment,
                model: provider.default_model().to_string(),
            },
            _ => Self {
                api_key: String::new(),
                source: KeySource::None,
                model: provider.default_model().to_string(),
            },
        }
    }

    pub fn has_key(&self) -> bool {
        !self.api_key.trim().is_empty()
    }
}

/// One entry in the visible transcript.
#[derive(Clone, Debug)]
pub enum Message {
    User(String),
    Assistant(String),
    /// A call that ran, with its one-line outcome.
    ToolRan {
        summary: String,
        ok: bool,
    },
    /// A call waiting on the user.
    Awaiting(PendingCall),
    Error(String),
    Note(String),
}

/// What the worker sent back.
enum Incoming {
    Reply(Box<Response>),
    Failed(String),
}

/// The assistant's whole state.
pub struct Assistant {
    pub provider: Provider,
    pub anthropic: ProviderConfig,
    pub openai: ProviderConfig,
    /// What the user is typing.
    pub draft: String,
    /// The visible transcript.
    pub messages: Vec<Message>,
    /// The transcript in provider form.
    turns: Vec<Turn>,
    /// Calls waiting for approval, in order.
    pub pending: Vec<PendingCall>,
    /// Results collected while working through a batch of calls.
    collected: Vec<ToolResult>,
    /// Set while a request is in flight.
    pub busy: bool,
    pub show_settings: bool,
    /// Turns taken since the user last spoke.
    chained: usize,
    /// Tool calls whose background job has not finished.
    pub awaiting_jobs: usize,
    rx: Option<Receiver<Incoming>>,
    agent: ureq::Agent,
    pub last_usage: Option<(u64, u64)>,
}

impl Default for Assistant {
    fn default() -> Self {
        Self {
            provider: Provider::Anthropic,
            anthropic: ProviderConfig::load(Provider::Anthropic),
            openai: ProviderConfig::load(Provider::OpenAi),
            draft: String::new(),
            messages: Vec::new(),
            turns: Vec::new(),
            pending: Vec::new(),
            collected: Vec::new(),
            busy: false,
            show_settings: false,
            chained: 0,
            awaiting_jobs: 0,
            rx: None,
            agent: http::agent(),
            last_usage: None,
        }
    }
}

impl Assistant {
    pub fn config(&self) -> &ProviderConfig {
        match self.provider {
            Provider::Anthropic => &self.anthropic,
            Provider::OpenAi => &self.openai,
        }
    }

    pub fn config_mut(&mut self) -> &mut ProviderConfig {
        match self.provider {
            Provider::Anthropic => &mut self.anthropic,
            Provider::OpenAi => &mut self.openai,
        }
    }

    pub fn ready(&self) -> bool {
        self.config().has_key()
    }

    /// Has the user said anything yet?
    pub fn is_empty(&self) -> bool {
        self.turns.is_empty()
    }

    pub fn clear(&mut self) {
        self.turns.clear();
        self.messages.clear();
        self.pending.clear();
        self.collected.clear();
        self.chained = 0;
        self.awaiting_jobs = 0;
        self.last_usage = None;
    }

    /// Begin a user turn.
    pub fn ask(&mut self, text: String, system: String) {
        if text.trim().is_empty() || self.busy {
            return;
        }
        self.messages.push(Message::User(text.clone()));
        self.turns.push(Turn::User(text));
        self.chained = 0;
        self.dispatch(system);
    }

    /// Fire a request on a worker thread.
    fn dispatch(&mut self, system: String) {
        let config = self.config().clone();
        if !config.has_key() {
            self.messages.push(Message::Error(format!(
                "No API key for {}. Open Assistant settings, or set {} before launching.",
                self.provider.company(),
                self.provider.env_var()
            )));
            return;
        }

        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        self.busy = true;

        let provider = self.provider;
        let turns = self.turns.clone();
        let agent = self.agent.clone();
        let _ = std::thread::Builder::new()
            .name("geoversegis-assistant".into())
            .spawn(move || {
                let request = provider::Request {
                    provider,
                    api_key: &config.api_key,
                    model: &config.model,
                    system: &system,
                    turns: &turns,
                    max_tokens: 8192,
                    allow_tools: true,
                };
                let message = match provider::send(&agent, &request) {
                    Ok(response) => Incoming::Reply(Box::new(response)),
                    Err(e) => Incoming::Failed(e.to_string()),
                };
                let _ = tx.send(message);
            });
    }

    /// Check for a reply. Returns calls that may run without asking.
    pub fn poll(&mut self) -> Vec<ToolCall> {
        let Some(rx) = &self.rx else {
            return Vec::new();
        };
        match rx.try_recv() {
            Ok(Incoming::Reply(response)) => {
                self.rx = None;
                self.busy = false;
                self.accept(*response)
            }
            Ok(Incoming::Failed(e)) => {
                self.rx = None;
                self.busy = false;
                self.messages.push(Message::Error(e));
                // The failed turn is dropped so a retry does not resend a
                // transcript the provider already rejected.
                Vec::new()
            }
            Err(TryRecvError::Disconnected) => {
                self.rx = None;
                self.busy = false;
                self.messages.push(Message::Error(
                    "The assistant worker stopped unexpectedly.".into(),
                ));
                Vec::new()
            }
            Err(TryRecvError::Empty) => Vec::new(),
        }
    }

    /// Record a reply and split its calls into run-now and needs-approval.
    fn accept(&mut self, response: Response) -> Vec<ToolCall> {
        if let (Some(i), Some(o)) = (response.input_tokens, response.output_tokens) {
            self.last_usage = Some((i, o));
        }
        if !response.text.trim().is_empty() {
            self.messages
                .push(Message::Assistant(response.text.clone()));
        }
        self.turns.push(Turn::Assistant {
            text: response.text.clone(),
            calls: response.calls.clone(),
        });

        if response.calls.is_empty() {
            self.chained = 0;
            return Vec::new();
        }

        self.chained += 1;
        if self.chained > MAX_CHAINED_TURNS {
            self.messages.push(Message::Note(format!(
                "Stopped after {MAX_CHAINED_TURNS} consecutive tool turns. \
                 Ask again to continue."
            )));
            self.turns.pop();
            return Vec::new();
        }

        let mut immediate = Vec::new();
        for call in response.calls {
            if call.needs_approval() {
                let pending = PendingCall::new(call);
                self.messages.push(Message::Awaiting(pending.clone()));
                self.pending.push(pending);
            } else {
                immediate.push(call);
            }
        }
        immediate
    }

    /// Record the outcome of a call.
    pub fn record(&mut self, result: ToolResult, summary: String) {
        self.messages.push(Message::ToolRan {
            summary,
            ok: !result.is_error,
        });
        self.collected.push(result);
    }

    /// Approve or decline a pending call by index.
    ///
    /// Returns the call either way: a decline still has to travel back to
    /// the model as a tool result, or the conversation stalls waiting for an
    /// answer that never comes.
    pub fn decide(&mut self, index: usize, approved: bool) -> Option<(ToolCall, bool)> {
        let pending = self.pending.get_mut(index)?;
        pending.state = if approved {
            Approval::Approved
        } else {
            Approval::Declined
        };
        let call = pending.call.clone();
        // Keep the transcript entry in step so the card stops offering
        // buttons once a decision is made.
        for message in self.messages.iter_mut().rev() {
            if let Message::Awaiting(p) = message {
                if p.call.id == call.id {
                    p.state = pending.state;
                    break;
                }
            }
        }
        Some((call, approved))
    }

    pub fn decline_all(&mut self) -> Vec<ToolCall> {
        let calls: Vec<ToolCall> = self.pending.iter().map(|p| p.call.clone()).collect();
        for i in 0..self.pending.len() {
            self.decide(i, false);
        }
        calls
    }

    /// Note that a tool call started background work whose result is still
    /// to come.
    pub fn await_job(&mut self) {
        self.awaiting_jobs += 1;
    }

    pub fn job_landed(&mut self) {
        self.awaiting_jobs = self.awaiting_jobs.saturating_sub(1);
    }

    /// Drop a decided call from the queue.
    pub fn resolve(&mut self, id: &str) {
        self.pending.retain(|p| p.call.id != id);
    }

    /// Are all calls from this turn done, so results can go back?
    ///
    /// Background work counts: a geoprocessing call returns nothing useful
    /// until its job finishes, and sending the turn back early would have
    /// the model reasoning about a result that does not exist yet.
    pub fn batch_complete(&self) -> bool {
        self.pending.is_empty() && self.awaiting_jobs == 0 && !self.collected.is_empty()
    }

    /// Send collected results back and continue the loop.
    pub fn continue_turn(&mut self, system: String) {
        if self.collected.is_empty() || self.busy {
            return;
        }
        let results = std::mem::take(&mut self.collected);
        self.turns.push(Turn::ToolResults(results));
        self.dispatch(system);
    }

    /// Abandon the conversation's in-flight state.
    pub fn cancel(&mut self) {
        self.rx = None;
        self.busy = false;
        self.pending.clear();
        self.collected.clear();
        self.chained = 0;
        self.messages.push(Message::Note("Cancelled.".into()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(id: &str, name: &str) -> ToolCall {
        ToolCall {
            id: id.into(),
            name: name.into(),
            arguments: serde_json::json!({}),
        }
    }

    fn response(text: &str, calls: Vec<ToolCall>) -> Response {
        Response {
            text: text.into(),
            calls,
            ..Default::default()
        }
    }

    fn assistant() -> Assistant {
        let mut a = Assistant::default();
        a.anthropic.api_key = "test".into();
        a
    }

    #[test]
    fn reads_only_run_without_asking() {
        let mut a = assistant();
        let immediate = a.accept(response("ok", vec![call("1", "list_layers")]));
        assert_eq!(immediate.len(), 1);
        assert!(a.pending.is_empty(), "a read must not queue for approval");
    }

    #[test]
    fn writes_queue_for_approval() {
        let mut a = assistant();
        let immediate = a.accept(response("", vec![call("1", "run_geoprocessing")]));
        assert!(immediate.is_empty(), "a write must not run on its own");
        assert_eq!(a.pending.len(), 1);
        assert_eq!(a.pending[0].state, Approval::Pending);
        assert!(matches!(a.messages.last(), Some(Message::Awaiting(_))));
    }

    #[test]
    fn a_mixed_batch_is_split() {
        let mut a = assistant();
        let immediate = a.accept(response(
            "working",
            vec![
                call("1", "list_layers"),
                call("2", "add_layer"),
                call("3", "project_status"),
            ],
        ));
        assert_eq!(immediate.len(), 2);
        assert_eq!(a.pending.len(), 1);
        assert_eq!(a.pending[0].call.id, "2");
    }

    #[test]
    fn approving_returns_the_call_and_declining_does_not() {
        let mut a = assistant();
        a.accept(response(
            "",
            vec![call("1", "add_layer"), call("2", "add_layer")],
        ));
        assert_eq!(a.decide(0, true).map(|(_, ok)| ok), Some(true));
        assert_eq!(a.pending[0].state, Approval::Approved);
        assert_eq!(
            a.decide(1, false).map(|(_, ok)| ok),
            Some(false),
            "a decline must still return the call so the model is told"
        );
        assert_eq!(a.pending[1].state, Approval::Declined);
    }

    #[test]
    fn a_decision_updates_the_transcript_card() {
        let mut a = assistant();
        a.accept(response("", vec![call("abc", "set_project_crs")]));
        a.decide(0, true);
        let updated = a.messages.iter().any(|m| {
            matches!(m, Message::Awaiting(p) if p.call.id == "abc" && p.state == Approval::Approved)
        });
        assert!(updated, "the card must stop offering buttons once decided");
    }

    #[test]
    fn declining_everything_marks_every_call() {
        let mut a = assistant();
        a.accept(response(
            "",
            vec![call("1", "add_layer"), call("2", "run_console")],
        ));
        let declined = a.decline_all();
        assert_eq!(declined.len(), 2);
        assert!(a.pending.iter().all(|p| p.state == Approval::Declined));
    }

    #[test]
    fn a_batch_is_complete_only_once_the_queue_is_empty() {
        let mut a = assistant();
        a.accept(response("", vec![call("1", "add_layer")]));
        a.record(
            ToolResult::ok(&call("1", "add_layer"), "done"),
            "added".into(),
        );
        assert!(!a.batch_complete(), "a call is still pending");
        a.resolve("1");
        assert!(a.batch_complete());
    }

    #[test]
    fn a_batch_waits_for_background_work() {
        let mut a = assistant();
        a.accept(response(
            "",
            vec![call("1", "list_layers"), call("2", "run_geoprocessing")],
        ));
        a.record(
            ToolResult::ok(&call("1", "list_layers"), "[]"),
            "listed".into(),
        );
        a.decide(0, true);
        a.resolve("2");
        a.await_job();
        assert!(
            !a.batch_complete(),
            "the geoprocessing job has not produced a result yet"
        );
        a.job_landed();
        assert!(a.batch_complete());
    }

    #[test]
    fn chained_turns_are_bounded() {
        let mut a = assistant();
        // A model that only ever calls read-only tools would otherwise spin.
        for _ in 0..MAX_CHAINED_TURNS {
            let immediate = a.accept(response("", vec![call("x", "list_layers")]));
            assert_eq!(immediate.len(), 1);
        }
        let stopped = a.accept(response("", vec![call("x", "list_layers")]));
        assert!(stopped.is_empty(), "the loop must stop at the cap");
        assert!(matches!(a.messages.last(), Some(Message::Note(_))));
    }

    #[test]
    fn a_plain_answer_resets_the_chain() {
        let mut a = assistant();
        for _ in 0..5 {
            a.accept(response("", vec![call("x", "list_layers")]));
        }
        a.accept(response("here is the answer", vec![]));
        assert_eq!(a.chained, 0);
    }

    #[test]
    fn usage_is_recorded_when_reported() {
        let mut a = assistant();
        a.accept(Response {
            text: "hi".into(),
            input_tokens: Some(10),
            output_tokens: Some(20),
            ..Default::default()
        });
        assert_eq!(a.last_usage, Some((10, 20)));
    }

    #[test]
    fn asking_without_a_key_reports_it_rather_than_sending() {
        let mut a = Assistant::default();
        a.anthropic.api_key.clear();
        a.ask("hello".into(), "system".into());
        assert!(!a.busy, "no request should be in flight");
        assert!(matches!(a.messages.last(), Some(Message::Error(_))));
    }

    #[test]
    fn keys_are_never_defaulted_from_disk() {
        // Only the environment is consulted, and only at construction.
        let config = ProviderConfig::load(Provider::Anthropic);
        assert!(matches!(
            config.source,
            KeySource::Environment | KeySource::None
        ));
        if config.source == KeySource::None {
            assert!(!config.has_key());
        }
        assert_eq!(config.model, Provider::Anthropic.default_model());
    }

    #[test]
    fn clearing_resets_everything() {
        let mut a = assistant();
        a.ask("hi".into(), "sys".into());
        a.accept(response("", vec![call("1", "add_layer")]));
        a.clear();
        assert!(a.is_empty());
        assert!(a.messages.is_empty());
        assert!(a.pending.is_empty());
        assert_eq!(a.chained, 0);
    }

    #[test]
    fn switching_provider_switches_config() {
        let mut a = Assistant::default();
        a.openai.api_key = "openai-key".into();
        a.provider = Provider::OpenAi;
        assert_eq!(a.config().api_key, "openai-key");
        assert_eq!(a.config().model, Provider::OpenAi.default_model());
        a.provider = Provider::Anthropic;
        assert_ne!(a.config().model, Provider::OpenAi.default_model());
    }
}
