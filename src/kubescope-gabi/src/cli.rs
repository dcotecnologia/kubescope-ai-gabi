//! `kubescope-next chat`: the conversation with Gabi on the terminal. Ported from
//! `kubescope.gabi.cli`.
//!
//! It is the chat of the window without the window: the same program (Claude Code or
//! Codex, started with no tools), the same instructions, the same reads of the cluster
//! and, with the write mode on, the same changes, each one confirmed first. What the
//! window would show on screen does not exist here, so the actions that only move the
//! window are told to the person and nothing else.

use std::io::{BufRead, IsTerminal, Write};
use std::ops::ControlFlow;

use clap::Parser;
use clap::builder::PossibleValuesParser;
use kubescope_sdk::ansi::{self, Markdown, paint};
use kubescope_sdk::context::Context;

use crate::actions::{self, Kind, Parsed, Request};
use crate::dispatch::run_write;
use crate::executor;
use crate::history::{Entry, History, adopt_old_history};
use crate::knowledge::system_prompt;
use crate::runner::{Assistant, COMPANY, NAME, Overrides};
use crate::session::{ChatSession, Message, Role};
use crate::settings::GabiSettings;
use crate::{assistants, installed, overrides};

/// Reads the assistant may ask for after one question.
pub const MAX_FOLLOW_UPS: usize = 5;
const EXIT_WORDS: [&str; 4] = ["/exit", "/quit", "exit", "quit"];
const HELP: &str =
    "/clear  forget this conversation\n/exit   leave (Ctrl-D does too)\n/help   show this";
const CONSENT: &str = "What you type, and what the assistant reads from the cluster to answer \
(resource documents and log lines), are sent to {name}, the program of this computer, and from it \
to its service. Secret values are hidden and tokens and keys are redacted, but other text of a \
log can still go. Changes to the cluster are asked of you before they run, and only with the \
write mode on.";
const FENCE_OPEN: &str = "```kubescope-action";

/// Where the chat reads and writes: the terminal, or a recording of one in a test.
pub trait Terminal {
    /// Write to the standard output, with no newline added.
    fn out(&self, text: &str);
    /// Write to the standard error, with no newline added.
    fn err(&self, text: &str);
    /// Whether the standard output takes colors.
    fn color_out(&self) -> bool;
    /// Whether the standard error takes colors.
    fn color_err(&self) -> bool;
    /// Whether a person types on the standard input.
    fn interactive(&self) -> bool;
    /// What the person typed after `prompt`; `None` at the end of the input.
    fn read_line(&self, prompt: &str) -> Option<String>;
}

/// The terminal of the process.
pub struct Stdio;

impl Terminal for Stdio {
    fn out(&self, text: &str) {
        let mut out = std::io::stdout();
        let _ = out.write_all(text.as_bytes());
        let _ = out.flush();
    }

    fn err(&self, text: &str) {
        let _ = std::io::stderr().write_all(text.as_bytes());
    }

    fn color_out(&self) -> bool {
        ansi::enabled(std::io::stdout().is_terminal())
    }

    fn color_err(&self) -> bool {
        ansi::enabled(std::io::stderr().is_terminal())
    }

    fn interactive(&self) -> bool {
        std::io::stdin().is_terminal()
    }

    fn read_line(&self, prompt: &str) -> Option<String> {
        self.out(prompt);
        let mut line = String::new();
        match std::io::stdin().lock().read_line(&mut line) {
            Ok(0) | Err(_) => None,
            Ok(_) => Some(line),
        }
    }
}

/// Text for the terminal, without the escape character a program could use to move or
/// paint it.
fn clean(text: &str) -> String {
    text.replace('\x1b', "")
}

fn note_style(terminal: &dyn Terminal, text: &str) -> String {
    paint(
        &format!("[{}]", clean(text)),
        &["dim", "yellow"],
        terminal.color_err(),
    )
}

