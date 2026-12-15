"""Internal MessagePack must have one typed, sparse protocol owner.

An untyped encoder can quietly turn a default into stored nulls or arrays, or
emit positional MessagePack whose fields cannot be omitted safely. Catch that
source shape before the expensive build, alongside the encoded-key Rust tests.
"""

from __future__ import annotations

import re
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
PROTOCOL = ROOT / "crates/capsem-proto/src"
ENCODER_OWNERS = {
    Path("crates/capsem-proto/src/lib.rs"),
    # Shared bounded final-frame/record encoder, reused by foundation IPC.
    Path("crates/capsem-proto/src/framing.rs"),
    Path("crates/capsem-proto/src/exec_stream.rs"),
    Path("crates/capsem-proto/src/stream.rs"),
    Path("crates/capsem-proto/src/mcp_aggregator.rs"),
    Path("crates/capsem-proto/src/repeated.rs"),
    Path("crates/capsem-proto/src/forensic.rs"),
    Path("crates/capsem-proto/src/ledger_counters.rs"),
    Path("crates/capsem-proto/src/host_session.rs"),
    Path("crates/capsem-foundation/src/ipc_channel.rs"),
    Path("crates/capsem-foundation/src/ipc_handshake.rs"),
}
DURABLE_ENCODER_OWNERS = {
    Path("crates/capsem-bench/src/store.rs"): (
        "The benchmark store owns schema-versioned measurement persistence in its "
        "SQLite database. Named MessagePack retains its typed measurement facts, "
        "not gateway or IPC DTOs; storage remains with the benchmark owner."
    ),
    Path("crates/capsem-core/src/terminal/checkpoint.rs"): (
        "The terminal engine owns versioned, bounded Alacritty model/parser suspend "
        "checkpoints. These are local durable continuation, not gateway or IPC DTOs; "
        "keeping engine internals out of capsem-proto avoids reversing ownership."
    ),
}
TYPE_START = re.compile(r"\b(?:pub(?:\([^)]*\))?\s+)?(?:struct|enum)\s+\w+[^;]*\{")
FIELD = re.compile(r"\b(?:pub\s+)?\w+\s*:\s*Option<")
ENCODER = re.compile(r"rmp_serde::(?:to_vec(?:_named)?|encode::write(?:_named)?|Serializer)\b")

SPARSE_MSGPACK_RATIONALE = """\
Capsem-owned MessagePack must use named, typed capsem-proto fields with
paired serde(default, skip_serializing_if) for optional/default values.
Unpaired defaults write empty/null bytes; positional or ad-hoc encoders
silently evade that contract. Keep transport framing in its existing owners.
"""


def wire_type_sources(root: Path) -> list[Path]:
    """Include future production protocol modules, not only today's file list."""
    return sorted(
        path
        for path in root.rglob("*.rs")
        if "tests" not in path.relative_to(root).parts and path.name != "tests.rs"
    )


def default_field_violations(source: str) -> list[str]:
    """Return defaultable wire fields whose omission/decoding pair is incomplete."""
    violations: list[str] = []
    depth = 0
    serializes = False
    deserializes = False
    type_attributes: list[str] = []
    type_attribute_open = False
    attributes: list[str] = []
    attribute_open = False
    for number, original in enumerate(source.splitlines(), 1):
        line = original.split("//", 1)[0].strip()
        if depth == 0:
            if line.startswith("#[") or type_attribute_open:
                type_attributes.append(line)
                type_attribute_open = not line.endswith(")]")
                continue
            if TYPE_START.search(line):
                depth = line.count("{") - line.count("}")
                derives = " ".join(type_attributes)
                serializes = "Serialize" in derives
                deserializes = "Deserialize" in derives
                type_attributes.clear()
            elif line:
                type_attributes.clear()
            continue
        if line.startswith("#[serde(") or attribute_open:
            attributes.append(line)
            attribute_open = not line.endswith(")]")
        elif line.startswith("#[") or not line:
            pass
        else:
            attrs = " ".join(attributes)
            missing_pair = "default" not in attrs or "skip_serializing_if" not in attrs
            optional = FIELD.search(line) is not None
            missing_omission = serializes and (
                (optional and missing_pair) or ("default" in attrs and "skip_serializing_if" not in attrs)
            )
            missing_default = deserializes and optional and "default" not in attrs
            if missing_omission or missing_default:
                violations.append(f"line {number}: {line}")
            attributes.clear()
        depth += line.count("{") - line.count("}")
    return violations


