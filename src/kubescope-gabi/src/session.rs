//! A conversation with an assistant. Ported from `kubescope.gabi.session`.
//!
//! A program that can keep a conversation (it stays running, and holds what was said
//! in memory only) is sent just what is new with each question. The ones that answer
//! one question each are sent the whole conversation every time, and when it is longer
//! than the limit the oldest messages are left out. It works the same with any of them
//! and the app decides what leaves the machine.

use std::ops::ControlFlow;
use std::sync::OnceLock;
use std::time::Instant;

use crate::attachments::{self, Attachment};
use crate::runner::{self, Assistant, AssistantError, Live, Overrides, Question};
use crate::usage::Usage;

/// Characters of the conversation that are sent.
pub const HISTORY_LIMIT: usize = 40_000;
/// The context after which a long conversation is compacted.
pub const COMPACT_TOKENS: u64 = 100_000;
/// Characters of the conversation a summary is made of.
pub const SUMMARY_INPUT_LIMIT: usize = 150_000;
/// How a summary is marked when it stands for the conversation.
pub const SUMMARY_LABEL: &str = "[Summary of the conversation so far]";
const SUMMARY_REQUEST: &str = "Write a summary of the conversation above so that it can be \
carried on from the summary alone: the cluster and what the person is looking into, what was \
found, what was decided or changed, the names of the resources that matter and what is still \
open. Be complete and brief, in the language of the conversation, and answer with the summary \
only.";

/// Who said it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
}

impl Role {
    fn label(self) -> &'static str {
        match self {
            Role::User => "User",
            Role::Assistant => "Assistant",
        }
    }
}

/// One message of the conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub role: Role,
    pub text: String,
    /// What the person saw when they asked; sent with the newest only.
    pub screen: String,
    /// Sent with the newest only, never kept.
    pub attachments: Vec<Attachment>,
}

impl Message {
    pub fn new(role: Role, text: impl Into<String>) -> Self {
        Self {
            role,
            text: text.into(),
            screen: String::new(),
            attachments: Vec::new(),
        }
    }
}

/// Seconds since the program started: the clock of the cache of a prompt.
pub fn monotonic() -> f64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64()
}

fn size_of(text: &str) -> usize {
    text.chars().count()
}

/// What the program running depends on: when one of these changes, it is started again.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Key {
    assistant: &'static str,
    model: Option<String>,
    system: String,
    custom_model: Option<String>,
    custom_effort: Option<String>,
    program: String,
}

/// A conversation, kept in memory only.
pub struct ChatSession {
    pub assistant: Assistant,
    /// What the person chose: the programs, the models and the efforts.
    pub overrides: Overrides,
    pub model: Option<String>,
    pub system: String,
    pub limit: usize,
    pub messages: Vec<Message>,
    /// The tokens of every answer of this conversation.
    pub usage: Usage,
    /// And of the newest one.
    pub last_usage: Usage,
    /// Seconds the cache of a prompt is kept, once told.
    pub cache_ttl: u64,
    /// When the cache was last used, by `clock`.
    pub answered_at: Option<f64>,
    /// Replaced by the tests.
    pub clock: fn() -> f64,
    live: Option<Box<dyn Live>>,
    live_key: Option<Key>,
    /// The program already has the conversation up to now.
    primed: bool,
}

impl ChatSession {
    pub fn new(assistant: Assistant, overrides: Overrides) -> Self {
        Self {
            assistant,
            overrides,
            model: None,
            system: runner::SYSTEM_PROMPT.to_string(),
            limit: HISTORY_LIMIT,
            messages: Vec::new(),
            usage: Usage::default(),
            last_usage: Usage::default(),
            cache_ttl: 0,
            answered_at: None,
            clock: monotonic,
            live: None,
            live_key: None,
            primed: false,
        }
    }

    /// The conversation to send: the newest messages that fit, and the last one is
    /// always there.
    pub fn prompt(&self) -> String {
        let mut turns = turns(&self.messages, self.limit);
        if let Some(newest) = self.messages.last() {
            let block = attachments::text_block(&newest.attachments);
            if !block.is_empty() {
                turns.push_str(&format!("\n\n{block}"));
            }
            if !newest.screen.is_empty() {
                turns.push_str(&format!(
                    "\n\n[What the person sees in KubeScope right now]\n{}",
                    newest.screen
                ));
            }
        }
        format!("{turns}\n\nAnswer the last message of the User as the Assistant.")
    }