fn error(terminal: &dyn Terminal, text: &str) {
    terminal.err(&format!(
        "{}\n",
        paint(text, &["red"], terminal.color_err())
    ));
}

/// Prints the answer as it comes: line by line, painted, on a terminal; as it is,
/// piece by piece, anywhere else.
struct Writer<'a> {
    terminal: &'a dyn Terminal,
    on: bool,
    markdown: Markdown,
    pending: String,
}

impl<'a> Writer<'a> {
    fn new(terminal: &'a dyn Terminal) -> Self {
        let on = terminal.color_out();
        if on {
            terminal.out(&format!("{}\n", paint(NAME, &["bold", "magenta"], true)));
        }
        Self {
            terminal,
            on,
            markdown: Markdown::new(on),
            pending: String::new(),
        }
    }

    fn write(&mut self, text: &str) {
        let text = clean(text);
        if !self.on {
            self.terminal.out(&text);
            return;
        }
        self.pending.push_str(&text);
        let mut lines: Vec<String> = self.pending.split('\n').map(str::to_string).collect();
        self.pending = lines.pop().unwrap_or_default();
        for line in lines {
            self.terminal
                .out(&format!("{}\n", self.markdown.line(&line)));
        }
    }

    fn finish(&mut self) {
        if self.on {
            let line = if self.pending.is_empty() {
                String::new()
            } else {
                self.markdown.line(&self.pending)
            };
            self.terminal.out(&format!("{line}\n"));
        } else {
            self.terminal.out("\n");
        }
    }
}

/// The program to ask: the one asked for, else the one of the settings, else the first
/// installed.
fn choose(
    settings: &GabiSettings<'_>,
    chosen: &Overrides,
    wanted: Option<&str>,
) -> Result<Assistant, String> {
    let found = installed(chosen);
    if found.is_empty() {
        let names: Vec<&str> = assistants().iter().map(|one| one.name).collect();
        return Err(format!(
            "The assistant needs {} installed and signed in",
            names.join(" or ")
        ));
    }
    let key = wanted.map_or_else(|| settings.assistant(), str::to_string);
    let found_key = found.iter().position(|one| one.key == key);
    if let (Some(wanted), None) = (wanted, found_key) {
        return Err(format!("{wanted} is not installed"));
    }
    Ok(found
        .into_iter()
        .nth(found_key.unwrap_or(0))
        .expect("one is installed"))
}

/// Ask once whether what the assistant is told may leave this computer.
fn consent(
    terminal: &dyn Terminal,
    settings: &GabiSettings<'_>,
    assistant: &Assistant,
    confirm: &dyn Fn(&str) -> bool,
) -> Result<(), String> {
    if settings.assistant_consent() {
        return Ok(());
    }
    if !terminal.interactive() {
        return Err(
            "Run `kubescope-next chat` once on a terminal to agree to what the assistant sends"
                .into(),
        );
    }
    terminal.err(&format!("{}\n", CONSENT.replace("{name}", assistant.name)));
    if !confirm("Use the assistant?") {
        return Err("The assistant was not allowed".into());
    }
    settings.set_assistant_consent(true);
    Ok(())
}

/// Reads what a `fetch` action asks and words it as the next message.
pub type ReadFn<'a> = Box<dyn Fn(&Request, &str) -> Result<String, String> + 'a>;
/// Makes the change a `write` action asks, in a context.
pub type WriteFn<'a> = Box<dyn Fn(&Request, &str) -> Result<(), String> + 'a>;

/// What the chat asks of the app: read, change, and ask the person.
pub struct Hands<'a> {
    /// Read what a `fetch` action asks and word it as the next message.
    pub read: ReadFn<'a>,
    /// Make the change a `write` action asks, in a context.
    pub write: WriteFn<'a>,
    /// Ask a question that is answered with yes or no.
    pub confirm: Box<dyn Fn(&str) -> bool + 'a>,
}

