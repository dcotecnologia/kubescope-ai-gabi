//! Run the coding assistant of the person's own system and stream its answer.
//!
//! The app asks one question and shows the answer as it comes. It holds no key and
//! never sees the sign-in: the program uses the login the person already has. These
//! are coding agents, so each one is started in its read-only mode, with no saved
//! session and from an empty folder, which leaves it unable to change a file or run
//! a command on the machine. What differs from one program to another, its options
//! and the shape of its output, is an [`Assistant`] of its own.

use std::collections::{BTreeMap, VecDeque};
use std::io::{BufRead, BufReader, Write};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::process::{Child as Process, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use kubescope_sdk::programs::find_program;
use kubescope_sdk::redact::first_line;

use crate::attachments::Attachment;
use crate::usage::Usage;

pub const NAME: &str = "Gabi";
pub const COMPANY: &str = "DCO";
pub const SYSTEM_PROMPT: &str = concat!(
    "You are Gabi, an AI assistant of DCO, the makers of KubeScope, ",
    "expert in Clouds infra, Kubernetes and KubeScope. In the languages that mark ",
    "gender, speak of yourself in the feminine. Say you are an AI if asked, and ",
    "give your name ",
    "when greeted or asked who you are. If asked what powers you, say you use the ",
    "assistant program on the person's computer, nothing else. You get what they ",
    "selected in the client, Secret values hidden: explain it, find what is wrong, ",
    "suggest what to check or change. You run nothing: give commands and YAML to ",
    "review. Say so when unsure."
);

/// The assistant could not answer; the message says why.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct AssistantError(pub String);

fn fail<T>(message: impl Into<String>) -> Result<T, AssistantError> {
    Err(AssistantError(message.into()))
}

fn io(error: &std::io::Error) -> AssistantError {
    let text = error.to_string();
    AssistantError(text.split(" (os error").next().unwrap_or(&text).to_string())
}

/// What the person chose, by the key of the assistant: where its program is when the
/// system does not find it, and the model and the effort it answers with.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Overrides {
    pub programs: BTreeMap<String, String>,
    pub models: BTreeMap<String, String>,
    pub efforts: BTreeMap<String, String>,
}

/// A program that stays running through a conversation, so that it keeps the
/// conversation itself (in memory, never on disk) and what is already said is not
/// sent again with every question.
pub trait Live: Send {
    fn alive(&mut self) -> bool;

    /// Send a message and give the answer in pieces to `on_text`, which can stop it.
    fn ask(
        &mut self,
        text: &str,
        images: &[Attachment],
        on_usage: &mut dyn FnMut(Usage),
        on_text: &mut dyn FnMut(&str) -> ControlFlow<()>,
    ) -> Result<(), AssistantError>;

    /// Stop the program.
    fn close(&mut self);
}

/// The options of the program for a read-only answer, from the model and the
/// instructions it follows.
pub type Options = fn(Option<&str>, &str) -> Vec<String>;
/// The text a line of its output adds, and the error it reports.
pub type ParseLine = fn(&str) -> (String, String);
/// The message to write to a program that takes images in it.
pub type ImagePayload = fn(&str, &[Attachment]) -> String;
/// The options for the image files of a question.
pub type ImageFiles = fn(&[String]) -> Vec<String>;
/// Starts a conversation: from what the person chose, the model and the instructions.
pub type OpenLive = fn(&Overrides, Option<&str>, &str) -> Result<Box<dyn Live>, AssistantError>;

