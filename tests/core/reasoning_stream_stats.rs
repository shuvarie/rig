use futures::{StreamExt, stream};
use riglite::agent::agent::RunEvent;
use riglite::completion::{PromptError, Usage};
use riglite::message::{AssistantContent, ToolCall, ToolFunction, ToolResult, ToolResultContent};
use riglite::streaming::StreamRecord;

/// Observations of a streamed run's reasoning, tool and text events.
#[derive(Default)]
struct StreamStats {
    /// Tool-call names in stream order.
    tool_calls_in_stream: Vec<String>,
    /// Number of tool-result events observed.
    tool_results_in_stream: usize,
    /// Text accumulated for the final model turn.
    final_turn_text: String,
    /// Output carried by the agent's final response, when present.
    final_response_text: Option<String>,
    /// Whether the stream emitted an agent final response.
    got_final_response: bool,
}

/// Drain an agent stream into observations, resetting the turn text at each tool result.
async fn collect_stream_stats(
    stream: impl futures::Stream<Item = Result<RunEvent, PromptError>>,
) -> StreamStats {
    let mut stats = StreamStats::default();

    futures::pin_mut!(stream);

    while let Some(item) = stream.next().await {
        match item {
            Ok(RunEvent::ToolCall { ref tool_call, .. }) => {
                stats
                    .tool_calls_in_stream
                    .push(tool_call.function.name.clone().into());
            }
            Ok(RunEvent::Text { ref text, .. }) => {
                stats.final_turn_text.push_str(text);
            }
            Ok(RunEvent::ToolResult { .. }) => {
                stats.tool_results_in_stream += 1;
                stats.final_turn_text.clear();
            }
            Ok(RunEvent::Done(response)) => {
                stats.final_response_text = Some(response.output().to_owned());
                stats.got_final_response = true;
            }
            Ok(_) | Err(_) => {}
        }
    }

    stats
}

/// The text fragment of a stream that opened a text part, flattened into a run
/// event: a consumer sees the fragment, not the item that carried it.
fn text(text: &str) -> RunEvent {
    let items = StreamRecord::parse_prefix(serde_json::json!([
        {"item": "event", "value": {"event": "start", "part": 0, "kind": "text"}},
        {"item": "event", "value": {"event": "text", "part": 0, "text": text}},
    ]))
    .expect("a stream in order")
    .into_items();
    RunEvent::from(items.into_iter().last().expect("the fragment's event"))
}

#[tokio::test]
async fn collect_stream_stats_tracks_only_final_turn_text() {
    let tool_call = ToolCall::from_wire(
        "tool_1",
        ToolFunction::new(
            riglite::message::ToolName::new("get_weather").expect("tool name"),
            serde_json::json!({ "city": "Tokyo" }),
        ),
    );
    let tool_result = ToolResult {
        is_error: false,
        call: tool_call.id.clone(),
        name: tool_call.function.name.clone(),
        content: vec![ToolResultContent::text("72F and sunny")],
    };

    let items = vec![
        Ok(text("Sure! Let me check the weather right away!")),
        Ok(RunEvent::ToolCall { tool_call }),
        Ok(RunEvent::ToolResult { tool_result }),
        Ok(text("It's 72F and sunny in Tokyo.")),
        Ok(RunEvent::final_response(
            vec![AssistantContent::text("It's 72F and sunny in Tokyo.")],
            Usage::default(),
        )),
    ];

    let stats = collect_stream_stats(stream::iter(items)).await;

    assert_eq!(stats.tool_calls_in_stream, vec!["get_weather".to_string()]);
    assert_eq!(stats.tool_results_in_stream, 1);
    assert!(stats.got_final_response, "expected final response event");
    assert_eq!(
        stats.final_turn_text, "It's 72F and sunny in Tokyo.",
        "pre-tool assistant text should not be counted as final-turn text"
    );
    assert_eq!(
        stats.final_response_text.as_deref(),
        Some(stats.final_turn_text.as_str()),
        "final response text should match the final turn's streamed text"
    );
}