/// One conversation on the terminal.
pub struct Chat<'a> {
    pub session: ChatSession,
    pub context: String,
    pub write_mode: bool,
    history: History,
    entries: Vec<Entry>,
    terminal: &'a dyn Terminal,
    hands: Hands<'a>,
}

impl<'a> Chat<'a> {
    pub fn new(
        mut session: ChatSession,
        context: &str,
        write_mode: bool,
        history: History,
        terminal: &'a dyn Terminal,
        hands: Hands<'a>,
    ) -> Self {
        let entries = history.entries(context);
        for (role, text) in &entries {
            match role.as_str() {
                "user" => session
                    .messages
                    .push(Message::new(Role::User, text.as_str())),
                "assistant" => session
                    .messages
                    .push(Message::new(Role::Assistant, text.as_str())),
                _ => {}
            }
        }
        Self {
            session,
            context: context.to_string(),
            write_mode,
            history,
            entries,
            terminal,
            hands,
        }
    }

    fn keep(&mut self) {
        self.history.set(&self.context, &self.entries);
    }

    /// Forget this conversation.
    pub fn clear(&mut self) {
        self.session.messages.clear();
        self.entries.clear();
        self.history.clear(Some(&self.context));
    }

    fn note(&mut self, text: &str) {
        self.terminal
            .err(&format!("{}\n", note_style(self.terminal, text)));
        self.entries.push(("app".into(), text.to_string()));
    }

    /// Send a message and print the answer as it comes; `None` when it failed, else
    /// the answer with its action blocks.
    fn say(&mut self, text: &str, shown: &str, role: &str) -> Option<String> {
        self.entries.push((role.to_string(), shown.to_string()));
        let mut printed = 0;
        let mut answer = String::new();
        let mut writer = Writer::new(self.terminal);
        let result = self.session.send(text, "", Vec::new(), &mut |piece| {
            answer.push_str(piece);
            let visible = visible(&answer, false);
            writer.write(&visible.chars().skip(printed).collect::<String>());
            printed = visible.chars().count();
            ControlFlow::Continue(())
        });
        if let Err(failure) = result {
            self.entries.pop();
            self.terminal.err("\n");
            error(
                self.terminal,
                &format!("The assistant could not answer: {failure}"),
            );
            return None;
        }
        let visible = visible(&answer, true);
        writer.write(&visible.chars().skip(printed).collect::<String>());
        writer.finish();
        self.entries
            .push(("assistant".into(), actions::strip(&answer)));
        Some(answer)
    }

    /// One question and everything it sets off: reads the assistant asked for, and
    /// changes the person confirms.
    pub fn ask(&mut self, question: &str) {
        let (mut text, mut shown, mut role) = (
            question.to_string(),
            question.to_string(),
            "user".to_string(),
        );
        let mut settled = false;
        for _ in 0..=MAX_FOLLOW_UPS {
            let Some(answer) = self.say(&text, &shown, &role) else {
                return;
            };
            let reads = self.act_on(&answer);
            let Some(request) = reads.first() else {
                settled = true;
                break;
            };
            match (self.hands.read)(request, &self.context) {
                Ok(read) => text = read,
                Err(failure) => {
                    self.note(&format!("Could not read: {failure}"));
                    settled = true;
                    break;
                }
            }
            shown = format!("(read) {}", actions::describe(request));
            role = "app".into();
            self.terminal
                .err(&format!("{}\n", note_style(self.terminal, &shown)));
        }
        if !settled {
            self.note("Stopped reading: too many reads for one question.");
        }
        self.keep();
    }

