//! The options, the messages and the lines of Claude Code and Codex are the ones of
//! the Python assistants, for the cases in `tests/fixtures/assistants/golden.json`.

use kubescope_gabi::attachments::{Attachment, Kind};
use kubescope_gabi::usage::{Usage, compact};
use kubescope_gabi::{claude, codex};
use serde_json::Value;

fn golden() -> Value {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/assistants/golden.json"
    );
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect()
}

fn usage_array(used: Option<Usage>) -> Value {
    match used {
        None => Value::Null,
        Some(u) => serde_json::json!([
            u.input_tokens,
            u.output_tokens,
            u.cache_read,
            u.cache_write,
            u.cost,
            u.cache_ttl
        ]),
    }
}

fn same_number(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(p, q)| same_number(p, q))
        }
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        _ => a == b,
    }
}

#[test]
fn claude_asks_and_reads_as_the_python_does() {
    let golden = golden();
    let g = &golden["claude"];
    assert_eq!(claude::options(None, "S é"), strings(&g["options"][0]));
    assert_eq!(
        claude::options(Some("opus"), "S é"),
        strings(&g["options"][1])
    );
    assert_eq!(
        claude::image_options(Some("opus"), "S"),
        strings(&g["image_options"])
    );
    let images = [
        Attachment {
            name: "a.png".into(),
            kind: Kind::Image,
            data: vec![1, 2, 3],
            media_type: "image/png".into(),
        },
        Attachment {
            name: "b.jpg".into(),
            kind: Kind::Image,
            data: b"hello world".to_vec(),
            media_type: "image/jpeg".into(),
        },
    ];
    assert_eq!(
        claude::image_payload("why é?", &images),
        g["image_payload"].as_str().unwrap()
    );
    for case in g["lines"].as_array().unwrap() {
        let line = case["line"].as_str().unwrap();
        let (text, error) = claude::parse_line(line);
        assert_eq!(vec![text, error], strings(&case["parsed"]), "{line}");
        assert!(
            same_number(&usage_array(claude::parse_usage(line)), &case["usage"]),
            "{line}: {:?}",
            claude::parse_usage(line)
        );
    }
    for (code, guide) in ["pt", "pt-BR", "en", ""].iter().zip(strings(&g["guide"])) {
        assert_eq!(claude::guide(code), guide);
    }
}

#[test]
fn codex_asks_and_reads_as_the_python_does() {
    let golden = golden();
    let g = &golden["codex"];
    let temp = g["temp"].as_str().unwrap();
    let here = std::env::temp_dir().display().to_string();
    let expected = |value: &Value| {
        strings(value)
            .into_iter()
            .map(|a| if a == temp { here.clone() } else { a })
            .collect::<Vec<_>>()
    };
    assert_eq!(codex::options(None, "S"), expected(&g["options"][0]));
    assert_eq!(
        codex::options(Some("gpt-5"), "S"),
        expected(&g["options"][1])
    );
    assert_eq!(
        codex::compose("be kind", "q é"),
        g["compose"].as_str().unwrap()
    );
    assert_eq!(
        codex::image_files(&["/a.png".to_string(), "/b.png".to_string()]),
        strings(&g["image_files"])
    );
    assert_eq!(codex::GUIDE, g["guide"].as_str().unwrap());
    for case in g["lines"].as_array().unwrap() {
        let line = case["line"].as_str().unwrap();
        let (text, error) = codex::parse_line(line);
        assert_eq!(vec![text, error], strings(&case["parsed"]), "{line}");
        assert!(
            same_number(&usage_array(codex::parse_usage(line)), &case["usage"]),
            "{line}"
        );
    }
}

#[test]
fn the_usage_adds_up_as_the_python_does() {
    let golden = golden();
    let g = &golden["usage"];
    let total = Usage {
        input_tokens: 1,
        output_tokens: 2,
        cache_read: 3,
        cache_write: 4,
        cost: Some(0.5),
        cache_ttl: 300,
    } + Usage {
        input_tokens: 10,
        output_tokens: 20,
        cache_read: 30,
        cache_write: 40,
        cost: None,
        cache_ttl: 3600,
    };
    assert!(same_number(&usage_array(Some(total)), &g["sum"]));
    assert_eq!(total.context(), g["sum_context"].as_u64().unwrap());
    let hit = Usage {
        cache_read: 3,
        input_tokens: 0,
        cache_write: 1,
        ..Usage::default()
    }
    .cache_hit();
    assert_eq!(hit, g["cache_hit"].as_f64().unwrap());
    assert_eq!(
        Usage::default().cache_hit(),
        g["empty_cache_hit"].as_f64().unwrap()
    );
    let truthy = [
        Usage::default(),
        Usage {
            output_tokens: 1,
            ..Usage::default()
        },
        Usage {
            input_tokens: 1,
            ..Usage::default()
        },
    ];
    let got: Vec<bool> = truthy.iter().map(Usage::is_used).collect();
    assert_eq!(
        got,
        g["truthy"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_bool().unwrap())
            .collect::<Vec<_>>()
    );
    let numbers = [0, 999, 1000, 12345, 999_999, 1_000_000, 2_500_000];
    assert_eq!(
        numbers.iter().map(|n| compact(*n)).collect::<Vec<_>>(),
        strings(&g["compact"])
    );
}
