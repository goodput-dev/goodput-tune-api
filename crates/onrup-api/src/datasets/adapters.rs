//! Format adapters. v0.1 ships one in-process Rust adapter (sharegpt → ChatML);
//! later adapters can plug in here or shell out via the (future) Python worker.

use anyhow::Context;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceFormat {
    JsonlShareGpt,
}

impl SourceFormat {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "jsonl-sharegpt" => Some(Self::JsonlShareGpt),
            _ => None,
        }
    }
}

/// Convert a sharegpt-shaped JSONL byte buffer to ChatML JSONL.
///
/// Input:  `{"conversations":[{"from":"human","value":"..."},{"from":"gpt","value":"..."}]}`
/// Output: `{"messages":[{"role":"user","content":"..."},{"role":"assistant","content":"..."}]}`
///
/// Skips empty lines and comments (`# ...`). Returns `(rows_in, rows_out)`.
pub fn sharegpt_to_chatml(input: &[u8]) -> anyhow::Result<(Vec<u8>, usize, usize)> {
    let mut out = Vec::with_capacity(input.len());
    let mut rows_in = 0usize;
    let mut rows_out = 0usize;

    for line in input.split(|b| *b == b'\n') {
        let trimmed = trim_whitespace(line);
        if trimmed.is_empty() || trimmed.starts_with(b"#") {
            continue;
        }
        rows_in += 1;
        let row: ShareGptRow = serde_json::from_slice(trimmed)
            .with_context(|| format!("parse sharegpt row {rows_in}"))?;
        let chatml = ChatmlRow::from_sharegpt(&row);
        if chatml.messages.is_empty() {
            continue;
        }
        let bytes = serde_json::to_vec(&chatml).context("serialise chatml row")?;
        out.extend_from_slice(&bytes);
        out.push(b'\n');
        rows_out += 1;
    }

    Ok((out, rows_in, rows_out))
}

fn trim_whitespace(line: &[u8]) -> &[u8] {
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

#[derive(Debug, Deserialize)]
struct ShareGptRow {
    conversations: Vec<ShareGptTurn>,
}

#[derive(Debug, Deserialize)]
struct ShareGptTurn {
    from: String,
    value: String,
}

#[derive(Debug, Serialize)]
struct ChatmlRow {
    messages: Vec<ChatmlMessage>,
}

#[derive(Debug, Serialize)]
struct ChatmlMessage {
    role: String,
    content: String,
}

impl ChatmlRow {
    fn from_sharegpt(r: &ShareGptRow) -> Self {
        let messages = r
            .conversations
            .iter()
            .filter_map(|t| {
                let role = match t.from.as_str() {
                    "human" | "user" => "user",
                    "gpt" | "assistant" | "chatgpt" | "model" => "assistant",
                    "system" => "system",
                    _ => return None,
                };
                Some(ChatmlMessage {
                    role: role.to_string(),
                    content: t.value.clone(),
                })
            })
            .collect();
        Self { messages }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basic_two_turn() {
        let input =
            b"{\"conversations\":[{\"from\":\"human\",\"value\":\"hi\"},{\"from\":\"gpt\",\"value\":\"hello\"}]}\n";
        let (out, ri, ro) = sharegpt_to_chatml(input).unwrap();
        assert_eq!(ri, 1);
        assert_eq!(ro, 1);
        let s = String::from_utf8(out).unwrap();
        assert!(s.contains("\"role\":\"user\""));
        assert!(s.contains("\"role\":\"assistant\""));
        assert!(s.contains("\"content\":\"hi\""));
    }

    #[test]
    fn skips_empty_lines() {
        let input = b"\n\n\n";
        let (out, ri, ro) = sharegpt_to_chatml(input).unwrap();
        assert_eq!(ri, 0);
        assert_eq!(ro, 0);
        assert!(out.is_empty());
    }

    #[test]
    fn skips_blank_messages() {
        let input = b"{\"conversations\":[{\"from\":\"weird-actor\",\"value\":\"x\"}]}\n";
        let (_out, ri, ro) = sharegpt_to_chatml(input).unwrap();
        assert_eq!(ri, 1);
        assert_eq!(ro, 0); // unmapped role → no messages → row dropped
    }

    #[test]
    fn rejects_garbage() {
        let input = b"not even json\n";
        let err = sharegpt_to_chatml(input).unwrap_err();
        assert!(err.to_string().contains("parse sharegpt"));
    }
}
