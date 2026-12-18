//! The catalog of actions reads, strips, describes and tells the assistant as the
//! Python one does, for the cases in `tests/fixtures/actions/golden.json`.

use kubescope_gabi::actions::{Parsed, describe, instructions, parse, parse_time, strip};
use kubescope_gabi::knowledge::system_prompt;
use serde_json::{Value, json};

fn golden() -> Value {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/actions/golden.json"
    );
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn outcome(parsed: &Parsed) -> Value {
    match parsed {
        Parsed::Invalid(invalid) => json!({ "invalid": invalid.reason }),
        Parsed::Request(request) => json!({
            "action": request.action,
            "kind": request.kind.as_str(),
            "args": request.args,
            "describe": describe(request),
        }),
    }
}

fn outcomes(text: &str) -> Value {
    Value::Array(parse(text).iter().map(outcome).collect())
}

#[test]
fn the_blocks_are_accepted_or_dropped_for_the_same_reasons() {
    for case in golden()["blocks"].as_array().unwrap() {
        let text = case["text"].as_str().unwrap();
        assert_eq!(outcomes(text), case["result"], "{text}");
    }
}

#[test]
fn the_answers_are_split_and_stripped_alike() {
    for case in golden()["texts"].as_array().unwrap() {
        let text = case["text"].as_str().unwrap();
        assert_eq!(outcomes(text), case["result"], "{text:?}");
        assert_eq!(strip(text), case["strip"].as_str().unwrap(), "{text:?}");
    }
}

#[test]
fn the_assistant_is_told_the_same_actions() {
    let golden = golden();
    assert_eq!(
        instructions(true),
        golden["instructions"]["write"].as_str().unwrap()
    );
    assert_eq!(
        instructions(false),
        golden["instructions"]["read_only"].as_str().unwrap()
    );
}

#[test]
fn the_times_are_read_as_python_reads_them() {
    for case in golden()["times"].as_array().unwrap() {
        let text = case["text"].as_str().unwrap();
        let utc = parse_time(text).map(|moment| moment.format("%Y-%m-%dT%H:%M:%S.%6f").to_string());
        assert_eq!(utc.as_deref(), case["utc"].as_str(), "{text:?}");
    }
}

#[test]
fn the_instructions_of_a_chat_are_the_same() {
    for case in golden()["prompts"].as_array().unwrap() {
        let languages: Vec<&str> = case["languages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|language| language.as_str().unwrap())
            .collect();
        let prompt = system_prompt(
            case["language"].as_str().unwrap(),
            case["write"].as_bool().unwrap(),
            &languages,
        );
        assert_eq!(prompt, case["text"].as_str().unwrap());
    }
}
