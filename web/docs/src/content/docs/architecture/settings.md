---
title: Settings System
description: How Capsem loads, merges, and applies UI/application preferences from defaults, user, and enterprise sources.
---

Capsem's settings system controls UI/application preferences: appearance,
notifications, local app behavior, and other service-level preferences. The
same `settings.toml` file also carries the user's security policy (rules,
plugins, MCP servers), but that policy is not a settings tree node: it is
merged with built-in defaults and `corp.toml` into each VM's
`vm/active_policy.toml` and edited through the plugin and MCP pages. VM size
comes from create flags, and the VM runtime from the installed assets.
Settings are declared in TOML, merged from defaults, user, and enterprise
sources with enterprise override, and rendered in a dynamic UI.

## File Sources

Three TOML files feed the settings system, merged with a strict priority order:

```mermaid
flowchart LR
  DT["defaults.toml\n(compile-time embedded)"] --> R[Resolver]
  UT["settings.toml\n(~/.capsem/settings.toml)"] --> R
  CT["corp.toml\n(/etc/capsem/corp.toml)"] --> R
  R --> RS["Resolved Settings"]
  RS --> TB[Tree Builder]
  TB --> SR["Settings Response\n{tree, issues}"]
```

| File | Location | Purpose | Editable |
|---|---|---|---|
| `defaults.toml` | Embedded at compile time | All built-in settings with types and defaults | No (source code) |
| `settings.toml` | `~/.capsem/settings.toml` | User UI/app preference overrides | Yes (UI + manual) |
| `corp.toml` | `/etc/capsem/corp.toml` | Enterprise lockdown (MDM-distributed) | IT admin only |

Environment variables can override the default settings and corp paths for testing.

## Environment revision storage

The service owns each environment's current document at
`~/.capsem/environments/<id>/environment.toml`. Its identity and specification
must match a complete committed revision in the logger-owned
`~/.capsem/sessions/host.db`. Revision time comes from that ledger record.
Hand-edited, missing, oversized or linked files cannot become current authority.

```mermaid
stateDiagram-v2
  [*] --> Committing: persist prepared revision
  Committing --> Committed: durably publish TOML
  Committing --> Committed: recovery verifies prepared file
  Committing --> RecoveredUnapplied: recovery verifies predecessor
  RecoveredUnapplied --> Committing: explicit operator retry
```

One coordinator serializes each environment's commits and reads. It flushes
the prepared revision before publishing the complete TOML file through a held
private-directory descriptor, then commits the ledger row. Dropping a request's
response does not cancel accepted work. Independent environments can progress
concurrently.

Before serving, startup recovery reads pending revisions in bounded cursor
pages. A missing, unknown or mismatched file leaves the affected revision
pending and reports an explicit failure. Other environments remain independent.
History and recovery facts stay in the existing ledger and archive; there is no
second journal or service-owned history cache. Purging a historical variable
value requires first removing that value from the current configuration.

## Settings Grammar

The settings TOML uses a formal grammar with four node types, distinguished by key presence:

| Discriminant | Node type | Purpose |
|---|---|---|
| has `type` key | **Leaf** | Setting with a stored value |
| has `action` key | **Action** | UI button/widget, no stored value |
| neither | **Group** | Container that organizes children |

MCP server configuration lives in the `[mcp]` table and is shown on the MCP
settings page, but it is not a settings node type.

### Setting types

| Type | Value format | Default widget |
|---|---|---|
| `text` | String | Text input (select if `choices` set) |
| `number` | Integer | Number input with min/max |
| `bool` | Boolean | Toggle switch |
| `password` | String | Masked input with reveal |
| `apikey` | String | Masked input + prefix hint |
| `file` | `{ path, content }` | File editor with syntax highlighting |
| `string_list` | `["a", "b"]` | Chip/tag editor |
| `int_list` | `[1, 2, 3]` | Number list |
| `float_list` | `[1.0, 2.5]` | Number list |

### Action nodes

Action nodes declare UI elements directly in the TOML grammar instead of hardcoding them in the frontend:

```toml
[settings.app.check_update]
name = "Check for updates"
action = "check_update"

```

The UI renders these via a finite `ActionKind` enum -- not string comparison.

### Metadata

Each leaf setting can have a `.meta` sub-table with extra fields:

```toml
[settings.appearance.dark_mode.meta]
widget = "toggle"
side_effect = "toggle_theme"
```

Key metadata fields: `widget` (override default UI widget), `side_effect`
(frontend action on change), `hidden` (exclude from UI but still active for
settings resolution), and `builtin` (non-removable). Static API-key metadata and
provider network policy metadata are retired from settings; credentials are
broker/plugin-owned and network enforcement is rule-owned.

## Value Resolution

Settings are resolved per-key with corp taking highest priority:

```mermaid
flowchart TD
  D["Default value\n(defaults.toml)"] -->|"user has override?"| U
  U["User value\n(settings.toml)"] -->|"corp has override?"| C
  C["Corp value\n(corp.toml)"] --> E["Effective value"]
  style C fill:#7c3aed,color:#fff
  style U fill:#3b82f6,color:#fff
  style D fill:#6b7280,color:#fff
```

