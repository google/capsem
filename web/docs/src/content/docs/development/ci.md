---
title: CI/CD
description: How CI workflows run, what they test, and how to debug failures.
sidebar:
  order: 6
---

Capsem uses GitHub Actions for continuous integration and release automation.

## Workflows

| Workflow | Trigger | What it does |
|----------|---------|-------------|
| `ci.yaml` | Pull requests and pushes to `main` | Quality gate: the shared fast/static module, Rust unit/integration, frontend, Python contracts, install checks, explicit runner substitutions, and a post-merge main signal |
| `security-audit.yaml` | Weekly schedule or manual dispatch | Blocking RustSec and dependency advisories across every JavaScript web workspace |
| `release-nightly.yaml` | Daily schedule or manual dispatch | Freeze `${{ github.sha }}`, then dispatch the runtime asset command and the binary command; each hosted lane qualifies the exact artifacts it may publish |
| `release.yaml` | Correlated dispatch from `release-binaries` with `{tag, channel, publish, dispatch_id, source_commit}` | Build and install-test exact native packages from the selected immutable commit; publish and advance only a new immutable identity, or finish as a rebuild-only proof when that identity already exists |
| `release-assets.yaml` | Correlated dispatch from `capsem-admin release` with `{channel, dispatch_id, dry_run, source_commit}` | Build the channel's VM runtime (kernel, initrd, and rootfs for every architecture) and its evidence from that commit against the existing channel package; the public command watches that exact run through success |
| `release-channel-staging.yaml` | Manual | Build a deterministic staging asset channel fixture, deploy it to a Cloudflare Pages preview branch, and validate the same release-channel contract without invoking `build-assets`, `build-app-macos`, or `build-app-linux` |
| `release-binary-staging.yaml` | Manual | Build a deterministic binary-channel dry-run bundle from fake host packages and the live asset manifest, then prove runtime image metadata is unchanged without creating a GitHub release or deploying release.capsem.org |
| `images.yaml` | Push to main under `images/`, weekly schedule, or manual dispatch | Build the official OCI images under `images/`, publish them to ghcr.io with their OBOM, EROFS rootfs, and build provenance, and append them to the channel image catalog; the only workflow allowed to write packages |
| `docs.yaml` | Every push to main | Refresh repository-wide metrics, deploy docs.capsem.org, then smoke the live docs site |
| `site.yaml` | Push to main when marketing, graphics, or a shared site-build input changes | Deploy capsem.org, then smoke the live marketing site |
| `release-channel.yaml` | Called by binary or asset release | Validate the generated distribution on an immutable preview, activate it on release.capsem.org, and restore the prior production deployment on any activation-verification failure |

Installers carry host binaries and the selected manifest URL provenance. They
do not carry a manifest snapshot or VM image blobs. The
runtime asset workflow publishes changed image/evidence blobs to the immutable
GitHub Release tag `runtime-<channel>-<revision>`, where the revision is
`<workspace version>-<first 12 hex of the source commit>`, using arch-prefixed
artifact names. The logical manifest names stay `vmlinuz`, `initrd.img`,
`rootfs.erofs`, `obom.cdx.json`, and `software-inventory.json`; published blob
names add the architecture prefix, such as `arm64-vmlinuz`,
`arm64-initrd.img`, `arm64-rootfs.erofs`, `arm64-obom.cdx.json`, and
`arm64-software-inventory.json`. The generated release channel then records
the verified manifest URLs and hashes.

## CI workflow (`ci.yaml`)

Runs on every pull request and push to `main`. Pull requests should require the
stable `pr-gate` status before merge. New pushes cancel superseded runs only on
the same PR; main runs always finish so each merged commit has a post-merge
signal and Codecov baseline. Docs and marketing retain their independent
deployment workflows.

### scope (ubuntu-latest)

Checks out full Git history and classifies the exact NUL-delimited changed-path
stream into CI job owners. Pull requests compare with their base commit and
pushes compare with the event's previous commit. A missing base selects the
shared workflow path through the same classifier, which runs every owner; an
empty, malformed, or unknown path fails the classifier instead of skipping a
job. `fast-gate` remains unconditional while each other job runs only when its
owner is selected.

### test-linux (ubuntu-24.04-arm)

Tests the KVM backend, which only compiles on Linux:

