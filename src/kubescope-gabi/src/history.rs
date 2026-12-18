//! The conversations with the assistant, kept between runs.
//!
//! What is kept is what the person said and what the assistant answered, one
//! conversation for each context, and the notes of the app. The documents, logs and
//! screens the assistant read to answer are not: they were only sent, never written
//! here. Every text goes through the redaction of tokens and keys.

use std::path::{Path, PathBuf};

use kubescope_sdk::redact::redact;
use serde_json::{Map, Value, json};

pub const ROLES: [&str; 3] = ["user", "assistant", "app"];
/// Entries kept for each context, the newest.
pub const ENTRY_LIMIT: usize = 200;
/// Characters of one entry.
pub const TEXT_LIMIT: usize = 20_000;

/// (role, text)
pub type Entry = (String, String);

pub struct History {
    path: PathBuf,
    contexts: Vec<(String, Vec<Entry>)>,
}

impl History {
    pub fn new(path: &Path) -> Self {
        let mut history = Self {
            path: path.to_path_buf(),
            contexts: Vec::new(),
        };
        history.load();
        history
    }

    fn load(&mut self) {
        let Ok(text) = std::fs::read_to_string(&self.path) else {
            return;
        };
        let Ok(Value::Object(document)) = serde_json::from_str::<Value>(&text) else {
            return;
        };
        let Some(Value::Object(contexts)) = document.get("contexts") else {
            return;
        };
        for (context, entries) in contexts {
            let Value::Array(entries) = entries else {
                continue;
            };
            let mut kept: Vec<Entry> = entries
                .iter()
                .filter_map(|item| {
                    let role = item.get("role")?.as_str()?;
                    let text = item.get("text")?.as_str()?;
                    ROLES
                        .contains(&role)
                        .then(|| (role.to_string(), text.to_string()))
                })
                .collect();
            if !kept.is_empty() {
                kept.drain(..kept.len().saturating_sub(ENTRY_LIMIT));
                self.contexts.push((context.clone(), kept));
            }
        }
    }

    /// The conversation of a context, oldest first.
    pub fn entries(&self, context: &str) -> Vec<Entry> {
        self.contexts
            .iter()
            .find(|(name, _)| name == context)
            .map(|(_, e)| e.clone())
            .unwrap_or_default()
    }

    /// Keep the conversation of a context and write the file.
    pub fn set(&mut self, context: &str, entries: &[Entry]) {
        let mut cleaned: Vec<Entry> = entries
            .iter()
            .filter(|(role, text)| ROLES.contains(&role.as_str()) && !text.trim().is_empty())
            .map(|(role, text)| {
                (
                    role.clone(),
                    redact(text).chars().take(TEXT_LIMIT).collect(),
                )
            })
            .collect();
        cleaned.drain(..cleaned.len().saturating_sub(ENTRY_LIMIT));
        let position = self.contexts.iter().position(|(name, _)| name == context);
        match (cleaned.is_empty(), position) {
            (false, Some(i)) => self.contexts[i].1 = cleaned,
            (false, None) => self.contexts.push((context.to_string(), cleaned)),
            (true, Some(i)) => {
                self.contexts.remove(i);
            }
            (true, None) => {}
        }
        self.save();
    }

    /// Forget a context, or all of them.
    pub fn clear(&mut self, context: Option<&str>) {
        match context {
            None => self.contexts.clear(),
            Some(context) => self.contexts.retain(|(name, _)| name != context),
        }
        self.save();
    }

    fn save(&self) {
        let contexts: Map<String, Value> = self
            .contexts
            .iter()
            .map(|(name, entries)| {
                let items: Vec<Value> = entries
                    .iter()
                    .map(|(role, text)| json!({"role": role, "text": text}))
                    .collect();
                (name.clone(), Value::Array(items))
            })
            .collect();
        let text =
            serde_json::to_string_pretty(&json!({"contexts": contexts})).unwrap_or_default() + "\n";
        let write = || -> std::io::Result<()> {
            if let Some(parent) = self.path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let temporary = self.path.with_extension("tmp");
            std::fs::write(&temporary, text)?;
            std::fs::rename(&temporary, &self.path)
        };
        if let Err(error) = write() {
            eprintln!("Could not save the assistant history: {error}");
        }
    }
}

