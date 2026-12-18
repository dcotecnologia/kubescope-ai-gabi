//! Gabi, the AI assistant of Kubescope Next, ported from the Python `kubescope.gabi`.
//!
//! An extension: the app loads this library and calls `activate` with its context.
//! She asks the coding assistant that is already on the computer (Claude Code or
//! Codex) about the cluster the person looks at.

pub mod actions;
pub mod attachments;
pub mod claude;
pub mod cli;
pub mod codex;
pub mod dispatch;
pub mod executor;
pub mod extension;
pub mod history;
pub mod knowledge;
pub mod panel;
pub mod runner;
pub mod session;
pub mod settings;
pub mod usage;

use runner::{Assistant, Overrides};
use serde_json::Value;

/// Every assistant Gabi can ask, Claude Code first.
pub fn assistants() -> Vec<Assistant> {
    vec![claude::assistant(), codex::assistant()]
}

/// The assistants whose program the system has.
pub fn installed(overrides: &Overrides) -> Vec<Assistant> {
    assistants()
        .into_iter()
        .filter(|assistant| runner::is_available(assistant, overrides))
        .collect()
}

/// The program, the model and the effort of each assistant: the ones in the settings,
/// or else the ones its program is set to use.
pub fn overrides(settings: &settings::GabiSettings<'_>) -> Overrides {
    let mut chosen = Overrides {
        programs: settings.assistant_programs(),
        ..Overrides::default()
    };
    let (models, efforts) = (settings.assistant_models(), settings.assistant_efforts());
    for one in assistants() {
        let (model, effort) = one
            .defaults
            .map_or_else(Default::default, |defaults| defaults());
        let model = models.get(one.key).cloned().unwrap_or(model);
        let effort = efforts.get(one.key).cloned().unwrap_or(effort);
        if !model.is_empty() {
            chosen.models.insert(one.key.to_string(), model);
        }
        if !effort.is_empty() {
            chosen.efforts.insert(one.key.to_string(), effort);
        }
    }
    chosen
}

/// A document as Python's `json.dumps` writes it: ASCII only, with a space after `,`
/// and `:`.
pub(crate) fn python_json(value: &Value) -> String {
    let mut out = String::new();
    write_json(value, None, 0, &mut out);
    out
}

/// A document as `json.dumps(value, indent=2)` writes it.
pub(crate) fn python_json_indented(value: &Value) -> String {
    let mut out = String::new();
    write_json(value, Some(2), 0, &mut out);
    out
}

fn write_string(text: &str, out: &mut String) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 || (c as u32) > 0x7e => {
                let mut units = [0u16; 2];
                for unit in c.encode_utf16(&mut units) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Where an item of a container starts: after a newline and the indent when there is
/// one, else after `, ` (not for the first).
fn start_item(first: bool, indent: Option<usize>, depth: usize, out: &mut String) {
    match indent {
        Some(width) => {
            if !first {
                out.push(',');
            }
            out.push('\n');
            out.push_str(&" ".repeat(width * (depth + 1)));
        }
        None if !first => out.push_str(", "),
        None => {}
    }
}

fn write_json(value: &Value, indent: Option<usize>, depth: usize, out: &mut String) {
    match value {
        Value::String(text) => write_string(text, out),
        Value::Array(items) if !items.is_empty() => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                start_item(i == 0, indent, depth, out);
                write_json(item, indent, depth + 1, out);
            }
            if let Some(width) = indent {
                out.push('\n');
                out.push_str(&" ".repeat(width * depth));
            }
            out.push(']');
        }
        Value::Object(map) if !map.is_empty() => {
            out.push('{');
            for (i, (key, item)) in map.iter().enumerate() {
                start_item(i == 0, indent, depth, out);
                write_string(key, out);
                out.push_str(": ");
                write_json(item, indent, depth + 1, out);
            }
            if let Some(width) = indent {
                out.push('\n');
                out.push_str(&" ".repeat(width * depth));
            }
            out.push('}');
        }
        Value::Array(_) => out.push_str("[]"),
        Value::Object(_) => out.push_str("{}"),
        other => out.push_str(&other.to_string()),
    }
}
