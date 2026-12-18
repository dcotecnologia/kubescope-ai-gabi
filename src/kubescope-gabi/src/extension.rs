//! Gabi as an extension: what she asks of the app and what she adds to it. Ported
//! from `kubescope.gabi.extension`.
//!
//! `activate` is what the app calls when it runs her. In the terminal she adds the
//! commands `chat` and `assistant`. What she reads and changes of a cluster, and
//! everything else of the app, comes through the context. The chat in the window, its
//! shortcut and her section of the Settings come with the window.

use std::sync::Arc;

use kubescope_sdk::context::Context;
use kubescope_sdk::contributions::Run;

use crate::cli;

/// What runs when the app activates Gabi (it calls the exported `activate`).
fn start(context: Arc<dyn Context>) -> Result<(), String> {
    let run: Run = {
        let context = context.clone();
        Arc::new(move |arguments| cli::main(&*context, arguments))
    };
    // the chat in the window: a failure here (a window without panels) leaves the terminal
    context
        .add_chat_panel(crate::panel::chat_panel(context.clone()))
        .ok();
    for name in ["chat", "assistant"] {
        context
            .add_cli_command(name, run.clone())
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

kubescope_sdk::export_extension!(activate, start);
