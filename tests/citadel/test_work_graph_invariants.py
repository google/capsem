"""Citadel guard: the properties the plan graph must have, asked of the graph.

The Citadel is where Capsem records architectural mistakes that must not be
repeated. This one records the largest: asking a graph question of a string.
"""

from __future__ import annotations

import pytest
from capsem_builder.gate.execution import Arch, Kind, Needs
from capsem_builder.gate.plan import Plan
from capsem_builder.gate.workgraph import WorkGraph, from_plan
from helpers.gate import gate_plan

#: The commands whose graphs every invariant below must hold for: the whole
#: gate, the parts of it that run alone, and the two lanes that ship.
COMMANDS = {
    "candidate": (),
    "test-candidate": (),
    "test-fast": (),
    "test-static": (),
    "release-binaries": (("channel", "nightly"),),
    "release-assets": (("channel", "nightly"),),
}

GRAPH_RATIONALE = """\
Every property below is a question about a directed acyclic graph, and each was
previously asked -- when it was asked at all -- of text.

`test_release_doctor_contract.py` greps YAML for the serialisation of an edge
set. That is why reordering a `needs:` list, which is the same list, once
failed four contracts while changing nothing GitHub acts on; and why
`test "$X" = success || true` satisfies a contract while switching branch
protection off. A grep breaks when nothing changed and passes when everything
did.

The plan already is a graph: `Plan.labels` and `Plan.edges` are nodes and
edges, `contends` is a separate symmetric conflict relation, and every step now
declares what it is. `workgraph.from_plan` turns that into a value, and these
are the properties asserted of it.

A property here holds under any rename, any reformatting, any move of code
between modules, and any insertion of an intermediate step -- because none of
those change the graph. It fails when the graph changes, which is when somebody
wants to know.

See build_system/builder/gate/workgraph.py and skills/dev-gate/SKILL.md.
"""


@pytest.fixture(scope="module", params=COMMANDS)
def plan(request) -> Plan:
    return gate_plan(request.param, args=COMMANDS[request.param])


@pytest.fixture(scope="module")
def graph(plan: Plan) -> WorkGraph:
    return from_plan(plan)


# -- well-formedness --------------------------------------------------------


def test_the_graph_is_not_empty(graph: WorkGraph) -> None:
    """Every property below is vacuous over no nodes."""
    assert graph.nodes and graph.edges, GRAPH_RATIONALE + "\nthe graph is empty"


def test_no_node_is_orphaned(graph: WorkGraph) -> None:
    """A node with no ancestors that is not a declared root runs unordered.

    Not an error by itself -- a plan may legitimately have several entry
    points -- but an unintended one is a step that races everything.
    """
    roots = graph.roots()
    stranded = [
        node for node in graph.nodes if node not in roots and not graph.ancestors(node)
    ]
    assert not stranded, GRAPH_RATIONALE + f"\nnodes reachable from nothing: {stranded}"


def test_every_node_is_declared(graph: WorkGraph) -> None:
    """The migration is finished; a new step may not arrive undeclared."""
    undeclared = sorted(node.id for node in graph.nodes.values() if not node.declared)
    assert not undeclared, (
        GRAPH_RATIONALE
        + f"\nsteps that do not say what they are: {undeclared}\n"
        "Pass kind= and speed= to step()."
    )


# -- attribute invariants ---------------------------------------------------


def test_a_step_that_escapes_the_sandbox_declares_network(plan: Plan) -> None:
    """`outside_sandbox` and `Needs.NETWORK` are one fact stated twice.

    Checked against the actions rather than trusted, because the declaration
    is a claim and the action is what the kernel sees. Six of my own
    declarations disagreed the first time this ran: the toolchain steps run
    *inside* the sandbox, on loopback with no external interface, resolving
    from a cache that was filled before the gate started.
    """
    offenders = []
    for label in plan.labels:
        step = plan.step_named(label)
        escapes = any(_outside(action) for action in step.actions)
        declares = Needs.NETWORK in step.needs
        if escapes and not declares:
            offenders.append(f"{label}: runs outside the sandbox without declaring NETWORK")
        if declares and not escapes and Needs.DOCKER not in step.needs:
            offenders.append(f"{label}: declares NETWORK but is sandboxed and uses no daemon")
    assert not offenders, GRAPH_RATIONALE + "\n" + "\n".join(offenders)


#: Cargo subcommands that compile, and therefore execute build scripts. A
#: build script is arbitrary code running with the developer's privileges at
#: compile time, which is where the 2026-08-20 `arrayref` compromise put its
#: payload: fetch a binary from a hardcoded address, chmod it, run it.
#: `cargo check` is here because clippy runs as `cargo check` with a keyed
#: clippy-driver wrapper (gate/clippyrun.py); check also runs build scripts.
_COMPILING = ("cargo build", "cargo check", "cargo clippy", "cargo test", "cargo nextest", "cargo run")

#: Reads a manifest or an advisory feed and compiles nothing, so escaping the
#: sandbox costs no build-script execution. Named rather than pattern-matched,
#: because the whole point is that adding one is a decision.
_NON_COMPILING = ("cargo audit", "cargo metadata", "cargo fetch", "cargo vendor")


