//! What the assistant may ask the app to do, and how it asks. Ported from
//! `kubescope.gabi.actions`.
//!
//! The assistant never runs anything. When it wants something done it writes a
//! block of JSON in its answer, and the app checks it against this catalog, which is
//! a closed list of what the app itself can do, with the same code and the same
//! permissions as its buttons. A block that names another action, misses a field,
//! has one more or a value of the wrong kind is dropped. What each kind of action
//! needs from the person is the app's to decide: a `write` is never run without a
//! confirmation and the write mode, a `fetch` sends what it reads to the assistant.

use std::sync::LazyLock;

use chrono::{DateTime, FixedOffset, NaiveDateTime, Utc};
use kubescope_sdk::models::{
    EKS_VIEWS, MAX_REPLICAS, RESOURCE_KINDS, WORKLOAD_VIEWS, resource_views,
};
use regex::Regex;
use serde_json::{Map, Value};

use crate::python_json;

/// The tag of the fenced block an action comes in.
pub const FENCE: &str = "kubescope-action";

/// Characters of choices after which a list is named, not repeated.
const LONG_CHOICES: usize = 60;

static BLOCK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"(?s)```{FENCE}[ \t]*\n(.*?)```[ \t]*\n?")).expect("a valid pattern")
});

/// What an action does to the person's screen or cluster.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// It changes the window.
    Navigate,
    /// It reads from the cluster and sends it to the assistant.
    Fetch,
    /// It changes the cluster, after a confirmation.
    Write,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Navigate => "navigate",
            Kind::Fetch => "fetch",
            Kind::Write => "write",
        }
    }
}

/// The JSON type of a field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Type {
    Str,
    Int,
    Bool,
    Dict,
}

impl Type {
    fn name(self) -> &'static str {
        match self {
            Type::Str => "str",
            Type::Int => "int",
            Type::Bool => "bool",
            Type::Dict => "dict",
        }
    }
}

/// The values a string field may take.
#[derive(Debug, Clone, Copy)]
enum Choices {
    Any,
    Kinds,
    Views,
    Of(&'static [&'static str]),
}

impl Choices {
    fn list(self) -> Vec<&'static str> {
        match self {
            Choices::Any => Vec::new(),
            Choices::Kinds => RESOURCE_KINDS.to_vec(),
            Choices::Views => views(),
            Choices::Of(list) => list.to_vec(),
        }
    }
}

/// Every list the assistant may open, sorted.
fn views() -> Vec<&'static str> {
    let mut all = vec!["pods"];
    all.extend(WORKLOAD_VIEWS.iter().map(|(view, _)| *view));
    all.extend(resource_views().iter().map(|(view, _)| *view));
    all.extend(EKS_VIEWS);
    all.sort_unstable();
    all.dedup();
    all
}

/// A field of an action.
#[derive(Debug, Clone, Copy)]
pub struct Param {
    pub name: &'static str,
    pub ty: Type,
    pub summary: &'static str,
    pub required: bool,
    /// A string may be empty (no namespace, no search).
    pub empty: bool,
    choices: Choices,
    /// The range of an int.
    pub low: i64,
    pub high: i64,
}

impl Param {
    const fn new(name: &'static str, ty: Type, summary: &'static str) -> Self {
        Self {
            name,
            ty,
            summary,
            required: true,
            empty: false,
            choices: Choices::Any,
            low: 0,
            high: MAX_REPLICAS,
        }
    }

    const fn optional(mut self) -> Self {
        self.required = false;
        self
    }

    const fn empty(mut self) -> Self {
        self.empty = true;
        self
    }

    const fn choices(mut self, choices: Choices) -> Self {
        self.choices = choices;
        self
    }

    const fn range(mut self, low: i64, high: i64) -> Self {
        self.low = low;
        self.high = high;
        self
    }

    /// The values the field may take; none when any is fine.
    pub fn choice_list(&self) -> Vec<&'static str> {
        self.choices.list()
    }
}

/// One thing the assistant may ask for.
#[derive(Debug, Clone, Copy)]
pub struct Action {
    pub name: &'static str,
    pub kind: Kind,
    pub summary: &'static str,
    pub params: &'static [Param],
}

const NAMESPACE: Param = Param::new(
    "namespace",
    Type::Str,
    "its namespace; empty when it has none",
)
.empty();
const NAME: Param = Param::new("name", Type::Str, "its name");
const KIND: Param = Param::new("kind", Type::Str, "the Kubernetes kind").choices(Choices::Kinds);

