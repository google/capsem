"""An image build fails on a critical a version bump would fix, and only then."""

import copy
from types import SimpleNamespace
from typing import Any

import pytest

from images.ci import scan

REPORT: dict[str, Any] = {
    "results": [
        {
            "source": {"path": "/var/lib/dpkg/status", "type": "os"},
            "packages": [
                {
                    "package": {
                        "name": "perl",
                        "os_package_name": "perl-base",
                        "version": "5.36.0-7+deb12u3",
                        "ecosystem": "Debian:12",
                    },
                    "vulnerabilities": [
                        {
                            "id": "DEBIAN-CVE-1",
                            "affected": [
                                {
                                    "package": {"name": "perl", "ecosystem": "Debian:12"},
                                    "ranges": [{"events": [{"introduced": "0"}, {"fixed": "5.36.0-7+deb12u4"}]}],
                                }
                            ],
                        }
                    ],
                    "groups": [{"ids": ["DEBIAN-CVE-1"], "max_severity": "9.8"}],
                }
            ],
        }
    ]
}


def test_a_critical_with_a_published_fix_is_named() -> None:
    (line,) = scan.fixable_criticals(REPORT)
    assert "perl-base 5.36.0-7+deb12u3" in line
    assert "DEBIAN-CVE-1" in line and "fixed in 5.36.0-7+deb12u4" in line


@pytest.mark.parametrize("change", ["no fix", "other release", "high", "unscored", "debian python", "unversioned"])
def test_what_no_pin_can_fix_does_not_fail_a_build(change: str) -> None:
    report = copy.deepcopy(REPORT)
    result = report["results"][0]
    found = result["packages"][0]
    affected = found["vulnerabilities"][0]["affected"][0]
    if change == "no fix":
        affected["ranges"][0]["events"].pop()
    elif change == "other release":
        affected["package"]["ecosystem"] = "Debian:13"
    elif change == "high":
        found["groups"][0]["max_severity"] = "8.9"
    elif change == "unscored":
        found["groups"][0]["max_severity"] = ""
    elif change == "debian python":
        result["source"]["path"] = "usr/lib/python3/dist-packages/Pillow-9.4.0.egg-info/PKG-INFO"
    else:
        found["package"]["version"] = "(devel)"
    assert list(scan.fixable_criticals(report)) == []


def test_a_scan_that_did_not_run_is_not_a_clean_image(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(scan, "materialize", lambda *_: SimpleNamespace(path="osv-scanner"))
    monkeypatch.setattr(
        scan.subprocess,
        "run",
        lambda argv, **_: SimpleNamespace(returncode=0 if argv[0] == "docker" else 127, stdout="{}", stderr="no network"),
    )
    with pytest.raises(RuntimeError, match="image scan failed"):
        scan.scan("image:tag")