1. Enable `/dev/kvm` via udev rules
2. Unit tests with coverage for every portable workspace crate
3. Verify KVM tests actually ran (not silently skipped)
4. Upload coverage to Codecov with `linux-unit` flag

### test (macos-14)

Hosted-runner quality suite on macOS:

1. **Shared fast/static gate** -- blocking RustSec and all-workspace JavaScript audits, Clippy, Python lint/type checks, all web surfaces, source contracts, cross-compilation, clean install-harness bootstrap, and portable coverage
2. **Rust unit tests with coverage** -- every workspace crate, including macOS-only app/tray crates
3. **Rust integration tests** -- cross-crate tests from `tests/` directory
4. **Frontend** -- type check (`astro check` + `svelte-check`), vitest with coverage, production build
5. **Python schema tests** -- capsem-builder tests with 85% coverage floor
6. **Python integration tests** -- bootstrap, codesign, rootfs artifact suites
7. **Import verification** -- all test suites import cleanly
8. **Schema drift check** -- regenerates settings schema and verifies no uncommitted changes

The same RustSec and four-workspace JavaScript audit also runs weekly and on
demand in `security-audit.yaml`; neither path converts new advisories to
warnings. The release workflows run it once more in an `advisories` job. An
advisory there stops publication, and every other release check still runs.

### test-install (ubuntu-24.04 x86_64)

Installer/update package contract tests run in Docker with systemd. This proves
the `.deb` install layout, service unit, manifest URL provenance, channel
switching, and update path stay valid before a PR can merge. The same job also
runs the local glow-up gate: it builds a real `.deb`, generates the asset
manifest with `capsem-admin manifest generate`, records package metadata with
`capsem-admin assets channel record-binary`, builds local stable/nightly release
channels with `capsem-admin assets channel build`, serves them over a local HTTP
release site, then installs, switches channels, and upgrades from that hermetic
release.

### install-assets (one native runner per architecture)

Builds each architecture's VM assets on its own hardware, beside the fast gate.
`test-install` downloads both lanes and verifies the source identity and every
output digest before it uses them. A lane that does not match fails the job.

### test-foreign-package (ubuntu-24.04 x86_64)

Builds and inventories every Linux package `test-install` does not: that job
builds and installs its own architecture, and this one builds the others beside
it. CI selects this job with the same scope as `test-install`.

### test-native-images (ubuntu-24.04 x86_64)

A separate runner qualifies all six native images. It verifies each original
artifact after upload and download and
retains the shared base until the dependent checks finish. CI selects this job
with the same scope as `test-install`.

### test-kingslanding (ubuntu-24.04 x86_64)

The live container acceptance suite through real KVM guests, on its own runner:
sibling isolation, publication, policy, and each client's long startup wait. CI
selects this job with the same scope as `test-install`.

### test-functional (ubuntu-24.04 x86_64)

The service, lifecycle, security, gateway and CLI suites against real VMs: the
`broad` shard of the nightly's qualification, run before a change merges. CI
selects this job with the same scope as `test-install`.

### pr-gate (ubuntu-latest)

This is the stable branch-protection status for code PRs. It depends on
`scope`, `fast-gate`, `test-linux`, `test`, `test-install`, `test-foreign-package`, `test-native-images`, `test-kingslanding`, `test-functional`, `install-assets`, `docs-build`,
`site-build`, and `release-site-build`, and runs even when one dependency
fails. The scope classifier and fast gate must always report `success`; every
independent owner must report `success` when selected and `skipped` when not
selected.

`pr-gate` is the only status that should be required by branch protection for
the product CI workflow. Individual dependency job names may change as CI is
reshaped; `pr-gate` keeps branch protection stable while still failing closed
when any required lane fails. `pr-gate` depends on `docs-build`, `site-build`,
and `release-site-build` so a selected docs, marketing, or release-channel
owner cannot merge broken pages even though the Cloudflare deploy workflows
are separate. Shared inputs select every owner.

Before claiming release readiness, run the read-only live gate checker:

```bash
uv run --project build_system --frozen python build_system/scripts/release/check-remote-release-readiness.py
```