/// Every action, in the order the assistant is told about them.
pub static ACTIONS: &[Action] = &[
    Action {
        name: "open_view",
        kind: Kind::Navigate,
        summary: "show a list",
        params: &[Param::new("view", Type::Str, "the list").choices(Choices::Views)],
    },
    Action {
        name: "set_namespace",
        kind: Kind::Navigate,
        summary: "set the namespace of the lists; empty is all",
        params: &[Param::new("namespace", Type::Str, "the namespace").empty()],
    },
    Action {
        name: "search",
        kind: Kind::Navigate,
        summary: "type in the search bar of the list",
        params: &[
            Param::new("text", Type::Str, "what to look for; empty clears it").empty(),
            Param::new("regex", Type::Bool, "read it as a regular expression").optional(),
            Param::new("case", Type::Bool, "match the case").optional(),
        ],
    },
    Action {
        name: "switch_context",
        kind: Kind::Navigate,
        summary: "change the context",
        params: &[Param::new("context", Type::Str, "the name of the context")],
    },
    Action {
        name: "open_page",
        kind: Kind::Navigate,
        summary: "go to a page that is not a list",
        params: &[
            Param::new("page", Type::Str, "the page").choices(Choices::Of(&[
                "overview",
                "workloads_overview",
                "settings",
            ])),
        ],
    },
    Action {
        name: "switch_tab",
        kind: Kind::Navigate,
        summary: "show an open Details or Logs tab, by title",
        params: &[Param::new(
            "title",
            Type::Str,
            "a part of the title of the tab",
        )],
    },
    Action {
        name: "show_logs",
        kind: Kind::Navigate,
        summary: "open the logs of a Pod in a tab",
        params: &[
            Param::new("namespace", Type::Str, "the namespace of the Pod"),
            Param::new("pod", Type::Str, "the name of the Pod"),
            Param::new("container", Type::Str, "the container")
                .optional()
                .empty(),
        ],
    },
    Action {
        name: "refresh",
        kind: Kind::Navigate,
        summary: "reload the list",
        params: &[],
    },
    Action {
        name: "show_details",
        kind: Kind::Navigate,
        summary: "open the details of a resource",
        params: &[KIND, NAMESPACE, NAME],
    },
    Action {
        name: "get_details",
        kind: Kind::Fetch,
        summary: "read the document of a resource",
        params: &[KIND, NAMESPACE, NAME],
    },
    Action {
        name: "list",
        kind: Kind::Fetch,
        summary: "read a list as the app shows it",
        params: &[
            Param::new("view", Type::Str, "the list").choices(Choices::Views),
            Param::new("namespace", Type::Str, "its namespace; empty is all").empty(),
        ],
    },
    Action {
        name: "get_events",
        kind: Kind::Fetch,
        summary: "read the events of a namespace, youngest first",
        params: &[
            Param::new("namespace", Type::Str, "the namespace; empty is all").empty(),
            Param::new(
                "name",
                Type::Str,
                "keep the events whose object has this in its name",
            )
            .optional()
            .empty(),
        ],
    },
    Action {
        name: "get_usage",
        kind: Kind::Fetch,
        summary: "read the live CPU and memory of a Pod by container, beside its requests and limits",
        params: &[
            Param::new("namespace", Type::Str, "the namespace of the Pod"),
            Param::new("pod", Type::Str, "the name of the Pod"),
        ],
    },
    Action {
        name: "get_logs",
        kind: Kind::Fetch,
        summary: "read a log; a short one comes whole, for a long one give a window: \
since_minutes or since (date and time with zone, as 2026-10-08T13:49:00-03:00), ending \
now or at until_minutes or until (an end needs a start); search keeps the lines with any \
term, split by |; a too long answer says where to resume",
        params: &[
            Param::new("namespace", Type::Str, "the namespace of the Pod"),
            Param::new("pod", Type::Str, "the name of the Pod"),
            Param::new(
                "container",
                Type::Str,
                "the container; leave it out only when the Pod has one",
            )
            .optional()
            .empty(),
            Param::new("since_minutes", Type::Int, "how long ago the window starts")
                .optional()
                .range(1, 10080),
            Param::new("since", Type::Str, "when the window starts").optional(),
            Param::new("until_minutes", Type::Int, "how long ago the window ends")
                .optional()
                .range(0, 10079),
            Param::new("until", Type::Str, "when the window ends").optional(),
            Param::new("search", Type::Str, "the terms to look for")
                .optional()
                .empty(),
        ],
    },
    Action {
        name: "scale",
        kind: Kind::Write,
        summary: "set the replicas of a Deployment",
        params: &[
            Param::new("namespace", Type::Str, "its namespace"),
            NAME,
            Param::new("replicas", Type::Int, "how many"),
        ],
    },
    Action {
        name: "restart",
        kind: Kind::Write,
        summary: "restart a Deployment, Pod by Pod",
        params: &[Param::new("namespace", Type::Str, "its namespace"), NAME],
    },
    Action {
        name: "evict_pod",
        kind: Kind::Write,
        summary: "evict a Pod, respecting its budget",
        params: &[Param::new("namespace", Type::Str, "its namespace"), NAME],
    },
    Action {
        name: "delete",
        kind: Kind::Write,
        summary: "delete a resource",
        params: &[KIND, NAMESPACE, NAME],
    },
    Action {
        name: "replace",
        kind: Kind::Write,
        summary: "replace a resource with the whole document",
        params: &[
            KIND,
            NAMESPACE,
            NAME,
            Param::new(
                "document",
                Type::Dict,
                "the whole new document of the resource",
            ),
        ],
    },
];