/// Where the app kept the conversations before Gabi was an extension.
const OLD_NAME: &str = "assistant_history.json";

/// The conversations the app kept for her before she was an extension move to the
/// folder of her own, once.
pub fn adopt_old_history(new: &Path) {
    let old = kubescope_sdk::paths::config_directory().join(OLD_NAME);
    if old.is_file() && !new.exists() {
        if let Some(parent) = new.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::rename(&old, new);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(role: &str, text: &str) -> Entry {
        (role.into(), text.into())
    }

    #[test]
    fn a_conversation_is_kept_for_each_context_between_runs() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("assistant/history.json");
        let mut history = History::new(&path);
        assert!(history.entries("prod").is_empty());
        let prod = [
            entry("user", "why?"),
            entry("assistant", "Because."),
            entry("app", "Done"),
        ];
        history.set("prod", &prod);
        history.set("dev", &[entry("user", "hi")]);
        let again = History::new(&path);
        assert_eq!(again.entries("prod"), prod);
        assert_eq!(again.entries("dev"), [entry("user", "hi")]);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.starts_with(
                "{\n  \"contexts\": {\n    \"prod\": [\n      {\n        \"role\": \"user\""
            ),
            "{text}"
        );
    }

    #[test]
    fn tokens_are_redacted_and_empty_or_foreign_entries_are_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("h.json");
        let mut history = History::new(&path);
        history.set(
            "prod",
            &[
                entry("user", "use Bearer abcdefghijklmnop"),
                entry("user", "   "),
                entry("system", "ignored"),
            ],
        );
        let entries = history.entries("prod");
        assert_eq!(entries.len(), 1);
        assert!(!entries[0].1.contains("abcdefghijklmnop"));
        assert!(
            !std::fs::read_to_string(&path)
                .unwrap()
                .contains("abcdefghijklmnop")
        );
    }

    #[test]
    fn only_the_newest_entries_and_the_start_of_a_long_text_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let mut history = History::new(&dir.path().join("h.json"));
        let many: Vec<Entry> = (0..ENTRY_LIMIT + 5)
            .map(|n| entry("user", &format!("m{n}")))
            .collect();
        history.set("c", &many);
        let kept = history.entries("c");
        assert_eq!((kept.len(), kept[0].1.as_str()), (ENTRY_LIMIT, "m5"));
        history.set("c", &[entry("user", &"é".repeat(TEXT_LIMIT + 10))]);
        assert_eq!(history.entries("c")[0].1.chars().count(), TEXT_LIMIT);
    }

    #[test]
    fn a_context_is_forgotten_alone_or_with_the_rest_and_a_bad_file_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("h.json");
        let mut history = History::new(&path);
        history.set("a", &[entry("user", "1")]);
        history.set("b", &[entry("user", "2")]);
        history.clear(Some("a"));
        assert!(history.entries("a").is_empty() && !history.entries("b").is_empty());
        history.set("b", &[]);
        assert!(history.entries("b").is_empty());
        history.set("c", &[entry("user", "3")]);
        history.clear(None);
        assert!(History::new(&path).entries("c").is_empty());
        std::fs::write(&path, "{nope").unwrap();
        assert!(History::new(&path).entries("a").is_empty());
        std::fs::write(&path, r#"{"contexts": {"x": [{"role": "bot", "text": "t"}, {"role": "user", "text": 3}, {"role": "app", "text": "ok"}], "y": 4}}"#).unwrap();
        assert_eq!(History::new(&path).entries("x"), [entry("app", "ok")]);
    }
}
