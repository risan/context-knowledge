pub mod claude;
pub mod codex;
pub mod jsonl;
pub mod omp;
pub mod opencode;
pub mod privacy;
pub mod scope;
pub mod state;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::model::Harness;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionHeader {
    pub harness: Harness,
    pub native_id: String,
    pub parent: Option<String>,
    pub cwd: String,
    pub started_at: Timestamp,
    pub version: Option<String>,
    pub repo_hint: Option<String>,
    pub child: bool,
}

use std::path::PathBuf;

use jiff::Unit;
use serde::Deserializer;
use serde::de::{self, SeqAccess, Visitor};

use crate::api::UnknownFormatSession;
use crate::model::{Author, Turn};

pub const IN_MEMORY_LINE: u64 = 8 * 1024 * 1024;
pub const READ_CHUNK_TURNS: usize = 2000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SourceRef {
    File(PathBuf),
    OpenCode { db: PathBuf, session: String },
}

#[derive(Clone, Debug)]
pub struct Found {
    pub header: SessionHeader,
    pub source: SourceRef,
    pub end: i64,
}

#[derive(Clone, Debug)]
pub struct Discovery {
    pub installed: bool,
    pub found: Vec<Found>,
    pub unknown: Vec<UnknownFormatSession>,
    pub unknown_headers: Vec<SessionHeader>,
    pub error: Option<String>,
}

impl Discovery {
    pub(crate) fn new(installed: bool) -> Discovery {
        Discovery {
            installed,
            found: Vec::new(),
            unknown: Vec::new(),
            unknown_headers: Vec::new(),
            error: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceRecord {
    pub end: i64,
    pub message: String,
    pub turns: Vec<Turn>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnsRead {
    pub records: Vec<SourceRecord>,
    pub end: i64,
    pub malformed: i64,
    pub unknown_version: Option<String>,
    pub more: bool,
}

/// A content list that a harness stores either as one string or as an array of
/// blocks. Parsed by hand so an untagged enum never buffers a whole message.
#[derive(Debug, Default)]
pub struct ContentValue {
    pub text: Option<String>,
    pub blocks: Vec<ContentBlock>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ContentBlock {
    #[serde(rename = "type")]
    pub kind: Option<String>,
    pub text: Option<String>,
    pub name: Option<String>,
    pub input: Option<serde_json::Value>,
    pub arguments: Option<serde_json::Value>,
    pub content: Option<ContentValue>,
    pub output: Option<ContentValue>,
}

impl<'de> Deserialize<'de> for ContentValue {
    fn deserialize<D>(deserializer: D) -> Result<ContentValue, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct ContentVisitor;

        impl<'de> Visitor<'de> for ContentVisitor {
            type Value = ContentValue;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a string or an array of content blocks")
            }

            fn visit_str<E>(self, value: &str) -> Result<ContentValue, E>
            where
                E: de::Error,
            {
                Ok(ContentValue {
                    text: Some(value.to_string()),
                    blocks: Vec::new(),
                })
            }

            fn visit_string<E>(self, value: String) -> Result<ContentValue, E>
            where
                E: de::Error,
            {
                Ok(ContentValue {
                    text: Some(value),
                    blocks: Vec::new(),
                })
            }

            fn visit_seq<A>(self, mut sequence: A) -> Result<ContentValue, A::Error>
            where
                A: SeqAccess<'de>,
            {
                let mut blocks = Vec::new();
                while let Some(block) = sequence.next_element::<ContentBlock>()? {
                    blocks.push(block);
                }

                Ok(ContentValue { text: None, blocks })
            }
        }

        deserializer.deserialize_any(ContentVisitor)
    }
}

pub(crate) fn parse_timestamp(text: &str) -> Option<jiff::Timestamp> {
    text.parse::<jiff::Timestamp>()
        .ok()?
        .round(Unit::Second)
        .ok()
}

pub(crate) fn timestamp_from_millis(millis: i64) -> Option<jiff::Timestamp> {
    jiff::Timestamp::from_millisecond(millis)
        .ok()?
        .round(Unit::Second)
        .ok()
}

pub(crate) fn major_version(version: &str) -> Option<i64> {
    version.split('.').next()?.parse().ok()
}

pub(crate) fn content_text(content: &ContentValue) -> Option<String> {
    if let Some(text) = &content.text {
        return Some(text.clone());
    }

    let parts: Vec<&str> = content
        .blocks
        .iter()
        .filter(|block| {
            matches!(
                block.kind.as_deref(),
                Some("text" | "input_text" | "output_text")
            )
        })
        .filter_map(|block| block.text.as_deref())
        .collect();
    if parts.is_empty() {
        return None;
    }

    Some(parts.join("\n"))
}

pub(crate) fn make_turn(
    author: Author,
    at: Option<jiff::Timestamp>,
    text: impl Into<String>,
) -> Option<Turn> {
    let text = text.into();
    if text.trim().is_empty() {
        return None;
    }

    Some(Turn { author, at, text })
}

pub fn tool_input_text(value: &serde_json::Value) -> String {
    let mut text = String::new();
    write_json_value(value, &mut text);

    text
}

fn write_json_value(value: &serde_json::Value, out: &mut String) {
    match value {
        serde_json::Value::String(text) => {
            out.push('"');
            out.push_str(text);
            out.push('"');
        }
        serde_json::Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_json_value(item, out);
            }
            out.push(']');
        }
        serde_json::Value::Object(map) => {
            out.push('{');
            for (index, (key, item)) in map.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push('"');
                out.push_str(key);
                out.push('"');
                out.push(':');
                write_json_value(item, out);
            }
            out.push('}');
        }
        other => out.push_str(&other.to_string()),
    }
}

pub(crate) fn tool_text(name: Option<&str>, input: Option<&serde_json::Value>) -> Option<String> {
    let name = name.unwrap_or_default();
    let input = match input {
        Some(serde_json::Value::String(text)) => text.clone(),
        Some(value) => tool_input_text(value),
        None => String::new(),
    };

    let text = match (name.is_empty(), input.is_empty()) {
        (true, true) => String::new(),
        (true, false) => input,
        (false, true) => name.to_string(),
        (false, false) => format!("{name} {input}"),
    };
    if text.is_empty() {
        return None;
    }

    Some(text)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn tool_input_text_writes_strings_unescaped() {
        let value = json!({
            "header": "Authorization:\tBearer\tabcdefgh12345678",
            "cmd": "say \"hi\"\nnext",
            "n": 3,
            "ok": true,
            "list": ["a\tb", null]
        });

        assert_eq!(
            tool_input_text(&value),
            "{\"cmd\":\"say \"hi\"\nnext\",\"header\":\"Authorization:\tBearer\tabcdefgh12345678\",\"list\":[\"a\tb\",null],\"n\":3,\"ok\":true}"
        );
    }
}
