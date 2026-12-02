//! The journal itself: what a key holds, what replaces it, and what a shared
//! handle sees.

use serde_json::json;

use crate::message::{CallId, ToolCall, ToolFunction, ToolName, ToolResultContent};

use super::*;

fn call(id: &str, args: serde_json::Value) -> ToolCall {
    ToolCall::from_wire(
        id,
        ToolFunction::new(ToolName::new("write_file").expect("a tool name"), args),
    )
}

fn effect(id: &str, args: serde_json::Value, text: &str) -> ToolEffect {
    let call = call(id, args);
    ToolEffect {
        key: ToolEffectKey {
            turn: 1,
            call: call.id.clone(),
        },
        result: call.result(vec![ToolResultContent::text(text)]),
        call,
    }
}

#[tokio::test]
async fn a_recorded_effect_reads_back_under_its_key() {
    let journal = MemoryToolJournal::new();
    let recorded = effect("call_1", json!({"path": "a.txt"}), "wrote 5 bytes");
    journal
        .record(recorded.clone())
        .await
        .expect("the effect is recorded");

    assert_eq!(
        journal
            .lookup(&recorded.key)
            .await
            .expect("the journal reads"),
        Some(recorded)
    );
}

#[tokio::test]
async fn an_unknown_key_holds_nothing() {
    let journal = MemoryToolJournal::new();
    assert_eq!(
        journal
            .lookup(&ToolEffectKey {
                turn: 1,
                call: CallId::from_wire("call_1"),
            })
            .await
            .expect("an empty journal reads"),
        None
    );
}

#[tokio::test]
async fn a_turn_is_part_of_the_key_so_ids_may_repeat() {
    let journal = MemoryToolJournal::new();
    let first = effect("call_1", json!({"path": "a.txt"}), "wrote a.txt");
    let mut later = effect("call_1", json!({"path": "b.txt"}), "wrote b.txt");
    later.key.turn = 2;
    journal.record(first.clone()).await.expect("recorded");
    journal.record(later.clone()).await.expect("recorded");

    assert_eq!(
        journal.lookup(&first.key).await.expect("reads"),
        Some(first),
        "the same id on another turn is another effect"
    );
    assert_eq!(
        journal.lookup(&later.key).await.expect("reads"),
        Some(later)
    );
}

#[tokio::test]
async fn recording_under_a_used_key_replaces_it() {
    let journal = MemoryToolJournal::new();
    journal
        .record(effect("call_1", json!({"path": "a.txt"}), "first"))
        .await
        .expect("recorded");
    let replacement = effect("call_1", json!({"path": "a.txt"}), "second");
    journal
        .record(replacement.clone())
        .await
        .expect("recorded again");

    assert_eq!(
        journal.lookup(&replacement.key).await.expect("reads"),
        Some(replacement)
    );
}

#[tokio::test]
async fn a_shared_handle_is_one_journal() {
    let journal = std::sync::Arc::new(MemoryToolJournal::new());
    let shared = std::sync::Arc::clone(&journal);
    let recorded = effect("call_1", json!({"path": "a.txt"}), "wrote 5 bytes");
    ToolJournal::record(&shared, recorded.clone())
        .await
        .expect("recorded through the clone");

    assert_eq!(
        ToolJournal::lookup(&journal, &recorded.key)
            .await
            .expect("reads"),
        Some(recorded)
    );
}

#[test]
fn an_effect_survives_a_serialize_and_read_back() {
    let recorded = effect("call_1", json!({"path": "a.txt"}), "wrote 5 bytes");
    let text = serde_json::to_string(&recorded).expect("an effect serializes");
    let back: ToolEffect = serde_json::from_str(&text).expect("an effect reads back");
    assert_eq!(back, recorded);
}
