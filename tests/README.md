# Test Suites

Run the smallest useful local check for changed behavior and leave comprehensive
execution to CI; see [DEVELOPING.md](../DEVELOPING.md) for the command list,
review, and publication.

The crate links its integration tests into one binary, `integration`, whose root
`tests/integration/main.rs` declares one module per suite. A suite's tests are
named after its module, so select one with a `cargo test --test integration
<suite>::` name filter. `websocket_off_runtime` and `off_runtime_ownership` stay
binaries of their own: they assert the calling thread has no tokio runtime.
Tests that start a nested Cargo build are `#[ignore]`d; CI's `guards` lane runs
them.

Provider suites:

- Live suites are modules of that binary: `tests/providers/<provider>/`. They
  are `#[ignore]`d tests that require a real service.
- The `core` suite (`tests/core/`) holds provider-agnostic behaviour tests and
  the guards that scan the source tree, which need the repository root.
- The `integrations` suite (`tests/integration/integrations.rs`) holds the root
  Bedrock integrations. Vector stores are traits in the library; their backends
  are not part of this tree.

Recorded provider replies live in `tests/fixtures/cassettes/<provider>/` and are
read, never written: the wire tests decode them with
`riglite::test_utils::raw_parity::recorded_reply`, and
`riglite::test_utils::provider_extensions::recorded_reply` is the shared loader.
The cassette engine that recorded them is gone; these are fixtures now.

## Testing Doctrine

**Recorded provider traffic is the default evidence; provider APIs are the
ultimate judge of whether the code is correct.** Every genuine pre-existing
streaming bug found during the #2258 refactor was found by live recording,
not by the synthetic corpus — a corpus written alongside an abstraction
encodes the team's model of the wire and structurally cannot falsify it.

- **Cassette-first.** New provider behavior gets a cassette-backed test.
  A unit test still earns its place — for internal behavior that is
  definitory rather than observed — but each unit test of provider-facing
  behavior should say (in its doc comment) why it isn't, or can't be, a
  cassette test. Recording needs API keys and isn't trivial; writing the
  cassette test a contributor couldn't is core maintainer work.
- **Record first, derive the assertion, review the derivation.** Prefer
  assertions generated from a replay of real traffic and then reviewed over
  assertions hand-authored from documentation — hand-authored expectations
  encode the same model of the wire the code under test does.
- **Assert on the request boundary too.** A frozen cassette replays the
  provider's *responses*; it cannot by itself catch outbound drift in the
  requests the live code builds. The cassette harness matches each request
  body against the recorded one, so a request-shape regression fails as a
  404 mock miss — treat that as a first-class assertion, and when a change
  intentionally alters a request, update the recorded body deliberately and
  say so. (This is exactly what caught fabricated ids reaching request
  serializers in #2258.) Body matching compares key-sorted canonical JSON,
  so map reordering is invisible to it (Layer 0's determinism check below
  exists for that), and a cassette cannot notice the provider changing its
  behavior after record time (Layer 3 exists for that).
- **Never weaken a cassette to make it pass.** Update assertions and
  recordings to the new intended behavior, or re-record; a scrubbed value
  must redact real data, never invent data that was not recorded.

## Core Tests

Start with the owning package and a test-name filter. Confirm that the filter
actually ran the intended tests; a successful command running zero tests is not
verification.

```bash
cargo nextest run --locked --profile local -p riglite --lib <test-name-filter>
cargo test --locked -p riglite --lib <test-name-filter>
cargo test --locked -p riglite --test integration <provider>::<test-name-filter>
cargo clippy --locked -p riglite --all-features --tests -- -D warnings
```

The Clippy command is useful for core test changes involving lint-sensitive
patterns, not a mandatory check for every edit. Use the owning package and
relevant features for other changes. Broader facade test commands:

```bash
cargo test -p riglite --test integration core::  # provider-agnostic core tests
cargo test -p riglite                      # all default non-ignored root-crate tests
cargo test -p riglite --all-features       # same, with all root crate features
```

### Fallible test assertions

Workspace Clippy denies `panic_in_result_fn`: `assert!` and `assert_eq!` inside
a test returning `Result` fail that check even when the test itself passes.
Use `anyhow::ensure!(actual == expected, "value changed")` in such tests,
alongside `?` for fallible setup. Preserve each assertion's condition; do not
add lint suppressions or weaken the test. Unit-returning tests can keep their
existing assertion style.

### Core feature isolation

The core crate's dev-dependency on itself enables `test-utils`, `websocket`,
and its default features. Consequently, a core unit-test run with
`--no-default-features` does not prove those features are absent. For an actual
feature-disabled library check, select core alone without test targets:

```bash
cargo check --locked -p riglite --no-default-features --lib
```

When the change needs WASM coverage and the target is installed, add
`--target wasm32-unknown-unknown`. Keep runtime test coverage and compilation
coverage distinct in the report.

## Fixtures

Recorded provider replies live in `tests/fixtures/cassettes/<provider>/` and are
**read only**: the wire tests decode them, and the engine that recorded them was
deleted with the cassette machinery. There is nothing to re-record with, so a
fixture that no longer matches is fixed in the test or left alone; never edit one
to make a test pass.

The live suites are the authority on whether a decoding is correct. A fixture
only pins what a provider already sent.

## Live provider tests

Live provider tests use real APIs, local model servers, or account credentials.
They are `#[ignore]`d, and each names the variables it needs in its ignore
reason.

```bash
# one provider suite
cargo test -p riglite --test integration openrouter:: -- --ignored --nocapture --test-threads=1
# one ignored test
cargo test -p riglite --test integration responses_document_file_id_roundtrip_live \
  -- --ignored --nocapture --test-threads=1
```

Use the environment variables the ignore reason names, such as
`OPENROUTER_API_KEY`, `MISTRAL_API_KEY`, `GROQ_API_KEY`, `XAI_API_KEY` or
`HUGGINGFACE_API_KEY`, or a local service such as Ollama or llama.cpp
(`llama-server`, which also serves a `.llamafile`).

## Local model artifacts

The candle provider's model-contract suite needs a checkpoint on disk and is
`#[ignore]`d. Point `RIG_CANDLE_TEST_MODEL_DIR` at one and run the suite with
`--ignored`; it loads the model once per binary, so run it serially.

## Integration tests

External-service tests are modules of the `integration` target, gated by the
feature their service needs, and `#[ignore]`d because they need credentials or a
pre-provisioned service. Bedrock needs AWS credentials and access to the models
its module names.

```bash
cargo test -p riglite --features bedrock --test integration integrations::bedrock \
  -- --ignored --nocapture --test-threads=1
```

## Guards

Three tests build a fixture workspace of their own and are `#[ignore]`d so the
inner loop does not pay for a nested Cargo build. CI's `guards` lane runs them,
because a guard nobody runs is not a guard:

| Test | What it holds |
| --- | --- |
| `core::agent_run_stepper` | `AgentRun` is steppable by a host with default features off: no runtime, transport or MCP client in its graph |
| `transport::middleware_features` | one middleware client per TLS selector, and each activates exactly one backend |
| `engine::macro_hygiene` | an exported macro works through a renamed dependency and needs no `tracing` of its own |

```bash
cargo test --test integration -- --ignored agent_run_stepper
cargo test --test transport -- --ignored middleware_features
cargo test --test engine -- --ignored macro_hygiene
```

Their fixtures live in `tests/fixtures/` as standalone workspaces, so each
resolves its own feature graph instead of the workspace's unified one.
