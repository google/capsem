"""The release watch names an agent that fell behind, and reads real pins."""

import json

import pytest

from images.ci import releases


def _vendor(changed: dict[str, str]):
    answers = {}
    for image, (argument, url, _) in releases.AGENTS.items():
        version = changed.get(image, releases.pinned(image, argument))
        answers[url] = {
            "claude-code": f"{version}\n",
            "codex-cli": json.dumps({"version": version}),
            "agy": json.dumps({"tag_name": version}),
        }[image]
    return answers.__getitem__


def test_pins_that_match_their_vendors_report_nothing() -> None:
    assert releases.behind(_vendor({})) == []


@pytest.mark.parametrize("image", sorted(releases.AGENTS))
def test_a_newer_release_is_named_with_both_versions(image: str) -> None:
    (line,) = releases.behind(_vendor({image: "999.0.1"}))
    assert line.startswith(f"{image}: pinned ") and "vendor serves 999.0.1" in line


def test_an_answer_that_is_not_a_version_is_an_error_not_a_match() -> None:
    with pytest.raises(ValueError, match="did not answer with a version"):
        releases.behind(_vendor({"claude-code": "<html>captive portal</html>"}))
