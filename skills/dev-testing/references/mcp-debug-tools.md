# Fast Debug with Capsem MCP Tools

Reference for /dev-testing: interactive VM debugging via the capsem MCP server, tool table, debug workflow, and common session-DB queries.

## Fast debug with capsem MCP tools

When the capsem MCP server is configured, Claude Code has direct VM control via MCP tools -- no shell commands or just recipes needed. This is the fastest way to test changes interactively because you stay in the conversation loop: create a VM, run commands, inspect results, fix code, repeat.

### The tools

| Tool | What it does |
|------|-------------|
| `capsem_access_get` | Read which environments this connection may launch |
| `capsem_vm_create` | Launch a VM from an allowed environment (returns `vm_id`). Named VMs are kept. |
| `capsem_vm_run` | One-shot: boot a VM, run a command, delete it, return output |
| `capsem_vm_exec` | Run a command inside a running guest |
| `capsem_vm_stop` / `capsem_vm_start` | Stop (a temporary VM is deleted) or start a VM |
| `capsem_file_read` / `capsem_file_write` | Transfer files |
| `capsem_vm_list` / `capsem_vm_info` | VMs launched with this access, and their details |
| `capsem_vm_logs` / `capsem_vm_timeline` | Serial and process logs, correlated events |
| `capsem_vm_delete` | Destroy a VM and all its state |

The server lists only what its access allows; issue that with
`capsem access grant ENVIRONMENT`. Purge, fork, images, host logs, panics and
triage are operator work: use the `capsem` CLI.

### Debug workflow

**Quick one-shot** (no VM management): `capsem_vm_run` with the command you want to test.

**Iterative debugging** (long-lived VM):
1. **Create**: `capsem_vm_create` -- boots a fresh VM in ~10s
2. **Test**: `capsem_vm_exec` with the command you want to verify (e.g., `capsem-doctor -k net`, `cat /etc/resolv.conf`, `curl https://example.com`)
3. **Inspect**: `capsem_file_read` to check config files/logs; typed stats, timeline, security, detection, and enforcement routes for telemetry
4. **Iterate**: fix code on host, rebuild (`just build`), create a new VM to test again
5. **Cleanup**: `capsem_vm_delete` when done

### When to use MCP tools vs just recipes

| Scenario | Use |
|----------|-----|
| Quick check: "does this command work in the guest?" | `capsem_vm_run` |
| Read a guest file to understand state | `capsem_file_read` |
| Verify telemetry was recorded correctly | typed stats/timeline/security routes or Ironbank direct ledger reads |
| Full regression suite | `just test` |
| Build + boot + focused developer validation | `just focus-test functional` |
| Benchmark performance | `just test` |

MCP tools are for fast, targeted checks during development. Just recipes are for comprehensive validation before committing.

### Common debug queries

```sql
-- Check network events for a domain
SELECT * FROM net_events WHERE domain LIKE '%example%' ORDER BY timestamp DESC LIMIT 10;

-- Verify MCP-origin tool calls were logged
SELECT server_name, tool_name, decision, duration_ms
FROM tool_calls
WHERE origin = 'mcp'
ORDER BY timestamp DESC;

-- Check model API calls
SELECT provider, model, status_code, duration_ms FROM model_calls ORDER BY timestamp DESC;

-- File system events
SELECT operation, path, success FROM fs_events ORDER BY timestamp DESC LIMIT 20;
```