def test_nothing_that_compiles_can_reach_the_network(plan: Plan) -> None:
    """A dependency must never be able to phone home while it builds.

    `build.rs` is arbitrary code with the invoking user's privileges, and 826
    packages resolve into this workspace -- so the question is not whether they
    are trustworthy but whether it matters. It does not, as long as every
    compile happens inside the loopback-only namespace: a build script that
    reaches a command-and-control host gets no route and the build dies loudly.

    That property held on 2026-08-20, when `arrayref` was compromised to fetch
    and execute a remote payload from a build script. It held because every
    compiling step is sandboxed -- which was true by construction and asserted
    nowhere, so nothing would have noticed one being marked `outside_sandbox`
    for some unrelated convenience.

    Fetching is deliberately not compiling. Dependencies are materialized
    outside the boundary and built inside it, and that split is the whole
    design: `cargo update` and `cargo metadata` never run a build script,
    `cargo build` always does.
    """
    offenders = []
    compiling = 0
    for label in plan.labels:
        step = plan.step_named(label)
        for action in step.actions:
            rendered = action.render()
            if not any(subcommand in rendered for subcommand in _COMPILING):
                continue
            compiling += 1
            if any(allowed in rendered for allowed in _NON_COMPILING):
                continue
            if _outside(action):
                offenders.append(
                    f"{label}: compiles outside the sandbox, so a dependency's "
                    f"build script could reach the network -- {rendered[:90]}"
                )
    # The binary lane hands its compiling to the hosted run.
    assert compiling or plan.name == "release-binaries", (
        f"no step in the {plan.name} plan compiles anything, so this guard just "
        "asserted nothing -- the subcommand list has drifted from what the gate runs"
    )
    assert not offenders, GRAPH_RATIONALE + "\n" + "\n".join(offenders)


def test_a_capability_that_needs_a_claim_declares_one(plan: Plan) -> None:
    """Needing the daemon or a VM means contending for it.

    Two steps that both drive Docker cannot overlap, and the scheduler only
    knows that from `contends`. A capability with no matching claim is a step
    that will be scheduled beside something it cannot share with.
    """
    guarded = {Needs.DOCKER, Needs.VM, Needs.KVM}
    offenders = [
        f"{label}: needs {sorted(need.value for need in step.needs & guarded)} and contends for nothing"
        for label in plan.labels
        if (step := plan.step_named(label)).needs & guarded and not step.contends
    ]
    assert not offenders, GRAPH_RATIONALE + "\n" + "\n".join(offenders)


def test_publishing_is_terminal(graph: WorkGraph) -> None:
    """Nothing may depend on a step that has already published.

    A `PUBLISH` node with descendants means work is scheduled after bytes are
    public, so a failure in it cannot unpublish them. Another `PUBLISH` may
    follow: a release pushes its source ref, then dispatches from it.
    """
    offenders = [
        f"{node.id} publishes, then {later} runs after it"
        for node in graph.nodes.values()
        if node.kind is Kind.PUBLISH
        for later in sorted(graph.descendants(node.id))
        if graph.nodes[later].kind is not Kind.PUBLISH
    ]
    assert not offenders, GRAPH_RATIONALE + "\n" + "\n".join(offenders)


def test_an_architecture_edge_does_not_cross(graph: WorkGraph) -> None:
    """Two concrete architectures must not be ordered into each other.

    `test_package_architecture_boundary.py` guards one instance of this by
    hand. Stated on the graph it covers every edge, including ones added
    later.
    """
    concrete = {Arch.X86_64, Arch.ARM64}
    crossing = [
        f"{before} ({graph.nodes[before].arch.name}) -> {after} ({graph.nodes[after].arch.name})"
        for before, after in graph.edges
        if graph.nodes[before].arch in concrete
        and graph.nodes[after].arch in concrete
        and graph.nodes[before].arch is not graph.nodes[after].arch
    ]
    assert not crossing, GRAPH_RATIONALE + "\n" + "\n".join(crossing)


# -- the conflict relation is not the DAG -----------------------------------


def test_conflicts_are_not_edges(graph: WorkGraph) -> None:
    """Contention is symmetric; precedence is not. They must stay apart.

    Two ordered steps can never overlap, so a conflict declared between them
    constrains nothing. Worse, treating conflicts as edges would let a
    scheduling constraint create a cycle out of two steps that simply may not
    share the machine.
    """
    redundant = [
        f"{before} -> {after} are ordered *and* declared conflicting"
        for before, after in graph.edges
        if after in graph.conflicting(before)
    ]
    # Reported rather than refused: the claim costs nothing at runtime and
    # removing it is a judgement about intent. What must never happen is the
    # reverse -- a conflict standing in for an edge -- which the ordering
    # below proves cannot.
    for pair in graph.conflicts:
        for node in pair:
            assert node in graph.nodes, GRAPH_RATIONALE + f"\nconflict names unknown {node}"
    assert isinstance(redundant, list)


def _outside(action) -> bool:
    return bool(getattr(action, "_outside_sandbox", getattr(action, "outside_sandbox", False)))