def encoder_violations(relative: Path, source: str) -> list[str]:
    if "/tests/" in f"/{relative.as_posix()}/" or relative.name == "tests.rs":
        return []
    if relative not in ENCODER_OWNERS and relative not in DURABLE_ENCODER_OWNERS:
        return (
            [f"{relative}: MessagePack codec outside protocol/framing owner"]
            if "rmp_serde" in source
            else []
        )
    calls = ENCODER.findall(source)
    return [
        f"{relative}: positional MessagePack encoder"
        for call in calls
        if call in ("rmp_serde::to_vec", "rmp_serde::encode::write")
    ]


def test_guard_rejects_missing_omission_and_wild_encoding() -> None:
    missing = "#[derive(Serialize)]\npub struct Event {\n    pub value: Option<String>,\n}"
    assert default_field_violations(missing) == ["line 3: pub value: Option<String>,"]
    default_scalar = (
        "#[derive(Serialize, Deserialize)]\npub struct Event {\n    #[serde(default)]\n    pub count: u64,\n}"
    )
    assert default_field_violations(default_scalar) == ["line 4: pub count: u64,"]
    decode_only = "#[derive(Deserialize)]\nstruct Input {\n    #[serde(default)]\n    tag: Option<String>,\n}"
    assert not default_field_violations(decode_only)
    assert default_field_violations(decode_only.replace("#[serde(default)]", "")) == [
        "line 4: tag: Option<String>,"
    ]
    multiline = (
        "#[derive(\n    Serialize,\n)]\n"
        "pub struct Event {\n    #[serde(\n        default,\n    )]\n    pub count: u64,\n}"
    )
    assert default_field_violations(multiline) == ["line 8: pub count: u64,"]
    fixed_record = "pub enum FixedRecord {\n    Answer { value: Option<String> },\n}"
    assert default_field_violations(fixed_record) == []
    assert encoder_violations(Path("crates/rogue/src/lib.rs"), "rmp_serde::to_vec_named(&event)")
    assert encoder_violations(Path("crates/rogue/src/lib.rs"), "use rmp_serde as codec;")
    assert encoder_violations(Path("crates/capsem-proto/src/lib.rs"), "rmp_serde::to_vec(&event)")


def test_canonical_shared_framing_owner_is_exact_and_named_only() -> None:
    owner = Path("crates/capsem-proto/src/framing.rs")
    assert not encoder_violations(owner, "rmp_serde::encode::write_named(&mut bounded, value)")
    assert encoder_violations(owner, "rmp_serde::encode::write(&mut bounded, value)")
    assert encoder_violations(
        owner.with_name("framing_other.rs"), "rmp_serde::encode::write_named(&mut bounded, value)"
    )
    assert encoder_violations(
        owner.parent / "framing/other.rs", "rmp_serde::encode::write_named(&mut bounded, value)"
    )


def test_new_protocol_modules_are_scanned(tmp_path: Path) -> None:
    (tmp_path / "new_wire.rs").write_text(
        "#[derive(serde::Serialize)]\npub struct NewWire {\n    pub value: Option<String>,\n}\n"
    )
    sources = wire_type_sources(tmp_path)
    assert [path.name for path in sources] == ["new_wire.rs"]
    assert default_field_violations(sources[0].read_text()) == [
        "line 3: pub value: Option<String>,"
    ]


def test_durable_engine_checkpoint_has_one_explicit_owner() -> None:
    path = Path("crates/capsem-core/src/terminal/checkpoint.rs")
    assert len(DURABLE_ENCODER_OWNERS[path]) > 100
    assert not encoder_violations(
        path, "rmp_serde::Serializer::new(&mut bounded).with_struct_map()"
    )
    assert encoder_violations(path.with_name("other.rs"), "rmp_serde::to_vec_named(&state)")
    assert encoder_violations(path, "rmp_serde::to_vec(&state)")


def test_durable_benchmark_store_has_one_explicit_owner() -> None:
    path = Path("crates/capsem-bench/src/store.rs")
    assert len(DURABLE_ENCODER_OWNERS[path]) > 100
    assert not encoder_violations(path, "rmp_serde::to_vec_named(measurement)")
    assert encoder_violations(path.with_name("other.rs"), "rmp_serde::to_vec_named(measurement)")
    assert encoder_violations(path, "rmp_serde::to_vec(measurement)")


def test_capsem_messagepack_is_sparse_and_owned() -> None:
    violations = [
        f"{path.relative_to(PROTOCOL)}: {problem}"
        for path in wire_type_sources(PROTOCOL)
        for problem in default_field_violations(path.read_text())
    ]
    for path in (ROOT / "crates").glob("*/src/**/*.rs"):
        relative = path.relative_to(ROOT)
        violations.extend(encoder_violations(relative, path.read_text()))
    assert not violations, SPARSE_MSGPACK_RATIONALE + "\n" + "\n".join(violations)
