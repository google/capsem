"""Producer proof and atomic staging failure regressions, without native execution."""

import json

import pytest

from tests.fixtures.oci import native_handoff as handoff
from tests.fixtures.oci.test_native_handoff import fixture


def test_same_producer_journal_owner_checks_a_copied_artifact(monkeypatch, tmp_path):
    import shutil

    from tests.fixtures.oci import native_proof

    config, selected = fixture(monkeypatch, tmp_path)
    _, receipt, _, _ = selected["reference_image"]
    directory = tmp_path / "downloaded-proof"
    directory.mkdir()
    original = config.path(config.runlog.root) / "build-1" / config.runlog.events
    copied = directory / config.runlog.events
    shutil.copyfile(original, copied)
    assert native_proof.built(config, receipt, directory=directory) == copied
    rows = [json.loads(line) for line in copied.read_text().splitlines()]
    rows[1]["argv"][-1] = "--not-the-producer"
    copied.write_text("".join(json.dumps(row) + "\n" for row in rows))
    with pytest.raises(ValueError):
        native_proof.built(config, receipt, directory=directory)


@pytest.mark.parametrize(
    "defect", [None, "wrong-selector", "wrong-process", "missing-selector", "wrong-source"]
)
def test_official_app_proof_requires_exact_existing_producer_selector(
    monkeypatch, tmp_path, defect
):
    from tests.fixtures.oci import native_inputs, native_proof
    from tests.fixtures.oci.test_native_inputs import oci

    config, selected = fixture(monkeypatch, tmp_path)
    _, receipt, _, _ = selected["reference_image"]
    base_layout = tmp_path / "synthetic-base"
    base_digest, _, _ = oci(base_layout)
    base = native_inputs.BaseBinding.capture(
        base_layout, base_digest, receipt.platform, "a" * 64, maximum=1048576
    )
    receipt = receipt.model_copy(
        update={
            "section": "codex-cli",
            "image": "codex-cli",
            "build": native_inputs.BuildBinding(input_key="b" * 64, base=base),
        }
    )
    root = config.path(config.runlog.root)
    reference = root / "build-1" / config.runlog.events
    rows = [json.loads(line) for line in reference.read_text().splitlines()]
    for row in rows[:2]:
        row["argv"] += ["--candidate-image", "dev"]
    reference.write_text("".join(json.dumps(row) + "\n" for row in rows))

    path = root / "build-2" / config.runlog.events
    path.parent.mkdir()
    for row in rows:
        row["run_id"] = path.parent.name
    for row in rows[:2]:
        row["argv"][-1] = "codex-cli"
    if defect == "wrong-selector":
        rows[0]["argv"][-1] = "agy"
    if defect == "wrong-process":
        rows[1]["argv"][-1] = "agy"
    if defect == "missing-selector":
        rows[0]["argv"] = rows[0]["argv"][:-2]
    if defect == "wrong-source":
        rows[0]["head"] = "e" * 40
    path.write_text("".join(json.dumps(row) + "\n" for row in rows))
    if defect:
        with pytest.raises(ValueError):
            native_proof.built(config, receipt)
    else:
        assert native_proof.built(config, receipt) == path
        with pytest.raises(ValueError):
            native_proof.built(config, receipt, directory=reference.parent)


@pytest.mark.parametrize(
    "defect",
    ["missing", "failed", "torn", "wrong-command", "non-native", "foreign-source", "no-receipt"],
)
def test_producer_itself_must_have_completed_native_gate(monkeypatch, tmp_path, defect):
    config, _ = fixture(monkeypatch, tmp_path)
    path = config.path(config.runlog.root) / "build-0" / config.runlog.events
    rows = [json.loads(line) for line in path.read_text().splitlines()]
    if defect == "missing":
        path.unlink()
    elif defect == "torn":
        path.write_text(path.read_text() + "{")
    else:
        if defect == "failed":
            rows[-1]["status"] = "failed"
        if defect == "wrong-command":
            rows[1]["argv"][-1] = "--foreign"
        if defect == "non-native":
            rows[0]["machine"] = "arm64"
        if defect == "foreign-source":
            rows[0]["head"] = "f" * 40
        if defect == "no-receipt":
            rows[0]["argv"].pop()
        path.write_text("".join(json.dumps(row) + "\n" for row in rows))
    with pytest.raises(ValueError):
        handoff.stage(config)
    assert not config.path(config.functional.native_images.artifact_dir).exists()


def test_failed_copy_never_publishes_partial_artifact(monkeypatch, tmp_path):
    config, _ = fixture(monkeypatch, tmp_path)

    def fail(*args):
        raise OSError("injected copy failure")

    monkeypatch.setattr(handoff, "copy_original", fail)
    with pytest.raises(OSError, match="copy failure"):
        handoff.stage(config)
    destination = config.path(config.functional.native_images.artifact_dir)
    assert not destination.exists()
    assert not list(destination.parent.glob(".native-stage-*"))


def test_handoff_uses_the_existing_real_generation_lease(monkeypatch, tmp_path):
    from types import SimpleNamespace

    from capsem_builder.cache.leases import active_path

    real_leased = handoff.leased
    config, selected = fixture(monkeypatch, tmp_path)
    image, receipt, layout, _ = selected["debug_image"]
    settings = image.settings()
    settings.cache_stage = "test-images"
    image.settings = lambda: settings
    paths = SimpleNamespace(
        stage=lambda stage: layout.parent,
        policy=SimpleNamespace(
            stages={"test-images": SimpleNamespace(lease_template=".{key}.lock")}
        ),
    )
    monkeypatch.setattr(handoff, "load_paths", lambda root: paths)
    lease = layout.parent / ("." + receipt.layout_key + ".lock")
    with real_leased(config, image) as (actual, found):
        assert actual == receipt and found == layout and active_path(lease)
    assert not active_path(lease)