**Corp override is final.** When corp.toml sets a value, it becomes `corp_locked: true`. The user cannot change it via the UI. Setting a service toggle (`<service>.allow`) also locks its `<service>.domains`: when corp turns a service off, the block covers the domains corp lists, or the built-in list, never a list from the user.

### Enabled resolution

Settings can be conditionally enabled via a parent toggle:

```
effective_enabled = explicit_enabled AND enabled_by_result
```

- **explicit_enabled**: corp `enabled` field > user `enabled` > defaults `enabled` > `true`
- **enabled_by_result**: if no `enabled_by` pointer, `true`. Otherwise, look up the parent toggle's effective boolean value.

Example: when `repository.providers.github.allow` is `false` (corp-locked off),
child settings such as the repository token field are `enabled: false` and
greyed out in the UI. Provider allow/block behavior is not represented this
way; it is expressed as security rules in `settings.toml` or `corp.toml`.

### Hidden resolution

Any setting can be hidden from the UI while remaining active for policy:

```
effective_hidden = corp_hidden OR user_hidden OR defaults_hidden
```

Hidden settings are filtered from the tree sent to the frontend but still participate in policy building.

After settings edits, resolution re-runs across the current settings file and
corp locks. Retired behavior bundles and policy maps are no longer settings-owned
objects.

## IPC Protocol

The frontend communicates with the backend via HTTP through capsem-gateway (TCP port 19222), which proxies requests to capsem-service over UDS. Two logical operations handle all settings I/O:

```mermaid
sequenceDiagram
  participant UI as Frontend Store
  participant M as SettingsModel
  participant GW as capsem-gateway
  participant SVC as capsem-service

  Note over UI: Page load
  UI->>GW: GET /settings/info
  GW->>SVC: GET /settings/info (UDS)
  SVC->>SVC: resolve + build tree + lint
  SVC-->>GW: SettingsResponse
  GW-->>UI: {tree, issues}
  UI->>M: new SettingsModel(response)

  Note over UI: User edits a text field
  UI->>M: stage(id, value)
  Note over M: Accumulated locally

  Note over UI: User clicks Save
  UI->>GW: PATCH /settings/edit {id: value, ...}
  GW->>SVC: PATCH /settings/edit (UDS)
  SVC->>SVC: validate ALL then write settings.toml
  SVC-->>GW: SettingsResponse (fresh state)
  GW-->>UI: response
  UI->>M: new SettingsModel(response)
```

### load_settings

Returns the full `SettingsResponse` in one call:

| Field | Type | Content |
|---|---|---|
| `tree` | `SettingsNode[]` | Hierarchical tree: groups, leaves, actions, MCP servers |
| `issues` | `ConfigIssue[]` | Validation warnings (invalid JSON, invalid paths, blocked setting writes, etc.) |

`SettingsResponse` intentionally does not include behavior bundles, provider status, MCP
policy, security rules, plugins, credentials, or VM behavior. Those belong to
the `/plugins`, `/mcp`, and `/corp` routes, runtime plugin status, or
service/VM runtime endpoints.

### save_settings

Accepts a batch of changes as `{ setting_id: value, ... }`. Behavior:

1. **Validate ALL changes upfront** (atomic -- all or nothing)
2. **Reject entire batch** if any change targets a corp-locked setting, uses an unknown ID, or fails validation
3. **Write to settings.toml** in a single file operation
4. **Return fresh `SettingsResponse`** reflecting the new state

Bool toggles use `save_settings` immediately. Text, number, file, and list
changes accumulate locally and are sent as a batch when the user clicks Save.

Use **Settings → Environments** to edit access rules, detection rules, and MCP
permissions. If an older `settings.toml` contains `[profiles.rules]`, copy the
rules to a separate backup and remove that table. Recreate the rules in the
environment editor before starting affected sandboxes. Capsem refuses to load
the file while the legacy table is present.

Existing `rule_files` references still load shared rule packs for sessions
that use the host policy. Relative paths resolve next to `settings.toml`.

```toml
[rule_files]
enforcement = "rules/enforcement.toml"
sigma = "rules/detection.yaml"
```

Rule edits use the environment editor. Per-tool MCP permissions are part of
a saved environment revision. The `/plugins/{plugin_id}/edit` route validates
the whole next `settings.toml` and refuses settings controlled by corporate policy.

## Frontend Architecture

The frontend separates logic from rendering through three layers:

```mermaid
flowchart TD
  API["api.ts\nloadSettings() / saveSettings()"]
  STORE["settings.svelte.ts\nSvelte 5 reactive store"]
  MODEL["SettingsModel\nPure TypeScript class"]
  ENUM["settings-enums.ts\nWidget, SideEffect, ActionKind"]
  VIEW["SettingsSection.svelte\nRecursive tree renderer"]
  MOCK["mock.ts\nBrowser-only dev data"]

  API -->|"SettingsResponse"| STORE
  STORE -->|"delegates to"| MODEL
  MODEL -->|"uses"| ENUM
  VIEW -->|"reads from"| STORE
  VIEW -->|"getWidget(), getSideEffect()"| MODEL
  MOCK -.->|"when no gateway"| API
```