    /// The newest message alone, for a program that has the rest.
    pub fn turn(&self) -> String {
        let Some(newest) = self.messages.last() else {
            return String::new();
        };
        let mut text = newest.text.clone();
        let block = attachments::text_block(&newest.attachments);
        if !block.is_empty() {
            text.push_str(&format!("\n\n{block}"));
        }
        if !newest.screen.is_empty() {
            text.push_str(&format!(
                "\n\n[What the person sees in KubeScope right now]\n{}",
                newest.screen
            ));
        }
        text
    }

    fn key(&self) -> Key {
        let key = self.assistant.key;
        Key {
            assistant: key,
            model: self.model.clone(),
            system: self.system.clone(),
            custom_model: self.overrides.models.get(key).cloned(),
            custom_effort: self.overrides.efforts.get(key).cloned(),
            program: runner::program_of(&self.assistant, &self.overrides),
        }
    }

    /// Stop the program kept running, which forgets the conversation (the session still
    /// has it).
    pub fn close(&mut self) {
        self.drop_live();
    }

    fn drop_live(&mut self) {
        self.primed = false;
        self.live_key = None;
        if let Some(mut live) = self.live.take() {
            live.close();
        }
    }

    /// The program running for this conversation, started if it is not.
    fn live_for(&mut self, key: &Key) -> Result<Box<dyn Live>, AssistantError> {
        let reusable = match self.live.as_mut() {
            Some(live) => live.alive() && self.live_key.as_ref() == Some(key),
            None => false,
        };
        if !reusable {
            self.drop_live();
            let started = runner::start_live(
                &self.assistant,
                &self.overrides,
                self.model.as_deref(),
                &self.system,
            )?;
            let live =
                started.ok_or_else(|| AssistantError("It cannot keep a conversation".into()))?;
            self.live = Some(live);
        }
        self.live_key = Some(key.clone());
        Ok(self.live.take().expect("a program was just kept"))
    }

