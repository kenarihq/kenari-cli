//! OpenAI Responses: the `response` object and its event stream. Event set follows
//! docs/streaming.md: no `response.in_progress` and no `content_part.*` events, which
//! the real gateway does not send either, so a client that needs them fails here first.

use serde_json::{json, Value};

use super::{arguments_string, pieces, Ctx, Frame, Rendered, Reply};

pub fn render(ctx: &Ctx, reply: &Reply, stream: bool) -> Rendered {
    if stream {
        Rendered::Sse(frames(ctx, reply))
    } else {
        Rendered::Json(response_obj(
            ctx,
            "completed",
            output_items(ctx, reply),
            true,
        ))
    }
}

fn response_id(ctx: &Ctx) -> String {
    format!("resp_{}", ctx.id)
}

fn message_item(ctx: &Ctx, text: &str, status: &str) -> Value {
    let content = if status == "completed" {
        json!([{"type": "output_text", "text": text, "annotations": []}])
    } else {
        json!([])
    };
    json!({"id": format!("msg_{}", ctx.id), "type": "message", "status": status,
           "role": "assistant", "content": content})
}

fn call_item(ctx: &Ctx, name: &str, arguments: &str, status: &str) -> Value {
    json!({"id": format!("fc_{}", ctx.id), "type": "function_call", "status": status,
           "call_id": format!("call_{}", ctx.id), "name": name, "arguments": arguments})
}

fn output_items(ctx: &Ctx, reply: &Reply) -> Vec<Value> {
    match reply {
        Reply::Text(t) => vec![message_item(ctx, t, "completed")],
        Reply::Tool { name, arguments } => {
            vec![call_item(
                ctx,
                name,
                &arguments_string(arguments),
                "completed",
            )]
        }
    }
}

/// The full `response` object. The SDKs' response models require the non-obvious
/// fields (`parallel_tool_calls`, `tool_choice`, `tools`), so they are always present.
fn response_obj(ctx: &Ctx, status: &str, output: Vec<Value>, with_usage: bool) -> Value {
    let usage = if with_usage {
        json!({
            "input_tokens": ctx.usage.input,
            "input_tokens_details": {"cached_tokens": 0},
            "output_tokens": ctx.usage.output,
            "output_tokens_details": {"reasoning_tokens": 0},
            "total_tokens": ctx.usage.input + ctx.usage.output,
        })
    } else {
        Value::Null
    };
    json!({
        "id": response_id(ctx),
        "object": "response",
        "created_at": ctx.created,
        "status": status,
        "model": ctx.model,
        "output": output,
        "error": null,
        "incomplete_details": null,
        "parallel_tool_calls": true,
        "tool_choice": "auto",
        "tools": [],
        "usage": usage,
    })
}

fn frames(ctx: &Ctx, reply: &Reply) -> Vec<Frame> {
    let mut seq = 0u64;
    let mut out: Vec<Frame> = Vec::new();
    let mut push = |kind: &str, mut body: Value| {
        body["type"] = json!(kind);
        body["sequence_number"] = json!(seq);
        seq += 1;
        out.push(Frame::event(kind, &body));
    };

    push(
        "response.created",
        json!({"response": response_obj(ctx, "in_progress", vec![], false)}),
    );
    let item_id;
    match reply {
        Reply::Text(t) => {
            item_id = format!("msg_{}", ctx.id);
            push(
                "response.output_item.added",
                json!({"output_index": 0, "item": message_item(ctx, "", "in_progress")}),
            );
            for p in pieces(t, 8) {
                push(
                    "response.output_text.delta",
                    json!({"item_id": item_id, "output_index": 0, "content_index": 0, "delta": p}),
                );
            }
        }
        Reply::Tool { name, arguments } => {
            item_id = format!("fc_{}", ctx.id);
            let args = arguments_string(arguments);
            push(
                "response.output_item.added",
                json!({"output_index": 0, "item": call_item(ctx, name, "", "in_progress")}),
            );
            for p in pieces(&args, 10) {
                push(
                    "response.function_call_arguments.delta",
                    json!({"item_id": item_id, "output_index": 0, "delta": p}),
                );
            }
            push(
                "response.function_call_arguments.done",
                json!({"item_id": item_id, "output_index": 0, "arguments": args}),
            );
        }
    }
    let items = output_items(ctx, reply);
    push(
        "response.output_item.done",
        json!({"output_index": 0, "item": items[0]}),
    );
    push(
        "response.completed",
        json!({"response": response_obj(ctx, "completed", items, true)}),
    );
    out
}
