//! Gabi's chat panel: the app draws it, and each message the person sends comes here as
//! text and goes back as the answer.
//!
//! It is the same conversation as the one of the terminal (`cli::Chat`), whose output is
//! kept as text instead of being printed. The conversation lasts as long as the panel.
//! What the assistant asks to read from the cluster is read; a change to the cluster is
//! not made from the panel yet, since the panel has no way to ask the person first.

use std::sync::{Arc, Mutex, PoisonError};

use kubescope_sdk::context::Context;
use kubescope_sdk::ui::ChatPanel;

use crate::cli::{Chat, Hands, Terminal};
use crate::executor;
use crate::history::History;
use crate::knowledge::system_prompt;
use crate::session::ChatSession;
use crate::settings::GabiSettings;
use crate::{assistants, installed, overrides};

/// A terminal that keeps what is written to it.
#[derive(Default)]
struct Recording {
    text: Mutex<String>,
}

impl Terminal for Recording {
    fn out(&self, text: &str) {
        self.text
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push_str(text);
    }

    fn err(&self, text: &str) {
        self.out(text);
    }

    fn color_out(&self) -> bool {
        false
    }

    fn color_err(&self) -> bool {
        false
    }

    fn interactive(&self) -> bool {
        false
    }

    fn read_line(&self, _prompt: &str) -> Option<String> {
        None
    }
}

/// What a message of the person gets back.
fn answer(
    context: &dyn Context,
    session: &Mutex<Option<(String, ChatSession)>>,
    question: &str,
) -> Result<String, String> {
    let settings = GabiSettings::new(context.settings());
    if !settings.assistant_enabled() {
        return Err("The assistant is off; turn it on in Settings".into());
    }
    if !settings.assistant_consent() {
        return Err(
            "Allow the assistant once first: run `kubescope-next chat` in the terminal and \
             answer yes"
                .into(),
        );
    }
    let name = context
        .current_context()
        .ok_or_else(|| "Choose a cluster context first".to_string())?;
    let chosen = overrides(&settings);
    let mut held = session.lock().unwrap_or_else(PoisonError::into_inner);
    // another context is another conversation
    let kept = held.take().filter(|(was, _)| *was == name);
    let session = match kept {
        Some((_, session)) => session,
        None => {
            let found = installed(&chosen);
            let key = settings.assistant();
            let one = found
                .into_iter()
                .find(|one| one.key == key)
                .or_else(|| installed(&chosen).into_iter().next())
                .ok_or_else(|| {
                    let names: Vec<&str> = assistants().iter().map(|one| one.name).collect();
                    format!(
                        "The assistant needs {} installed and signed in",
                        names.join(" or ")
                    )
                })?;
            let mut made = ChatSession::new(one, chosen);
            let app = context.app();
            let languages = app.language_names();
            let languages: Vec<&str> = languages.iter().map(String::as_str).collect();
            made.system = system_prompt(&app.language_name(), app.write_mode(), &languages);
            made
        }
    };
    let cluster = context.cluster().map_err(|failure| failure.to_string())?;
    let terminal = Recording::default();
    let hands = Hands {
        read: Box::new(|request, name| {
            executor::fetch(cluster, request, name).map_err(|failure| failure.to_string())
        }),
        write: Box::new(|_, _| Err("Changes are made from the terminal for now".to_string())),
        confirm: Box::new(|_| false),
    };
    let history = History::new(&context.data_directory().join("history.json"));
    let mut chat = Chat::new(
        session,
        &name,
        context.app().write_mode(),
        history,
        &terminal,
        hands,
    );
    chat.ask(question);
    let back = std::mem::replace(
        &mut chat.session,
        ChatSession::new(
            assistants()
                .into_iter()
                .next()
                .expect("an assistant exists"),
            overrides(&settings),
        ),
    );
    *held = Some((name, back));
    let text = terminal
        .text
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .trim()
        .to_string();
    Ok(text)
}

/// The panel of the chat of Gabi.
pub fn chat_panel(context: Arc<dyn Context>) -> ChatPanel {
    let session = Arc::new(Mutex::new(None));
    ChatPanel {
        title: "Gabi".to_string(),
        ask: Arc::new(move |question| answer(&*context, &session, question)),
    }
}
