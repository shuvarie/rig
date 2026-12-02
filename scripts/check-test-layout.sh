#!/usr/bin/env bash
# Test modules are sibling files, never inline blocks.
#
# AGENTS.md states the rule; this script is what makes it hold now that the
# task runner that enforced it is gone. Rustc cannot check it: both
# `#[cfg(test)] mod tests { ... }` and `#[cfg(test)] mod tests;` compile, and
# only the second keeps a file's production code readable.
#
# What is checked:
#
#   1. No inline `#[cfg(test)] mod ... {` block under `src/`.
#   2. Every `#[cfg(test)] mod <name>;` names a file that exists, resolved the
#      way rustc resolves it: a module declared in `foo.rs` looks in
#      `foo/<name>.rs`, and one declared in `lib.rs` or `mod.rs` looks in
#      `<name>.rs` beside it. Rustc catches a missing file too, but only in a
#      target that builds the module, so a suite no run reaches would hide it.
#
# What is not checked: the module's name. A module that owns several suites
# (`journal_tests`, `steer_tests`) is a sibling file like any other, and naming
# every one of them `tests` is more than the rule asks for.
#
# Run from the repository root:
#
#     scripts/check-test-layout.sh
set -euo pipefail

cd "$(dirname "$0")/.."

python3 - <<'PY'
"""Report test modules that are inline blocks or whose file is missing."""
import pathlib
import re
import sys

INLINE = re.compile(r"^\s*#\[cfg\(test\)\]\s*mod\s+([A-Za-z0-9_]+)\s*\{")
ATTRIBUTE = re.compile(r"^\s*#\[cfg\(test\)\]\s*$")
MODULE = re.compile(r"^\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+([A-Za-z0-9_]+)\s*(;|\{)")

failures = 0


def fail(message):
    global failures
    failures += 1
    print(f"check-test-layout: {message}", file=sys.stderr)


def module_dir(path):
    """The directory rustc searches for this file's child modules."""
    if path.name in ("lib.rs", "mod.rs", "main.rs"):
        return path.parent
    return path.parent / path.stem


for path in sorted(pathlib.Path("src").rglob("*.rs")):
    lines = path.read_text(encoding="utf-8").splitlines()
    for number, line in enumerate(lines, start=1):
        inline = INLINE.match(line)
        if inline:
            fail(
                f"{path}:{number} declares `mod {inline.group(1)}` inline: "
                "move the body to a sibling file"
            )
            continue

        match = MODULE.match(line)
        if not match:
            continue

        # The attribute may be above the declaration, with other attributes
        # between the two.
        above = number - 2
        attributed = False
        while above >= 0 and lines[above].strip().startswith("#["):
            if ATTRIBUTE.match(lines[above]):
                attributed = True
                break
            above -= 1
        if not attributed:
            continue

        name, terminator = match.group(1), match.group(2)
        if terminator == "{":
            fail(f"{path}:{number} declares `mod {name}` inline: move the body to a sibling file")
            continue

        searched = module_dir(path)
        sibling = searched / f"{name}.rs"
        nested = searched / name / "mod.rs"
        if not sibling.is_file() and not nested.is_file():
            fail(
                f"{path}:{number} declares `mod {name};` but neither {sibling} "
                f"nor {nested} exists"
            )

if failures:
    print(f"check-test-layout: {failures} failure(s)", file=sys.stderr)
    sys.exit(1)
print("check-test-layout: ok")
PY
