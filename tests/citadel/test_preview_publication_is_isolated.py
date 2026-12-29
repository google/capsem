"""Citadel guard: the job that publishes a preview does nothing else.

The Citadel is where Capsem records architectural mistakes that must not be
repeated. Qualification needs a few files on a public HTTPS address. The job
that qualified the product used to put them there itself, so one job had three
duties and a failure in any of them looked the same. Preparing, publishing and
proving are now separate jobs: the first and last hold no publishing
credential, and the middle one runs no build, no test and no dependency.
"""

from __future__ import annotations

import re
import subprocess
from collections.abc import Mapping
from pathlib import Path
from typing import Any

import pytest
from helpers.workflow_contract import workflow_document, workflow_jobs

ROOT = Path(__file__).resolve().parents[2]
WORKFLOWS = ROOT / ".github/workflows"
ACTIONS = ROOT / ".github/actions"
CHECK = ROOT / "build_system/scripts/release/check-preview-site.sh"
RATIONALE = __doc__ or ""
PUBLISHER = "./.github/workflows/publish-preview.yaml"
#: What marks a job as one that qualifies the product.
PROVES = re.compile(r"\bbootstrap\.sh\b|\bcapsem-gate\b|\bjust qualify-")
#: The only commands the publishing job may start.
PUBLISHER_COMMANDS = ("set ", "[[ ", "bash build_system/scripts/release/check-preview-site.sh ", "mkdir ",
                      "python3 build_system/scripts/web/check-cloudflare-pages-project.py ")


def _needs(job: dict) -> set[str]:
    needs = job.get("needs") or []
    return {needs} if isinstance(needs, str) else set(needs)


def _credential_beside_proof(jobs: Mapping[str, Any]) -> list[str]:
    return sorted(
        name for name, job in jobs.items()
        if "CLOUDFLARE" in str(job.get("steps", [])) + str(job.get("env", ""))
        and any(PROVES.search(step.get("run", "")) for step in job["steps"])
    )


def test_no_job_that_qualifies_the_product_holds_the_publishing_credential() -> None:
    found = {
        path.name: jobs for path in sorted(WORKFLOWS.glob("*.yaml"))
        if (jobs := _credential_beside_proof(workflow_jobs(path)))
    }
    assert not found, f"{RATIONALE}\n{found}"


def test_the_guard_sees_a_credential_returned_to_a_proof() -> None:
    jobs = workflow_document(WORKFLOWS / "ci.yaml")["jobs"]
    jobs["test-install"]["steps"].append({"with": {"api-token": "${{ secrets.CLOUDFLARE_API_TOKEN }}"}})
    assert _credential_beside_proof(jobs) == ["test-install"]


def test_the_publishing_job_only_checks_and_publishes() -> None:
    steps = workflow_jobs(WORKFLOWS / "publish-preview.yaml")["publish"]["steps"]
    used = [step["uses"].split("@")[0] for step in steps if "uses" in step]
    assert used == ["actions/checkout", "actions/download-artifact", "cloudflare/wrangler-action"], RATIONALE
    assert steps[0]["with"]["persist-credentials"] is False
    for step in steps:
        script = step.get("run", "").replace("\\\n", " ")
        for line in filter(None, map(str.strip, script.splitlines())):
            assert line.startswith(PUBLISHER_COMMANDS), f"{RATIONALE}\n{line}"
    checked = next(i for i, step in enumerate(steps) if CHECK.name in step.get("run", ""))
    first_credential = next(i for i, step in enumerate(steps) if "secrets." in str(step))
    assert checked < first_credential, "the files are checked before the credential appears"


@pytest.mark.parametrize("workflow", ["ci.yaml", "release.yaml", "release-assets.yaml"])
def test_each_preview_is_prepared_and_verified_without_the_credential(workflow: str) -> None:
    jobs = workflow_jobs(WORKFLOWS / workflow)
    publish, = (job for job in jobs.values() if job.get("uses") == PUBLISHER)
    gate, prepare = publish["needs"]
    assert gate == "fast-gate"
    artifact = publish["with"]["artifact"]
    assert "secrets." not in str(jobs[prepare]), RATIONALE
    verify, = (
        step for job in jobs.values() for step in job.get("steps", [])
        if step.get("uses") == "./.github/actions/verify-preview"
    )
    assert verify["with"]["artifact"] == artifact
    assert verify["with"]["route"] == f"${{{{ needs.{prepare}.outputs.route }}}}"
    for action in ("prepare-pairing-preview", "verify-preview"):
        assert not re.search("token|secret|CLOUDFLARE", (ACTIONS / action / "action.yaml").read_text()), RATIONALE


