version: 0.8.0
---
Capsem 0.8.0 adds saved environments: one reviewed definition of what a sandbox
runs and what it may reach. Coding agents can launch sandboxes from them and
propose changes, and you approve.

### Before you upgrade

- **0.8.0 does not install over data from earlier versions.** Copy out the
  files you need, run `capsem uninstall`, then install 0.8.0. Uninstalling
  deletes every sandbox, setting and stored credential.
- The global `capsem mcp` commands, the `/mcp/*` routes and `Hypervisor.mcp` in
  the SDKs are removed. MCP servers and tool permissions belong to an
  environment.
- `[profiles.rules]` in `settings.toml` stops Capsem from loading. Recreate the
  rules in Settings → Environments.
- `@capsem/mcp` needs access issued with `capsem access grant`, and most of its
  tools have new names.

### Environments

- Save an image, variables, repositories, skills, MCP servers, plugins,
  credentials and access rules together, and launch that exact revision.
- Review every change before it is saved, see what applies live and what waits
  for a restart, and promote a fork into its parent.
- Pin an MCP tool to the definition you approved. A changed tool is blocked
  until you approve it again.

### Coding agents

- `capsem access grant` gives an agent limited, expiring access. It can launch
  and manage its own sandboxes and propose changes. Approval stays with you.
- An agent can ask for a credential and use it without seeing the secret.
- The Claude Code, Codex and Antigravity CLI images are current and run
  commands without asking. They can change or delete anything in the shared
  workspace.

### Reliability and security

- Long model turns no longer fail after 60 seconds.
- Capsem stops the sandbox that is filling the host disk before the disk is
  full. A temporary sandbox stopped this way is deleted.
- Default rules ask before a sandbox reaches an address that is not public.
- The installer downloads only over HTTPS.

### Known limitations

- Pause is still disabled (#378). Stopping a persistent sandbox keeps its files
  and ends its programs.
- The ARM images are built, checked and scanned, but not tested in a VM. This
  release did not get a full test on Apple silicon; fixes will follow in 0.8.1.
