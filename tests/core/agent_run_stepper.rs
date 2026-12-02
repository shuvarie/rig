//! `AgentRun` is hostable without the crate's futures driver: a downstream
//! crate depending on `rig` with default features off can build a run from a
//! `RunSpec`, step it (`next_step` / `model_response` / `tool_results`),
//! prepare each request and dispatch tools by name — with no async runtime,
//! transport or MCP client in its graph. This is the seam a second driver (an
//! ECS schedule, a job system) that keeps `AgentRun` as the loop needs.
//!
//! The fixture at `tests/fixtures/agent_run_stepper` is *run*, not just
//! checked; its dependency graph is read back through `cargo metadata` so the
//! guard fails the day a runtime creeps into rig-agent's default-off graph.

use std::{path::PathBuf, process::Command};

fn fixture_manifest() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/agent_run_stepper/Cargo.toml")
}

fn target_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/agent-run-stepper-fixture")
}

#[test]
#[ignore = "a nested Cargo build, run by CI's `guards` lane"]
fn agent_run_is_steppable_without_the_futures_driver() -> Result<(), Box<dyn std::error::Error>> {
    // CI compiles the fixture with warnings denied; do the same here so a
    // warning in the fixture fails locally, not on the runner. `--locked`
    // fails on a stale fixture lock instead of rewriting the tracked file.
    let output = Command::new(env!("CARGO"))
        .env("RUSTFLAGS", "-D warnings")
        .args(["run", "--quiet", "--locked", "--manifest-path"])
        .arg(fixture_manifest())
        .arg("--target-dir")
        .arg(target_dir())
        .output()?;
    if !output.status.success() {
        return Err(format!(
            "agent-run stepper fixture failed:\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        )
        .into());
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    if !stdout.contains("agent-run-stepper: ok") {
        return Err(format!("fixture did not report success:\n{stdout}").into());
    }
    Ok(())
}

#[test]
#[ignore = "a nested Cargo build, run by CI's `guards` lane"]
fn agent_run_stepper_fixture_graph_is_runtime_free() -> Result<(), Box<dyn std::error::Error>> {
    let output = Command::new(env!("CARGO"))
        .args([
            "metadata",
            "--locked",
            "--format-version",
            "1",
            "--manifest-path",
        ])
        .arg(fixture_manifest())
        .output()?;
    if !output.status.success() {
        return Err(format!(
            "cargo metadata failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    let metadata: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    let names: Vec<&str> = metadata["packages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|package| package["name"].as_str())
        .collect();
    if !names.contains(&"rig") {
        return Err("fixture graph should contain `rig`".into());
    }
    // The run state machine and nothing that drives IO: a runtime, a transport
    // or an MCP client appearing here means the sans-IO seam leaked.
    for forbidden in ["tokio", "reqwest", "rmcp"] {
        if names.contains(&forbidden) {
            return Err(format!(
                "`{forbidden}` reached the agent-run stepper fixture's dependency graph"
            )
            .into());
        }
    }
    Ok(())
}
