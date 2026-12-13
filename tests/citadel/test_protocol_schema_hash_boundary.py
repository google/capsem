"""Citadel guard: every host/guest wire declaration changes the schema hash."""

import ast
import re
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCHEMA_HASH_RATIONALE = """
The exec stream changed from raw bytes to typed frames while its declarations
were absent from capsem-proto's schema hash. Immutable runtime assets then
booted with a new host but failed every exec. Every separately framed
host/guest protocol must be an explicit hash input so compatibility changes
cannot keep the old digest.
""".strip()
REQUIRED_INPUTS = {
    "lib.rs",
    "ipc.rs",
    "terminal.rs",
    "browser.rs",
    "stream.rs",
    "handshake.rs",
    "router.rs",
    "exec_stream.rs",
    "credential_login.rs",
    "dns_session.rs",
}


def _declared_hash_inputs(source: str) -> set[str]:
    tree = ast.parse(source)
    for node in ast.walk(tree):
        if not isinstance(node, ast.Assign):
            continue
        if not any(isinstance(target, ast.Name) and target.id == "files" for target in node.targets):
            continue
        if not isinstance(node.value, (ast.List, ast.Tuple)):
            return set()
        values: set[str] = set()
        for element in node.value.elts:
            if not isinstance(element, ast.Constant) or not isinstance(element.value, str):
                return set()
            values.add(element.value)
        return values
    return set()


def test_every_host_guest_wire_protocol_changes_the_schema_hash() -> None:
    source = (ROOT / "crates/capsem-proto/build.rs").read_text(encoding="utf-8")
    # Rust's list literal is also a valid Python list once the `let` prefix and
    # trailing semicolon are removed. Parse the value instead of accepting a
    # comment or an unused string containing the required filename.
    actual = _rust_hash_inputs(source)
    assert actual >= REQUIRED_INPUTS, (
        f"missing schema-hash inputs: {sorted(REQUIRED_INPUTS - actual)}\n{SCHEMA_HASH_RATIONALE}"
    )


def _rust_hash_inputs(source: str) -> set[str]:
    # rustfmt wraps the list once it grows; the entire declaration is still
    # one literal, and must remain subject to the same AST checks.
    declaration = re.search(r"(?m)^\s*let files = (\[[^\]]*\]);", source)
    if declaration is None:
        return set()
    return _declared_hash_inputs("files = " + declaration.group(1))


def test_proxy_credential_wire_changes_the_proxy_schema_hash() -> None:
    source = (ROOT / "crates/capsem-proto/build.rs").read_text(encoding="utf-8")
    declaration = re.search(r'^\s*write_hash\(\s*"proxy_schema_hash\.txt",\s*&(\[[^\]]*\])', source, re.MULTILINE)
    assert declaration is not None, "missing proxy schema hash declaration"
    actual = _declared_hash_inputs("files = " + declaration.group(1))
    assert "proxy_credentials.rs" in actual, SCHEMA_HASH_RATIONALE


def test_schema_hash_guard_accepts_rustfmt_lists_and_refuses_comments() -> None:
    assert _rust_hash_inputs('let files = ["lib.rs", "ipc.rs"];') == {"lib.rs", "ipc.rs"}
    assert _rust_hash_inputs('let files = [\n    "lib.rs",\n    "ipc.rs",\n];') == {"lib.rs", "ipc.rs"}
    assert _rust_hash_inputs('// let files = ["lib.rs", "ipc.rs"];') == set()
    assert _rust_hash_inputs('let files = ["lib.rs", dynamic];') == set()


def test_schema_hash_guard_rejects_indirect_or_nonliteral_inputs() -> None:
    assert _declared_hash_inputs('files = required + ["exec_stream.rs"]') == set()
    assert _declared_hash_inputs('files = ["lib.rs", dynamic]') == set()