def _runs(condition: str, results: dict[str, str], owners: str) -> bool:
    """Evaluate a job condition for one set of results."""
    expression = condition.strip().removeprefix("${{").removesuffix("}}")
    expression = expression.replace("contains(fromJSON(needs.scope.outputs.owners), 'test-install')", owners)
    expression = expression.replace("!cancelled()", "True").replace("&&", " and ").replace("||", " or ")
    expression = re.sub(r"needs\.([a-z-]+)\.result", lambda match: repr(results[match[1]]), expression)
    assert re.fullmatch(r"[\sA-Za-z'=()-]*", expression), expression
    return eval(" ".join(expression.split()), {"__builtins__": {}})


def test_main_never_skips_its_update_tests_quietly() -> None:
    """The gate requires `test-install` to succeed, so a run that is skipped
    here blocks. Only a pull request, which prepares nothing, may go without."""
    condition = workflow_jobs(WORKFLOWS / "ci.yaml")["test-install"]["if"]
    ready = {"fast-gate": "success", "install-assets": "success"}

    def runs(prepare: str, publish: str, *, owners: str = "True", **other: str) -> bool:
        results = {**ready, "prepare-update-fixture": prepare, "publish-update-fixture": publish}
        return _runs(condition, {**results, **{k.replace("_", "-"): v for k, v in other.items()}}, owners)

    assert runs("success", "success")
    assert runs("skipped", "skipped")
    assert not runs("success", "failure")
    assert not runs("success", "skipped")
    assert not runs("failure", "skipped")
    assert not runs("success", "success", fast_gate="failure")
    assert not runs("skipped", "skipped", install_assets="failure")
    assert not runs("skipped", "skipped", owners="False")



def test_a_skipped_preview_does_not_skip_what_comes_after_it() -> None:
    """GitHub skips a job when any ancestor was skipped, unless its condition
    names a status function. Every job downstream of an optional preview must."""
    for workflow in ("ci.yaml", "release-assets.yaml"):
        jobs = workflow_jobs(WORKFLOWS / workflow)
        optional = {name for name, job in jobs.items() if job.get("uses") == PUBLISHER}
        reached = set(optional)
        while more := {
            name for name, job in jobs.items()
            if name not in reached and reached & _needs(job)
        }:
            reached |= more
        assert len(reached) > 1
        for name in reached - optional:
            assert re.search(r"!cancelled\(\)|always\(\)", str(jobs[name].get("if"))), f"{workflow}: {name}"


def _check(site: Path) -> subprocess.CompletedProcess[str]:
    return subprocess.run(["bash", CHECK, site], capture_output=True, text=True, check=False)


@pytest.fixture
def site(tmp_path: Path) -> Path:
    root = tmp_path / "prepared"
    snapshot = root / "qualification/capsem-pairing-1-1/candidate"
    snapshot.mkdir(parents=True)
    (snapshot / "channels.json").write_text("{}")
    return root


def test_a_prepared_site_is_accepted(site: Path) -> None:
    assert _check(site).returncode == 0


@pytest.mark.parametrize("name", ["_worker.js", "_headers", "_redirects", "functions/index.js", "index.html"])
def test_a_site_that_would_change_how_the_host_serves_it_is_refused(site: Path, name: str) -> None:
    (site / name).parent.mkdir(exist_ok=True)
    (site / name).write_text("x")
    result = _check(site)
    assert result.returncode == 1
    assert name.split("/")[0] in result.stderr


def test_a_link_an_empty_site_and_a_large_file_are_refused(site: Path, tmp_path: Path) -> None:
    link = site / "qualification/link.json"
    link.symlink_to("/etc/hostname")
    assert _check(site).returncode == 1
    link.unlink()
    large = site / "qualification/package.deb"
    large.write_bytes(b"\0" * (5 * 1024 * 1024))
    assert "KiB" in _check(site).stderr
    empty = tmp_path / "empty"
    empty.mkdir()
    assert _check(empty).returncode == 1
