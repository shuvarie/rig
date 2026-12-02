//! Xiaomi MiMo's Chat half: reasoning under `reasoning_content`, text,
//! and a tool call. MiMo V2 Flash and Pro read no images.

use riglite::providers::openai::wire::XIAOMIMIMO;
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
    dialect: &XIAOMIMIMO,
    model: riglite::providers::xiaomimimo::MIMO_V2_5,
    other_model: riglite::providers::xiaomimimo::MIMO_V2_6_FLASH,
    text_only_model: Some(riglite::providers::xiaomimimo::MIMO_V2_5_PRO),
    rich,
    rich_deltas,
    interleaved: None,
    has_items: true,
};

riglite::history_conformance_suite! {
    wire: "xiaomimimo",
    fixture: FIXTURE,
}