#[derive(Clone)]
pub struct Assistant {
    /// What the settings keep.
    pub key: &'static str,
    /// What the person reads.
    pub name: &'static str,
    pub program: &'static str,
    pub options: Options,
    pub parse_line: ParseLine,
    /// For a program that takes images: its options for a question that comes with
    /// them, and the message to write to it, with the images in it.
    pub image_options: Option<Options>,
    pub image_payload: Option<ImagePayload>,
    /// Where its installation is explained, for a language code such as "pt".
    pub guide: Option<fn(&str) -> String>,
    /// A program with no option for its instructions gets them before the question.
    pub compose: Option<fn(&str, &str) -> String>,
    /// A program that reads images from files: its options for the files.
    pub image_files: Option<ImageFiles>,
    /// The models it can suggest, how much it can think, and the options that set it.
    pub models: Vec<String>,
    pub efforts: &'static [&'static str],
    pub effort_options: Option<fn(&str) -> Vec<String>>,
    /// The model and the effort the program uses when it is told none, from its own
    /// configuration; empty when it does not say.
    pub defaults: Option<fn() -> (String, String)>,
    /// For a program that can keep a conversation; `None` sends the whole
    /// conversation with every question.
    pub open_live: Option<OpenLive>,
    /// The tokens an answer used, from a line of its output; `None` for any other line.
    pub parse_usage: Option<fn(&str) -> Option<Usage>>,
}

impl Assistant {
    pub fn takes_images(&self) -> bool {
        (self.image_options.is_some() && self.image_payload.is_some()) || self.image_files.is_some()
    }
}

fn expand_user(path: &str) -> PathBuf {
    match path.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with(['/', '\\']) => {
            let home = std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .unwrap_or_default();
            PathBuf::from(home).join(rest.trim_start_matches(['/', '\\']))
        }
        _ => PathBuf::from(path),
    }
}

/// The program to run: the path the person gave, or the name on the path.
pub fn program_of(assistant: &Assistant, overrides: &Overrides) -> String {
    match overrides.programs.get(assistant.key) {
        Some(custom) => expand_user(custom).display().to_string(),
        None => assistant.program.to_string(),
    }
}

/// Whether a path is a file that can be run on this computer.
pub fn is_runnable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

/// Whether the system has the program.
pub fn is_available(assistant: &Assistant, overrides: &Overrides) -> bool {
    let program = program_of(assistant, overrides);
    if overrides.programs.contains_key(assistant.key) {
        return is_runnable(Path::new(&program));
    }
    find_program(&program).is_some()
}

/// The program and the options that keep it from acting on the machine.
pub fn command(
    assistant: &Assistant,
    overrides: &Overrides,
    model: Option<&str>,
    system: &str,
    with_images: bool,
) -> Vec<String> {
    let options = if with_images {
        assistant.image_options
    } else {
        Some(assistant.options)
    };
    let options = options.unwrap_or(assistant.options);
    let mut program = program_of(assistant, overrides);
    if cfg!(windows) {
        // CreateProcess adds only ".exe" to a name, so a ".cmd" must be given whole
        program = find_program(&program).map_or(program, |found| found.display().to_string());
    }
    let model = model
        .map(str::to_string)
        .or_else(|| overrides.models.get(assistant.key).cloned());
    let mut arguments = vec![program];
    arguments.extend(options(model.as_deref(), system));
    if let (Some(effort), Some(effort_options)) = (
        overrides.efforts.get(assistant.key),
        assistant.effort_options,
    ) {
        arguments.extend(effort_options(effort));
    }
    arguments
}

/// The program running for a conversation, or `None` for one that answers a
/// question at a time.
pub fn start_live(
    assistant: &Assistant,
    overrides: &Overrides,
    model: Option<&str>,
    system: &str,
) -> Result<Option<Box<dyn Live>>, AssistantError> {
    match assistant.open_live {
        Some(open) => open(overrides, model, system).map(Some),
        None => Ok(None),
    }
}

fn spawn(arguments: &[String]) -> Result<Process, AssistantError> {
    let mut process = Command::new(&arguments[0]);
    process
        .args(&arguments[1..])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // no project files for it to read
        .current_dir(std::env::temp_dir());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // no console window flashing up from the program
        process.creation_flags(0x0800_0000);
    }
    process.spawn().map_err(|e| io(&e))
}

