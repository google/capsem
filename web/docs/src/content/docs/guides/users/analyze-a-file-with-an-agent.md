---
title: Analyze a suspicious file with an agent
description: How do I have my agent inspect a suspicious file in Capsem and return a report?
---

Give an agent a suspicious file, have it inspect the bytes inside a temporary
Capsem VM, and retrieve a report on your computer. This walkthrough uses a
harmless text fixture containing suspicious-looking strings. It performs
static triage: it does not execute the sample or contact its URLs.

## Install the MCP server

[Install Capsem](/getting-started/installation/) and start it on your computer.
With Node.js 20 or later installed, run:

```sh
npm install --global @capsem/mcp@0.7.0
```

This installs `capsem-mcp`, which gives your agent tools to create VMs, run
commands, and transfer files within an operator-issued scope. Use a host MCP package matching your Capsem release.

## Connect your agent to Capsem

The agent launches VMs from a saved environment that you name. In the Capsem
app, create one called `triage`, or use one you already have. This task needs
no container image, credentials or extra network access.

Issue access to that environment for the time the task needs:

```sh
capsem access grant triage --expires-in 1h
```

The command prints one configuration for Claude Code and one for Codex. Copy
the one you use. It contains a secret that is shown only once: keep it in the
client's private configuration, and never paste it into a prompt or a VM.

Reconnect the agent and check that it lists `capsem_vm_create`, `capsem_vm_exec`,
`capsem_file_write`, `capsem_file_read` and `capsem_vm_delete`. The server only
lists tools the access allows. If it does not start, its error says whether the
gateway is unreachable or the access has ended. Exact schemas are in the
[MCP reference](/reference/mcp/).

## Install the agent skill

In your agent's project directory, run:

```sh
npx skills add google/capsem --skill use-capsem
```

Select your agent when prompted. The `use-capsem` skill teaches VM creation,
file transfer, bounded execution, result checks, and cleanup. It includes the
training sample and the Python inspection helper used below. The
[skills CLI](https://github.com/vercel-labs/skills/blob/main/docs/commands.md)
also supports selecting an agent with `--agent`.

## Ask for a static report

Save the [harmless sample](/examples/triage-sample.txt) and
[inspection helper](/examples/triage.py) into your project directory. Give your
agent this task:

```text
Use the use-capsem skill and Capsem MCP to inspect triage-sample.txt.
Create a new temporary VM from the triage environment. Upload the sample and
triage.py using capsem_file_write. Run only:
python3 /root/triage.py /root/triage-sample.txt /root/report.json

Do not execute the sample or follow its URLs. Do not request credentials.
Check the command's exit code.
Retrieve report.json through capsem_file_read and save it as report.json
in this project. Retrieve all bytes if the result is truncated.
Delete only the temporary VM you created after retrieving the report.
Summarize the observed hash, file size, strings, and URL indicators.
Distinguish observations from conclusions about whether the file is malware.
```

The helper reads the sample as data using Python's standard library. It writes
the SHA-256 hash, size, a file-signature hint, printable strings, and extracted
URLs. For a real PE/ELF sample, use a format-specific static parser to inspect
imports and sections; this helper does not claim that depth of analysis.

## Check the returned report

Open the local `report.json`. It should contain the sample's SHA-256 hash,
`executed_sample: false`, `network_requests: false`, and this URL indicator:

```text
https://updates.example.invalid/payload
```

The fixture also contains a PowerShell command string. Finding those strings
is an observation; it does not prove execution, malicious intent, or safety.
The flags describe this helper's operations, not a universal record of every
process in the VM.

Ask the agent to confirm successful `capsem_vm_delete` for its returned VM ID.
Keep the retrieved report before deleting the VM. To inspect recorded activity
before cleanup, use [Investigate a VM](/guides/enterprise/investigate-a-vm/).

When you are done, run `capsem access list` and end the access with
`capsem access revoke ID`. It also ends by itself at its expiry.