It verifies that the local checkout has no unpublished commits relative to
`origin/main`; resolves the remote branch to one immutable commit; reads both
`ci.yaml` and its dispatched verdict script from that commit; proves that
`pr-gate` aggregates `scope`, `fast-gate`, `test-linux`, `test`, `test-install`, `test-foreign-package`, `test-native-images`, `test-kingslanding`, `test-functional`, `install-assets`,
`docs-build`, `site-build`, and `release-site-build`, runs with
`if: ${{ always() }}`, and rejects every failing, cancelled, or unexpectedly
skipped dependency result; branch protection or active branch rulesets require
`pr-gate`; and `release.capsem.org` resolves and serves the generated release
graph. The public contract is the root
`channels.json`, one selectable channel manifest URL
`/assets/<channel>/manifest.json`, package-owned binary inventory, and the
runtime-owned image, software inventory, and OBOM records inside that
manifest's one `runtime` document. Release checks fetch runtime image and OBOM
files from those manifest records.

The checker verifies every channel record's `version`, `status`, manifest URL,
SHA-256, and BLAKE3; confirms exactly one selectable record is `current`
per channel; and rejects revoked records as update targets. It then validates
the selected manifest's package artifacts, package-owned per-binary inventory,
host SBOM references, and binary attestation references independently from
the runtime record. Runtime checks validate `min_capsem_version`, runtime image
file URLs, BLAKE3 and SHA-256 hashes, byte sizes, software inventory, OBOM
evidence, and runtime image attestation predicate URLs from the runtime-owned
records. It also verifies live `Cache-Control` headers: mutable
pointers (`/`, `/channels.json`, and `/assets/<channel>/manifest.json`) must
stay fresh, while immutable runtime release artifacts keep long-lived immutable
caching. If the local checkout has unpublished commits, publish or merge those
commits before changing remote protection. It does not push, deploy, create
tags, edit rulesets, or mutate Cloudflare.

### Orthogonal release lanes

Production has two entrypoints:

| Command | Builds | Resolves unchanged | Manifest write |
|---|---|---|---|
| `just release-binaries <channel> <source-commit>` | Packages, per-binary inventory, host SBOM, existing attestations | The channel's runtime by digest | Binary-owned fields only |
| `just release-assets <channel> <source-commit>` | The channel's runtime: kernel, initrd, and rootfs per architecture, software inventory, OBOM, evidence | The channel package by digest | The `runtime` document only |

Both workflows use `capsem-release-${{ inputs.channel }}` with cancellation
disabled. The lock is acquired before reading the source manifest and held
through tests, mutation, generated-distribution assembly, and production
deployment. Different channels remain independent.

The runtime asset command attaches a unique dispatch identity to
`release-assets` and watches the matching workflow with failure propagation. A
successful `just release-assets` therefore means its own run completed, not merely that
GitHub accepted an unidentified queued dispatch. A following same-channel lane
cannot accidentally overtake it or cause it to be replaced as an older pending
run.

An incompatible runtime is published once as immutable staged assets but does
not change the public channel. The following binary lane resolves those exact
bytes, runs the complete pairing proof, and activates the channel. Neither
artifact family is rebuilt twice.

Nightly rebuild runs once daily through `release-nightly.yaml`. The scheduler
freezes its event `${{ github.sha }}`, places it on a local `main`, then calls
the public runtime asset command and the separate public binary command with
that same SHA. The release commands validate and publish
one immutable source ref; their hosted lanes build, install, and qualify the
exact artifact family they may publish. They do not consume a machine-local
`just test` journal.

It contains no release implementation and never dispatches `release.yaml` or
`release-assets.yaml` directly. Its `capsem-nightly-release-scheduler` lock
prevents overlapping orchestrators; each downstream run independently holds
the shared `capsem-release-nightly` transaction lock.

Nightly runtime assets are always rebuilt; exact prior-run artifact reuse is
reserved for stable retry. Nightly binaries always rebuild and pass native
installation plus complete pairing proof. When the version tag already exists,
the binary workflow disables publication after those gates because fresh Apple
signing/notarization changes bytes and immutable release assets cannot be
overwritten. A new version identity publishes and activates normally. Stable
has no schedule and is started explicitly through the same two public commands.

## PR gate compared with `just test`

The Ironbank parity rule is that every portable release gate has the same
checked-in owner locally and in release CI. `just test` is reusable complete
local verification; release CI calls the same modules while pulling the
unchanged family and is the publication authority. Running `just test` first
is optional because each release command self-qualifies its hosted lane.
GitHub-hosted PR CI may split feedback across jobs. Unavoidable runner
substitutions are named below.