    /// The pieces of the answer to the newest message go to `on_text`; it can stop
    /// the answer.
    fn answer(
        &mut self,
        attachments: &[Attachment],
        on_text: &mut dyn FnMut(&str) -> ControlFlow<()>,
    ) -> Result<(), AssistantError> {
        let images: Vec<Attachment> = attachments::images(attachments)
            .into_iter()
            .cloned()
            .collect();
        if self.assistant.open_live.is_none() {
            let prompt = self.prompt();
            let question = Question {
                prompt: &prompt,
                model: self.model.as_deref(),
                system: &self.system,
                images: &images,
            };
            let mut seen = Vec::new();
            let result = runner::ask(
                &self.assistant,
                &self.overrides,
                &question,
                &mut |used| seen.push(used),
                on_text,
            );
            seen.into_iter().for_each(|used| self.used(used));
            return result;
        }
        let key = self.key();
        for again in [true, false] {
            let reused = match self.live.as_mut() {
                Some(live) => live.alive(),
                None => false,
            };
            let mut live = self.live_for(&key)?;
            let text = if self.primed {
                self.turn()
            } else {
                self.prompt()
            };
            let mut answered = false;
            let mut stopped = false;
            let mut seen = Vec::new();
            let result = live.ask(&text, &images, &mut |used| seen.push(used), &mut |piece| {
                answered = true;
                let flow = on_text(piece);
                stopped = flow.is_break();
                flow
            });
            seen.into_iter().for_each(|used| self.used(used));
            match result {
                Err(error) => {
                    live.close();
                    self.drop_live();
                    if reused && !answered && again {
                        continue; // it had died since the last question: start again
                    }
                    return Err(error);
                }
                Ok(()) if stopped => {
                    // stopped halfway: it is in the middle of an answer
                    live.close();
                    self.drop_live();
                    return Ok(());
                }
                Ok(()) => {
                    self.live = Some(live);
                    self.primed = true;
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    /// The characters of the conversation as it is kept.
    pub fn size(&self) -> usize {
        self.messages.iter().map(|m| size_of(&m.text)).sum()
    }

    /// Whether the conversation has grown enough to be compacted before the next
    /// question: when a program that keeps it holds more than `COMPACT_TOKENS`, or when
    /// one that is sent it all is about to leave the oldest messages out.
    pub fn needs_compact(&self) -> bool {
        if self.messages.len() < 2 {
            return false;
        }
        if self.assistant.open_live.is_some() {
            return self.last_usage.context() >= COMPACT_TOKENS;
        }
        self.size() as f64 > self.limit as f64 * 0.9
    }

    /// Replace the conversation with a summary of it, made by the assistant; what it
    /// was and what it is now, in characters.
    ///
    /// The program kept running forgets the old conversation and is told the summary
    /// with the next question.
    pub fn compact(&mut self) -> Result<(usize, usize), AssistantError> {
        let before = self.size();
        if self.messages.len() < 2 {
            return Ok((before, before));
        }
        let prompt = format!(
            "{}\n\n{SUMMARY_REQUEST}",
            turns(&self.messages, SUMMARY_INPUT_LIMIT)
        );
        let question = Question {
            prompt: &prompt,
            model: self.model.as_deref(),
            system: &self.system,
            images: &[],
        };
        let mut summary = String::new();
        let mut seen = Vec::new();
        let result = runner::ask(
            &self.assistant,
            &self.overrides,
            &question,
            &mut |used| seen.push(used),
            &mut |piece| {
                summary.push_str(piece);
                ControlFlow::Continue(())
            },
        );
        seen.into_iter().for_each(|used| self.used(used));
        result?;
        let summary = summary.trim();
        if summary.is_empty() {
            return Err(AssistantError("The assistant gave no summary".into()));
        }
        self.messages = vec![Message::new(
            Role::User,
            format!("{SUMMARY_LABEL}\n{summary}"),
        )];
        self.drop_live();
        self.last_usage = Usage::default();
        self.answered_at = None; // the cache is of a conversation that is gone
        Ok((before, self.size()))
    }

    /// Seconds the cache of the prompt has left, which each answer renews; 0 once it
    /// expired and `None` when it is not known.
    pub fn cache_left(&self) -> Option<f64> {
        let answered = self.answered_at?;
        if self.cache_ttl == 0 {
            return None;
        }
        Some((self.cache_ttl as f64 - ((self.clock)() - answered)).max(0.0))
    }

    /// How full the conversation is, 0 to 1, against what makes it be compacted.
    pub fn context_fraction(&self) -> f64 {
        if self.assistant.open_live.is_some() {
            return (self.last_usage.context() as f64 / COMPACT_TOKENS as f64).min(1.0);
        }
        (self.size() as f64 / self.limit as f64).min(1.0)
    }

    fn used(&mut self, used: Usage) {
        if used.cache_ttl != 0 {
            self.cache_ttl = used.cache_ttl;
        }
        self.answered_at = Some((self.clock)());
        self.last_usage = used;
        self.usage = self.usage + used;
    }

    /// Start over: no messages and no tokens counted.
    pub fn reset(&mut self) {
        self.messages.clear();
        self.usage = Usage::default();
        self.last_usage = Usage::default();
        self.drop_live();
    }

    /// Add the question and give the answer in pieces to `on_text`, which can stop it.
    ///
    /// An answer that was stopped halfway is kept as it is; a failure takes the
    /// question back, so it can be sent again.
    pub fn send(
        &mut self,
        text: &str,
        screen: &str,
        attachments: Vec<Attachment>,
        on_text: &mut dyn FnMut(&str) -> ControlFlow<()>,
    ) -> Result<(), AssistantError> {
        self.messages.push(Message {
            role: Role::User,
            text: text.to_string(),
            screen: screen.to_string(),
            attachments: attachments.clone(),
        });
        let mut answer = String::new();
        let result = self.answer(&attachments, &mut |piece| {
            answer.push_str(piece);
            on_text(piece)
        });
        if result.is_ok() && !answer.is_empty() {
            self.messages.push(Message::new(Role::Assistant, answer));
        } else {
            self.messages.pop();
        }
        result
    }
}

/// The newest messages that fit in `limit` characters, as text, and the last one is
/// always there.
fn turns(messages: &[Message], limit: usize) -> String {
    let mut kept: Vec<&Message> = Vec::new();
    let mut size = 0;
    for message in messages.iter().rev() {
        size += size_of(&message.text);
        if !kept.is_empty() && size > limit {
            break;
        }
        kept.push(message);
    }
    kept.iter()
        .rev()
        .map(|message| format!("{}: {}", message.role.label(), message.text))
        .collect::<Vec<_>>()
        .join("\n\n")
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::collections::VecDeque;

    use super::*;
    use crate::attachments::Kind;

    fn plain(_: Option<&str>, _: &str) -> Vec<String> {
        Vec::new()
    }

    fn line(text: &str) -> (String, String) {
        (text.trim().to_string(), String::new())
    }

    /// What a program kept running does with one question.
    struct Step {
        pieces: Vec<&'static str>,
        fail: Option<&'static str>,
        die_first: bool,
        usage: Option<Usage>,
    }

    thread_local! {
        static STEPS: RefCell<VecDeque<Step>> = const { RefCell::new(VecDeque::new()) };
        static ASKED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
        static OPENED: Cell<usize> = const { Cell::new(0) };
        static CLOSED: Cell<usize> = const { Cell::new(0) };
    }

    struct Scripted {
        dead: bool,
    }

    impl Live for Scripted {
        fn alive(&mut self) -> bool {
            !self.dead
        }

        fn ask(
            &mut self,
            text: &str,
            _: &[Attachment],
            on_usage: &mut dyn FnMut(Usage),
            on_text: &mut dyn FnMut(&str) -> ControlFlow<()>,
        ) -> Result<(), AssistantError> {
            ASKED.with(|asked| asked.borrow_mut().push(text.to_string()));
            let step = STEPS
                .with(|steps| steps.borrow_mut().pop_front())
                .expect("a step");
            if step.die_first {
                self.dead = true;
                return Err(AssistantError("it died".into()));
            }
            for piece in step.pieces {
                if on_text(piece).is_break() {
                    return Ok(());
                }
            }
            if let Some(used) = step.usage {
                on_usage(used);
            }
            match step.fail {
                Some(reason) => Err(AssistantError(reason.into())),
                None => Ok(()),
            }
        }

        fn close(&mut self) {
            CLOSED.with(|closed| closed.set(closed.get() + 1));
        }
    }

    fn open(_: &Overrides, _: Option<&str>, _: &str) -> Result<Box<dyn Live>, AssistantError> {
        OPENED.with(|opened| opened.set(opened.get() + 1));
        Ok(Box::new(Scripted { dead: false }))
    }

    fn assistant(program: &'static str, live: bool) -> Assistant {
        Assistant {
            key: "fake",
            name: "Fake",
            program,
            options: plain,
            parse_line: line,
            image_options: None,
            image_payload: None,
            guide: None,
            compose: None,
            image_files: None,
            models: Vec::new(),
            efforts: &[],
            effort_options: None,
            defaults: None,
            open_live: live.then_some(open as runner::OpenLive),
            parse_usage: None,
        }
    }

    fn step(pieces: &[&'static str]) -> Step {
        Step {
            pieces: pieces.to_vec(),
            fail: None,
            die_first: false,
            usage: None,
        }
    }

    fn script(steps: Vec<Step>) {
        STEPS.with(|queue| *queue.borrow_mut() = steps.into());
        ASKED.with(|asked| asked.borrow_mut().clear());
        OPENED.with(|opened| opened.set(0));
        CLOSED.with(|closed| closed.set(0));
    }

    fn asked() -> Vec<String> {
        ASKED.with(|asked| asked.borrow().clone())
    }

    fn opened() -> usize {
        OPENED.with(Cell::get)
    }

    fn send(session: &mut ChatSession, text: &str) -> (Result<(), AssistantError>, String) {
        let mut got = String::new();
        let result = session.send(text, "", Vec::new(), &mut |piece| {
            got.push_str(piece);
            ControlFlow::Continue(())
        });
        (result, got)
    }

    /// A question that has to be answered.
    fn say(session: &mut ChatSession, text: &str) -> String {
        let (result, answer) = send(session, text);
        result.unwrap();
        answer
    }

    fn live_session() -> ChatSession {
        ChatSession::new(assistant("unused", true), Overrides::default())
    }

    fn said(role: Role, text: impl Into<String>) -> Message {
        Message::new(role, text)
    }

    #[test]
    fn the_prompt_keeps_the_newest_messages_that_fit_and_always_the_last() {
        let mut session = live_session();
        session.limit = 10;
        session.messages = vec![
            said(Role::User, "aaaaaa"),
            said(Role::Assistant, "bbbbbb"),
            said(Role::User, "cc"),
        ];
        assert_eq!(
            session.prompt(),
            "Assistant: bbbbbb\n\nUser: cc\n\nAnswer the last message of the User as the Assistant."
        );
        session.limit = 1;
        assert!(session.prompt().starts_with("User: cc\n\nAnswer"));
        session.messages.clear();
        assert_eq!(
            session.prompt(),
            "\n\nAnswer the last message of the User as the Assistant."
        );
    }

    #[test]
    fn the_screen_and_the_text_files_go_with_the_newest_message_only() {
        let mut session = live_session();
        let file = Attachment {
            name: "a.txt".into(),
            kind: Kind::Text,
            data: b"hello".to_vec(),
            media_type: "text/plain".into(),
        };
        session.messages = vec![
            said(Role::User, "first"),
            Message {
                role: Role::User,
                text: "second".into(),
                screen: "Pods tab".into(),
                attachments: vec![file],
            },
        ];
        let prompt = session.prompt();
        assert!(prompt.contains("User: second\n\nAttached file a.txt:\n```\nhello\n```"));
        assert!(prompt.contains("[What the person sees in KubeScope right now]\nPods tab"));
        assert_eq!(
            session.turn(),
            "second\n\nAttached file a.txt:\n```\nhello\n```\n\n[What the person sees in KubeScope right now]\nPods tab"
        );
        assert_eq!(prompt.matches("Pods tab").count(), 1);
    }

    #[test]
    fn a_program_kept_running_is_sent_the_whole_conversation_once_and_then_what_is_new() {
        script(vec![step(&["Hel", "lo"]), step(&["Yes"])]);
        let mut session = live_session();
        let (result, answer) = send(&mut session, "hi");
        assert_eq!((result, answer.as_str()), (Ok(()), "Hello"));
        say(&mut session, "and?");
        let sent = asked();
        assert!(sent[0].starts_with("User: hi\n\nAnswer the last message"));
        assert_eq!(sent[1], "and?");
        assert_eq!(opened(), 1);
        assert_eq!(session.messages.len(), 4);
        assert_eq!(session.messages[1], said(Role::Assistant, "Hello"));
    }

    #[test]
    fn a_program_that_died_since_the_last_question_is_started_again_once() {
        script(vec![step(&["a"]), step(&["b"])]);
        let mut session = live_session();
        say(&mut session, "one");
        // it dies before the next question
        script_dead(&mut session);
        script(vec![step(&["b"])]);
        let (result, answer) = send(&mut session, "two");
        assert_eq!((result, answer.as_str()), (Ok(()), "b"));
        assert_eq!(opened(), 1);
        assert!(
            asked()[0].starts_with("User: one"),
            "the new program is told it all"
        );
    }

    fn script_dead(session: &mut ChatSession) {
        session.live = Some(Box::new(Scripted { dead: true }));
    }

    #[test]
    fn a_failure_takes_the_question_back_and_an_answer_stopped_halfway_is_kept() {
        script(vec![Step {
            pieces: vec![],
            fail: Some("boom"),
            die_first: false,
            usage: None,
        }]);
        let mut session = live_session();
        let (result, _) = send(&mut session, "hi");
        assert_eq!(result, Err(AssistantError("boom".into())));
        assert!(session.messages.is_empty());
        assert_eq!(CLOSED.with(Cell::get), 1);

        script(vec![step(&["one ", "two ", "three"])]);
        let mut seen = 0;
        let result = session.send("again", "", Vec::new(), &mut |_| {
            seen += 1;
            if seen == 2 {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        });
        assert_eq!(result, Ok(()));
        assert_eq!(session.messages[1], said(Role::Assistant, "one two "));
        assert!(
            session.live.is_none(),
            "the program was in the middle of an answer"
        );
    }

    #[test]
    fn the_tokens_are_counted_and_the_cache_runs_out() {
        fn now() -> f64 {
            100.0
        }
        script(vec![Step {
            pieces: vec!["x"],
            fail: None,
            die_first: false,
            usage: Some(Usage {
                input_tokens: 10,
                output_tokens: 5,
                cache_ttl: 300,
                ..Usage::default()
            }),
        }]);
        let mut session = live_session();
        session.clock = now;
        assert_eq!(session.cache_left(), None);
        say(&mut session, "hi");
        assert_eq!(session.usage.output_tokens, 5);
        assert_eq!(session.last_usage.input_tokens, 10);
        assert_eq!(session.cache_ttl, 300);
        assert_eq!(session.cache_left(), Some(300.0));
        session.clock = || 250.0;
        assert_eq!(session.cache_left(), Some(150.0));
        session.clock = || 1000.0;
        assert_eq!(session.cache_left(), Some(0.0));
        session.reset();
        assert_eq!(
            (session.usage, session.last_usage),
            (Usage::default(), Usage::default())
        );
    }

    #[test]
    fn a_conversation_is_compacted_by_the_context_it_holds_or_by_its_size() {
        let mut session = live_session();
        session.messages = vec![said(Role::User, "a"), said(Role::Assistant, "b")];
        assert!(!session.needs_compact());
        session.last_usage = Usage {
            input_tokens: COMPACT_TOKENS,
            ..Usage::default()
        };
        assert!(session.needs_compact());
        assert_eq!(session.context_fraction(), 1.0);
        session.messages.truncate(1);
        assert!(!session.needs_compact());

        let mut plain_session = ChatSession::new(assistant("unused", false), Overrides::default());
        plain_session.limit = 10;
        plain_session.messages = vec![said(Role::User, "12345"), said(Role::Assistant, "67890")];
        assert!(plain_session.needs_compact());
        assert_eq!(plain_session.context_fraction(), 1.0);
        plain_session.limit = 100;
        assert!(!plain_session.needs_compact());
        assert_eq!(plain_session.context_fraction(), 0.1);
    }

    #[cfg(unix)]
    fn echo_program(dir: &std::path::Path, body: &str) -> &'static str {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("fake");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        Box::leak(path.display().to_string().into_boxed_str())
    }

    #[cfg(unix)]
    #[test]
    fn a_program_that_answers_one_question_at_a_time_is_sent_the_conversation_and_can_compact_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut session = ChatSession::new(
            assistant(
                echo_program(dir.path(), "cat >/dev/null; echo summary"),
                false,
            ),
            Overrides::default(),
        );
        let (result, answer) = send(&mut session, "hi");
        assert_eq!((result, answer.as_str()), (Ok(()), "summary"));
        say(&mut session, "more");
        assert_eq!(session.messages.len(), 4);
        let (before, after) = session.compact().unwrap();
        assert_eq!(before, "hisummarymoresummary".len());
        assert_eq!(after, format!("{SUMMARY_LABEL}\nsummary").len());
        assert_eq!(
            session.messages,
            vec![said(Role::User, format!("{SUMMARY_LABEL}\nsummary"))]
        );
        assert_eq!(session.answered_at, None);
        assert_eq!(
            session.compact().unwrap(),
            (after, after),
            "one message has nothing to compact"
        );

        let empty = tempfile::tempdir().unwrap();
        session.messages.push(said(Role::Assistant, "x"));
        session.assistant = assistant(echo_program(empty.path(), "cat >/dev/null"), false);
        assert_eq!(
            session.compact(),
            Err(AssistantError("The assistant gave no summary".into()))
        );
    }
}