/// The last lines a program said on its error output, read as they come so that it
/// never blocks on a full pipe.
struct Errors {
    lines: Arc<Mutex<VecDeque<String>>>,
    reader: Option<JoinHandle<()>>,
}

impl Errors {
    fn drain(stream: impl std::io::Read + Send + 'static) -> Self {
        let lines = Arc::new(Mutex::new(VecDeque::new()));
        let kept = Arc::clone(&lines);
        let reader = std::thread::spawn(move || {
            for line in BufReader::new(stream).lines().map_while(Result::ok) {
                let mut kept = kept
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if kept.len() == 20 {
                    kept.pop_front();
                }
                kept.push_back(format!("{line}\n"));
            }
        });
        Self {
            lines,
            reader: Some(reader),
        }
    }

    /// Why it stopped, from the first line of its error output.
    fn reason(&mut self) -> String {
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        let lines = self
            .lines
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        first_line(&lines.iter().map(String::as_str).collect::<String>())
    }
}

/// A program started for a conversation: its standard input and output, and the
/// last lines of what it said on its error output.
pub struct Child {
    process: Process,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    errors: Errors,
}

impl Child {
    pub fn start(arguments: &[String]) -> Result<Self, AssistantError> {
        let mut process = spawn(arguments)?;
        let (Some(stdin), Some(stdout), Some(stderr)) = (
            process.stdin.take(),
            process.stdout.take(),
            process.stderr.take(),
        ) else {
            return fail("The program has no pipes");
        };
        Ok(Self {
            process,
            stdin: Some(stdin),
            stdout: BufReader::new(stdout),
            errors: Errors::drain(stderr),
        })
    }

    pub fn alive(&mut self) -> bool {
        self.process.try_wait().ok().flatten().is_none()
    }

    pub fn write(&mut self, text: &str) -> Result<(), AssistantError> {
        let Some(stdin) = self.stdin.as_mut() else {
            return fail("The input of the program is closed");
        };
        stdin
            .write_all(text.as_bytes())
            .and_then(|()| stdin.flush())
            .map_err(|e| io(&e))
    }

    /// Close its input, which tells it the question is over.
    pub fn finish_input(&mut self) {
        self.stdin.take();
    }

    /// Wait for it to end; whether it ended well.
    pub fn wait(&mut self) -> bool {
        self.process.wait().is_ok_and(|status| status.success())
    }

    /// The next line it said, `None` at the end.
    pub fn read_line(&mut self) -> Option<String> {
        let mut line = String::new();
        match self.stdout.read_line(&mut line) {
            Ok(0) | Err(_) => None,
            Ok(_) => Some(line),
        }
    }

    pub fn reason(&mut self) -> String {
        self.errors.reason()
    }

    pub fn close(&mut self) {
        if self.alive() {
            let _ = self.process.kill();
        }
        let _ = self.process.wait();
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        self.close();
    }
}

/// What is asked: the question, the model and the instructions, and the images that
/// came with it.
pub struct Question<'a> {
    pub prompt: &'a str,
    pub model: Option<&'a str>,
    pub system: &'a str,
    pub images: &'a [Attachment],
}