    fn act_on(&mut self, answer: &str) -> Vec<Request> {
        let mut reads = Vec::new();
        for found in actions::parse(answer) {
            match found {
                Parsed::Invalid(invalid) => {
                    self.note(&format!("Ignored an action: {}", invalid.reason));
                }
                Parsed::Request(request) => match request.kind {
                    Kind::Navigate => self.note(&format!(
                        "{NAME} suggested {} in the window; that has no meaning on the command line.",
                        actions::describe(&request)
                    )),
                    Kind::Write if !self.write_mode => self.note(&format!(
                        "Read-only mode: nothing was changed. Turn on the write mode in Settings to allow {}.",
                        actions::describe(&request)
                    )),
                    Kind::Write => self.write(&request),
                    Kind::Fetch => reads.push(request),
                },
            }
        }
        reads
    }

    fn write(&mut self, request: &Request) {
        let what = actions::describe(request);
        if !self.terminal.interactive() {
            self.note(&format!(
                "Cannot confirm {what} without a terminal; nothing was changed"
            ));
            return;
        }
        if !(self.hands.confirm)(&format!("Run {what} on {}?", self.context)) {
            self.note(&format!("Cancelled {what}"));
            return;
        }
        match (self.hands.write)(request, &self.context) {
            Ok(()) => self.note(&format!("Ran {what}")),
            Err(failure) => self.note(&format!("Could not run {what}: {failure}")),
        }
    }
}

/// The part of the answer to show: without its action blocks, and, while it still
/// comes, without the start of a block that is not closed yet.
fn visible(answer: &str, last: bool) -> String {
    let mut text = actions::strip(answer);
    if let Some(cut) = text.find(FENCE_OPEN) {
        text.truncate(cut);
    }
    if !last {
        for size in (1..FENCE_OPEN.len()).rev() {
            if text.ends_with(&FENCE_OPEN[..size]) {
                text.truncate(text.len() - size);
                return text;
            }
        }
        return text;
    }
    text.trim_end().to_string()
}

fn run_loop(chat: &mut Chat<'_>) -> i32 {
    let terminal = chat.terminal;
    let on = terminal.color_err();
    terminal.err(&format!(
        "Hi, I'm {}, from {COMPANY}. Ask me about {}.\n{}\n",
        paint(NAME, &["bold", "magenta"], on),
        paint(&chat.context, &["cyan"], on),
        paint("/help lists the commands.", &["dim"], on),
    ));
    let prompt = format!(
        "{} ",
        paint("you>", &["bold", "green"], terminal.color_out())
    );
    loop {
        let Some(line) = terminal.read_line(&prompt) else {
            terminal.out("\n");
            return 0;
        };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if EXIT_WORDS.contains(&line) {
            return 0;
        }
        match line {
            "/help" => terminal.out(&format!("{HELP}\n")),
            "/clear" => {
                chat.clear();
                terminal.err("Forgotten\n");
            }
            _ => {
                chat.ask(line);
                terminal.out("\n");
            }
        }
    }
}

/// What follows the name of the command.
#[derive(Parser, Debug)]
#[command(name = "kubescope-next chat", about = "Talk to Gabi about a cluster.")]
struct Arguments {
    /// the kubeconfig context (asked if absent)
    #[arg(long, value_name = "NAME")]
    context: Option<String>,
    /// the program to ask (default: the one of Settings)
    #[arg(long, value_parser = PossibleValuesParser::new(assistants().iter().map(|one| one.key).collect::<Vec<_>>()))]
    assistant: Option<String>,
    /// ask this once and leave, instead of opening the conversation
    message: Vec<String>,
}

