"""Citadel guard: a Rust test never fails because the machine was briefly busy.

`started.elapsed() < Duration::from_millis(60)` asks the scheduler, not the
code: a loaded CI runner pauses a test for longer than that. Bounds like it
failed pull requests and release attempts whose code was fine.
"""

from __future__ import annotations

import re
from pathlib import Path

import pytest

CRATES = Path(__file__).resolve().parents[2] / "crates"

CLOCK_RATIONALE = """\
Prove the wait did not happen without a sub-second limit on real time: hold
the thing that must not be waited for until the test releases it, run on
tokio's paused clock (`start_paused = true`), or make the wrong behavior cost
many seconds and allow at least one.
"""

_UPPER_BOUND = re.compile(
    r"\b(?:elapsed(?:\(\))?|took|waited)\s*<=?\s*[^;,{]*?\bfrom_(?:millis\((\d[\d_]*)\)|micros\(|nanos\()"
    r"|\bas_millis\(\)\s*<=?\s*(\d[\d_]*)"
)


def _races(source: str) -> list[str]:
    found = []
    for match in _UPPER_BOUND.finditer(source):
        millis = match.group(1) or match.group(2) or "0"
        if int(millis.replace("_", "")) < 1000:
            found.append(" ".join(match.group(0).split()))
    return found


def _is_test(path: Path) -> bool:
    return "tests" in path.parts or path.stem.endswith("tests")


def test_no_rust_test_puts_a_sub_second_limit_on_real_time() -> None:
    offenders = {
        str(path.relative_to(CRATES)): races
        for path in sorted(CRATES.rglob("*.rs"))
        if _is_test(path.relative_to(CRATES)) and (races := _races(path.read_text(encoding="utf-8")))
    }
    assert not offenders, CLOCK_RATIONALE + f"\nraces: {offenders}"


@pytest.mark.parametrize(
    "source",
    [
        "assert!(started.elapsed() < Duration::from_millis(300));",
        "assert!(\n    elapsed < std::time::Duration::from_millis(80),\n);",
        "assert!(took >= bound && took < bound + Duration::from_millis(300));",
        "assert!(started.elapsed() <= Duration::from_micros(900));",
        "assert!(started.elapsed().as_millis() < 500);",
    ],
)
def test_a_sub_second_limit_is_caught(source: str) -> None:
    assert _races(source), CLOCK_RATIONALE


@pytest.mark.parametrize(
    "source",
    [
        "assert!(started.elapsed() < Duration::from_secs(3));",
        "assert!(started.elapsed() >= Duration::from_millis(40));",
        "assert!(took < Duration::from_millis(2_500));",
        "assert!(started.elapsed() < LAUNCH_CEILING / 2);",
        "assert!(elapsed.as_millis() < 5_000);",
    ],
)
def test_a_roomy_limit_is_allowed(source: str) -> None:
    assert not _races(source)


# Python tests share the machine with four workers booting VMs.
_PYTHON_ROOTS = ("tests", "build_system/tests", "sdk/python", "integrations")
_PYTHON_UPPER_BOUND = re.compile(
    r"(?:\b(?:monotonic|perf_counter|time)\(\)\s*-\s*[\w.]+|\b(?:elapsed|took|waited|duration)\w*)"
    r"\s*<=?\s*(?:0?\.\d+|0)(?![\w.])(?!\s*\*)"
    # A limit given a name first, wherever it is used.
    r"|\b\w*(?:BUDGET|DEADLINE|CEILING)\w*\s*=\s*0?\.\d+"
)


def _python_races(source: str) -> list[str]:
    return [" ".join(match.group(0).split()) for match in _PYTHON_UPPER_BOUND.finditer(source)]


def test_no_python_test_puts_a_sub_second_limit_on_real_time() -> None:
    root = CRATES.parent
    offenders = {
        str(path.relative_to(root)): races
        for name in _PYTHON_ROOTS
        for path in sorted((root / name).rglob("test_*.py"))
        if ".venv" not in path.parts
        and path != Path(__file__).resolve()
        and (races := _python_races(path.read_text(encoding="utf-8")))
    }
    assert not offenders, CLOCK_RATIONALE + f"\nraces: {offenders}"


@pytest.mark.parametrize(
    "source",
    [
        "assert time.monotonic() - start < 0.3",
        "assert time.perf_counter() - started <= .5",
        "assert elapsed < 0.25, elapsed",
        "assert took_seconds < 0.9",
        "SHUTDOWN_BUDGET_SECS = 0.3",
    ],
)
def test_a_python_sub_second_limit_is_caught(source: str) -> None:
    assert _python_races(source), CLOCK_RATIONALE


@pytest.mark.parametrize(
    "source",
    [
        "assert time.monotonic() - start < 5",
        "assert time.monotonic() - started >= 0.2",
        "assert elapsed < 60, elapsed",
        "assert elapsed < 0.5 * budget_seconds",
        "WATCH_DEADLINE_SECS = 5.0",
        "while time.monotonic() - start < deadline:",
    ],
)
def test_a_roomy_python_limit_is_allowed(source: str) -> None:
    assert not _python_races(source)
