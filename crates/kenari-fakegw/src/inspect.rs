//! What a request body tells the script: model, streaming, tool count, image parts,
//! and whether this is the follow-up turn that carries a tool result.

use serde_json::Value;

use crate::wire::Wire;

#[derive(Debug, Default, PartialEq)]
pub struct Seen {
    pub model: Option<String>,
    pub stream: bool,
    pub tools: usize,
    pub has_image: bool,
    /// Text of the tool result when the conversation's last turn is a tool result.
    /// Only the last turn counts: a session that used a tool earlier and then got a
    /// new user prompt must be answered as a fresh request.
    pub tool_result: Option<String>,
}

pub fn inspect(wire: Wire, body: &Value) -> Seen {
    let history = match wire {
        Wire::Chat | Wire::Messages => body.get("messages"),
        Wire::Responses => body.get("input"),
    };
    Seen {
        model: body.get("model").and_then(Value::as_str).map(str::to_owned),
        stream: body.get("stream").and_then(Value::as_bool).unwrap_or(false),
        tools: body
            .get("tools")
            .and_then(Value::as_array)
            .map_or(0, Vec::len),
        has_image: history.is_some_and(contains_image),
        tool_result: history.and_then(|h| last_tool_result(wire, h)),
    }
}

/// Image parts by wire: Chat `image_url`, Responses `input_image`, Messages `image`.
/// Only the conversation is searched, never `tools`, so a JSON schema that happens to
/// say `"type": "image"` is not mistaken for an attachment.
fn contains_image(v: &Value) -> bool {
    match v {
        Value::Object(map) => {
            let typed = matches!(
                map.get("type").and_then(Value::as_str),
                Some("image_url" | "input_image" | "image")
            );
            typed || map.values().any(contains_image)
        }
        Value::Array(items) => items.iter().any(contains_image),
        _ => false,
    }
}

fn last_tool_result(wire: Wire, history: &Value) -> Option<String> {
    let items = history.as_array()?;
    let last = items.last()?;
    match wire {
        Wire::Chat => {
            let is_tool = last.get("role").and_then(Value::as_str) == Some("tool");
            is_tool.then(|| text_of(last.get("content").unwrap_or(&Value::Null)))
        }
        Wire::Responses => {
            let is_output =
                last.get("type").and_then(Value::as_str) == Some("function_call_output");
            is_output.then(|| text_of(last.get("output").unwrap_or(&Value::Null)))
        }
        Wire::Messages => {
            let blocks = last.get("content")?.as_array()?;
            let results: Vec<String> = blocks
                .iter()
                .filter(|b| b.get("type").and_then(Value::as_str) == Some("tool_result"))
                .map(|b| text_of(b.get("content").unwrap_or(&Value::Null)))
                .collect();
            (!results.is_empty()).then(|| results.join("\n"))
        }
    }
}

/// Flatten a string or a list of `{type:"text"|"output_text", text}` parts to text.
fn text_of(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn counts_tools_and_reads_model_and_stream() {
        let s = inspect(
            Wire::Chat,
            &json!({"model": "m", "stream": true, "tools": [{}, {}],
                    "messages": [{"role": "user", "content": "hi"}]}),
        );
        assert_eq!(s.model.as_deref(), Some("m"));
        assert!(s.stream);
        assert_eq!(s.tools, 2);
        assert!(!s.has_image);
        assert_eq!(s.tool_result, None);
    }

    #[test]
    fn finds_image_parts_on_each_wire() {
        let chat = json!({"messages": [{"role": "user", "content": [
            {"type": "text", "text": "look"},
            {"type": "image_url", "image_url": {"url": "data:image/png;base64,AA=="}}]}]});
        let resp = json!({"input": [{"role": "user", "content": [
            {"type": "input_image", "image_url": "data:image/png;base64,AA=="}]}]});
        let msgs = json!({"messages": [{"role": "user", "content": [
            {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "AA=="}}]}]});
        assert!(inspect(Wire::Chat, &chat).has_image);
        assert!(inspect(Wire::Responses, &resp).has_image);
        assert!(inspect(Wire::Messages, &msgs).has_image);
    }

    #[test]
    fn a_schema_in_tools_is_not_an_image() {
        let s = inspect(
            Wire::Messages,
            &json!({"messages": [{"role": "user", "content": "x"}],
                    "tools": [{"name": "t", "input_schema": {"type": "image"}}]}),
        );
        assert!(!s.has_image);
    }

    #[test]
    fn tool_result_only_when_last_turn() {
        let chat_done = json!({"messages": [
            {"role": "user", "content": "go"},
            {"role": "assistant", "tool_calls": []},
            {"role": "tool", "tool_call_id": "c", "content": "42"}]});
        assert_eq!(
            inspect(Wire::Chat, &chat_done).tool_result.as_deref(),
            Some("42")
        );
        let chat_new_turn = json!({"messages": [
            {"role": "tool", "tool_call_id": "c", "content": "42"},
            {"role": "user", "content": "next"}]});
        assert_eq!(inspect(Wire::Chat, &chat_new_turn).tool_result, None);

        let resp = json!({"input": [
            {"type": "function_call", "call_id": "c", "name": "n", "arguments": "{}"},
            {"type": "function_call_output", "call_id": "c", "output": "ok"}]});
        assert_eq!(
            inspect(Wire::Responses, &resp).tool_result.as_deref(),
            Some("ok")
        );
        assert_eq!(
            inspect(Wire::Responses, &json!({"input": "plain string"})).tool_result,
            None
        );

        let msgs = json!({"messages": [
            {"role": "user", "content": "go"},
            {"role": "assistant", "content": [{"type": "tool_use", "id": "t", "name": "n", "input": {}}]},
            {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "t", "content": [{"type": "text", "text": "done"}]}]}]});
        assert_eq!(
            inspect(Wire::Messages, &msgs).tool_result.as_deref(),
            Some("done")
        );
    }

    #[test]
    fn garbage_bodies_do_not_panic() {
        for body in [json!(null), json!([]), json!({"messages": "x", "tools": 3})] {
            let s = inspect(Wire::Chat, &body);
            assert_eq!(s.tools, 0);
            assert_eq!(s.tool_result, None);
        }
    }
}