/// The action with this name.
pub fn by_name(name: &str) -> Option<&'static Action> {
    ACTIONS.iter().find(|action| action.name == name)
}

/// An action the assistant asked for, checked.
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub action: &'static str,
    pub kind: Kind,
    pub args: Map<String, Value>,
}

/// A block that was dropped, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invalid {
    pub reason: String,
}

/// What a block of an answer came to.
#[derive(Debug, Clone, PartialEq)]
pub enum Parsed {
    Request(Request),
    Invalid(Invalid),
}

fn invalid(reason: impl Into<String>) -> Parsed {
    Parsed::Invalid(Invalid {
        reason: reason.into(),
    })
}

/// Why the value does not fit the field, or nothing when it does.
fn check(param: &Param, value: &Value) -> String {
    match param.ty {
        Type::Int => {
            let number = value
                .as_i64()
                .map(i128::from)
                .or_else(|| value.as_u64().map(i128::from));
            let Some(number) = number else {
                return format!("{} must be a whole number", param.name);
            };
            if number < i128::from(param.low) || number > i128::from(param.high) {
                return format!(
                    "{} must be between {} and {}",
                    param.name, param.low, param.high
                );
            }
        }
        Type::Str => {
            let Some(text) = value.as_str() else {
                return format!("{} must be a str", param.name);
            };
            if text.trim().is_empty() && !param.empty {
                return format!("{} is empty", param.name);
            }
            let choices = param.choice_list();
            if !choices.is_empty() && !choices.contains(&text) {
                return format!("{} is not one of the known ones: {text}", param.name);
            }
        }
        Type::Bool => {
            if !value.is_boolean() {
                return format!("{} must be a bool", param.name);
            }
        }
        Type::Dict => {
            if !value.is_object() {
                return format!("{} must be a dict", param.name);
            }
        }
    }
    String::new()
}

/// The moment a date and time with its time zone is, in UTC; nothing when it is not
/// one, or has no time zone.
pub fn parse_time(text: &str) -> Option<DateTime<Utc>> {
    let text = text.trim();
    if let Ok(moment) = DateTime::parse_from_rfc3339(text) {
        return Some(moment.with_timezone(&Utc));
    }
    // ISO 8601 as Python reads it: a space for the T, no seconds, a zone like -0300
    for format in [
        "%Y-%m-%d %H:%M:%S%.f%:z",
        "%Y-%m-%dT%H:%M:%S%.f%z",
        "%Y-%m-%d %H:%M:%S%.f%z",
        "%Y-%m-%dT%H:%M%:z",
        "%Y-%m-%dT%H:%M%z",
        "%Y-%m-%d %H:%M%:z",
    ] {
        if let Ok(moment) = DateTime::<FixedOffset>::parse_from_str(text, format) {
            return Some(moment.with_timezone(&Utc));
        }
    }
    // a zone of `Z` after the formats above
    if let Some(naive) = text.strip_suffix(['Z', 'z']) {
        for format in ["%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%d %H:%M"] {
            if let Ok(moment) = NaiveDateTime::parse_from_str(naive, format) {
                return Some(moment.and_utc());
            }
        }
    }
    None
}

/// Why the window of a log is not one, or nothing when it is.
fn window_problem(args: &Map<String, Value>) -> String {
    let has = |name: &str| args.contains_key(name);
    if has("since_minutes") && has("since") {
        return "start the window with since_minutes or since, not both".into();
    }
    let ends = has("until_minutes") || has("until");
    if ends && !(has("since_minutes") || has("since")) {
        return "a window that ends needs a start, since_minutes or since".into();
    }
    if has("until_minutes") && has("until") {
        return "end the window with until_minutes or until, not both".into();
    }
    let moment = |name: &str| args.get(name).and_then(Value::as_str).map(parse_time);
    for name in ["since", "until"] {
        if moment(name) == Some(None) {
            return format!("{name} must be a date and time with its time zone");
        }
    }
    if let (Some(Some(since)), Some(Some(until))) = (moment("since"), moment("until"))
        && until <= since
    {
        return "until must be after since".into();
    }
    String::new()
}

