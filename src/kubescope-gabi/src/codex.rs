//! The `codex` program, as an assistant.

use std::path::PathBuf;

use serde_json::{Map, Value};

use crate::runner::Assistant;
use crate::usage::{Usage, count};

/// Everything of Codex that can act, off: it is asked to answer, not to work. With the
/// sandbox only read-only it could still read any file of the computer.
const OFF: [&str; 17] = [
    "shell_tool",
    "unified_exec",
    "view_image",
    "apps",
    "plugins",
    "remote_plugin",
    "hooks",
    "browser_use",
    "browser_use_external",
    "browser_use_full_cdp_access",
    "computer_use",
    "in_app_browser",
    "in_app_local_automation",
    "image_generation",
    "multi_agent",
    "skill_mcp_dependency_install",
    "sleep_tool",
];

/// No tools, no saved session, no user configuration (its servers and hooks), a
/// read-only sandbox and the temporary folder to work in.
pub fn options(model: Option<&str>, _system: &str) -> Vec<String> {
    let mut arguments: Vec<String> = [
        "exec",
        "--json",
        "--color",
        "never",
        "--sandbox",
        "read-only",
        "--ephemeral",
        "--skip-git-repo-check",
        "--ignore-user-config",
        "--ignore-rules",
        "-C",
    ]
    .iter()
    .map(ToString::to_string)
    .collect();
    arguments.push(std::env::temp_dir().display().to_string());
    arguments.extend(["-c".to_string(), "web_search=\"disabled\"".to_string()]);
    for feature in OFF {
        arguments.extend(["-c".to_string(), format!("features.{feature}=false")]);
    }
    if let Some(model) = model.filter(|m| !m.is_empty()) {
        arguments.extend(["-m".to_string(), model.to_string()]);
    }
    arguments
}

/// Codex has no option for the instructions, so they go before the conversation.
pub fn compose(system: &str, prompt: &str) -> String {
    format!("[Instructions]\n{system}\n\n[Conversation]\n{prompt}")
}

/// It reads images from files.
pub fn image_files(paths: &[String]) -> Vec<String> {
    paths
        .iter()
        .flat_map(|path| ["--image".to_string(), path.clone()])
        .collect()
}

fn event(line: &str) -> Map<String, Value> {
    match serde_json::from_str::<Value>(line) {
        Ok(Value::Object(map)) => map,
        _ => Map::new(),
    }
}

fn dict(value: Option<&Value>) -> Map<String, Value> {
    match value {
        Some(Value::Object(map)) => map.clone(),
        _ => Map::new(),
    }
}

/// The text a line of its output adds, and the error it reports. Its answer comes
/// whole, not word by word, as a message of the agent.
pub fn parse_line(line: &str) -> (String, String) {
    let event = event(line);
    let kind = event.get("type").and_then(Value::as_str);
    if kind == Some("turn.failed") {
        let message = dict(event.get("error"))
            .get("message")
            .and_then(Value::as_str)
            .filter(|m| !m.is_empty())
            .map(str::to_string);
        return (
            String::new(),
            message.unwrap_or_else(|| "The assistant failed".into()),
        );
    }
    let item = dict(event.get("item"));
    if kind == Some("item.completed")
        && item.get("type").and_then(Value::as_str) == Some("agent_message")
    {
        return match item.get("text").and_then(Value::as_str) {
            Some(text) if !text.is_empty() => (format!("{text}\n\n"), String::new()),
            _ => (String::new(), String::new()),
        };
    }
    (String::new(), String::new())
}

/// The tokens of a turn, which it reports when it is done; what it read from the cache
/// is part of its input, so it is taken out of it.
pub fn parse_usage(line: &str) -> Option<Usage> {
    let event = event(line);
    if event.get("type").and_then(Value::as_str) != Some("turn.completed") {
        return None;
    }
    let used = dict(event.get("usage"));
    let cached = count(used.get("cached_input_tokens"));
    Some(Usage {
        input_tokens: count(used.get("input_tokens")).saturating_sub(cached),
        output_tokens: count(used.get("output_tokens")),
        cache_read: cached,
        ..Usage::default()
    })
}

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

/// The model and the effort in the configuration of Codex, which it is not allowed to
/// read here (`--ignore-user-config`), so they are told to it.
pub fn defaults() -> (String, String) {
    let Some(text) =
        home().and_then(|h| std::fs::read_to_string(h.join(".codex").join("config.toml")).ok())
    else {
        return (String::new(), String::new());
    };
    let Ok(data) = text.parse::<toml::Table>() else {
        return (String::new(), String::new());
    };
    let text_of = |key: &str| {
        data.get(key)
            .and_then(toml::Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    (text_of("model"), text_of("model_reasoning_effort"))
}

/// The models Codex lists for the person, from the cache it keeps; none when it has
/// not been run yet or the cache cannot be read.
pub fn listed_models() -> Vec<String> {
    let Some(text) = home()
        .and_then(|h| std::fs::read_to_string(h.join(".codex").join("models_cache.json")).ok())
    else {
        return Vec::new();
    };
    let Ok(Value::Object(cache)) = serde_json::from_str::<Value>(&text) else {
        return Vec::new();
    };
    let Some(Value::Array(models)) = cache.get("models") else {
        return Vec::new();
    };
    // one that is not as expected makes the whole list empty, as in the Python
    let mut listed = Vec::new();
    for model in models {
        let Value::Object(model) = model else {
            return Vec::new();
        };
        let Some(slug) = model.get("slug") else {
            return Vec::new();
        };
        if model.get("visibility").and_then(Value::as_str) == Some("list")
            && let Some(slug) = slug.as_str()
        {
            listed.push(slug.to_string());
        }
    }
    listed
}

pub const GUIDE: &str = "https://learn.chatgpt.com/docs/codex/cli#getting-started";

fn guide(_language: &str) -> String {
    GUIDE.to_string()
}

fn effort_options(effort: &str) -> Vec<String> {
    vec![
        "-c".to_string(),
        format!("model_reasoning_effort=\"{effort}\""),
    ]
}

pub fn assistant() -> Assistant {
    Assistant {
        key: "codex",
        name: "Codex",
        program: "codex",
        options,
        parse_line,
        image_options: None,
        image_payload: None,
        guide: Some(guide),
        compose: Some(compose),
        image_files: Some(image_files),
        models: listed_models(),
        efforts: &["low", "medium", "high", "xhigh", "max", "ultra"],
        effort_options: Some(effort_options),
        defaults: Some(defaults),
        open_live: None,
        parse_usage: Some(parse_usage),
    }
}
