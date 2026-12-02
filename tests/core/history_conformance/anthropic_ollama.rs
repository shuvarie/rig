//! The Ollama dialect of the Messages wire's history suite. Ollama sends
//! its thinking unsigned and takes it back so.

use riglite::providers::anthropic::wire::OLLAMA;
use riglite::providers::ollama::{GPT_OSS, QWEN3};

use super::anthropic::MessagesHistory;

pub const OLLAMA_MESSAGES_HISTORY: MessagesHistory = MessagesHistory {
    dialect: &OLLAMA,
    model: QWEN3,
    other_model: GPT_OSS,
    text_only_model: None,
    signature: "",
    hosted: false,
};

riglite::history_conformance_suite! {
    wire: "anthropic_ollama",
    fixture: OLLAMA_MESSAGES_HISTORY,
}
