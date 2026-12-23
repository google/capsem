---
title: Getting Started
description: Install Capsem and boot your first sandboxed AI agent session.
sidebar:
  order: 0
---

## Requirements

| System | Versions supported | Hardware |
|---|---|---|
| macOS | 14 (Sonoma) or later | Apple Silicon (M1 or newer) |
| Ubuntu | 24.04 or later | x86_64 or arm64, KVM capable |
| Debian | 13 or later | x86_64 or arm64, KVM capable |

Disk use is roughly 40 MB of binaries plus the VM runtime assets (kernel,
initrd, and rootfs) and the OCI images your sessions pull; the assets and
images are much the larger part.

macOS uses Apple's Virtualization.framework (Apple Silicon only). Linux uses KVM.
Intel Macs are not supported.

### Why those Linux versions

The `.deb` declares the glibc version its binaries were built against, derived
from the binaries themselves rather than hand-written. `apt` therefore refuses
an install it cannot run, instead of completing one that fails at first launch.

The floor is currently **glibc 2.39**, which means Ubuntu 24.04 LTS and Debian
13 trixie. Ubuntu 22.04 LTS (2.35) and Debian 12 bookworm (2.36) are not yet
supported. Widening to them is tracked in
[#181](https://github.com/google/capsem/issues/181): it needs a lower build
base, not a source change, and lowering the floor never breaks an already
installed system.

If `apt` reports an unsatisfiable `libc6` dependency, your distribution is
below the floor. That is the intended behaviour, not a packaging bug.

## Install

### One-liner (recommended)

```sh
curl -fsSL https://capsem.org/install.sh | sh
```

The script auto-detects your OS and architecture, installs the Capsem binaries,
and registers the background service. VM assets are downloaded and verified
through the service asset contract.

### Manual download

1. Go to the [stable release channel](https://release.capsem.org/channels/stable/).
2. Download the `.pkg` (macOS) or `.deb` (Linux) file for your architecture.
3. macOS: open the package installer and follow the prompts.
4. Linux: `sudo apt install ./capsem_*.deb`

### Building from source

See the [Development Guide](/development/getting-started/) for instructions on cloning the repo, installing toolchain dependencies, building VM assets, and running from source.

## Service And Assets

After install, the Capsem service runs in the background and starts
automatically on login. The desktop UI and CLI report asset status while the
kernel, initrd, and rootfs download in the background.

```sh
capsem status
capsem start
```

## First session

Boot a sandboxed VM and get a shell:

```sh
capsem shell
```

This creates a Linux session with an air-gapped network on the minimal VM
runtime. Agents and developer toolchains come from OCI images; pick one from
the catalog by name:

```sh
capsem create -n work --image dev
```

For a named retained session that survives stop/resume cycles:

```sh
capsem create -n mybox
capsem shell mybox
```

Manage sessions with:

```sh
capsem list               # show all sessions
capsem info mybox         # detailed status + telemetry
capsem resume mybox       # start a stopped persistent session or attach
capsem delete mybox       # destroy permanently
```

Use **Stop** in Capsem or `Alt+T` in the TUI to release a session's CPU and
memory. Persistent files survive; programs start afresh when you return.
Warm suspend is disabled in 0.7.1 while [#378](https://github.com/google/capsem/issues/378)
is unresolved.

See the [CLI Reference](/usage/cli/) for the full command list.

### Desktop app

You can also use the Capsem desktop app for a graphical interface:

```sh
# macOS
open /Applications/Capsem.app

# Or launch from the system tray
```

The desktop app connects to the same background service -- it's a thin browser shell showing the same UI.

## Using an AI agent

Capsem comes with Claude Code, Gemini CLI, and Codex pre-installed in the VM. To start a session with an agent:

```sh
# Inside the Capsem terminal
claude    # Claude Code
gemini    # Gemini CLI
codex     # Codex
```

API keys can be configured by the tool inside the VM or brokered by Capsem when
observed at a supported boundary. Brokered credentials are stored and logged
only as BLAKE3 references; raw credentials stay broker-private and are not
materialized as settings-owned boot secrets.

## Network policy

By default, the VM is air-gapped -- network traffic routes through Capsem's host
network engine, where HTTP and DNS become first-party security events. Add
allow and block rules in **Settings → Environments**. The following examples
use the TOML syntax for a standalone enforcement pack.

```toml
[profiles.rules.allow_python_registry]
name = "allow_python_registry"
action = "allow"
match = 'http.host.matches("^(pypi\\.org|files\\.pythonhosted\\.org)$")'

[profiles.rules.block_unapproved_ai_dns]
name = "block_unapproved_ai_dns"
action = "block"
match = 'dns.qname.matches("(^|.*\\.)(openai\\.com|anthropic\\.com|googleapis\\.com)$")'
```

Every HTTP/DNS/model/MCP/file/process boundary is logged to a per-VM SQLite
database when observed. The Capsem GUI shows this in the VM Stats tab through
typed ledger routes backed by the logger DB API; raw SQL is a local developer
forensic tool, not a Capsem route or UI surface.

## MCP integration

Give a coding agent its own VMs, limited to environments you choose. Install
the MCP server, then issue access to a [saved environment](/guides/users/reuse-your-environment/)
by name:

```sh
npm install --global @capsem/mcp
capsem access grant my-environment --expires-in 8h
```

The command prints a ready-to-paste configuration for Claude Code and for
Codex. It contains a secret that is shown only once, so keep it in a private
file. The agent can launch, use and delete VMs from that environment. It cannot
see your other VMs, approve its own requests, or change settings, credentials or
corporate policy.

`capsem access list` shows live access and `capsem access revoke ID` ends it.
See [MCP tools](/usage/mcp-tools/) for everything the agent can call.

## What's next

- [CLI Reference](/usage/cli/) -- full command reference
- [Service Architecture](/architecture/service-architecture/) -- how the multi-binary system works
- [Kernel Hardening](/security/kernel-hardening/) -- how the VM kernel is locked down
- [Network Isolation](/security/network-isolation/) -- air-gapped networking and the MITM proxy
- [Capsem Doctor](/debugging/capsem-doctor/) -- run diagnostics inside the VM