| Layer | File | Responsibility |
|---|---|---|
| **Enums** | `settings-enums.ts` | Typed enums matching Rust serde output (Widget, SideEffect, ActionKind, SettingType) |
| **Model** | `settings-model.ts` | Pure TypeScript -- parsing, indexing, widget resolution, pending changes, validation. No Svelte dependency. Fully unit-tested. |
| **Store** | `settings.svelte.ts` | Thin Svelte 5 wrapper -- reactive state, IPC calls, delegates to SettingsModel |
| **View** | `SettingsSection.svelte` | Recursive renderer -- dispatches on `node.kind` (group/leaf/action) and `Widget` enum |

The model class is independently testable (43 vitest tests) and works identically whether talking to the gateway or using mock data.

## Boot-Time Config Materialization

At VM boot, resolved settings are translated into the limited non-secret
environment variables and files that are allowed to enter the guest:

```mermaid
sequenceDiagram
  participant Proc as capsem-process
  participant Core as capsem-core
  participant VM as Guest VM

  Proc->>Core: load_merged_guest_config()
  Core->>Core: Resolve settings (corp > user > defaults)
  Core->>Core: Collect explicit non-secret guest env settings
  Core->>Core: Collect boot files (type=file settings with content)
  Proc->>VM: send_boot_config()
  loop Each env var
    Proc->>VM: SetEnv { key, value }
  end
  loop Each boot file
    Proc->>VM: FileWrite { path, content, mode=0o600 }
  end
  Proc->>VM: BootConfigDone
```

Key behaviors:

- **API keys and provider credentials are never settings materialized boot
  secrets.** They are detected, substituted, and audited by the credential
  broker plugin using opaque BLAKE3 references.
- **Settings/corp rules control network access.** HTTP, DNS, MCP, model, file,
  and process events are blocked or allowed by `SecurityRuleSet` over canonical
  `SecurityEvent` fields.
- **File permissions** default to `0o600` (owner-only) for sensitive explicit
  boot files such as SSH keys.
- **Static AI CLI config-file injection is retired.** Tool/provider
  observations belong to runtime plugin/security-ledger evidence, not
  settings-owned provider files.

## MCP Server Definitions

MCP servers are declared in the `[mcp]` table of `settings.toml` and
`corp.toml`. The MCP settings page shows them through the `/mcp/...` routes;
the settings tree never contains MCP server nodes:

```mermaid
flowchart LR
  B["Built-in defaults"] --> MR[MCP Resolver]
  P["settings.toml\n[mcp]"] --> MR
  C["corp.toml\n[mcp] + locks"] --> MR
  MR --> MS["Resolved MCP servers"]
  MS --> ROUTE["MCP runtime routing"]
  MS --> TOOLS["Per-server tool inventory"]
  MS --> TREE["MCP settings page"]
```

Corp entries win over user entries, which win over built-in defaults. Example
entry for enabling the service-supervised builtin tools:

```toml
[mcp.server_enabled]
local = true
```

Enterprises can add MCP servers in `corp.toml`:

```toml
[[mcp.servers]]
name = "internal_tools"
url = "https://tools.acme.example/mcp"
enabled = true
```

External server settings support HTTP endpoints, optional configured headers and
broker credential references. Arbitrary host stdio commands and filesystem grants
are not settings fields. The guest `/run/capsem-mcp-server` is a relay to Capsem's
endpoint, not a host command to configure as an external server.

## Security Rules

Security rules live outside ordinary `settings` leaves. They are resolved from
settings and corp enforcement TOML and Sigma detection YAML. Corp rules keep
corporate priority and lock semantics; user rules run after corp rules, and
built-in default rules run last.

See [Policy](/security/policy/) for rule syntax, first-party `SecurityEvent`
fields, actions, priorities, Sigma import, examples, and telemetry.

## Corp Lockdown

Enterprise administrators distribute `corp.toml` via MDM. It controls:

| Capability | How |
|---|---|
| **Force a value** | Set the key in corp.toml -- user cannot override |
| **Disable provider traffic** | Add a corp enforcement rule that matches the provider boundary and uses `action = "block"` |
| **Hide a setting** | Set `hidden = true` on the override entry |
| **Add MCP servers** | Add entries to `[mcp]` section -- user cannot remove |
| **Disable MCP servers** | Set `enabled = false` on a server definition |

Enforcement is **exclusively in the backend**. The frontend disables controls for visual feedback but never validates corp locks itself. The `save_settings` command rejects any batch containing a corp-locked change.

## Gateway API

The desktop frontend talks to `capsem-gateway`, which proxies HTTP requests to
`capsem-service` over UDS:

| Endpoint | Purpose |
|---|---|
| `GET /settings/info` | Returns `SettingsResponse` with `tree` and `issues`. |
| `PATCH /settings/edit` | Accepts a batch of settings-only changes and returns fresh `SettingsResponse`. |
