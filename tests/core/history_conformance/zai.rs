//! Z.AI's Chat half: GLM reasoning under `reasoning_content`, text, and a
//! tool call. GLM vision models put `v` after the version; the rest read
//! no images.

use riglite::providers::openai::wire::ZAI;
use serde_json::{Value, json};

use super::chat::{ChatHistory, call, call_deltas};

fn rich() -> Value {
    json!({
        "role": "assistant",
        "content": "looking it up",
        "reasoning_content": "plan the lookup",
        "tool_calls": [call()],
    })
}

fn rich_deltas() -> Vec<Value> {
    let mut deltas = vec![
        json!({"role": "assistant", "reasoning_content": "plan "}),
        json!({"reasoning_content": "the lookup"}),
        json!({"content": "looking it up"}),
    ];
    deltas.extend(call_deltas());
    deltas
}

pub const FIXTURE: ChatHistory = ChatHistory {
    dialect: &ZAI,
    model: riglite::providers::zai::GLM_4_5V,
    other_model: riglite::providers::zai::GLM_4_6,
    text_only_model: Some(riglite::providers::zai::GLM_4_6),
    rich,
    rich_deltas,
    interleaved: None,
    has_items: true,
};

riglite::history_conformance_suite! {
    wire: "zai",
    fixture: FIXTURE,
}
