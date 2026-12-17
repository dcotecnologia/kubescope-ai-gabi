//! The preferences of Gabi, kept in the settings of her extension.
//!
//! They are saved as they are set, and read as tolerant of damage as the settings of
//! the app are: what does not fit is left out and the default is used.

use std::collections::BTreeMap;

use kubescope_sdk::context::Settings;
use serde_json::{Map, Value, json};

pub struct GabiSettings<'a> {
    store: &'a dyn Settings,
}

impl<'a> GabiSettings<'a> {
    pub fn new(store: &'a dyn Settings) -> Self {
        Self { store }
    }

    fn flag(&self, key: &str, default: bool) -> bool {
        match self.store.get(key) {
            Some(Value::Bool(value)) => value,
            _ => default,
        }
    }

    /// A text for each assistant, by its key; what is not a key and a text is left out.
    fn map(&self, key: &str) -> BTreeMap<String, String> {
        let Some(Value::Object(value)) = self.store.get(key) else {
            return BTreeMap::new();
        };
        value
            .iter()
            .filter_map(|(name, text)| {
                let (name, text) = (name.trim(), text.as_str()?.trim());
                (!name.is_empty() && !text.is_empty()).then(|| (name.to_string(), text.to_string()))
            })
            .collect()
    }

    fn set_map(&self, key: &str, value: &BTreeMap<String, String>) {
        let map: Map<String, Value> = value.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
        self.store.set(key, Value::Object(map));
    }

    /// Whether the chat button shows in the window; on unless the person turned it
    /// off. Nothing is sent before the person opens the chat and agrees.
    pub fn assistant_enabled(&self) -> bool {
        self.store.get("enabled") != Some(Value::Bool(false))
    }

    pub fn set_assistant_enabled(&self, value: bool) {
        self.store.set("enabled", json!(value));
    }

    /// The model each assistant answers with; one not in it uses the default of its program.
    pub fn assistant_models(&self) -> BTreeMap<String, String> {
        self.map("models")
    }

    pub fn set_assistant_models(&self, value: &BTreeMap<String, String>) {
        self.set_map("models", value);
    }

    /// How much each assistant thinks before it answers.
    pub fn assistant_efforts(&self) -> BTreeMap<String, String> {
        self.map("efforts")
    }

    pub fn set_assistant_efforts(&self, value: &BTreeMap<String, String>) {
        self.set_map("efforts", value);
    }

    /// The path of the program of each assistant, for the ones the system does not find.
    pub fn assistant_programs(&self) -> BTreeMap<String, String> {
        self.map("programs")
    }

    pub fn set_assistant_programs(&self, value: &BTreeMap<String, String>) {
        self.set_map("programs", value);
    }

    /// Whether a long conversation is compacted by itself; on unless turned off.
    pub fn auto_compact(&self) -> bool {
        self.flag("auto_compact", true)
    }

    pub fn set_auto_compact(&self, value: bool) {
        self.store.set("auto_compact", json!(value));
    }

    /// Whether the chat fills the page between the header and the footer of the
    /// window, in place of the corner panel.
    pub fn focus_mode(&self) -> bool {
        self.store.get("focus") == Some(Value::Bool(true))
    }

    pub fn set_focus_mode(&self, value: bool) {
        self.store.set("focus", json!(value));
    }

    /// The size of the chat panel, whether it is out of the window and where; what
    /// cannot be read is left out.
    pub fn assistant_panel(&self) -> Map<String, Value> {
        let stored = match self.store.get("panel") {
            Some(Value::Object(stored)) => stored,
            _ => Map::new(),
        };
        let mut kept = Map::new();
        for key in ["width", "height"] {
            if let Some(number) = stored
                .get(key)
                .and_then(Value::as_i64)
                .filter(|n| (200..=10_000).contains(n))
            {
                kept.insert(key.into(), json!(number));
            }
        }
        if stored.get("floating") == Some(&Value::Bool(true)) {
            kept.insert("floating".into(), json!(true));
        }
        if let Some(geometry) = stored
            .get("geometry")
            .and_then(Value::as_str)
            .filter(|g| g.is_ascii() && g.len() < 4096)
        {
            kept.insert("geometry".into(), json!(geometry));
        }
        kept
    }

    pub fn set_assistant_panel(&self, value: &Map<String, Value>) {
        self.store.set("panel", Value::Object(value.clone()));
    }

    /// The program the person chose for the assistant; empty leaves it to the first
    /// one the system has.
    pub fn assistant(&self) -> String {
        match self.store.get("assistant") {
            Some(Value::String(value)) => value,
            _ => String::new(),
        }
    }

    pub fn set_assistant(&self, value: &str) {
        self.store.set("assistant", json!(value));
    }

    /// True once the person agreed that what they ask the assistant, with what it
    /// reads from the cluster, goes to the program of this computer.
    pub fn assistant_consent(&self) -> bool {
        self.store.get("consent") == Some(Value::Bool(true))
    }

    pub fn set_assistant_consent(&self, value: bool) {
        self.store.set("consent", json!(value));
    }
}

#[cfg(test)]
mod tests {
    use kubescope_sdk::testing::ProbeContext;

    use super::*;

    fn probe() -> ProbeContext {
        ProbeContext::new("kubescope.gabi", &[])
    }

    fn put(probe: &ProbeContext, key: &str, value: Value) {
        kubescope_sdk::context::Context::settings(probe).set(key, value);
    }

    #[test]
    fn the_defaults_are_on_for_the_button_and_the_compaction_and_off_for_the_rest() {
        let probe = probe();
        let settings = GabiSettings::new(kubescope_sdk::context::Context::settings(&probe));
        assert!(settings.assistant_enabled() && settings.auto_compact());
        assert!(!settings.focus_mode() && !settings.assistant_consent());
        assert_eq!(settings.assistant(), "");
        settings.set_assistant_enabled(false);
        settings.set_assistant_consent(true);
        settings.set_assistant("claude");
        assert!(!settings.assistant_enabled() && settings.assistant_consent());
        assert_eq!(settings.assistant(), "claude");
    }

    #[test]
    fn a_map_keeps_only_names_and_texts() {
        let probe = probe();
        put(
            &probe,
            "models",
            json!({"claude": " opus ", "": "x", "codex": "", "bad": 3}),
        );
        let settings = GabiSettings::new(kubescope_sdk::context::Context::settings(&probe));
        assert_eq!(
            settings.assistant_models(),
            BTreeMap::from([("claude".to_string(), "opus".to_string())])
        );
        put(&probe, "programs", json!("not a map"));
        assert!(settings.assistant_programs().is_empty());
        settings
            .set_assistant_efforts(&BTreeMap::from([("codex".to_string(), "high".to_string())]));
        assert_eq!(settings.assistant_efforts()["codex"], "high");
    }

    #[test]
    fn the_panel_keeps_what_can_be_read() {
        let probe = probe();
        put(
            &probe,
            "panel",
            json!({"width": 640, "height": 50, "floating": true, "geometry": "AB", "other": 1}),
        );
        let settings = GabiSettings::new(kubescope_sdk::context::Context::settings(&probe));
        assert_eq!(
            Value::Object(settings.assistant_panel()),
            json!({"width": 640, "floating": true, "geometry": "AB"})
        );
        put(
            &probe,
            "panel",
            json!({"floating": false, "geometry": "é", "width": true}),
        );
        assert!(settings.assistant_panel().is_empty());
    }
}
