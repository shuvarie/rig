# agent_run_stepper

A downstream crate that steps the sans-IO `AgentRun` by hand with the library's
default features off, to prove that the run layer needs no futures runtime: it
depends on `riglite`, and the root guard
(`tests/core/agent_run_stepper.rs`) permits that.

It proves one property of the run layer, that it is sans-IO, and nothing about
hosts.
