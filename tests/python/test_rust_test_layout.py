"""Every Rust integration test file is compiled into the crate's one test program (shading#88).

Cargo finds a file directly under `tests/` by itself but builds a whole program for it; a file in
`tests/it/` is compiled only through its `mod` line in `tests/it/main.rs`. Without that line its
tests silently stop running, and nothing else would notice.
"""
from pathlib import Path

import pytest

BKSHADING = Path(__file__).resolve().parents[2] / "bkshading"

# The files that need a process of their own, each with the reason in its header.
OWN_PROCESS = {
    "picture": set(),
    "proto": set(),
    "relay": {"focus_log_74.rs"},
    "service": {"lifecycle_44.rs"},
}


@pytest.mark.parametrize("crate", sorted(OWN_PROCESS))
def test_every_file_in_it_has_its_mod_line(crate):
    it = BKSHADING / crate / "tests" / "it"
    present = {p.stem for p in it.glob("*.rs")} - {"main"}
    present |= {p.parent.name for p in it.glob("*/mod.rs")}
    lines = (it / "main.rs").read_text(encoding="utf-8").splitlines()
    # Nothing but comments and plain `mod` lines: an attribute could switch a file off again.
    declared = [line for line in lines if line and not line.startswith("//")]
    assert sorted(declared) == sorted(f"mod {name};" for name in present)


@pytest.mark.parametrize("crate", sorted(OWN_PROCESS))
def test_only_the_named_files_are_programs_of_their_own(crate):
    tests = BKSHADING / crate / "tests"
    assert {p.name for p in tests.glob("*.rs")} == OWN_PROCESS[crate], (
        "a new test file goes to tests/it/ with a `mod` line in tests/it/main.rs"
    )
    # The picture crate's tests on a graphics card (shading#82) are a target of their own that
    # nothing runs unless it is named.
    want = ["card", "it"] if crate == "picture" else ["it"]
    assert sorted(p.parent.name for p in tests.glob("*/main.rs")) == want