/// Send the question and give the answer in pieces to `on_text`; `on_usage` is told
/// the tokens it used, when the program says. `on_text` can stop the answer, which
/// stops the program.
pub fn ask(
    assistant: &Assistant,
    overrides: &Overrides,
    question: &Question<'_>,
    on_usage: &mut dyn FnMut(Usage),
    on_text: &mut dyn FnMut(&str) -> ControlFlow<()>,
) -> Result<(), AssistantError> {
    let Question {
        prompt,
        model,
        system,
        images,
    } = *question;
    if !images.is_empty() && !assistant.takes_images() {
        return fail(format!("{} does not take images", assistant.name));
    }
    let folder = if !images.is_empty() && assistant.image_files.is_some() {
        Some(tempfile::tempdir().map_err(|e| io(&e))?)
    } else {
        None
    };
    let mut arguments = command(
        assistant,
        overrides,
        model,
        system,
        !images.is_empty() && folder.is_none(),
    );
    if let (Some(folder), Some(image_files)) = (&folder, assistant.image_files) {
        let mut paths = Vec::new();
        for (number, image) in images.iter().enumerate() {
            let suffix = Path::new(&image.name)
                .extension()
                .map(|e| format!(".{}", e.to_string_lossy()))
                .unwrap_or_default();
            let path = folder.path().join(format!("image-{}{suffix}", number + 1));
            std::fs::write(&path, &image.data).map_err(|e| io(&e))?;
            paths.push(path.display().to_string());
        }
        arguments.extend(image_files(&paths));
    }
    let mut child = Child::start(&arguments)?;
    let text = match (assistant.image_payload, assistant.compose) {
        (Some(payload), _) if !images.is_empty() && folder.is_none() => payload(prompt, images),
        (_, Some(compose)) => compose(system, prompt),
        _ => prompt.to_string(),
    };
    child.write(&text)?;
    child.finish_input();
    while let Some(line) = child.read_line() {
        if let (Some(on), Some(parse)) = (Some(&mut *on_usage), assistant.parse_usage)
            && let Some(used) = parse(&line)
        {
            on(used);
        }
        let (piece, error) = (assistant.parse_line)(&line);
        if !error.is_empty() {
            return fail(error);
        }
        if !piece.is_empty() && on_text(&piece).is_break() {
            child.close();
            return Ok(());
        }
    }
    if !child.wait() {
        let reason = child.reason();
        return fail(if reason.is_empty() {
            "The assistant stopped without an answer".to_string()
        } else {
            reason
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::claude;

    fn plain(_model: Option<&str>, _system: &str) -> Vec<String> {
        Vec::new()
    }

    fn lines(line: &str) -> (String, String) {
        match line.trim() {
            text if text.starts_with("ERR ") => (String::new(), text[4..].to_string()),
            text => (text.to_string(), String::new()),
        }
    }

    fn fake(program: &'static str) -> Assistant {
        Assistant {
            key: "fake",
            name: "Fake",
            program,
            options: plain,
            parse_line: lines,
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

    #[cfg(unix)]
    fn script(dir: &Path, body: &str) -> String {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("fake");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path.display().to_string()
    }

    fn run(
        assistant: &Assistant,
        prompt: &str,
        stop_after: usize,
    ) -> (Result<(), AssistantError>, Vec<String>) {
        let mut pieces = Vec::new();
        let question = Question {
            prompt,
            model: None,
            system: "S",
            images: &[],
        };
        let result = ask(
            assistant,
            &Overrides::default(),
            &question,
            &mut |_| {},
            &mut |piece| {
                pieces.push(piece.to_string());
                if stop_after != 0 && pieces.len() >= stop_after {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            },
        );
        (result, pieces)
    }

    #[cfg(unix)]
    #[test]
    fn the_question_goes_in_and_the_answer_comes_in_pieces() {
        let dir = tempfile::tempdir().unwrap();
        let program: &'static str =
            Box::leak(script(dir.path(), "read q; echo \"one: $q\"; echo two").into_boxed_str());
        let (result, pieces) = run(&fake(program), "why", 0);
        assert_eq!(result, Ok(()));
        assert_eq!(pieces, ["one: why", "two"]);
    }

    #[cfg(unix)]
    #[test]
    fn what_the_program_reports_is_an_error_and_a_failure_says_its_first_line() {
        let dir = tempfile::tempdir().unwrap();
        let program: &'static str = Box::leak(
            script(dir.path(), "echo hi; echo 'ERR it broke'; echo later").into_boxed_str(),
        );
        let (result, pieces) = run(&fake(program), "q", 0);
        assert_eq!(
            (result, pieces),
            (
                Err(AssistantError("it broke".into())),
                vec!["hi".to_string()]
            )
        );
        let program: &'static str = Box::leak(
            script(dir.path(), "echo '' >&2; echo 'not signed in' >&2; exit 3").into_boxed_str(),
        );
        assert_eq!(
            run(&fake(program), "q", 0).0,
            Err(AssistantError("not signed in".into()))
        );
        let program: &'static str = Box::leak(script(dir.path(), "exit 1").into_boxed_str());
        assert_eq!(
            run(&fake(program), "q", 0).0,
            Err(AssistantError(
                "The assistant stopped without an answer".into()
            ))
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_answer_can_be_stopped_and_it_stops_the_program() {
        let dir = tempfile::tempdir().unwrap();
        let program: &'static str =
            Box::leak(script(dir.path(), "echo a; echo b; sleep 30").into_boxed_str());
        let started = std::time::Instant::now();
        let (result, pieces) = run(&fake(program), "q", 1);
        assert_eq!((result, pieces), (Ok(()), vec!["a".to_string()]));
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn a_program_that_is_not_there_is_an_error_and_images_need_a_program_that_takes_them() {
        let (result, _) = run(&fake("/nonexistent/program"), "q", 0);
        assert_eq!(
            result,
            Err(AssistantError("No such file or directory".into()))
        );
        let image = Attachment {
            name: "a.png".into(),
            kind: crate::attachments::Kind::Image,
            data: vec![1],
            media_type: "image/png".into(),
        };
        let question = Question {
            prompt: "q",
            model: None,
            system: "S",
            images: std::slice::from_ref(&image),
        };
        let result = ask(
            &fake("x"),
            &Overrides::default(),
            &question,
            &mut |_| {},
            &mut |_| ControlFlow::Continue(()),
        );
        assert_eq!(
            result,
            Err(AssistantError("Fake does not take images".into()))
        );
    }

    #[test]
    fn the_command_follows_what_the_person_chose() {
        let assistant = claude::assistant();
        let none = Overrides::default();
        let plain = command(&assistant, &none, None, SYSTEM_PROMPT, false);
        assert_eq!(&plain[..2], ["claude", "-p"]);
        assert!(!plain.contains(&"--model".to_string()));
        assert_eq!(
            command(&assistant, &none, Some("opus"), "S", false)[plain.len() - 1 + 1..],
            ["--model", "opus"]
        );
        let chosen = Overrides {
            programs: BTreeMap::from([("claude".to_string(), "/opt/claude".to_string())]),
            models: BTreeMap::from([("claude".to_string(), "haiku".to_string())]),
            efforts: BTreeMap::from([("claude".to_string(), "high".to_string())]),
        };
        let arguments = command(&assistant, &chosen, None, "S", true);
        assert_eq!(arguments[0], "/opt/claude");
        assert_eq!(arguments[arguments.len() - 2..], ["--effort", "high"]);
        assert!(arguments.windows(2).any(|w| w == ["--model", "haiku"]));
        assert!(
            arguments
                .windows(2)
                .any(|w| w == ["--input-format", "stream-json"])
        );
        assert!(!is_available(&assistant, &chosen));
    }

    #[test]
    fn a_program_the_person_names_must_be_runnable_and_a_home_folder_is_expanded() {
        let assistant = claude::assistant();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("claude");
        std::fs::write(&file, "x").unwrap();
        let chosen = Overrides {
            programs: BTreeMap::from([("claude".to_string(), file.display().to_string())]),
            ..Overrides::default()
        };
        #[cfg(unix)]
        assert!(!is_available(&assistant, &chosen));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
            assert!(is_available(&assistant, &chosen));
        }
        let home = Overrides {
            programs: BTreeMap::from([("claude".to_string(), "~/bin/claude".to_string())]),
            ..Overrides::default()
        };
        assert!(!program_of(&assistant, &home).starts_with('~'));
    }
}
