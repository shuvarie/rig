# scripts

The checks CI runs, and one manual check it cannot afford.

- `check-dep-budget.sh` — the dependency budget. Fails when the default closure
  exceeds its crate budget, when a database, object store, TUI, terminal or
  Bevy dependency reaches the closure or is declared outside a feature, when a
  cloud SDK is declared without `optional = true`, or when a feature that pulls
  a dependency has no measured ceiling or exceeds it. CI: `budget`.
- `check-test-layout.sh` — test modules are sibling files, never inline blocks.
  Fails on an inline `#[cfg(test)] mod ... { }` under `src/`, or on a test
  module declaration whose file does not exist. CI: `budget`.
- `check-dependency-floors.py` — downgrades every direct dependency to its
  declared floor and checks the workspace still builds. Not run in CI: it
  rewrites the whole lockfile in a temporary copy and rebuilds, which is minutes
  of work. Run it before changing a floor in the manifest. Its own tests are
  `test_dependency_floors.py` (`python3 scripts/test_dependency_floors.py`).
