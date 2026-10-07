//! OpenAI Chat Completions: `chat.completion` and `chat.completion.chunk`.
//! Stream shape follows docs/streaming.md: role chunk, deltas, one final chunk that
//! carries `finish_reason` and `usage`, then `data: [DONE]`.

use serde_json::{json, Value};

use super::{arguments_string, pieces, Ctx, Frame, Rendered, Reply};

fn usage(ctx: &Ctx) -> Value {
    json!({
        "prompt_tokens": ctx.usage.input,
        "completion_tokens": ctx.usage.output,
        "total_tokens": ctx.usage.input + ctx.usage.output,
    })
}

pub fn render(ctx: &Ctx, reply: &Reply, stream: bool) -> Rendered {
    if stream {
        Rendered::Sse(frames(ctx, reply))
    } else {
        Rendered::Json(full(ctx, reply))
    }
}

fn call_id(ctx: &Ctx) -> String {
    format!("call_{}", ctx.id)
}

fn full(ctx: &Ctx, reply: &Reply) -> Value {
    let (message, finish) = match reply {
        Reply::Text(t) => (json!({"role": "assistant", "content": t}), "stop"),
        Reply::Tool { name, arguments } => (
            json!({
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": call_id(ctx),
                    "type": "function",
                    "function": {"name": name, "arguments": arguments_string(arguments)},
                }],
            }),
            "tool_calls",
        ),
    };
    json!({
        "id": format!("chatcmpl-{}", ctx.id),
        "object": "chat.completion",
        "created": ctx.created,
        "model": ctx.model,
        "choices": [{"index": 0, "message": message, "finish_reason": finish}],
        "usage": usage(ctx),
    })
}

fn frames(ctx: &Ctx, reply: &Reply) -> Vec<Frame> {
    let chunk = |delta: Value, finish: Value, with_usage: bool| {
        let mut v = json!({
            "id": format!("chatcmpl-{}", ctx.id),
            "object": "chat.completion.chunk",
            "created": ctx.created,
            "model": ctx.model,
            "choices": [{"index": 0, "delta": delta, "finish_reason": finish}],
        });
        if with_usage {
            v["usage"] = usage(ctx);
        }
        Frame::data(v.to_string())
    };

    let mut out = vec![chunk(
        json!({"role": "assistant", "content": ""}),
        Value::Null,
        false,
    )];
    let finish = match reply {
        Reply::Text(t) => {
            for p in pieces(t, 8) {
                out.push(chunk(json!({"content": p}), Value::Null, false));
            }
            "stop"
        }
        Reply::Tool { name, arguments } => {
            // The opening chunk has the name and an empty `arguments`; later chunks with
            // the same index carry the argument text in pieces.
            out.push(chunk(
                json!({"tool_calls": [{
                    "index": 0,
                    "id": call_id(ctx),
                    "type": "function",
                    "function": {"name": name, "arguments": ""},
                }]}),
                Value::Null,
                false,
            ));
            for p in pieces(&arguments_string(arguments), 10) {
                out.push(chunk(
                    json!({"tool_calls": [{"index": 0, "function": {"arguments": p}}]}),
                    Value::Null,
                    false,
                ));
            }
            "tool_calls"
        }
    };
    out.push(chunk(json!({}), json!(finish), true));
    out.push(Frame::data("[DONE]"));
    out
}