| `just test` stage | PR CI proof | Difference |
|-------------------|-------------|------------|
| YAML/source syntax, source contracts, audits, lint, and all web surfaces | `fast-gate` calls the same `_test-fast` module used first by `just test` and run alone by `just fast-test`; dedicated web jobs retain platform/deployment evidence | One independently executable fast module, including blocking vulnerability audits across all locked ecosystems |
| Cross-compile agent (both arches) | `test` job: musl target check for `capsem-agent`; `test-linux` covers Linux host crates | Hosted PR substitution for Docker release cross-compile |
| Rust workspace coverage | `test` and `test-linux` jobs run `cargo llvm-cov nextest` on macOS and Linux crate sets | Same coverage rail with runner-specific package sets |
| Host binary signing prerequisites | `test` job builds and ad-hoc signs host binaries before non-VM integration suites | Same PR prerequisite for artifact-dependent Python suites |
| Python schema and no-VM integration suites | `test` job runs schema coverage plus bootstrap, codesign, rootfs artifact, and release-channel suites | Same no-VM suites, scoped to generated artifacts available in CI |
| Docs, marketing, and release-channel site builds | When selected by the fail-closed path owner, `docs-build`, `site-build`, and `release-site-build` call the same web-surface entrypoint as `just test` before `pr-gate` can pass | Owner-scoped duplicate execution of the canonical local gate; deploy happens only after an owned or shared merge, or explicit release-channel publication |
| VM-heavy Python suites (`pytest tests/ -n 4`) | Import collection only on hosted PR runners | Runner substitution: full execution remains a local/release gate until PR runners can host Apple VZ reliably |
| Serial timing, build-chain, release-channel, and route-health suites | Import collection only on hosted PR runners | Runner substitution: local `just test` and release gates remain authoritative |
| Legacy injection/integration scripts and benchmark recording | Not run in hosted PR CI | Run through the owning focus group during diagnosis and by hosted release qualification before publication |
| Docker cross-compile and install e2e | `test-install` runs install e2e in Docker; release workflow owns full package matrix | Split by runner capability |

## Site deploy workflows

`docs.yaml` and `site.yaml` are independent from binary and runtime asset release
rails. Pull requests build docs and marketing through the `ci.yaml`
`docs-build`, `site-build`, and `release-site-build` jobs, which feed the required
`pr-gate` when selected by the exact changed-path owner. Pushes to `main` run
each deployment workflow only for that surface or its explicit shared build
inputs, deploy through Cloudflare Pages, and then smoke the public custom domain:

| Workflow | Public smoke |
|----------|--------------|
| `docs.yaml` | `https://docs.capsem.org/`, content type `text/html`, landing tagline, and `/getting-started/` |
| `site.yaml` | `https://capsem.org/`, content type `text/html`, landing tagline, and product hero copy |

### Coverage

