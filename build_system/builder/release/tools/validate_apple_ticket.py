"""Staple and validate the Apple ticket; never turn a failed check into success.

Both ask the same CloudKit service for the same ticket, so both can lose the
connection on the way. That one transport failure is asked again; anything Apple
answered -- no ticket, a bad signature -- is final.
"""

from __future__ import annotations

import argparse
import subprocess
import sys
import time
from pathlib import Path

from ...gate.config import load
from ...gate.releaseschema import AppleTicketValidationConfig


def stapler(action: str, package: Path, settings: AppleTicketValidationConfig) -> int:
    """`xcrun stapler <action>`, repeated only while Apple cannot be reached."""
    for attempt in range(1, settings.attempts + 1):
        try:
            result = subprocess.run(
                ["xcrun", "stapler", action, str(package)],
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                timeout=settings.timeout_seconds,
                check=False,
            )
        except subprocess.TimeoutExpired:
            print(f"Apple ticket {action} timed out", file=sys.stderr, flush=True)
            return 124
        print(result.stdout, end="", flush=True)
        print(result.stderr, end="", file=sys.stderr, flush=True)
        output = result.stdout + result.stderr
        lost_cloudkit_connection = (
            result.returncode == 68
            and "Error Domain=NSURLErrorDomain Code=-1005" in output
            and "https://api.apple-cloudkit.com/" in output
        )
        if not lost_cloudkit_connection or attempt == settings.attempts:
            return result.returncode
        delay = settings.retry_delay_seconds * attempt
        print(
            f"Apple CloudKit connection lost; retrying required ticket {action} "
            f"({attempt + 1}/{settings.attempts}) after {delay:g}s",
            file=sys.stderr,
            flush=True,
        )
        time.sleep(delay)
    raise AssertionError("configuration requires at least one attempt")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument("--staple", action="store_true", help="attach the ticket first")
    args = parser.parse_args()
    settings = load(Path.cwd()).release.apple_ticket_validation
    if args.staple and (status := stapler("staple", args.package, settings)):
        return status
    return stapler("validate", args.package, settings)


if __name__ == "__main__":
    raise SystemExit(main())
