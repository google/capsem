"""The test-side archive reader stays coherent while a writer appends."""

from __future__ import annotations

import base64
import fcntl
import os
import shutil
import sqlite3
from contextlib import closing
from pathlib import Path

import pytest
import pyzstd
from capsem_builder.crypto import xxh3_128
from helpers.body_archive import (
    BLOCK_MAGIC,
    CODEC_ZSTD,
    FILE_HEADER_BYTES,
    SEGMENT_FINAL,
    SEGMENT_MAGIC,
    SessionArchive,
    archived_bodies,
    mark_settled,
    read_archived_body,
    security_payload_at,
    served_security_payload,
    served_security_payload_if_ready,
    session_archive,
)

FIXTURE_DB = Path(__file__).resolve().parent / "fixtures/session/test.db"


class _BodyClient:
    def __init__(self, *responses: dict) -> None:
        self.responses = iter(responses)

    def get(self, path: str) -> dict:
        assert path == "/vms/vm-id/bodies/abcdef123456"
        return next(self.responses)


def _ledger(tmp_path: Path) -> Path:
    db = tmp_path / "session.db"
    shutil.copyfile(FIXTURE_DB, db)
    bodies = db.with_suffix(".bodies")
    bodies.mkdir(mode=0o700)
    for generation in FIXTURE_DB.with_suffix(".bodies").iterdir():
        shutil.copyfile(generation, bodies / generation.name)
    os.close(
        os.open(
            db.with_name(db.name + "-archive.lock"), os.O_CREAT | os.O_WRONLY, 0o600
        )
    )
    return db


def _committed_end(db: Path, value: int | None = None) -> int:
    with closing(sqlite3.connect(db)) as conn:
        if value is not None:
            conn.execute(
                "UPDATE archive_state SET committed_end = ? WHERE singleton = 1",
                (value,),
            )
            conn.commit()
        return conn.execute(
            "SELECT committed_end FROM archive_state WHERE singleton = 1"
        ).fetchone()[0]


def test_a_body_committed_after_the_reader_opened_is_read(tmp_path: Path) -> None:
    """A running VM keeps appending: the reader opens, the writer commits more
    of the block and the index row naming it, then the reader asks for it. The
    row and the committed end come from one snapshot, so the read succeeds."""
    db = _ledger(tmp_path)
    expected = {
        (table, event_id, direction): body
        for table, event_id, direction, body in archived_bodies(db)
    }
    committed = _committed_end(db)
    _committed_end(db, FILE_HEADER_BYTES)  # what the reader saw when it opened
    with SessionArchive(db) as archive:
        _committed_end(db, committed)  # the writer commits the rest
        read = {key: archive.read(key[1], key[0], key[2]) for key in expected}
    assert read == expected


def test_zstd_segments_share_one_bounded_decoder_stream(tmp_path: Path) -> None:
    db = _ledger(tmp_path)
    expected = archived_bodies(db)
    with closing(sqlite3.connect(db)) as conn:
        row = conn.execute(
            "SELECT block_offset, disk_len, raw_len FROM body_blocks"
        ).fetchone()
    with SessionArchive(db) as archive:
        block_offset, disk_len, raw_len = map(int, row)
        raw = archive._span(block_offset, 0, raw_len, disk_len, raw_len)
        generation = archive.generation_path

    split = len(raw) // 2
    compressor = pyzstd.ZstdCompressor(3)
    compressed = (
        compressor.compress(raw[:split])
        + compressor.flush(pyzstd.ZstdCompressor.FLUSH_BLOCK),
        compressor.compress(raw[split:])
        + compressor.flush(pyzstd.ZstdCompressor.FLUSH_FRAME),
    )

    def segment(start: int, body: bytes, encoded: bytes, flags: int) -> bytes:
        return b"".join(
            (
                SEGMENT_MAGIC,
                bytes((flags, 0, 0, 0)),
                start.to_bytes(4, "little"),
                len(body).to_bytes(4, "little"),
                len(encoded).to_bytes(4, "little"),
                xxh3_128(body).to_bytes(16, "little"),
                encoded,
            )
        )

    block = b"".join(
        (
            BLOCK_MAGIC,
            bytes((CODEC_ZSTD, 0, 0, 0)),
            segment(0, raw[:split], compressed[0], 0),
            segment(split, raw[split:], compressed[1], SEGMENT_FINAL),
        )
    )
    header = generation.read_bytes()[:FILE_HEADER_BYTES]
    generation.write_bytes(header + block)
    with closing(sqlite3.connect(db)) as conn:
        conn.execute("UPDATE body_blocks SET disk_len = ?", (len(block),))
        conn.execute(
            "UPDATE archive_state SET committed_end = ?",
            (FILE_HEADER_BYTES + len(block),),
        )
        conn.commit()

    assert archived_bodies(db) == expected


