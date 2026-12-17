//! What an answer cost in tokens, as the program says it.
//!
//! Claude Code and Codex report the tokens of each answer; the session adds them up
//! for the conversation.

use std::ops::Add;

use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Usage {
    /// What was read fresh, not from the cache.
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// Read from the cache of the prompt.
    pub cache_read: u64,
    /// Written to the cache of the prompt.
    pub cache_write: u64,
    /// In dollars, when the program tells.
    pub cost: Option<f64>,
    /// Seconds the cache it wrote is kept; 0 when not told.
    pub cache_ttl: u64,
}

impl Add for Usage {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        let cost = match (self.cost, other.cost) {
            (None, None) => None,
            (a, b) => Some(a.unwrap_or(0.0) + b.unwrap_or(0.0)),
        };
        Self {
            input_tokens: self.input_tokens + other.input_tokens,
            output_tokens: self.output_tokens + other.output_tokens,
            cache_read: self.cache_read + other.cache_read,
            cache_write: self.cache_write + other.cache_write,
            cost,
            cache_ttl: self.cache_ttl.max(other.cache_ttl),
        }
    }
}

impl Usage {
    /// Everything the program was given: fresh, cached and just cached.
    pub fn context(&self) -> u64 {
        self.input_tokens + self.cache_read + self.cache_write
    }

    /// The share of what it was given that came from the cache, 0 to 1.
    pub fn cache_hit(&self) -> f64 {
        if self.context() == 0 {
            0.0
        } else {
            self.cache_read as f64 / self.context() as f64
        }
    }

    /// Whether anything was used.
    pub fn is_used(&self) -> bool {
        self.context() != 0 || self.output_tokens != 0
    }
}

/// 12345 as 12.3k, so it fits a line of the header.
pub fn compact(number: u64) -> String {
    if number < 1000 {
        number.to_string()
    } else if number < 1_000_000 {
        format!("{:.1}k", number as f64 / 1000.0)
    } else {
        format!("{:.1}M", number as f64 / 1_000_000.0)
    }
}

/// A token count from a document of the program; anything else is 0.
pub fn count(value: Option<&Value>) -> u64 {
    match value {
        Some(Value::Number(number)) => number.as_u64().unwrap_or(0),
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn counts_are_whole_non_negative_numbers() {
        assert_eq!(count(Some(&json!(5))), 5);
        for other in [json!(-1), json!(2.5), json!(true), json!("3"), json!(null)] {
            assert_eq!(count(Some(&other)), 0);
        }
        assert_eq!(count(None), 0);
    }
}