Coverage is uploaded to [Codecov](https://codecov.io) with flags:

| Flag | Source | Floor |
|------|--------|-------|
| `unit` | Rust unit tests (macOS) | 70% lines |
| `linux-unit` | Rust unit tests (Linux/KVM) | 70% lines |
| `integration` | Rust integration tests | -- |
| `unit` (frontend) | vitest coverage | -- |
| `unit` (Python) | pytest coverage | 85% |

Component-level targets in `codecov.yml`:

| Component | Path owner |
|-----------|------------|
| Network | MITM, TLS, DNS/HTTP/model network parsing and routing |
| Security | policy config, host config, settings/corp security contracts |
| Tooling | MCP, builtin tools, FS monitor |
| Monitoring | logger DB, host ledger, log layer |
| Virtualization | VM lifecycle and hypervisor backends |
| Runtime | in-VM agent and shared protocol crates |
| Daemon | app shell and host orchestration |
| Service | service daemon and process manager |
| Admin | runtime image, asset, and release administration |
| CLI | command-line client |
| TUI | terminal UI |
| MCP Server | stdio JSON-RPC MCP server |
| Gateway | TCP-to-UDS gateway and stream WebSocket tunnel |
| System Tray | menu-bar host |
| Guard | lifecycle guard primitives |
| UI | frontend app |
| Builder | Python builder/schema package |
| Mock Server | deterministic local fixture server |

`tests/capsem-build-chain/test_coverage_infra_contract.py` is the drift guard:
adding a workspace crate must update both the PR coverage commands and the
Codecov component map.

## Release workflow (`release.yaml`)

Explicitly dispatched with an immutable `vX.Y.Z` tag and one `stable` or
`nightly` channel. A global concurrency group permits only one binary release
to assemble and deploy the shared release site at a time:

```
preflight --> test --> build-app-macos (build, notarize, install exact .pkg) --+
                   +-> build-app-linux (build and install exact .deb matrix) -+--> create-release --> selected-channel deploy
```

| Job | Runner | What it produces |
|-----|--------|-----------------|
| `preflight` | macos-14 | Validates Apple cert, Tauri signing key, notarization creds |
| `test` | macos-14 | Unit tests + coverage + audit (gates release) |
| `build-app-macos` | macos-14 | `.pkg` installer, notarized + stapled, then installed from that exact file |
| `build-app-linux` | ubuntu arm64 + x86_64 | `.deb` packages installed from the exact matrix outputs |
| `create-release` | ubuntu | Publishes packages and host SBOM |
| `assemble-release-channel` | ubuntu | Records package/SBOM metadata into binary channel manifests without changing runtime image metadata |
| `deploy-release-channel` | ubuntu | Deploys the generated release graph through `release-channel.yaml` |

### Apple code signing

The macOS build signs all binaries with a Developer ID certificate:

- Certificate stored as `APPLE_CERTIFICATE` secret (base64-encoded p12)
- Must be **legacy PKCS12** format (3DES/SHA1) -- OpenSSL 3.x defaults to PBES2/AES which macOS Keychain rejects
- Notarization via `xcrun notarytool` with Apple API key

### Release artifacts

Each release publishes:
- `Capsem-{version}.pkg` -- macOS installer, codesigned, notarized, and stapled
- `Capsem_{version}_amd64.deb` and `Capsem_{version}_arm64.deb` -- Linux packages
- `capsem-sbom.spdx.json` -- host SBOM

Installers carry host binaries, the selected manifest URL, and
`manifest-metadata.json` provenance. They do not carry `assets/manifest.json`;
postinstall hydrates the live channel with
`capsem update --assets --manifest <URL>`. Heavy runtime image files are
downloaded through that same path and verified against the runtime-owned file
metadata before boot. Tag releases do not rebuild or upload runtime images, and
they do not publish `latest.json`; binary freshness comes from the selected
manifest in the release graph.

The binary rail is parameterized by channel. Each run records package/SBOM
metadata into exactly one selected channel; nightly can move daily while stable
is promoted on the weekly cadence. It fetches both current channel manifests to
rebuild a complete release-site snapshot, but only the selected manifest is
mutated. The workflow compares channel manifests and fails if runtime image
metadata changes.

After `release.capsem.org` deploys, the glow-up gate downloads the public
install script and packages, verifies package-owned binary hashes, rejects any
packaged `assets/manifest.json`, checks `manifest-metadata.json` points at the
selected channel manifest URL, then runs Docker install, stable/nightly asset
switching, and the binary updater path against the public channel.

Before deployment, `just test` owns both native install boundaries. Linux uses
`just test-install`: the gate serves generated stable and nightly release
channels from package and manifest artifacts built in Docker, then proves
`install.sh`, `capsem update --assets --manifest`, and `capsem update --yes`.
On Apple Silicon macOS, `build_system/packaging/macos/macos_release_glowup.py` builds the real `.pkg`, mounts
that exact file into a disposable Tart Mac, installs it, verifies the receipt,
app bundle, binary cohort, and service/gateway status. Tart macOS guests cannot
expose nested virtualization, so the recipe then extracts the same package on
the physical Mac and boots a real Capsem guest from its exact binary/runtime
payload to a shell marker. Tart stays out of `just focus-test functional`, which is developer
feedback rather than release qualification.

The VM runtime a package boots is
selected by the `runtime` document of the channel manifest at
`https://release.capsem.org/assets/<selected-channel>/manifest.json`, and
applications reach a session as OCI images resolved through the image catalog.
CI must not hand-edit the manifest or bypass that selection. Channel-specific
runtime image changes remain owned by the runtime asset rail; stable is manual,
while the nightly scheduler invokes that same public rail.

## Asset channel workflow (`release-channel.yaml`)

`release-assets.yaml` is the runtime asset release workflow. It builds
the runtime image files for both supported architectures, generates the
same `cache/target/assets/manifest.json` produced by `capsem-admin manifest generate`, and
builds a channel preview. By default it runs as a dry run; live publication
calls `release-channel.yaml`.

OBOM generation is not a host prerequisite. The runtime asset rail
materializes its config-pinned, digest-verified cdxgen and validator binaries
inside the architecture-matched asset-tools helper, then runs that helper with
networking disabled. macOS continues to fail closed on missing or malformed
signing material.

`release.capsem.org` is the asset channel publication surface. It is generated
from the release graph JSON and runtime image files produced by the asset
workflow. The generated deploy root is `cache/target/release/distribution/`; the machine
manifests live at:

```text
cache/target/release/distribution/assets/stable/manifest.json
cache/target/release/distribution/assets/nightly/manifest.json
cache/target/release/distribution/channels.json
```

After deployment, clients read them as:

```text
https://release.capsem.org/assets/stable/manifest.json
https://release.capsem.org/assets/nightly/manifest.json
https://release.capsem.org/channels.json
```

### Release-channel Cloudflare prerequisites

Before running a live binary or runtime asset channel deploy, create or verify the
Cloudflare Pages project serving `release.capsem.org`, attach the
`release.capsem.org` custom domain, and configure these GitHub Actions secrets:

| Secret | Purpose |
|--------|---------|
| `CLOUDFLARE_ACCOUNT_ID` | Cloudflare account that owns the Pages project serving `release.capsem.org` |
| `CLOUDFLARE_API_TOKEN` | API token with Pages Write permission to deploy and roll back the Pages project serving `release.capsem.org` |

`release-channel.yaml` fails before deploy if either secret is missing or
`build_system/scripts/web/check-cloudflare-pages-project.py` cannot see the Pages project serving
`release.capsem.org` through the configured account/token. It captures the
exact canonical production deployment and a byte snapshot of the current
catalog, then deploys the complete generated distribution to an immutable
preview. `build_system/release_site/scripts/check-release-site-contract.py` validates that preview's
index, `channels.json`, selected channel manifest records, package-owned
binaries, runtime-owned evidence documents, BLAKE3/SHA-256 content,
attestation references, and cache headers rather than only checking that files
exist.

Production activation uploads the same generated directory and must serve the
same path-keyed sizes and SHA-256 identities observed on the preview. A failed
activation or any post-activation mismatch invokes Cloudflare Pages rollback
for the captured production deployment ID, then requires the restored public
catalog, manifests, artifacts, and evidence to match their prior byte snapshot.
The workflow still fails after a successful restoration: rollback preserves
the last good release but never converts a failed candidate into success.

VM asset hashing is owned by the asset build boundary. One streaming pass
records BLAKE3 and SHA-256 in `manifest.json`; stable/nightly graph assembly
reuses that evidence and test-only graph fixtures use deterministic prepared
assets instead of the checked-in multi-gigabyte rootfs. Local-copy mode hashes
while copying once and fails closed on byte drift.

Live runtime asset releases run the same Cloudflare Pages project preflight before
the matrix builds start. Dry runs skip that API check, but `dry_run=false` must
prove that the configured `CLOUDFLARE_ACCOUNT_ID` and `CLOUDFLARE_API_TOKEN`
can see the Pages project serving `release.capsem.org` before building runtime
images, publishing immutable GitHub asset blobs, or writing provenance
attestations.

The release discipline is that binary releases and runtime asset releases both
call the channel workflow after updating only their own part of the release
graph. A manually dispatched binary release records package artifacts, host SBOM,
host attestations, and the per-binary inventory for one channel without
touching the runtime or other channels. Every executable inside
each package must be listed with SHA-256, BLAKE3, package provenance, and
an SBOM component reference so enterprise allowlists can reason about binaries
directly. A stable/manual or scheduled-nightly runtime asset release updates
one channel's `runtime` document: runtime images, software inventory, OBOM
evidence, and matching manifest digests, without mutating package metadata,
per-binary inventory, or other channels. The runtime may declare
`min_capsem_version` when it needs newer client behavior; it does not select a
Capsem binary.

The generated release graph is append-only for auditability. `channels.json`
lists all channels and their versioned manifest records. Each manifest record
has exactly one `status` enum value: `current`, `supported`, `deprecated`, or
`revoked`. A manifest record is never marked removed; absence from the channel
list means it is no longer published. Stable and nightly are separate channels,
so updating the nightly runtime can leave stable, packages, and other channels
byte-for-byte unchanged. The stable-to-nightly
acceptance gate starts on
`https://release.capsem.org/assets/stable/manifest.json`, switches to
`https://release.capsem.org/assets/nightly/manifest.json`, verifies the nightly
binary/runtime graph, proves stable cached data is unchanged, and switches back
to stable.

The first channel publication can still bootstrap when the previous manifest is
unavailable. The first channel bootstrap may have no host binary evidence yet
because the binary rail has not recorded package files, host SBOM
references, or host binary attestations; once binary files are published,
missing host SBOM evidence is release-blocking. Manual runtime asset releases
do not accept or publish a binary-version override; binary release metadata is
owned by the parameterized binary rail.
For `dry_run=false`, the workflow first verifies that the configured Cloudflare
account/token can see the Pages project serving `release.capsem.org`, so a bad release-site
binding fails before runtime image builds or immutable GitHub asset publication.
Dry runs upload `asset-release-plan` with the generated upload script so the
planned `gh release` commands can be reviewed without scraping workflow logs.
Every asset release run also uploads `asset-release-delta` with the manifest
comparison result that decided whether the channel should publish.
The delta emits both `asset_changed` and `asset_blobs_changed`: metadata-only
asset release changes, such as deprecating an older runtime release, still
deploy the release channel without republishing immutable runtime image blobs. The
`asset-release-plan`, GitHub Release upload, and provenance attestation steps
run only when `asset_blobs_changed` is true.
The first channel publication may continue when the previous
`release.capsem.org/assets/<channel>/manifest.json` is unavailable; the delta
gate records `previous_manifest_unavailable` as a changed asset release so the
initial site can bootstrap. Later publications still compare against the live
previous manifest and skip deployment only when current runtime image hashes,
asset release metadata, and manifest policy are all unchanged. Manifest policy
includes channel-visible fields such as `refresh_policy`.
Neither rail is complete until `release.capsem.org` reflects the exact
preview-verified channel state. After Cloudflare activates production,
`release-channel.yaml` checks the public `https://release.capsem.org/` index,
`/channels.json`, and `/assets/<channel>/manifest.json` before the workflow can
pass, using `build_system/release_site/scripts/check-release-site-contract.py`. The checks also
reject stale public HTML: the human index must show the same generated
timestamp, channel list, manifest URL, manifest version, package inventory,
per-binary inventory, runtime revision, image artifact URLs, and evidence URLs
as the fetched `channels.json` and selected manifest. It verifies that package
file metadata and per-binary metadata
match the canonical binary metadata; that runtime image file URLs,
compatibility, BLAKE3, SHA-256, and byte sizes match the runtime-owned records;
and that software inventory, OBOM evidence, and `min_capsem_version` are
rendered from the runtime JSON rather than invented by the site. It resolves published host SBOM and VM OBOM evidence artifacts from
the graph, verifies their advertised hashes and sizes, validates their SPDX 2.3
or CycloneDX document shape, and validates attestation subjects and predicate
URLs against the published evidence lists. Runtime image attestations are incomplete unless
`github_attestations_vm_assets` is present and its `predicate_url` points at the
published VM OBOM evidence for the current runtime release.
It also verifies public `Cache-Control` headers: mutable release-channel
pointers (`/`, `/channels.json`, and `/assets/<channel>/manifest.json`) must stay
`no-cache, must-revalidate`, while immutable asset and runtime release
artifacts must stay `public, max-age=31536000, immutable`.

## Running CI checks locally

Before pushing a PR, run the same checks CI will:

```bash
# Full test suite (what CI runs)
just test

# The fast gate alone; never release qualification
just fast-test
```

### Debugging CI failures

Common failure patterns:

| Symptom | Cause | Fix |
|---------|-------|-----|
| "No Developer ID signing identity" | p12 uses PBES2/AES encryption | Re-export with `build_system/packaging/macos/fix_p12_legacy.sh` |
| KVM tests skipped | `/dev/kvm` not available on runner | Check udev rules in workflow |
| Schema drift | `config/settings/schema.generated.json` out of sync | Run `just _generate-settings` and commit |
| Frontend build fails | Missing `@source` directive | Add pattern to `global.css` |
| Coverage below floor | New code without tests | Add tests to meet the configured Rust, frontend, or 85% Python threshold |
| Python import errors | New test file with bad import | Fix the import path |
