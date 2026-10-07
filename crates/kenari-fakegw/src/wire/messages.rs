//! Anthropic Messages: `message` and the `message_start` .. `message_stop` event
//! stream, with `tool_use` blocks whose input arrives as `input_json_delta`.

use serde_json::{json, Value};

use super::{arguments_string, pieces, Ctx, Frame, Rendered, Reply};

fn message_id(ctx: &Ctx) -> String {
    format!("msg_{}", ctx.id)
}

fn tool_id(ctx: &Ctx) -> String {
    format!("toolu_{}", ctx.id)
}

pub fn render(ctx: &Ctx, reply: &Reply, stream: bool) -> Rendered {
    if stream {
        Rendered::Sse(frames(ctx, reply))
    } else {
        Rendered::Json(full(ctx, reply))
    }
}

fn stop_reason(reply: &Reply) -> &'static str {
    match reply {
        Reply::Text(_) => "end_turn",
        Reply::Tool { .. } => "tool_use",
    }
}

fn full(ctx: &Ctx, reply: &Reply) -> Value {
    let content = match reply {
        Reply::Text(t) => json!([{"type": "text", "text": t}]),
        Reply::Tool { name, arguments } => {
            json!([{"type": "tool_use", "id": tool_id(ctx), "name": name, "input": arguments}])
        }
    };
    json!({
        "id": message_id(ctx),
        "type": "message",
        "role": "assistant",
        "model": ctx.model,
        "content": content,
        "stop_reason": stop_reason(reply),
        "stop_sequence": null,
        "usage": {"input_tokens": ctx.usage.input, "output_tokens": ctx.usage.output},
    })
}

fn frames(ctx: &Ctx, reply: &Reply) -> Vec<Frame> {
    let mut out = vec![
        Frame::event(
            "message_start",
            &json!({"type": "message_start", "message": {
                "id": message_id(ctx),
                "type": "message",
                "role": "assistant",
                "model": ctx.model,
                "content": [],
                "stop_reason": null,
                "stop_sequence": null,
                "usage": {"input_tokens": ctx.usage.input, "output_tokens": 0},
            }}),
        ),
        // Anthropic sends a ping right after message_start; clients must ignore it.
        Frame::event("ping", &json!({"type": "ping"})),
    ];

    let delta = |delta: Value| {
        Frame::event(
            "content_block_delta",
            &json!({"type": "content_block_delta", "index": 0, "delta": delta}),
        )
    };
    match reply {
        Reply::Text(t) => {
            out.push(Frame::event(
                "content_block_start",
                &json!({"type": "content_block_start", "index": 0,
                        "content_block": {"type": "text", "text": ""}}),
            ));
            for p in pieces(t, 8) {
                out.push(delta(json!({"type": "text_delta", "text": p})));
            }
        }
        Reply::Tool { name, arguments } => {
            // `input` starts as `{}`; the real arguments only exist once the
            // partial_json pieces are joined.
            out.push(Frame::event(
                "content_block_start",
                &json!({"type": "content_block_start", "index": 0,
                        "content_block": {"type": "tool_use", "id": tool_id(ctx),
                                          "name": name, "input": {}}}),
            ));
            for p in pieces(&arguments_string(arguments), 10) {
                out.push(delta(
                    json!({"type": "input_json_delta", "partial_json": p}),
                ));
            }
        }
    }
    out.push(Frame::event(
        "content_block_stop",
        &json!({"type": "content_block_stop", "index": 0}),
    ));
    out.push(Frame::event(
        "message_delta",
        &json!({"type": "message_delta",
                "delta": {"stop_reason": stop_reason(reply), "stop_sequence": null},
                "usage": {"input_tokens": ctx.usage.input, "output_tokens": ctx.usage.output}}),
    ));
    out.push(Frame::event(
        "message_stop",
        &json!({"type": "message_stop"}),
    ));
    out
}
