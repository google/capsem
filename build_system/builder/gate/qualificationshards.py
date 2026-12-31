"""One qualification, divided between runners without losing a proof.

A release lane's suites need the same few prepared inputs and nothing from each
other, so they need not share a machine. A shard is the complete plan with the
proofs other shards own removed: the steps, their arguments and their edges are
the ones the undivided lane would run.

`[modules.qualification_shards]` says who owns what. Which steps are proofs is
read off the plan, so a suite added to a lane and to no shard is a refusal in
every shard, on the first run, rather than a proof nobody executes.
"""

from __future__ import annotations

from collections.abc import Mapping

from .errors import GateError
from .execution import Requires, Step
from .plan import Plan
from .resume import ancestors

Shards = Mapping[str, tuple[str, ...]]


def _needed(plan: Plan, labels: tuple[str, ...]) -> set[str]:
    """`labels` and everything they consume, but not what they only wait for."""
    needed: set[str] = set()
    frontier = list(labels)
    while frontier:
        label = frontier.pop()
        if label in needed:
            continue
        needed.add(label)
        frontier.extend(
            before
            for before in plan.after_of(label)
            if plan.requires_of(before, label) is not Requires.ORDER
        )
    return needed


def require_partition(plan: Plan, shards: Shards) -> None:
    """Refuse a division under which some step runs in no shard, or a proof twice."""
    owners: dict[str, list[str]] = {}
    for shard, proofs in shards.items():
        for proof in proofs:
            owners.setdefault(proof, []).append(shard)
    absent = sorted(set(owners) - set(plan.labels))
    twice = sorted(proof for proof, names in owners.items() if len(names) > 1)
    present = [tuple(set(proofs) - set(absent)) for proofs in shards.values()]
    covered = set().union(*(_needed(plan, proofs) for proofs in present))
    certificates = {step.label for step in plan.steps if step.certifies}
    lost = sorted(set(plan.labels) - covered - certificates)
    if absent or twice or lost:
        raise GateError(
            f"[modules.qualification_shards] does not divide the {plan.name} plan: "
            f"in no shard {lost}; in several shards {twice}; not in the plan {absent}"
        )


def select(plan: Plan, shards: Shards, shard: str) -> Plan:
    """The part of `plan` one shard runs, in the order the whole would."""
    require_partition(plan, shards)
    return _only(plan, shards[shard])


def part(plan: Plan, shards: Shards, shard: str) -> Plan:
    """The proofs of one shard that `plan`, itself a part of the whole, holds."""
    if shard not in shards:
        raise GateError(f"unknown shard {shard!r}; expected one of {', '.join(shards)}")
    proofs = tuple(proof for proof in shards[shard] if proof in plan.labels)
    if not proofs:
        raise GateError(f"{plan.name} runs none of its proofs in shard {shard!r}")
    return _only(plan, proofs)


def _only(plan: Plan, proofs: tuple[str, ...]) -> Plan:
    kept = _needed(plan, proofs) | {step.label for step in plan.steps if step.certifies}
    selected = Plan(plan.name)
    added: dict[str, Step] = {}
    for wave in plan.order():
        for step in wave:
            if step.label not in kept:
                continue
            added[step.label] = selected.add(step)
            direct = plan.after_of(step.label)
            for before in ancestors(plan, step.label) & set(added):
                # An order that ran through another shard's step still holds.
                requires = (
                    plan.requires_of(before, step.label) if before in direct else Requires.ORDER
                )
                selected.edge(before=added[before], after=step, requires=requires)
            if stage := plan.stage_of(step.label):
                selected.record_stage(step.label, stage)
    return selected
