use std::convert::Infallible;

use riglite::tool::{Tool, ToolContext, ToolEmbedding};
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
struct Arguments {
    value: String,
}

struct StableTool;

impl Tool for StableTool {
    const NAME: &'static str = "stable_tool";
    type Args = Arguments;
    type Output = String;
    type Error = Infallible;

    fn description(&self) -> String {
        "stable tool".to_string()
    }

    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {"value": {"type": "string"}},
            "required": ["value"]
        })
    }

    async fn call(
        &self,
        _: &mut ToolContext,
        arguments: Self::Args,
    ) -> Result<Self::Output, Self::Error> {
        Ok(arguments.value)
    }
}

#[derive(Clone, Deserialize, Serialize)]
struct StableContext {
    label: String,
}

impl riglite::tool::ContextValue for StableContext {
    const KEY: &'static str = "fixture.stable-context.v1";
}

impl ToolEmbedding for StableTool {
    type InitError = Infallible;
    type Context = StableContext;
    type State = ();

    fn embedding_docs(&self) -> Vec<String> {
        vec!["stable portable document".to_string()]
    }

    fn context(&self) -> Self::Context {
        StableContext {
            label: "stable".to_string(),
        }
    }

    fn init(_state: Self::State, _context: Self::Context) -> Result<Self, Self::InitError> {
        Ok(Self)
    }
}

// The tool contract is reachable through every explicit path, in every
// feature combination (including `--no-default-features`).
fn assert_root_tool<T: riglite::tool::Tool>() {}
fn assert_prelude_tool<T: riglite::prelude::Tool>() {}

/// A context value written by hand: the derive macro this fixture used to pin
/// is gone with the single-package refactor, so the trait impl is the only
/// spelling there is.
#[derive(Serialize, Deserialize)]
struct DerivedContext(String);

impl riglite::tool::ContextValue for DerivedContext {
    const KEY: &'static str = "fixture.derived-context.v1";
}

fn main() {
    {
        let mut derived = riglite::tool::ToolContext::new();
        derived.insert(DerivedContext("derived".into())).unwrap();
        assert_eq!(derived.require::<DerivedContext>().unwrap().0, "derived");
    }

    let mut context = riglite::tool::ToolContext::new();
    context
        .insert(StableContext {
            label: "facade".into(),
        })
        .unwrap();
    assert_eq!(context.require::<StableContext>().unwrap().label, "facade");
    assert_root_tool::<StableTool>();
    assert_prelude_tool::<StableTool>();

    let dynamic = riglite::tool::DynamicTool::new(
        riglite::message::ToolName::new("dynamic").unwrap(),
        "context-free dynamic tool",
        serde_json::json!({"type": "object"}),
        |arguments| Box::pin(async move { Ok(riglite::tool::ToolOutput::json(arguments)) }),
    );
    let _ = &dynamic;

    fn assert_classic_tool<T: riglite::tool::Tool>() {}
    assert_classic_tool::<StableTool>();
}

