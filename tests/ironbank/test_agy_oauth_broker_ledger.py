"""AGY OAuth/broker ledger release gate."""

from __future__ import annotations

import re
import sqlite3
from contextlib import closing
from pathlib import Path

import pytest
from helpers.session_ledger import open_session_ledger
from ironbank.model_client_assertions import assert_one_model_client
from ironbank.model_client_scripts import agy_cli_script

from tests.ironbank.test_model_client_ledger_contract import ModelClientEnv

pytestmark = pytest.mark.integration


def test_agy_replay_redacts_google_credentials_without_registering_them(
    model_client_env: ModelClientEnv,
) -> None:
    result = assert_one_model_client(
        model_client_env,
        agy_cli_script(model_client_env.mock_base_url),
    )

    with closing(open_session_ledger(model_client_env.db_path)) as conn:
        conn.row_factory = sqlite3.Row
        net_rows = conn.execute(
            """
            SELECT credential_ref
            FROM net_events
            WHERE domain = 'daily-cloudcode-pa.googleapis.com'
              AND path = '/v1internal:streamGenerateContent'
            ORDER BY id
            """
        ).fetchall()
        assert net_rows, result
        credential_refs = {row["credential_ref"] for row in net_rows}
        assert len(credential_refs) == 1, [dict(row) for row in net_rows]
        credential_ref = next(iter(credential_refs))
        assert re.fullmatch(r"credential:blake3:[0-9a-f]{64}", credential_ref), credential_ref

        substitution_rows = conn.execute(
            """
            SELECT outcome
            FROM substitution_events
            WHERE substitution_ref = ?
            ORDER BY id
            """,
            (credential_ref,),
        ).fetchall()

    assert substitution_rows == []


def test_image_inputs_do_not_bake_agy_oauth_token_material() -> None:
    forbidden = (
        "antigravity-oauth-token",
        "access_token",
        "refresh_token",
        "id_token",
    )
    # The VM runtime, and every image that ships agy (capsem-debug included).
    image_inputs = (Path("guest/artifacts"), Path("config/docker"), Path("images"))
    for root in image_inputs:
        assert root.is_dir(), root
        for path in root.rglob("*"):
            if not path.is_file():
                continue
            text = path.read_text(encoding="utf-8", errors="ignore")
            for needle in forbidden:
                assert needle not in text, f"{path} must not bake AGY OAuth token material"
