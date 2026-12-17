//! The `claude` program, as an assistant.

use std::ops::ControlFlow;
use std::path::PathBuf;

use serde_json::{Map, Value, json};

use crate::attachments::Attachment;
use crate::runner::{Assistant, AssistantError, Child, Live, Overrides, command};
use crate::usage::{Usage, count};

/// No tools, so it cannot read a file or run a command, and no saved session.
///
/// Nothing of the person's own Claude Code is sent along either: not the MCP servers,
/// nor the skills and commands, nor the settings of the user (their instructions and
/// memory), which would be sent with every question and cost tokens that have nothing
/// to do with the cluster.
pub fn options(model: Option<&str>, system: &str) -> Vec<String> {
    let mut arguments: Vec<String> = [
        "-p",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        "--tools",
        "",
        "--no-session-persistence",
        "--strict-mcp-config",
        "--disable-slash-commands",
        "--setting-sources",
        "",
        "--system-prompt",
    ]
    .iter()
    .map(ToString::to_string)
    .collect();
    arguments.push(system.to_string());
    if let Some(model) = model.filter(|m| !m.is_empty()) {
        arguments.extend(["--model".to_string(), model.to_string()]);
    }
    arguments
}

/// The same, reading the question as a message, which can hold images.
pub fn image_options(model: Option<&str>, system: &str) -> Vec<String> {
    let mut arguments = options(model, system);
    arguments.extend(["--input-format".to_string(), "stream-json".to_string()]);
    arguments
}

/// The question and its images as the one message the program reads.
pub fn image_payload(prompt: &str, images: &[Attachment]) -> String {
    let mut content: Vec<Value> = images
        .iter()
        .map(|image| {
            json!({"type": "image", "source": {"type": "base64", "media_type": image.media_type, "data": image.base64()}})
        })
        .collect();
    content.push(json!({"type": "text", "text": prompt}));
    let message = json!({"type": "user", "message": {"role": "user", "content": content}});
    // a line of JSON, as Python writes it: ASCII only, with a space after , and :
    format!("{}\n", crate::python_json(&message))
}

fn dict(value: Option<&Value>) -> Map<String, Value> {
    match value {
        Some(Value::Object(map)) => map.clone(),
        _ => Map::new(),
    }
}

fn event(line: &str) -> Map<String, Value> {
    match serde_json::from_str::<Value>(line) {
        Ok(Value::Object(map)) => map,
        _ => Map::new(),
    }
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

/// `str()` of a document the program sent as its error.
fn shown(value: &Value) -> String {
    value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_string)
}

/// The text a line of its output adds, and the error it reports.
pub fn parse_line(line: &str) -> (String, String) {
    let event = event(line);
    if event.get("type").and_then(Value::as_str) == Some("result") && truthy(event.get("is_error"))
    {
        let result = event.get("result").filter(|r| truthy(Some(r)));
        return (
            String::new(),
            result.map_or_else(|| "The assistant failed".to_string(), shown),
        );
    }
    let delta = dict(dict(event.get("event")).get("delta"));
    match delta.get("text").and_then(Value::as_str) {
        Some(text) => (text.to_string(), String::new()),
        None => (String::new(), String::new()),
    }
}

/// The tokens of an answer, which the final line of its output reports.
pub fn parse_usage(line: &str) -> Option<Usage> {
    let event = event(line);
    if event.get("type").and_then(Value::as_str) != Some("result") {
        return None;
    }
    let used = dict(event.get("usage"));
    let cost = match event.get("total_cost_usd") {
        Some(Value::Number(n)) => n.as_f64(),
        // a Python bool is a number
        Some(Value::Bool(b)) => Some(f64::from(u8::from(*b))),
        _ => None,
    };
    // by how long the cache is kept
    let written = dict(used.get("cache_creation"));
    let ttl = if count(written.get("ephemeral_1h_input_tokens")) != 0 {
        3600
    } else if count(written.get("ephemeral_5m_input_tokens")) != 0 {
        300
    } else {
        0
    };
    Some(Usage {
        input_tokens: count(used.get("input_tokens")),
        output_tokens: count(used.get("output_tokens")),
        cache_read: count(used.get("cache_read_input_tokens")),
        cache_write: count(used.get("cache_creation_input_tokens")),
        cost,
        cache_ttl: ttl,
    })
}

fn is_result(line: &str) -> bool {
    event(line).get("type").and_then(Value::as_str) == Some("result")
}

/// One `claude` program kept running for a conversation: the messages go in one by
/// one, and it keeps what was said in memory (it is told to save no session), so each
/// question sends only what is new.
pub struct ClaudeLive {
    child: Child,
}

impl Live for ClaudeLive {
    fn alive(&mut self) -> bool {
        self.child.alive()
    }

    fn ask(
        &mut self,
        text: &str,
        images: &[Attachment],
        on_usage: &mut dyn FnMut(Usage),
        on_text: &mut dyn FnMut(&str) -> ControlFlow<()>,
    ) -> Result<(), AssistantError> {
        self.child.write(&image_payload(text, images))?;
        while let Some(line) = self.child.read_line() {
            let (piece, error) = parse_line(&line);
            if !error.is_empty() {
                return Err(AssistantError(error));
            }
            if !piece.is_empty() && on_text(&piece).is_break() {
                return Ok(());
            }
            if let Some(used) = parse_usage(&line) {
                on_usage(used);
            }
            if is_result(&line) {
                // the answer is over, the program waits
                return Ok(());
            }
        }
        let reason = self.child.reason();
        Err(AssistantError(if reason.is_empty() {
            "The assistant stopped without an answer".into()
        } else {
            reason
        }))
    }

    fn close(&mut self) {
        self.child.close();
    }
}

/// Start `claude` for a conversation, with the same options as for a question, which
/// take messages one by one.
pub fn open_live(
    overrides: &Overrides,
    model: Option<&str>,
    system: &str,
) -> Result<Box<dyn Live>, AssistantError> {
    let arguments = command(&assistant(), overrides, model, system, true);
    Ok(Box::new(ClaudeLive {
        child: Child::start(&arguments)?,
    }))
}

/// The model and the effort in the settings of Claude Code.
pub fn defaults() -> (String, String) {
    let folder = std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(|h| PathBuf::from(h).join(".claude"))
        });
    let Some(text) = folder.and_then(|f| std::fs::read_to_string(f.join("settings.json")).ok())
    else {
        return (String::new(), String::new());
    };
    let data = event(&text);
    let text_of = |key: &str| {
        data.get(key)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    (text_of("model"), text_of("effortLevel"))
}

/// The quickstart of Claude Code, in Portuguese or English.
pub fn guide(language: &str) -> String {
    format!(
        "https://code.claude.com/docs/{}/quickstart",
        if language.starts_with("pt") {
            "pt"
        } else {
            "en"
        }
    )
}

fn effort_options(effort: &str) -> Vec<String> {
    vec!["--effort".to_string(), effort.to_string()]
}

pub fn assistant() -> Assistant {
    Assistant {
        key: "claude",
        name: "Claude Code",
        program: "claude",
        options,
        parse_line,
        image_options: Some(image_options),
        image_payload: Some(image_payload),
        guide: Some(guide),
        compose: None,
        image_files: None,
        models: ["fable", "opus", "sonnet", "haiku"]
            .iter()
            .map(ToString::to_string)
            .collect(),
        efforts: &["low", "medium", "high", "xhigh", "max"],
        effort_options: Some(effort_options),
        defaults: Some(defaults),
        open_live: Some(open_live),
        parse_usage: Some(parse_usage),
    }
}