def test_a_full_archive_scan_uses_bounded_closed_connections(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A release secret scan must not open SQLite once per archived body."""
    db = _ledger(tmp_path)
    expected = archived_bodies(db)
    assert len(expected) > 3
    real_connect = sqlite3.connect
    opened: list[sqlite3.Connection] = []

    def connect(*args, **kwargs):
        connection = real_connect(*args, **kwargs)
        opened.append(connection)
        return connection

    monkeypatch.setattr(sqlite3, "connect", connect)
    assert archived_bodies(db) == expected
    assert len(opened) <= 3, f"archive scan opened {len(opened)} SQLite connections"
    for connection in opened:
        with pytest.raises(sqlite3.ProgrammingError, match="closed"):
            connection.execute("SELECT 1")


def test_a_full_archive_scan_rejects_a_missing_index(tmp_path: Path) -> None:
    """Missing schema must not turn a raw-secret scan into an empty success."""
    db = _ledger(tmp_path)
    with closing(sqlite3.connect(db)) as conn:
        conn.execute("DROP TABLE event_body_blobs")
        conn.commit()
    with pytest.raises(sqlite3.OperationalError, match="no such table: event_body_blobs"):
        archived_bodies(db)


def test_a_live_security_payload_retries_until_the_archive_index_is_visible() -> None:
    body = base64.b64encode(b"\x81\xaaevent_type\xa3dns").decode()
    client = _BodyClient(
        {"event_id": "abcdef123456", "bodies": []},
        {
            "event_id": "abcdef123456",
            "bodies": [
                {
                    "source_table": "security_rule_events",
                    "direction": "payload",
                    "truncated": False,
                    "truncated_for_transport": False,
                    "encoding": "base64",
                    "content": body,
                }
            ],
        },
    )

    assert served_security_payload_if_ready(client, "vm-id", "abcdef123456") is None
    payload = served_security_payload_if_ready(client, "vm-id", "abcdef123456")
    assert payload is not None and payload["event_type"] == "dns"


def test_the_strict_security_payload_reader_rejects_an_unindexed_body() -> None:
    client = _BodyClient({"event_id": "abcdef123456", "bodies": []})
    with pytest.raises(AssertionError, match="has no served payload"):
        served_security_payload(client, "vm-id", "abcdef123456")


@pytest.mark.parametrize("offset", [8, 48, 63])
def test_rust_fixture_rejects_legacy_version_or_torn_header(tmp_path, offset):
    db = _ledger(tmp_path)
    generation = next(db.with_suffix(".bodies").iterdir())
    data = bytearray(generation.read_bytes())
    data[offset] = 3 if offset == 8 else data[offset] ^ 1
    generation.write_bytes(data)
    with pytest.raises(AssertionError, match="selected v4 archive"):
        archived_bodies(db)


def test_rust_fixture_rejects_corrupt_segment_checksum(tmp_path):
    db = _ledger(tmp_path)
    with closing(sqlite3.connect(db)) as conn:
        block = conn.execute("SELECT block_offset FROM body_blocks LIMIT 1").fetchone()[0]
    generation = next(db.with_suffix(".bodies").iterdir())
    data = bytearray(generation.read_bytes())
    data[block + 8 + 20] ^= 1
    generation.write_bytes(data)
    with pytest.raises(AssertionError, match="own hash"):
        archived_bodies(db)


def test_rust_fixture_rejects_mismatched_index_identity(tmp_path):
    db = _ledger(tmp_path)
    with closing(sqlite3.connect(db)) as conn:
        conn.execute("UPDATE event_body_blobs SET body_hash = ?", ("xxh3-128:" + "0" * 32,))
        conn.commit()
    with pytest.raises(AssertionError, match="row that named it"):
        archived_bodies(db)


def test_the_archive_of_a_running_session_is_refused(tmp_path: Path) -> None:
    """A row may be visible before its body is indexed. Reading then passed or
    failed by timing, and a scan for secrets could miss the last bodies (#355)."""
    db = _ledger(tmp_path)
    table, event_id, direction, body = archived_bodies(db)[0]
    writer = db.with_name(db.name + "-writer.lock").open("w")
    with writer, closing(sqlite3.connect(db)) as conn:
        fcntl.flock(writer, fcntl.LOCK_EX)
        for read in (
            lambda: session_archive(conn),
            lambda: archived_bodies(db),
            lambda: read_archived_body(db, event_id, table, direction),
            lambda: security_payload_at(db, event_id),
        ):
            with pytest.raises(AssertionError, match="stop_session_for_ledger_read"):
                read()
        # The service holds the same lock to serve a stopped sandbox.
        mark_settled(db)
        assert read_archived_body(db, event_id, table, direction) == body
    # The writer is gone; its lock file stays.
    assert read_archived_body(db, event_id, table, direction) == body
