//! Stub LLM-judge validator.
//!
//! v0.1 ships an inline schema-checker that always returns `Ready` for
//! parseable JSONL. The interface (Verdict, Report) is the contract a real
//! judge driver (Anthropic Haiku, OpenAI gpt-4o-mini, BYO model) implements
//! once we wire q_validate_dataset.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    Ready,
    Warn,
    Fail,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Issue {
    pub row: Option<usize>,
    pub kind: String,
    pub severity: String,
    pub snippet: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Stats {
    pub row_count: usize,
    pub avg_user_chars: f32,
    pub avg_assistant_chars: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Report {
    pub verdict: Verdict,
    pub issues: Vec<Issue>,
    pub stats: Stats,
}

/// Stub validator: parses JSONL, counts rows, computes light stats. Always
/// returns Ready for parseable input. Returns Fail if no rows parse.
pub fn validate_sharegpt_jsonl(input: &[u8]) -> Report {
    let mut rows = 0usize;
    let mut user_chars = 0usize;
    let mut user_count = 0usize;
    let mut asst_chars = 0usize;
    let mut asst_count = 0usize;
    let mut bad_rows = 0usize;
    let mut first_bad: Option<(usize, String)> = None;

    for (idx, line) in input.split(|b| *b == b'\n').enumerate() {
        let trimmed = trim(line);
        if trimmed.is_empty() || trimmed.starts_with(b"#") {
            continue;
        }
        match serde_json::from_slice::<serde_json::Value>(trimmed) {
            Ok(v) => {
                rows += 1;
                if let Some(arr) = v.get("conversations").and_then(|c| c.as_array()) {
                    for turn in arr {
                        let from = turn.get("from").and_then(|f| f.as_str()).unwrap_or("");
                        let value = turn.get("value").and_then(|f| f.as_str()).unwrap_or("");
                        match from {
                            "human" | "user" => {
                                user_chars += value.chars().count();
                                user_count += 1;
                            }
                            "gpt" | "assistant" | "chatgpt" | "model" => {
                                asst_chars += value.chars().count();
                                asst_count += 1;
                            }
                            _ => {}
                        }
                    }
                }
            }
            Err(e) => {
                bad_rows += 1;
                if first_bad.is_none() {
                    first_bad = Some((idx + 1, e.to_string()));
                }
            }
        }
    }

    let mut issues = Vec::new();
    if let Some((row, msg)) = &first_bad {
        issues.push(Issue {
            row: Some(*row),
            kind: "json_parse".to_string(),
            severity: "warn".to_string(),
            snippet: Some(msg.clone()),
        });
    }

    let verdict = if rows == 0 {
        Verdict::Fail
    } else if bad_rows > rows / 4 {
        Verdict::Warn
    } else {
        Verdict::Ready
    };

    Report {
        verdict,
        issues,
        stats: Stats {
            row_count: rows,
            avg_user_chars: avg(user_chars, user_count),
            avg_assistant_chars: avg(asst_chars, asst_count),
        },
    }
}

fn avg(total: usize, n: usize) -> f32 {
    if n == 0 {
        return 0.0;
    }
    total as f32 / n as f32
}

fn trim(line: &[u8]) -> &[u8] {
    let mut s = 0;
    let mut e = line.len();
    while s < e && line[s].is_ascii_whitespace() {
        s += 1;
    }
    while e > s && line[e - 1].is_ascii_whitespace() {
        e -= 1;
    }
    &line[s..e]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_input_fails() {
        let r = validate_sharegpt_jsonl(b"");
        assert_eq!(r.verdict, Verdict::Fail);
        assert_eq!(r.stats.row_count, 0);
    }

    #[test]
    fn happy_jsonl_passes() {
        let input = b"{\"conversations\":[{\"from\":\"human\",\"value\":\"hi\"},{\"from\":\"gpt\",\"value\":\"hello\"}]}\n";
        let r = validate_sharegpt_jsonl(input);
        assert_eq!(r.verdict, Verdict::Ready);
        assert_eq!(r.stats.row_count, 1);
        assert!(r.stats.avg_user_chars > 0.0);
    }

    #[test]
    fn mostly_garbage_warns() {
        let input = b"not json\nnot json 2\nnot json 3\n{\"conversations\":[{\"from\":\"human\",\"value\":\"hi\"}]}\n";
        let r = validate_sharegpt_jsonl(input);
        assert_eq!(r.verdict, Verdict::Warn);
        assert_eq!(r.stats.row_count, 1);
    }
}