fn run(
    context: &dyn Context,
    terminal: &dyn Terminal,
    arguments: &Arguments,
) -> Result<i32, String> {
    let Some(shell) = context.cli() else {
        return Err("This command runs in the terminal".into());
    };
    let settings = GabiSettings::new(context.settings());
    if !settings.assistant_enabled() {
        return Err("The assistant is off; turn it on in Settings".into());
    }
    let chosen = overrides(&settings);
    let assistant = choose(&settings, &chosen, arguments.assistant.as_deref())?;
    consent(terminal, &settings, &assistant, &|question| {
        shell.confirm(question)
    })?;
    let name = shell
        .choose_context(arguments.context.as_deref())
        .map_err(|failure| failure.to_string())?;
    let app = context.app();
    let languages = app.language_names();
    let languages: Vec<&str> = languages.iter().map(String::as_str).collect();
    let mut session = ChatSession::new(assistant, chosen);
    session.system = system_prompt(&app.language_name(), app.write_mode(), &languages);
    let history_path = context.data_directory().join("history.json");
    adopt_old_history(&history_path);
    let cluster = context.cluster().map_err(|failure| failure.to_string())?;
    let hands = Hands {
        read: Box::new(|request, name| {
            executor::fetch(cluster, request, name).map_err(|failure| failure.to_string())
        }),
        write: Box::new(|request, name| {
            let writes = context.writes().map_err(|failure| failure.to_string())?;
            run_write(writes, request, name).map_err(|failure| failure.to_string())
        }),
        confirm: Box::new(|question| shell.confirm(question)),
    };
    let mut chat = Chat::new(
        session,
        &name,
        app.write_mode(),
        History::new(&history_path),
        terminal,
        hands,
    );
    let code = if arguments.message.is_empty() {
        run_loop(&mut chat)
    } else {
        chat.ask(&arguments.message.join(" "));
        0
    };
    chat.session.close(); // the program kept running for the conversation
    Ok(code)
}

/// The command `kubescope-next chat`: `arguments` is what follows its name.
pub fn main(context: &dyn Context, arguments: &[String]) -> i32 {
    main_on(context, &Stdio, arguments)
}

