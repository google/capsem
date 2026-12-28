"""Criterion cases must reach the recorded metrics, including ungrouped cases."""

import json
import runpy
from pathlib import Path

import pytest
from capsem_builder.gate import config as gate_config


@pytest.mark.parametrize("case", ["security_registry_builtin_clone", "group/case", "security_actions/case"])
def test_target_output_includes_every_case(tmp_path, monkeypatch, case):
    root = Path(__file__).resolve().parents[3]
    settings = gate_config.load(root).benchmark.run
    collector = runpy.run_path(str(root / settings.collectors / "criterion"))
    run_bench = collector["run_bench"]
    run_bench.__globals__["CRITERION"] = tmp_path
    collector["samples_for"].__globals__["CRITERION"] = tmp_path

    def run(command, **kwargs):
        # Criterion defaults to a shared output root, not the Cargo target name.
        output = Path(kwargs.get("env", {}).get("CRITERION_HOME", tmp_path))
        sample = output / case / "new" / "sample.json"
        sample.parent.mkdir(parents=True)
        sample.write_text(json.dumps({"times": [100, 300], "iters": [10, 20]}))

    monkeypatch.setattr(run_bench.__globals__["subprocess"], "run", run)
    run_bench("capsem-core", "security_actions", sample_size=None)
    assert collector["samples_for"]("security_actions") == {
        case.removeprefix("security_actions/"): [10.0, 15.0]
    }


@pytest.fixture
def collect(tmp_path, monkeypatch, capsys):
    """Run the collector over two targets whose benches do what `behaviour` says."""
    root = Path(__file__).resolve().parents[3]
    settings = gate_config.load(root).benchmark.run
    collector = runpy.run_path(str(root / settings.collectors / "criterion"))
    names = collector["main"].__globals__
    names["CRITERION"] = tmp_path
    names["declared_targets"] = lambda: [("crate-a", "measured"), ("crate-b", "printed")]

    def run(behaviour, *arguments):
        def bench(command, **kwargs):
            target = command[command.index("--bench") + 1]
            times = behaviour.get(target)
            if times is not None:
                sample = Path(kwargs["env"]["CRITERION_HOME"]) / "case" / "new" / "sample.json"
                sample.parent.mkdir(parents=True, exist_ok=True)
                sample.write_text(json.dumps({"times": times, "iters": [1] * len(times)}))

        monkeypatch.setattr(names["subprocess"], "run", bench)
        monkeypatch.setattr("sys.argv", ["criterion", *arguments])
        code = names["main"]()
        captured = capsys.readouterr()
        return code, captured.out, captured.err

    return run


def test_every_target_reaches_the_record(collect):
    code, out, _ = collect({"measured": [1.0], "printed": [2.0]})
    assert code == 0
    metrics = json.loads(out)["metrics"]
    assert {name: metric["samples"] for name, metric in metrics.items()} == {
        "measured.case.ns": [1.0],
        "printed.case.ns": [2.0],
    }


@pytest.mark.parametrize("silent", [None, []])
def test_a_target_that_stores_nothing_fails_by_name(collect, silent):
    code, out, err = collect({"measured": [1.0], "printed": silent})
    assert (code, out) == (1, "")
    assert "crate-b::printed" in err


def test_samples_of_an_earlier_binary_are_not_this_run(collect):
    assert collect({"measured": [1.0], "printed": [2.0]})[0] == 0
    code, out, err = collect({"measured": [3.0]})
    assert (code, out) == (1, "")
    assert "crate-b::printed" in err


def test_reuse_reads_what_is_there_and_needs_all_of_it(collect):
    assert collect({"measured": [1.0], "printed": [2.0]})[0] == 0
    code, out, _ = collect({}, "--reuse")
    assert code == 0
    assert set(json.loads(out)["metrics"]) == {"measured.case.ns", "printed.case.ns"}
