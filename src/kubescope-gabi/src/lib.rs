//! Gabi, the AI assistant of Kubescope Next, ported from the Python `kubescope.gabi`.
//!
//! An extension: the app loads this library and calls `activate` with its context.
//! She asks the coding assistant that is already on the computer (Claude Code or
//! Codex) about the cluster the person looks at.

pub mod actions;
pub mod attachments;
pub mod claude;
pub mod codex;
pub mod dispatch;
pub mod history;
pub mod knowledge;
pub mod runner;
pub mod settings;
pub mod usage;

use serde_json::Value;

/// A document as Python's `json.dumps` writes it: ASCII only, with a space after `,`
/// and `:`.
pub(crate) fn python_json(value: &Value) -> String {
    fn write(value: &Value, out: &mut String) {
        match value {
            Value::String(text) => {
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
            Value::Array(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    write(item, out);
                }
                out.push(']');
            }
            Value::Object(map) => {
                out.push('{');
                for (i, (key, item)) in map.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    write(&Value::String(key.clone()), out);
                    out.push_str(": ");
                    write(item, out);
                }
                out.push('}');
            }
            other => out.push_str(&other.to_string()),
        }
    }
    let mut out = String::new();
    write(value, &mut out);
    out
}