fn parse_block(text: &str) -> Parsed {
    let Ok(document) = serde_json::from_str::<Value>(text) else {
        return invalid("the block is not JSON");
    };
    let Value::Object(document) = document else {
        return invalid("the block is not an object");
    };
    let named = document.get("action");
    let shown = match named {
        None => "None".to_string(),
        Some(Value::String(name)) => name.clone(),
        Some(other) => other.to_string(),
    };
    let Some(action) = by_name(&shown) else {
        return invalid(format!("there is no action {shown}"));
    };
    let args: Map<String, Value> = document
        .iter()
        .filter(|(key, _)| key.as_str() != "action")
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    let mut unknown: Vec<&str> = args
        .keys()
        .map(String::as_str)
        .filter(|key| !action.params.iter().any(|param| param.name == *key))
        .collect();
    unknown.sort_unstable();
    if !unknown.is_empty() {
        return invalid(format!("{} has no {}", action.name, unknown.join(", ")));
    }
    for param in action.params {
        let Some(value) = args.get(param.name) else {
            if param.required {
                return invalid(format!("{} needs {}", action.name, param.name));
            }
            continue;
        };
        let problem = check(param, value);
        if !problem.is_empty() {
            return invalid(format!("{}: {problem}", action.name));
        }
    }
    if action.name == "get_logs" {
        let problem = window_problem(&args);
        if !problem.is_empty() {
            return invalid(format!("{}: {problem}", action.name));
        }
    }
    Parsed::Request(Request {
        action: action.name,
        kind: action.kind,
        args,
    })
}

/// The actions an answer asks for, in order; a block that does not fit the catalog
/// comes back as `Invalid`.
pub fn parse(text: &str) -> Vec<Parsed> {
    BLOCK
        .captures_iter(text)
        .map(|block| parse_block(&block[1]))
        .collect()
}

/// The answer without its action blocks, to read.
pub fn strip(text: &str) -> String {
    BLOCK.replace_all(text, "").trim().to_string()
}

/// What the assistant is told about the actions; with the write mode off, the ones
/// that change a cluster are not among them, as if they did not exist.
pub fn instructions(write_mode: bool) -> String {
    let mut lines = vec![format!(
        "To act, put a fenced block tagged {FENCE} with one JSON object and the action in \
\"action\", one per block; say first what it does and why. You cannot see the result of a \
navigate or write action and the person confirms changes: never say it is done. A fetch \
answers in the next message; ask for one at a time unless they are independent. Actions:"
    )];
    let mut named: Vec<(String, String)> = Vec::new(); // a long list is said once, by name
    for action in ACTIONS {
        if action.kind == Kind::Write && !write_mode {
            continue;
        }
        let mut fields = Vec::new();
        for param in action.params {
            let mark = if param.required { "" } else { "?" };
            let mut field = format!("{}{mark}: {}", param.name, param.ty.name());
            let choices = param.choice_list();
            if !choices.is_empty() {
                let mut joined = choices.join("|");
                if joined.chars().count() > LONG_CHOICES {
                    let label = param.name.to_uppercase();
                    if let Some(entry) = named.iter_mut().find(|(known, _)| *known == label) {
                        entry.1 = joined;
                    } else {
                        named.push((label.clone(), joined));
                    }
                    joined = label;
                }
                field.push_str(&format!(" ({joined})"));
            }
            if param.ty == Type::Int {
                field.push_str(&format!(" ({}-{})", param.low, param.high));
            }
            fields.push(field);
        }
        lines.push(format!(
            "- {} [{}] {{{}}}: {}",
            action.name,
            action.kind.as_str(),
            fields.join(", "),
            action.summary
        ));
    }
    lines.extend(
        named
            .iter()
            .map(|(label, choices)| format!("{label} = {choices}")),
    );
    lines.join("\n")
}

/// What the action does, in a line, for the person to confirm.
pub fn describe(request: &Request) -> String {
    let fields: Vec<String> = request
        .args
        .iter()
        .map(|(key, value)| {
            let shown = match value {
                Value::Object(_) => python_json(value),
                Value::String(text) => text.clone(),
                Value::Bool(true) => "True".to_string(),
                Value::Bool(false) => "False".to_string(),
                other => other.to_string(),
            };
            format!("{key}={shown}")
        })
        .collect();
    format!("{}({})", request.action, fields.join(", "))
}
