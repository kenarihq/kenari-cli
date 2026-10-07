//! Reply rendering for the three wire formats. Everything here is pure: a [`Reply`]
//! goes in, a [`Rendered`] (one JSON document or a list of SSE frames) comes out, so
//! the formats can be unit-tested without a socket.

pub mod chat;
pub mod messages;
pub mod responses;

use serde_json::Value;

/// Which API a request came in on. Decides the reply shape and the error shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wire {
    Chat,
    Responses,
    Messages,
}

/// What the script decided to answer with.
#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    Text(String),
    Tool { name: String, arguments: Value },
}

#[derive(Debug, Clone, Copy)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
}

/// Per-request facts every renderer needs.
#[derive(Debug, Clone)]
pub struct Ctx {
    pub id: String,
    pub model: String,
    pub created: u64,
    pub usage: Usage,
}

/// One SSE frame. `event` is `None` for Chat, which only uses `data:` lines.
#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    pub event: Option<String>,
    pub data: String,
}

impl Frame {
    pub fn data(data: impl Into<String>) -> Self {
        Self {
            event: None,
            data: data.into(),
        }
    }

    pub fn event(event: &str, data: &Value) -> Self {
        Self {
            event: Some(event.to_owned()),
            data: data.to_string(),
        }
    }

    /// Wire bytes: optional `event:` line, a `data:` line, a blank line.
    pub fn encode(&self) -> String {
        match &self.event {
            Some(e) => format!("event: {e}\ndata: {}\n\n", self.data),
            None => format!("data: {}\n\n", self.data),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Rendered {
    Json(Value),
    Sse(Vec<Frame>),
}

/// Split text into small pieces so clients have to accumulate deltas. Splits on char
/// boundaries, never inside a multi-byte character.
pub fn pieces(text: &str, chars_per_piece: usize) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    chars
        .chunks(chars_per_piece.max(1))
        .map(|c| c.iter().collect())
        .collect()
}

/// Tool arguments as the JSON string OpenAI-style APIs carry them in.
pub fn arguments_string(arguments: &Value) -> String {
    arguments.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pieces_never_split_a_multibyte_char() {
        let p = pieces("héllo wörld ☺️ ok", 3);
        assert_eq!(p.concat(), "héllo wörld ☺️ ok");
        assert!(p.iter().all(|s| s.chars().count() <= 3));
    }

    #[test]
    fn pieces_of_empty_text_is_empty() {
        assert!(pieces("", 8).is_empty());
    }

    #[test]
    fn frame_encoding() {
        assert_eq!(Frame::data("[DONE]").encode(), "data: [DONE]\n\n");
        let f = Frame::event("ping", &serde_json::json!({"type": "ping"}));
        assert_eq!(f.encode(), "event: ping\ndata: {\"type\":\"ping\"}\n\n");
    }
}