/// `main` on a terminal of the caller's.
pub fn main_on(context: &dyn Context, terminal: &dyn Terminal, arguments: &[String]) -> i32 {
    let parsed = match Arguments::try_parse_from(
        std::iter::once("kubescope-next chat".to_string()).chain(arguments.iter().cloned()),
    ) {
        Ok(parsed) => parsed,
        Err(failure) => {
            let text = failure.to_string();
            if failure.use_stderr() {
                terminal.err(&text);
                return 2;
            }
            terminal.out(&text);
            return 0;
        }
    };
    match run(context, terminal, &parsed) {
        Ok(code) => code,
        Err(failure) => {
            error(terminal, &failure);
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::collections::VecDeque;
    use std::sync::Arc;

    use kubescope_sdk::testing::ProbeContext;
    use serde_json::json;

    use super::*;
    use crate::runner::Assistant;

    /// A terminal that records what is written to it and types what it was given.
    #[derive(Default)]
    struct Recorded {
        out: RefCell<String>,
        err: RefCell<String>,
        typed: RefCell<VecDeque<String>>,
        interactive: bool,
    }

    impl Terminal for Recorded {
        fn out(&self, text: &str) {
            self.out.borrow_mut().push_str(text);
        }
        fn err(&self, text: &str) {
            self.err.borrow_mut().push_str(text);
        }
        fn color_out(&self) -> bool {
            false
        }
        fn color_err(&self) -> bool {
            false
        }
        fn interactive(&self) -> bool {
            self.interactive
        }
        fn read_line(&self, prompt: &str) -> Option<String> {
            self.out(prompt);
            self.typed.borrow_mut().pop_front()
        }
    }

    fn plain(_: Option<&str>, _: &str) -> Vec<String> {
        Vec::new()
    }

    fn line(text: &str) -> (String, String) {
        (format!("{}\n", text.trim()), String::new())
    }

    fn assistant(program: &'static str) -> Assistant {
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
            open_live: None,
            parse_usage: None,
        }
    }

    /// A program that answers with these lines whatever it is asked.
    #[cfg(unix)]
    fn answering(dir: &std::path::Path, lines: &[&str]) -> &'static str {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("fake");
        let body: String = lines
            .iter()
            .map(|text| format!("echo '{text}'\n"))
            .collect();
        std::fs::write(&path, format!("#!/bin/sh\ncat >/dev/null\n{body}")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        Box::leak(path.display().to_string().into_boxed_str())
    }

    struct Calls {
        reads: Cell<usize>,
        writes: RefCell<Vec<String>>,
        asked: RefCell<Vec<String>>,
    }

    fn hands<'a>(calls: &'a Calls, yes: bool) -> Hands<'a> {
        Hands {
            read: Box::new(|_, _| {
                calls.reads.set(calls.reads.get() + 1);
                Ok("data".to_string())
            }),
            write: Box::new(|request, context| {
                calls
                    .writes
                    .borrow_mut()
                    .push(format!("{} {context}", request.action));
                Ok(())
            }),
            confirm: Box::new(move |question| {
                calls.asked.borrow_mut().push(question.to_string());
                yes
            }),
        }
    }

    fn counting() -> Calls {
        Calls {
            reads: Cell::new(0),
            writes: RefCell::new(Vec::new()),
            asked: RefCell::new(Vec::new()),
        }
    }

    fn chat<'a>(
        program: &'static str,
        terminal: &'a Recorded,
        calls: &'a Calls,
        write_mode: bool,
        yes: bool,
        dir: &std::path::Path,
    ) -> Chat<'a> {
        let session = ChatSession::new(assistant(program), Overrides::default());
        Chat::new(
            session,
            "ctx",
            write_mode,
            History::new(&dir.join("history.json")),
            terminal,
            hands(calls, yes),
        )
    }

    const FETCH: &str = "```kubescope-action";

    #[cfg(unix)]
    #[test]
    fn an_answer_is_printed_without_its_blocks_and_the_conversation_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let program = answering(dir.path(), &["Hello", "there"]);
        let (terminal, calls) = (Recorded::default(), counting());
        let mut chat = chat(program, &terminal, &calls, false, false, dir.path());
        chat.ask("hi");
        assert_eq!(*terminal.out.borrow(), "Hello\nthere\n");
        assert!(terminal.err.borrow().is_empty());
        let kept = History::new(&dir.path().join("history.json")).entries("ctx");
        assert_eq!(
            kept,
            [
                ("user".into(), "hi".into()),
                ("assistant".into(), "Hello\nthere".into())
            ]
        );
        // a new chat starts from what was said
        let again = self::chat(program, &terminal, &calls, false, false, dir.path());
        assert_eq!(again.session.messages.len(), 2);
        let mut again = again;
        again.clear();
        assert!(
            History::new(&dir.path().join("history.json"))
                .entries("ctx")
                .is_empty()
        );
    }

    #[cfg(unix)]
    #[test]
    fn what_only_moves_the_window_is_told_and_a_dropped_block_says_why() {
        let dir = tempfile::tempdir().unwrap();
        let blocks = [
            FETCH.to_string(),
            r#"{"action": "open_view", "view": "pods"}"#.to_string(),
            "```".to_string(),
            FETCH.to_string(),
            r#"{"action": "launch_missiles"}"#.to_string(),
            "```".to_string(),
        ];
        let lines: Vec<&str> = blocks.iter().map(String::as_str).collect();
        let program = answering(dir.path(), &lines);
        let (terminal, calls) = (Recorded::default(), counting());
        chat(program, &terminal, &calls, false, false, dir.path()).ask("go");
        let err = terminal.err.borrow();
        assert!(err.contains("[Gabi suggested open_view(view=pods) in the window; that has no meaning on the command line.]"));
        assert!(err.contains("[Ignored an action: there is no action launch_missiles]"));
        assert_eq!(calls.reads.get(), 0);
    }

    fn write_block() -> Vec<String> {
        vec![
            FETCH.to_string(),
            r#"{"action": "restart", "namespace": "ns", "name": "web"}"#.to_string(),
            "```".to_string(),
        ]
    }

    #[cfg(unix)]
    #[test]
    fn a_change_is_asked_of_the_person_and_only_with_the_write_mode_on() {
        let dir = tempfile::tempdir().unwrap();
        let lines = write_block();
        let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
        let program = answering(dir.path(), &lines);

        let (terminal, calls) = (Recorded::default(), counting());
        chat(program, &terminal, &calls, false, true, dir.path()).ask("restart it");
        assert!(terminal.err.borrow().contains("Read-only mode: nothing was changed. Turn on the write mode in Settings to allow restart(namespace=ns, name=web)."));
        assert!(calls.writes.borrow().is_empty());

        let (terminal, calls) = (Recorded::default(), counting());
        chat(program, &terminal, &calls, true, true, dir.path()).ask("restart it");
        assert!(terminal.err.borrow().contains("[Cannot confirm restart(namespace=ns, name=web) without a terminal; nothing was changed]"));

        let terminal = Recorded {
            interactive: true,
            ..Recorded::default()
        };
        let calls_no = counting();
        chat(program, &terminal, &calls_no, true, false, dir.path()).ask("restart it");
        assert!(
            terminal
                .err
                .borrow()
                .contains("[Cancelled restart(namespace=ns, name=web)]")
        );
        assert_eq!(
            *calls_no.asked.borrow(),
            ["Run restart(namespace=ns, name=web) on ctx?"]
        );

        let terminal = Recorded {
            interactive: true,
            ..Recorded::default()
        };
        let calls_yes = counting();
        chat(program, &terminal, &calls_yes, true, true, dir.path()).ask("restart it");
        assert!(
            terminal
                .err
                .borrow()
                .contains("[Ran restart(namespace=ns, name=web)]")
        );
        assert_eq!(*calls_yes.writes.borrow(), ["restart ctx"]);
    }

    #[cfg(unix)]
    #[test]
    fn the_reads_the_assistant_asks_for_are_followed_up_to_a_limit() {
        let dir = tempfile::tempdir().unwrap();
        let program = answering(
            dir.path(),
            &[
                FETCH,
                r#"{"action": "list", "view": "pods", "namespace": ""}"#,
                "```",
            ],
        );
        let (terminal, calls) = (Recorded::default(), counting());
        chat(program, &terminal, &calls, false, false, dir.path()).ask("look");
        assert_eq!(calls.reads.get(), MAX_FOLLOW_UPS + 1);
        let err = terminal.err.borrow();
        assert_eq!(
            err.matches("[(read) list(view=pods, namespace=)]").count(),
            MAX_FOLLOW_UPS + 1
        );
        assert!(err.contains("[Stopped reading: too many reads for one question.]"));
    }

    #[test]
    fn an_assistant_that_cannot_answer_takes_the_question_back() {
        let dir = tempfile::tempdir().unwrap();
        let (terminal, calls) = (Recorded::default(), counting());
        let mut chat = chat(
            "/nonexistent/program",
            &terminal,
            &calls,
            false,
            false,
            dir.path(),
        );
        chat.ask("hi");
        assert_eq!(
            *terminal.err.borrow(),
            "\nThe assistant could not answer: No such file or directory\n"
        );
        assert!(chat.session.messages.is_empty());
        assert!(
            History::new(&dir.path().join("history.json"))
                .entries("ctx")
                .is_empty()
        );
    }

    #[test]
    fn the_start_of_a_block_that_is_not_closed_yet_is_held_back() {
        assert_eq!(visible("Hello ```kubescope-ac", false), "Hello ");
        assert_eq!(visible("Hello ``", false), "Hello ");
        assert_eq!(visible("Hello `x", false), "Hello `x");
        assert_eq!(visible("Hello ```kubescope-action\n{", false), "Hello ");
        assert_eq!(visible("Hello  \n", true), "Hello");
        assert_eq!(
            visible(
                "Hi ```kubescope-action\n{\"action\": \"refresh\"}\n```\nBye",
                true
            ),
            "Hi Bye"
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_loop_answers_the_commands_and_leaves_at_the_end_of_the_input() {
        let dir = tempfile::tempdir().unwrap();
        let program = answering(dir.path(), &["Hello"]);
        let (terminal, calls) = (Recorded::default(), counting());
        terminal
            .typed
            .borrow_mut()
            .extend(["/help\n", "\n", "hi\n", "/clear\n"].map(String::from));
        let mut chat = chat(program, &terminal, &calls, false, false, dir.path());
        assert_eq!(run_loop(&mut chat), 0);
        let out = terminal.out.borrow();
        assert!(out.contains(
            "/clear  forget this conversation\n/exit   leave (Ctrl-D does too)\n/help   show this\n"
        ));
        assert!(out.contains("you> Hello\n\n"));
        assert!(
            terminal
                .err
                .borrow()
                .contains("Hi, I'm Gabi, from DCO. Ask me about ctx.\n/help lists the commands.\n")
        );
        assert!(terminal.err.borrow().contains("Forgotten\n"));
        assert!(chat.session.messages.is_empty());

        let leaving = Recorded::default();
        leaving.typed.borrow_mut().extend(["/exit\n".to_string()]);
        let mut chat = self::chat(program, &leaving, &calls, false, false, dir.path());
        assert_eq!(run_loop(&mut chat), 0);
    }

    #[test]
    fn the_choice_of_the_assistant_and_the_consent_are_asked_once() {
        let context = ProbeContext::new("kubescope.gabi", &[]);
        let settings = GabiSettings::new(kubescope_sdk::context::Context::settings(&context));
        let found = assistant("fake");
        let terminal = Recorded::default();
        // not on a terminal: it cannot ask
        assert_eq!(
            consent(&terminal, &settings, &found, &|_| true).unwrap_err(),
            "Run `kubescope-next chat` once on a terminal to agree to what the assistant sends"
        );
        let terminal = Recorded {
            interactive: true,
            ..Recorded::default()
        };
        assert_eq!(
            consent(&terminal, &settings, &found, &|_| false).unwrap_err(),
            "The assistant was not allowed"
        );
        assert!(
            terminal
                .err
                .borrow()
                .starts_with("What you type, and what the assistant reads")
        );
        assert!(
            terminal
                .err
                .borrow()
                .contains("sent to Fake, the program of this computer")
        );
        assert!(consent(&terminal, &settings, &found, &|_| true).is_ok());
        assert!(settings.assistant_consent());
        // already agreed: nothing is asked
        assert!(consent(&Recorded::default(), &settings, &found, &|_| false).is_ok());
    }

    #[test]
    fn the_command_needs_a_terminal_and_reads_its_arguments() {
        let context = ProbeContext::new("kubescope.gabi", &[]);
        let terminal = Recorded::default();
        assert_eq!(main_on(&context, &terminal, &[]), 1);
        assert_eq!(
            *terminal.err.borrow(),
            "This command runs in the terminal\n"
        );

        let terminal = Recorded::default();
        assert_eq!(
            main_on(
                &context,
                &terminal,
                &["--assistant".into(), "nobody".into()]
            ),
            2
        );
        assert!(terminal.err.borrow().contains("invalid value 'nobody'"));

        let terminal = Recorded::default();
        assert_eq!(main_on(&context, &terminal, &["--help".into()]), 0);
        assert!(
            terminal
                .out
                .borrow()
                .contains("Talk to Gabi about a cluster.")
        );
    }

    #[test]
    fn the_extension_adds_its_commands_to_the_command_line() {
        let probe = Arc::new(ProbeContext::new("kubescope.gabi", &["cli"]));
        let context: Arc<dyn Context> = probe.clone();
        crate::extension::activate(context).unwrap();
        assert_eq!(probe.cli_commands(), ["assistant", "chat"]);
        // the probe has no terminal: the command says so and fails
        assert_eq!(probe.run_cli("chat", &[]), Some(1));
        let _ = json!(null);
    }
}
