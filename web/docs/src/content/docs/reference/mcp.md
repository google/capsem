---
title: MCP reference
description: Which Capsem MCP interfaces and tools are available and what authority do they have?
---

This reference describes Capsem's two Model Context Protocol (MCP) interfaces:
the host server for managing VMs and the guest relay for tools used inside a VM.
It covers their tools, connection options, results, and different credentials
and permissions.

## Interfaces

| Interface | Transport | Authority |
| --- | --- | --- |
| `@capsem/mcp` / `capsem-mcp` | Host stdio MCP → TypeScript SDK → authenticated gateway HTTP. | Only the operations and environments of its delegated access. No operator, VM-owner, database, or virtualization access. |
| Guest `capsem-mcp-server` | Stdio → framed vsock → VM-assigned MCP capability. | VM-scoped tool policy. Receives no gateway bearer credential. |
| Native aggregator | Granted RPC and brokered HTTP. | Dispatch to configured external HTTP MCP servers and first-party builtins. Confined before readiness. |

Configured external servers currently use HTTP. A host stdio program in a
third-party MCP client configuration is not automatically an admitted native
server executable.

## Published MCP catalogs

Use `GET /mcps/list` to browse the configured digest-pinned OCI catalog.
Supply `search`, `limit`, and `after` to filter and page through results.
`GET /mcps/{mcp_id}/info` takes the listed `version` and catalog `snapshot`.
It returns the remote endpoint or sandbox command, configuration and
secret-binding requirements, and any tool index the publisher supplied.
If the snapshot changes, list the catalog again. Operator credentials and
delegated credentials with the Discover operation can use both routes.

Catalog reads only contact the OCI registry. Live tool discovery accesses a
configured MCP server under the transport and permissions for that server.
The catalog describes the inputs an operator needs to configure.

In an environment draft, select an entry by its ID and version under
`mcps.catalog.selected`. Use the listed source and digest as
`expected_catalog` to preserve the reviewed snapshot. Put the entry's declared
inputs in `mcps.catalog_configuration` under its ID. Use `values` for ordinary
headers or variables. MCP servers cannot use stored credentials yet: saving an
environment refuses `binding_id` and `secrets` on an MCP server and names the field.
Saved revisions and request reviews show the exact resolved definition.
Remote servers run through the session MCP broker.
The boot revision fixes the endpoint. The broker checks the method and resolved
addresses against the active HTTP policy before connecting.
The server's default permission also governs resource reads and prompt retrieval.

To approve one definition of an allowed tool, record the tool's
`definition_digest` in the server's `tool_pins` permission. If the server later
reports a different definition, calls are blocked until you approve the new digest.
`GET /vms/{id}/mcps/{server_id}/tools` returns `definition_pin` for each tool.

Sandbox servers with ordinary configuration run inside the environment's OCI
workload as its configured user. The VM owner starts a server on discovery or
first use and keeps its executable, arguments, working directory, and variables
fixed for that boot. Disabling a server retires its process and removes its
tools from discovery.

In the desktop environment editor, open **Browse MCP catalog** to inspect a
version, fill its configuration fields, and add it to the draft.
**Review changes** shows the exact endpoint or sandbox command and arguments
before saving. If the catalog changes during review, reopen it and inspect the
current version.

## Host server installation and options

Requires Node.js 20 or later, installed Capsem, and gateway access.

```sh
npm install --global @capsem/mcp
```

| Input | Contract |
| --- | --- |
| `--gateway-url URL` | Explicit HTTP(S) gateway endpoint. |
| `--access-id ID` | Explicit canonical UUIDv4 from operator-issued delegated access. |
| `CAPSEM_AGENT_CAPABILITY` | Managed capability from issuance: exactly 64 lowercase hex characters. |
| `--timeout-ms N` | SDK HTTP request deadline; default 30000. |
| stdout / stderr | MCP protocol only / startup diagnostics. |

Issue access with `capsem access grant ENVIRONMENT`, which prints this
configuration for Claude Code and Codex, and end it with
`capsem access revoke ID`. The API behind it is `POST /agent-access` and
`DELETE /agent-access/{id}`. The server builds its credential from the access ID
and capability. It does not start Capsem, discover a gateway, read operator
token files, or use `CAPSEM_GATEWAY_TOKEN`, and it accepts no credential as a
command-line value. Keep the capability in the client's private configuration,
never in a VM environment or tool argument. Expiry, revocation and service
restart end access.

## Host tools

VM tools use `vm_id`, the immutable ID returned by `capsem_vm_create` and
`capsem_vm_list`. The server lists only the tools its access can use; the
catalogue shows them all. [MCP tools](/usage/mcp-tools/) explains the operations.
The catalogue below is generated from the host server's `tools/list` response.
Expand a tool's input schema for required arguments, types, defaults, and limits.
Output schemas and annotations appear when declared by the server. See
[Results, errors, and cancellation](#results-errors-and-cancellation) to interpret
returned results.

<!-- MCP-TOOLS:START -->

<!-- Generated from @capsem/mcp tools/list. Do not edit this block. -->

### `capsem_access_get`

Read what this connection may do: its operations, the environment IDs it can launch and its expiry.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {},
  "$schema": "http://json-schema.org/draft-07/schema#",
  "additionalProperties": false
}
```

</details>

<details>
<summary>Tool annotations</summary>

```json
{
  "readOnlyHint": true,
  "destructiveHint": false,
  "idempotentHint": true,
  "openWorldHint": false
}
```

</details>

### `capsem_container_status`

Read whether the VM's container is pulling, starting, running, exited or failed.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "vm_id": {
      "type": "string",
      "format": "uuid",
      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$",
      "description": "VM ID returned by capsem_vm_create or capsem_vm_list"
    }
  },
  "required": [
    "vm_id"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#",
  "additionalProperties": false
}
```

</details>

<details>
<summary>Tool annotations</summary>

```json
{
  "readOnlyHint": true,
  "destructiveHint": false,
  "idempotentHint": true,
  "openWorldHint": false
}
```

</details>

### `capsem_credential_list`

List the credential bindings already approved for a running VM. Secret values are never returned.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "vm_id": {
      "type": "string",
      "format": "uuid",
      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$",
      "description": "VM ID returned by capsem_vm_create or capsem_vm_list"
    }
  },
  "required": [
    "vm_id"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#",
  "additionalProperties": false
}
```

</details>

<details>
<summary>Tool annotations</summary>

```json
{
  "readOnlyHint": true,
  "destructiveHint": false,
  "idempotentHint": true,
  "openWorldHint": false
}
```

</details>

### `capsem_credential_request`

Ask the operator to let a running VM use a credential. Repeat the same call to check the review; approval returns an opaque reference, never the secret.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "vm_id": {
      "type": "string",
      "format": "uuid",
      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$",
      "description": "VM ID returned by capsem_vm_create or capsem_vm_list"
    },
    "binding_id": {
      "description": "Registered binding ID; give this or binding",
      "type": "string",
      "format": "uuid",
      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$"
    },
    "binding": {
      "description": "Exact HTTPS origin and request placement; give this or binding_id",
      "type": "object",
      "properties": {
        "origin": {
          "type": "string"
        },
        "placement": {
          "anyOf": [
            {
              "type": "object",
              "properties": {
                "kind": {
                  "type": "string",
                  "const": "header"
                },
                "name": {
                  "type": "string"
                }
              },
              "required": [
                "kind",
                "name"
              ]
            },
            {
              "type": "object",
              "properties": {
                "kind": {
                  "type": "string",
                  "const": "query"
                },
                "name": {
                  "type": "string"
                }
              },
              "required": [
                "kind",
                "name"
              ]
            }
          ]
        }
      },
      "required": [
        "origin",
        "placement"
      ],
      "additionalProperties": false
    }
  },
  "required": [
    "vm_id"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#",
  "additionalProperties": false
}
```

</details>

<details>
<summary>Tool annotations</summary>

```json
{
  "readOnlyHint": false,
  "destructiveHint": false,
  "idempotentHint": true,
  "openWorldHint": false
}
```

</details>

### `capsem_environment_create`

Propose a new environment based on the one your running VM uses. Operator approval creates it.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "request_id": {
      "type": "string",
      "format": "uuid",
      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-4[0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12})$",
      "description": "New UUIDv4 for this proposal; repeat it only when retrying the same one"
    },
    "specification": {
      "type": "object",
      "properties": {
        "access": {
          "type": "object",
          "properties": {
            "catalog": {
              "type": "object",
              "properties": {
                "selected": {
                  "type": "array",
                  "items": {
                    "type": "object",
                    "properties": {
                      "expected_catalog": {
                        "anyOf": [
                          {
                            "type": "null"
                          },
                          {
                            "type": "object",
                            "properties": {
                              "digest": {
                                "type": "string"
                              },
                              "reference": {
                                "type": "string"
                              }
                            },
                            "required": [
                              "digest",
                              "reference"
                            ],
                            "additionalProperties": false
                          }
                        ]
                      },
                      "id": {
                        "type": "string"
                      },
                      "version": {
                        "type": "string"
                      }
                    },
                    "required": [
                      "id",
                      "version"
                    ],
                    "additionalProperties": false
                  }
                }
              },
              "additionalProperties": false
            },
            "custom": {
              "type": "object",
              "propertyNames": {
                "type": "string"
              },
              "additionalProperties": {
                "type": "object",
                "properties": {
                  "action": {
                    "type": "string",
                    "enum": [
                      "allow",
                      "ask",
                      "block"
                    ]
                  },
                  "enabled": {
                    "type": "boolean"
                  },
                  "match": {
                    "type": "string"
                  },
                  "name": {
                    "type": "string"
                  },
                  "priority": {
                    "anyOf": [
                      {
                        "type": "integer",
                        "minimum": -9007199254740991,
                        "maximum": 9007199254740991
                      },
                      {
                        "type": "null"
                      }
                    ]
                  }
                },
                "required": [
                  "action",
                  "match",
                  "name"
                ],
                "additionalProperties": false
              }
            },
            "parameters": {
              "type": "object",
              "propertyNames": {
                "type": "string"
              },
              "additionalProperties": {
                "type": "object",
                "propertyNames": {
                  "type": "string"
                },
                "additionalProperties": {
                  "anyOf": [
                    {
                      "type": "boolean"
                    },
                    {
                      "type": "integer",
                      "minimum": -9007199254740991,
                      "maximum": 9007199254740991
                    },
                    {
                      "type": "string"
                    },
                    {
                      "type": "array",
                      "items": {
                        "type": "string"
                      }
                    }
                  ]
                }
              }
            }
          },
          "additionalProperties": false
        },
        "description": {
          "type": "string"
        },
        "detection": {
          "type": "object",
          "properties": {
            "catalog": {
              "type": "object",
              "properties": {
                "selected": {
                  "type": "array",
                  "items": {
                    "type": "object",
                    "properties": {
                      "expected_catalog": {
                        "anyOf": [
                          {
                            "type": "null"
                          },
                          {
                            "type": "object",
                            "properties": {
                              "digest": {
                                "type": "string"
                              },
                              "reference": {
                                "type": "string"
                              }
                            },
                            "required": [
                              "digest",
                              "reference"
                            ],
                            "additionalProperties": false
                          }
                        ]
                      },
                      "id": {
                        "type": "string"
                      },
                      "version": {
                        "type": "string"
                      }
                    },
                    "required": [
                      "id",
                      "version"
                    ],
                    "additionalProperties": false
                  }
                }
              },
              "additionalProperties": false
            },
            "custom": {
              "type": "object",
              "propertyNames": {
                "type": "string"
              },
              "additionalProperties": {
                "type": "object",
                "properties": {
                  "enabled": {
                    "type": "boolean"
                  },
                  "level": {
                    "type": "string",
                    "enum": [
                      "informational",
                      "low",
                      "medium",
                      "high",
                      "critical"
                    ]
                  },
                  "match": {
                    "type": "string"
                  },
                  "name": {
                    "type": "string"
                  }
                },
                "required": [
                  "level",
                  "match",
                  "name"
                ],
                "additionalProperties": false
              }
            },
            "parameters": {
              "type": "object",
              "propertyNames": {
                "type": "string"
              },
              "additionalProperties": {
                "type": "object",
                "propertyNames": {
                  "type": "string"
                },
                "additionalProperties": {
                  "anyOf": [
                    {
                      "type": "boolean"
                    },
                    {
                      "type": "integer",
                      "minimum": -9007199254740991,
                      "maximum": 9007199254740991
                    },
                    {
                      "type": "string"
                    },
                    {
                      "type": "array",
                      "items": {
                        "type": "string"
                      }
                    }
                  ]
                }
              }
            }
          },
          "additionalProperties": false
        },
        "image": {
          "type": "object",
          "properties": {
            "auto_update": {
              "anyOf": [
                {
                  "type": "null"
                },
                {
                  "type": "object",
                  "properties": {
                    "max_version": {
                      "type": "string"
                    },
                    "repository": {
                      "type": "string"
                    }
                  },
                  "required": [
                    "max_version",
                    "repository"
                  ],
                  "additionalProperties": false
                }
              ]
            },
            "reference": {
              "type": "string"
            },
            "update_policy": {
              "type": "string",
              "enum": [
                "pinned",
                "manual",
                "ask",
                "auto"
              ]
            }
          },
          "required": [
            "reference"
          ],
          "additionalProperties": false
        },
        "mcps": {
          "type": "object",
          "properties": {
            "catalog": {
              "type": "object",
              "properties": {
                "selected": {
                  "type": "array",
                  "items": {
                    "type": "object",
                    "properties": {
                      "expected_catalog": {
                        "anyOf": [
                          {
                            "type": "null"
                          },
                          {
                            "type": "object",
                            "properties": {
                              "digest": {
                                "type": "string"
                              },
                              "reference": {
                                "type": "string"
                              }
                            },
                            "required": [
                              "digest",
                              "reference"
                            ],
                            "additionalProperties": false
                          }
                        ]
                      },
                      "id": {
                        "type": "string"
                      },
                      "version": {
                        "type": "string"
                      }
                    },
                    "required": [
                      "id",
                      "version"
                    ],
                    "additionalProperties": false
                  }
                }
              },
              "additionalProperties": false
            },
            "catalog_configuration": {
              "anyOf": [
                {
                  "type": "object",
                  "propertyNames": {
                    "type": "string"
                  },
                  "additionalProperties": {
                    "type": "object",
                    "properties": {
                      "binding_id": {
                        "type": [
                          "string",
                          "null"
                        ]
                      },
                      "secrets": {
                        "type": "object",
                        "propertyNames": {
                          "type": "string"
                        },
                        "additionalProperties": {
                          "type": "object",
                          "properties": {
                            "binding_id": {
                              "type": "string"
                            },
                            "env_name": {
                              "type": [
                                "string",
                                "null"
                              ]
                            },
                            "sandbox": {
                              "anyOf": [
                                {
                                  "type": "null"
                                },
                                {
                                  "type": "object",
                                  "properties": {
                                    "generation": {
                                      "type": "string",
                                      "format": "uuid",
                                      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$"
                                    },
                                    "session_id": {
                                      "type": "string",
                                      "format": "uuid",
                                      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$"
                                    }
                                  },
                                  "required": [
                                    "generation",
                                    "session_id"
                                  ],
                                  "additionalProperties": false
                                }
                              ]
                            }
                          },
                          "required": [
                            "binding_id"
                          ],
                          "additionalProperties": false
                        }
                      },
                      "values": {
                        "type": "object",
                        "propertyNames": {
                          "type": "string"
                        },
                        "additionalProperties": {
                          "type": "string"
                        }
                      }
                    },
                    "additionalProperties": false
                  }
                },
                {
                  "type": "null"
                }
              ]
            },
            "permissions": {
              "type": "object",
              "propertyNames": {
                "type": "string"
              },
              "additionalProperties": {
                "type": "object",
                "properties": {
                  "default": {
                    "type": "string",
                    "enum": [
                      "allow",
                      "ask",
                      "block"
                    ]
                  },
                  "enabled": {
                    "type": "boolean"
                  },
                  "tool_pins": {
                    "type": "object",
                    "propertyNames": {
                      "type": "string"
                    },
                    "additionalProperties": {
                      "type": "string"
                    }
                  },
                  "tools": {
                    "type": "object",
                    "propertyNames": {
                      "type": "string"
                    },
                    "additionalProperties": {
                      "type": "string",
                      "enum": [
                        "allow",
                        "ask",
                        "block"
                      ]
                    }
                  }
                },
                "additionalProperties": false
              }
            },
            "servers": {
              "type": "object",
              "propertyNames": {
                "type": "string"
              },
              "additionalProperties": {
                "anyOf": [
                  {
                    "type": "object",
                    "properties": {
                      "binding_id": {
                        "type": [
                          "string",
                          "null"
                        ]
                      },
                      "headers": {
                        "type": "object",
                        "propertyNames": {
                          "type": "string"
                        },
                        "additionalProperties": {
                          "type": "string"
                        }
                      },
                      "kind": {
                        "type": "string",
                        "const": "remote"
                      },
                      "url": {
                        "type": "string"
                      }
                    },
                    "required": [
                      "kind",
                      "url"
                    ]
                  },
                  {
                    "type": "object",
                    "properties": {
                      "args": {
                        "type": "array",
                        "items": {
                          "type": "string"
                        }
                      },
                      "executable": {
                        "type": "string"
                      },
                      "kind": {
                        "type": "string",
                        "const": "sandbox"
                      },
                      "secrets": {
                        "type": "object",
                        "propertyNames": {
                          "type": "string"
                        },
                        "additionalProperties": {
                          "type": "object",
                          "properties": {
                            "binding_id": {
                              "type": "string"
                            },
                            "env_name": {
                              "type": [
                                "string",
                                "null"
                              ]
                            },
                            "sandbox": {
                              "anyOf": [
                                {
                                  "type": "null"
                                },
                                {
                                  "type": "object",
                                  "properties": {
                                    "generation": {
                                      "type": "string",
                                      "format": "uuid",
                                      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$"
                                    },
                                    "session_id": {
                                      "type": "string",
                                      "format": "uuid",
                                      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$"
                                    }
                                  },
                                  "required": [
                                    "generation",
                                    "session_id"
                                  ],
                                  "additionalProperties": false
                                }
                              ]
                            }
                          },
                          "required": [
                            "binding_id"
                          ],
                          "additionalProperties": false
                        }
                      },
                      "variables": {
                        "type": "object",
                        "propertyNames": {
                          "type": "string"
                        },
                        "additionalProperties": {
                          "type": "string"
                        }
                      },
                      "workdir": {
                        "type": [
                          "string",
                          "null"
                        ]
                      }
                    },
                    "required": [
                      "executable",
                      "kind"
                    ]
                  }
                ]
              }
            }
          },
          "additionalProperties": false
        },
        "name": {
          "type": "string"
        },
        "packages": {
          "type": "object",
          "properties": {
            "allows_package_manager": {
              "type": "boolean"
            },
            "registries": {
              "type": "array",
              "items": {
                "type": "string"
              }
            }
          },
          "additionalProperties": false
        },
        "plugins": {
          "type": "object",
          "properties": {
            "credential_broker": {
              "anyOf": [
                {
                  "type": "null"
                },
                {
                  "type": "object",
                  "properties": {
                    "detection_level": {
                      "type": "string",
                      "enum": [
                        "informational",
                        "low",
                        "medium",
                        "high",
                        "critical"
                      ]
                    },
                    "mode": {
                      "type": "string",
                      "const": "rewrite"
                    },
                    "options": {
                      "type": "object",
                      "properties": {
                        "capture_enabled": {
                          "type": "boolean"
                        }
                      },
                      "additionalProperties": false
                    }
                  },
                  "additionalProperties": false
                }
              ]
            },
            "dummy_post_allow": {
              "anyOf": [
                {
                  "type": "null"
                },
                {
                  "type": "object",
                  "properties": {
                    "detection_level": {
                      "type": "string",
                      "enum": [
                        "informational",
                        "low",
                        "medium",
                        "high",
                        "critical"
                      ]
                    },
                    "mode": {
                      "type": "string",
                      "enum": [
                        "disable",
                        "allow"
                      ]
                    },
                    "options": {
                      "type": "object",
                      "properties": {},
                      "additionalProperties": false
                    }
                  },
                  "additionalProperties": false
                }
              ]
            },
            "dummy_pre_eicar": {
              "anyOf": [
                {
                  "type": "null"
                },
                {
                  "type": "object",
                  "properties": {
                    "detection_level": {
                      "type": "string",
                      "enum": [
                        "informational",
                        "low",
                        "medium",
                        "high",
                        "critical"
                      ]
                    },
                    "mode": {
                      "type": "string",
                      "enum": [
                        "disable",
                        "block"
                      ]
                    },
                    "options": {
                      "type": "object",
                      "properties": {},
                      "additionalProperties": false
                    }
                  },
                  "additionalProperties": false
                }
              ]
            },
            "log_sanitizer": {
              "anyOf": [
                {
                  "type": "null"
                },
                {
                  "type": "object",
                  "properties": {
                    "detection_level": {
                      "type": "string",
                      "enum": [
                        "informational",
                        "low",
                        "medium",
                        "high",
                        "critical"
                      ]
                    },
                    "mode": {
                      "type": "string",
                      "const": "rewrite"
                    },
                    "options": {
                      "type": "object",
                      "properties": {},
                      "additionalProperties": false
                    }
                  },
                  "additionalProperties": false
                }
              ]
            },
            "pii_filter": {
              "anyOf": [
                {
                  "type": "null"
                },
                {
                  "type": "object",
                  "properties": {
                    "inbound": {
                      "type": "object",
                      "properties": {
                        "detection_level": {
                          "type": "string",
                          "enum": [
                            "informational",
                            "low",
                            "medium",
                            "high",
                            "critical"
                          ]
                        },
                        "mode": {
                          "type": "string",
                          "enum": [
                            "disable",
                            "allow",
                            "ask",
                            "block",
                            "rewrite"
                          ]
                        },
                        "options": {
                          "type": "object",
                          "properties": {
                            "card": {
                              "type": "boolean"
                            },
                            "email": {
                              "type": "boolean"
                            },
                            "phone": {
                              "type": "boolean"
                            },
                            "ssn": {
                              "type": "boolean"
                            }
                          },
                          "additionalProperties": false
                        }
                      },
                      "additionalProperties": false
                    },
                    "outbound": {
                      "type": "object",
                      "properties": {
                        "detection_level": {
                          "type": "string",
                          "enum": [
                            "informational",
                            "low",
                            "medium",
                            "high",
                            "critical"
                          ]
                        },
                        "mode": {
                          "type": "string",
                          "enum": [
                            "disable",
                            "allow",
                            "ask",
                            "block",
                            "rewrite"
                          ]
                        },
                        "options": {
                          "type": "object",
                          "properties": {
                            "card": {
                              "type": "boolean"
                            },
                            "email": {
                              "type": "boolean"
                            },
                            "phone": {
                              "type": "boolean"
                            },
                            "ssn": {
                              "type": "boolean"
                            }
                          },
                          "additionalProperties": false
                        }
                      },
                      "additionalProperties": false
                    }
                  },
                  "additionalProperties": false
                }
              ]
            },
            "secret_exfiltration": {
              "anyOf": [
                {
                  "type": "null"
                },
                {
                  "type": "object",
                  "properties": {
                    "detection_level": {
                      "type": "string",
                      "enum": [
                        "informational",
                        "low",
                        "medium",
                        "high",
                        "critical"
                      ]
                    },
                    "mode": {
                      "type": "string",
                      "enum": [
                        "disable",
                        "allow",
                        "ask",
                        "block",
                        "rewrite"
                      ]
                    },
                    "options": {
                      "type": "object",
                      "properties": {},
                      "additionalProperties": false
                    }
                  },
                  "additionalProperties": false
                }
              ]
            },
            "utf8_guard": {
              "anyOf": [
                {
                  "type": "null"
                },
                {
                  "type": "object",
                  "properties": {
                    "detection_level": {
                      "type": "string",
                      "enum": [
                        "informational",
                        "low",
                        "medium",
                        "high",
                        "critical"
                      ]
                    },
                    "mode": {
                      "type": "string",
                      "enum": [
                        "disable",
                        "allow",
                        "ask",
                        "block"
                      ]
                    },
                    "options": {
                      "type": "object",
                      "properties": {
                        "inbound": {
                          "type": "boolean"
                        },
                        "outbound": {
                          "type": "boolean"
                        }
                      },
                      "additionalProperties": false
                    }
                  },
                  "additionalProperties": false
                }
              ]
            }
          },
          "additionalProperties": false
        },
        "repositories": {
          "type": "array",
          "items": {
            "type": "object",
            "properties": {
              "destination": {
                "type": "string"
              },
              "ref": {
                "type": "string"
              },
              "url": {
                "type": "string"
              }
            },
            "required": [
              "destination",
              "ref",
              "url"
            ],
            "additionalProperties": false
          }
        },
        "secrets": {
          "type": "object",
          "propertyNames": {
            "type": "string"
          },
          "additionalProperties": {
            "type": "object",
            "properties": {
              "binding_id": {
                "type": "string"
              },
              "env_name": {
                "type": [
                  "string",
                  "null"
                ]
              },
              "sandbox": {
                "anyOf": [
                  {
                    "type": "null"
                  },
                  {
                    "type": "object",
                    "properties": {
                      "generation": {
                        "type": "string",
                        "format": "uuid",
                        "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$"
                      },
                      "session_id": {
                        "type": "string",
                        "format": "uuid",
                        "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$"
                      }
                    },
                    "required": [
                      "generation",
                      "session_id"
                    ],
                    "additionalProperties": false
                  }
                ]
              }
            },
            "required": [
              "binding_id"
            ],
            "additionalProperties": false
          }
        },
        "skills": {
          "type": "object",
          "properties": {
            "selected": {
              "type": "array",
              "items": {
                "type": "object",
                "properties": {
                  "expected_catalog": {
                    "anyOf": [
                      {
                        "type": "null"
                      },
                      {
                        "type": "object",
                        "properties": {
                          "digest": {
                            "type": "string"
                          },
                          "reference": {
                            "type": "string"
                          }
                        },
                        "required": [
                          "digest",
                          "reference"
                        ],
                        "additionalProperties": false
                      }
                    ]
                  },
                  "id": {
                    "type": "string"
                  },
                  "version": {
                    "type": "string"
                  }
                },
                "required": [
                  "id",
                  "version"
                ],
                "additionalProperties": false
              }
            }
          },
          "additionalProperties": false
        },
        "startup": {
          "anyOf": [
            {
              "type": "null"
            },
            {
              "type": "object",
              "properties": {
                "script": {
                  "type": "string"
                },
                "timeout_seconds": {
                  "type": "integer",
                  "minimum": 0,
                  "maximum": 9007199254740991
                }
              },
              "required": [
                "script",
                "timeout_seconds"
              ],
              "additionalProperties": false
            }
          ]
        },
        "variables": {
          "type": "object",
          "propertyNames": {
            "type": "string"
          },
          "additionalProperties": {
            "type": "string"
          }
        }
      },
      "required": [
        "name"
      ],
      "additionalProperties": false,
      "description": "Complete proposed environment, not a patch"
    },
    "reason": {
      "type": "string",
      "minLength": 1,
      "description": "Why the change is needed; the operator reads this"
    },
    "vm_id": {
      "type": "string",
      "format": "uuid",
      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$",
      "description": "VM ID returned by capsem_vm_create or capsem_vm_list"
    }
  },
  "required": [
    "request_id",
    "specification",
    "reason",
    "vm_id"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#",
  "additionalProperties": false
}
```

</details>

<details>
<summary>Tool annotations</summary>

```json
{
  "readOnlyHint": false,
  "destructiveHint": false,
  "idempotentHint": true,
  "openWorldHint": false
}
```

</details>

### `capsem_environment_get`

Read a saved environment and its current revision.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "environment_id": {
      "type": "string",
      "format": "uuid",
      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$",
      "description": "Environment ID; capsem_access_get lists the allowed ones"
    }
  },
  "required": [
    "environment_id"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#",
  "additionalProperties": false
}
```

</details>

<details>
<summary>Tool annotations</summary>

```json
{
  "readOnlyHint": true,
  "destructiveHint": false,
  "idempotentHint": true,
  "openWorldHint": false
}
```

</details>

### `capsem_environment_list`

List the saved environments this access can read. Follow next_cursor for more.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "search": {
      "description": "Text to find in environment names",
      "type": "string",
      "minLength": 1
    },
    "after": {
      "description": "next_cursor from the previous page",
      "type": "string",
      "minLength": 1
    },
    "limit": {
      "description": "Most environments to return",
      "type": "integer",
      "minimum": 1,
      "maximum": 64
    }
  },
  "$schema": "http://json-schema.org/draft-07/schema#",
  "additionalProperties": false
}
```

</details>

<details>
<summary>Tool annotations</summary>

```json
{
  "readOnlyHint": true,
  "destructiveHint": false,
  "idempotentHint": true,
  "openWorldHint": false
}
```

</details>

### `capsem_environment_update`

Propose a change to the environment of your running VM, for operator review. Exactly one VM you reach must be running that environment.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "request_id": {
      "type": "string",
      "format": "uuid",
      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-4[0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12})$",
      "description": "New UUIDv4 for this proposal; repeat it only when retrying the same one"
    },
    "specification": {
      "type": "object",
      "properties": {
        "access": {
          "type": "object",
          "properties": {
            "catalog": {
              "type": "object",
              "properties": {
                "selected": {
                  "type": "array",
                  "items": {
                    "type": "object",
                    "properties": {
                      "expected_catalog": {
                        "anyOf": [
                          {
                            "type": "null"
                          },
                          {
                            "type": "object",
                            "properties": {
                              "digest": {
                                "type": "string"
                              },
                              "reference": {
                                "type": "string"
                              }
                            },
                            "required": [
                              "digest",
                              "reference"
                            ],
                            "additionalProperties": false
                          }
                        ]
                      },
                      "id": {
                        "type": "string"
                      },
                      "version": {
                        "type": "string"
                      }
                    },
                    "required": [
                      "id",
                      "version"
                    ],
                    "additionalProperties": false
                  }
                }
              },
              "additionalProperties": false
            },
            "custom": {
              "type": "object",
              "propertyNames": {
                "type": "string"
              },
              "additionalProperties": {
                "type": "object",
                "properties": {
                  "action": {
                    "type": "string",
                    "enum": [
                      "allow",
                      "ask",
                      "block"
                    ]
                  },
                  "enabled": {
                    "type": "boolean"
                  },
                  "match": {
                    "type": "string"
                  },
                  "name": {
                    "type": "string"
                  },
                  "priority": {
                    "anyOf": [
                      {
                        "type": "integer",
                        "minimum": -9007199254740991,
                        "maximum": 9007199254740991
                      },
                      {
                        "type": "null"
                      }
                    ]
                  }
                },
                "required": [
                  "action",
                  "match",
                  "name"
                ],
                "additionalProperties": false
              }
            },
            "parameters": {
              "type": "object",
              "propertyNames": {
                "type": "string"
              },
              "additionalProperties": {
                "type": "object",
                "propertyNames": {
                  "type": "string"
                },
                "additionalProperties": {
                  "anyOf": [
                    {
                      "type": "boolean"
                    },
                    {
                      "type": "integer",
                      "minimum": -9007199254740991,
                      "maximum": 9007199254740991
                    },
                    {
                      "type": "string"
                    },
                    {
                      "type": "array",
                      "items": {
                        "type": "string"
                      }
                    }
                  ]
                }
              }
            }
          },
          "additionalProperties": false
        },
        "description": {
          "type": "string"
        },
        "detection": {
          "type": "object",
          "properties": {
            "catalog": {
              "type": "object",
              "properties": {
                "selected": {
                  "type": "array",
                  "items": {
                    "type": "object",
                    "properties": {
                      "expected_catalog": {
                        "anyOf": [
                          {
                            "type": "null"
                          },
                          {
                            "type": "object",
                            "properties": {
                              "digest": {
                                "type": "string"
                              },
                              "reference": {
                                "type": "string"
                              }
                            },
                            "required": [
                              "digest",
                              "reference"
                            ],
                            "additionalProperties": false
                          }
                        ]
                      },
                      "id": {
                        "type": "string"
                      },
                      "version": {
                        "type": "string"
                      }
                    },
                    "required": [
                      "id",
                      "version"
                    ],
                    "additionalProperties": false
                  }
                }
              },
              "additionalProperties": false
            },
            "custom": {
              "type": "object",
              "propertyNames": {
                "type": "string"
              },
              "additionalProperties": {
                "type": "object",
                "properties": {
                  "enabled": {
                    "type": "boolean"
                  },
                  "level": {
                    "type": "string",
                    "enum": [
                      "informational",
                      "low",
                      "medium",
                      "high",
                      "critical"
                    ]
                  },
                  "match": {
                    "type": "string"
                  },
                  "name": {
                    "type": "string"
                  }
                },
                "required": [
                  "level",
                  "match",
                  "name"
                ],
                "additionalProperties": false
              }
            },
            "parameters": {
              "type": "object",
              "propertyNames": {
                "type": "string"
              },
              "additionalProperties": {
                "type": "object",
                "propertyNames": {
                  "type": "string"
                },
                "additionalProperties": {
                  "anyOf": [
                    {
                      "type": "boolean"
                    },
                    {
                      "type": "integer",
                      "minimum": -9007199254740991,
                      "maximum": 9007199254740991
                    },
                    {
                      "type": "string"
                    },
                    {
                      "type": "array",
                      "items": {
                        "type": "string"
                      }
                    }
                  ]
                }
              }
            }
          },
          "additionalProperties": false
        },
        "image": {
          "type": "object",
          "properties": {
            "auto_update": {
              "anyOf": [
                {
                  "type": "null"
                },
                {
                  "type": "object",
                  "properties": {
                    "max_version": {
                      "type": "string"
                    },
                    "repository": {
                      "type": "string"
                    }
                  },
                  "required": [
                    "max_version",
                    "repository"
                  ],
                  "additionalProperties": false
                }
              ]
            },
            "reference": {
              "type": "string"
            },
            "update_policy": {
              "type": "string",
              "enum": [
                "pinned",
                "manual",
                "ask",
                "auto"
              ]
            }
          },
          "required": [
            "reference"
          ],
          "additionalProperties": false
        },
        "mcps": {
          "type": "object",
          "properties": {
            "catalog": {
              "type": "object",
              "properties": {
                "selected": {
                  "type": "array",
                  "items": {
                    "type": "object",
                    "properties": {
                      "expected_catalog": {
                        "anyOf": [
                          {
                            "type": "null"
                          },
                          {
                            "type": "object",
                            "properties": {
                              "digest": {
                                "type": "string"
                              },
                              "reference": {
                                "type": "string"
                              }
                            },
                            "required": [
                              "digest",
                              "reference"
                            ],
                            "additionalProperties": false
                          }
                        ]
                      },
                      "id": {
                        "type": "string"
                      },
                      "version": {
                        "type": "string"
                      }
                    },
                    "required": [
                      "id",
                      "version"
                    ],
                    "additionalProperties": false
                  }
                }
              },
              "additionalProperties": false
            },
            "catalog_configuration": {
              "anyOf": [
                {
                  "type": "object",
                  "propertyNames": {
                    "type": "string"
                  },
                  "additionalProperties": {
                    "type": "object",
                    "properties": {
                      "binding_id": {
                        "type": [
                          "string",
                          "null"
                        ]
                      },
                      "secrets": {
                        "type": "object",
                        "propertyNames": {
                          "type": "string"
                        },
                        "additionalProperties": {
                          "type": "object",
                          "properties": {
                            "binding_id": {
                              "type": "string"
                            },
                            "env_name": {
                              "type": [
                                "string",
                                "null"
                              ]
                            },
                            "sandbox": {
                              "anyOf": [
                                {
                                  "type": "null"
                                },
                                {
                                  "type": "object",
                                  "properties": {
                                    "generation": {
                                      "type": "string",
                                      "format": "uuid",
                                      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$"
                                    },
                                    "session_id": {
                                      "type": "string",
                                      "format": "uuid",
                                      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$"
                                    }
                                  },
                                  "required": [
                                    "generation",
                                    "session_id"
                                  ],
                                  "additionalProperties": false
                                }
                              ]
                            }
                          },
                          "required": [
                            "binding_id"
                          ],
                          "additionalProperties": false
                        }
                      },
                      "values": {
                        "type": "object",
                        "propertyNames": {
                          "type": "string"
                        },
                        "additionalProperties": {
                          "type": "string"
                        }
                      }
                    },
                    "additionalProperties": false
                  }
                },
                {
                  "type": "null"
                }
              ]
            },
            "permissions": {
              "type": "object",
              "propertyNames": {
                "type": "string"
              },
              "additionalProperties": {
                "type": "object",
                "properties": {
                  "default": {
                    "type": "string",
                    "enum": [
                      "allow",
                      "ask",
                      "block"
                    ]
                  },
                  "enabled": {
                    "type": "boolean"
                  },
                  "tool_pins": {
                    "type": "object",
                    "propertyNames": {
                      "type": "string"
                    },
                    "additionalProperties": {
                      "type": "string"
                    }
                  },
                  "tools": {
                    "type": "object",
                    "propertyNames": {
                      "type": "string"
                    },
                    "additionalProperties": {
                      "type": "string",
                      "enum": [
                        "allow",
                        "ask",
                        "block"
                      ]
                    }
                  }
                },
                "additionalProperties": false
              }
            },
            "servers": {
              "type": "object",
              "propertyNames": {
                "type": "string"
              },
              "additionalProperties": {
                "anyOf": [
                  {
                    "type": "object",
                    "properties": {
                      "binding_id": {
                        "type": [
                          "string",
                          "null"
                        ]
                      },
                      "headers": {
                        "type": "object",
                        "propertyNames": {
                          "type": "string"
                        },
                        "additionalProperties": {
                          "type": "string"
                        }
                      },
                      "kind": {
                        "type": "string",
                        "const": "remote"
                      },
                      "url": {
                        "type": "string"
                      }
                    },
                    "required": [
                      "kind",
                      "url"
                    ]
                  },
                  {
                    "type": "object",
                    "properties": {
                      "args": {
                        "type": "array",
                        "items": {
                          "type": "string"
                        }
                      },
                      "executable": {
                        "type": "string"
                      },
                      "kind": {
                        "type": "string",
                        "const": "sandbox"
                      },
                      "secrets": {
                        "type": "object",
                        "propertyNames": {
                          "type": "string"
                        },
                        "additionalProperties": {
                          "type": "object",
                          "properties": {
                            "binding_id": {
                              "type": "string"
                            },
                            "env_name": {
                              "type": [
                                "string",
                                "null"
                              ]
                            },
                            "sandbox": {
                              "anyOf": [
                                {
                                  "type": "null"
                                },
                                {
                                  "type": "object",
                                  "properties": {
                                    "generation": {
                                      "type": "string",
                                      "format": "uuid",
                                      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$"
                                    },
                                    "session_id": {
                                      "type": "string",
                                      "format": "uuid",
                                      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$"
                                    }
                                  },
                                  "required": [
                                    "generation",
                                    "session_id"
                                  ],
                                  "additionalProperties": false
                                }
                              ]
                            }
                          },
                          "required": [
                            "binding_id"
                          ],
                          "additionalProperties": false
                        }
                      },
                      "variables": {
                        "type": "object",
                        "propertyNames": {
                          "type": "string"
                        },
                        "additionalProperties": {
                          "type": "string"
                        }
                      },
                      "workdir": {
                        "type": [
                          "string",
                          "null"
                        ]
                      }
                    },
                    "required": [
                      "executable",
                      "kind"
                    ]
                  }
                ]
              }
            }
          },
          "additionalProperties": false
        },
        "name": {
          "type": "string"
        },
        "packages": {
          "type": "object",
          "properties": {
            "allows_package_manager": {
              "type": "boolean"
            },
            "registries": {
              "type": "array",
              "items": {
                "type": "string"
              }
            }
          },
          "additionalProperties": false
        },
        "plugins": {
          "type": "object",
          "properties": {
            "credential_broker": {
              "anyOf": [
                {
                  "type": "null"
                },
                {
                  "type": "object",
                  "properties": {
                    "detection_level": {
                      "type": "string",
                      "enum": [
                        "informational",
                        "low",
                        "medium",
                        "high",
                        "critical"
                      ]
                    },
                    "mode": {
                      "type": "string",
                      "const": "rewrite"
                    },
                    "options": {
                      "type": "object",
                      "properties": {
                        "capture_enabled": {
                          "type": "boolean"
                        }
                      },
                      "additionalProperties": false
                    }
                  },
                  "additionalProperties": false
                }
              ]
            },
            "dummy_post_allow": {
              "anyOf": [
                {
                  "type": "null"
                },
                {
                  "type": "object",
                  "properties": {
                    "detection_level": {
                      "type": "string",
                      "enum": [
                        "informational",
                        "low",
                        "medium",
                        "high",
                        "critical"
                      ]
                    },
                    "mode": {
                      "type": "string",
                      "enum": [
                        "disable",
                        "allow"
                      ]
                    },
                    "options": {
                      "type": "object",
                      "properties": {},
                      "additionalProperties": false
                    }
                  },
                  "additionalProperties": false
                }
              ]
            },
            "dummy_pre_eicar": {
              "anyOf": [
                {
                  "type": "null"
                },
                {
                  "type": "object",
                  "properties": {
                    "detection_level": {
                      "type": "string",
                      "enum": [
                        "informational",
                        "low",
                        "medium",
                        "high",
                        "critical"
                      ]
                    },
                    "mode": {
                      "type": "string",
                      "enum": [
                        "disable",
                        "block"
                      ]
                    },
                    "options": {
                      "type": "object",
                      "properties": {},
                      "additionalProperties": false
                    }
                  },
                  "additionalProperties": false
                }
              ]
            },
            "log_sanitizer": {
              "anyOf": [
                {
                  "type": "null"
                },
                {
                  "type": "object",
                  "properties": {
                    "detection_level": {
                      "type": "string",
                      "enum": [
                        "informational",
                        "low",
                        "medium",
                        "high",
                        "critical"
                      ]
                    },
                    "mode": {
                      "type": "string",
                      "const": "rewrite"
                    },
                    "options": {
                      "type": "object",
                      "properties": {},
                      "additionalProperties": false
                    }
                  },
                  "additionalProperties": false
                }
              ]
            },
            "pii_filter": {
              "anyOf": [
                {
                  "type": "null"
                },
                {
                  "type": "object",
                  "properties": {
                    "inbound": {
                      "type": "object",
                      "properties": {
                        "detection_level": {
                          "type": "string",
                          "enum": [
                            "informational",
                            "low",
                            "medium",
                            "high",
                            "critical"
                          ]
                        },
                        "mode": {
                          "type": "string",
                          "enum": [
                            "disable",
                            "allow",
                            "ask",
                            "block",
                            "rewrite"
                          ]
                        },
                        "options": {
                          "type": "object",
                          "properties": {
                            "card": {
                              "type": "boolean"
                            },
                            "email": {
                              "type": "boolean"
                            },
                            "phone": {
                              "type": "boolean"
                            },
                            "ssn": {
                              "type": "boolean"
                            }
                          },
                          "additionalProperties": false
                        }
                      },
                      "additionalProperties": false
                    },
                    "outbound": {
                      "type": "object",
                      "properties": {
                        "detection_level": {
                          "type": "string",
                          "enum": [
                            "informational",
                            "low",
                            "medium",
                            "high",
                            "critical"
                          ]
                        },
                        "mode": {
                          "type": "string",
                          "enum": [
                            "disable",
                            "allow",
                            "ask",
                            "block",
                            "rewrite"
                          ]
                        },
                        "options": {
                          "type": "object",
                          "properties": {
                            "card": {
                              "type": "boolean"
                            },
                            "email": {
                              "type": "boolean"
                            },
                            "phone": {
                              "type": "boolean"
                            },
                            "ssn": {
                              "type": "boolean"
                            }
                          },
                          "additionalProperties": false
                        }
                      },
                      "additionalProperties": false
                    }
                  },
                  "additionalProperties": false
                }
              ]
            },
            "secret_exfiltration": {
              "anyOf": [
                {
                  "type": "null"
                },
                {
                  "type": "object",
                  "properties": {
                    "detection_level": {
                      "type": "string",
                      "enum": [
                        "informational",
                        "low",
                        "medium",
                        "high",
                        "critical"
                      ]
                    },
                    "mode": {
                      "type": "string",
                      "enum": [
                        "disable",
                        "allow",
                        "ask",
                        "block",
                        "rewrite"
                      ]
                    },
                    "options": {
                      "type": "object",
                      "properties": {},
                      "additionalProperties": false
                    }
                  },
                  "additionalProperties": false
                }
              ]
            },
            "utf8_guard": {
              "anyOf": [
                {
                  "type": "null"
                },
                {
                  "type": "object",
                  "properties": {
                    "detection_level": {
                      "type": "string",
                      "enum": [
                        "informational",
                        "low",
                        "medium",
                        "high",
                        "critical"
                      ]
                    },
                    "mode": {
                      "type": "string",
                      "enum": [
                        "disable",
                        "allow",
                        "ask",
                        "block"
                      ]
                    },
                    "options": {
                      "type": "object",
                      "properties": {
                        "inbound": {
                          "type": "boolean"
                        },
                        "outbound": {
                          "type": "boolean"
                        }
                      },
                      "additionalProperties": false
                    }
                  },
                  "additionalProperties": false
                }
              ]
            }
          },
          "additionalProperties": false
        },
        "repositories": {
          "type": "array",
          "items": {
            "type": "object",
            "properties": {
              "destination": {
                "type": "string"
              },
              "ref": {
                "type": "string"
              },
              "url": {
                "type": "string"
              }
            },
            "required": [
              "destination",
              "ref",
              "url"
            ],
            "additionalProperties": false
          }
        },
        "secrets": {
          "type": "object",
          "propertyNames": {
            "type": "string"
          },
          "additionalProperties": {
            "type": "object",
            "properties": {
              "binding_id": {
                "type": "string"
              },
              "env_name": {
                "type": [
                  "string",
                  "null"
                ]
              },
              "sandbox": {
                "anyOf": [
                  {
                    "type": "null"
                  },
                  {
                    "type": "object",
                    "properties": {
                      "generation": {
                        "type": "string",
                        "format": "uuid",
                        "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$"
                      },
                      "session_id": {
                        "type": "string",
                        "format": "uuid",
                        "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$"
                      }
                    },
                    "required": [
                      "generation",
                      "session_id"
                    ],
                    "additionalProperties": false
                  }
                ]
              }
            },
            "required": [
              "binding_id"
            ],
            "additionalProperties": false
          }
        },
        "skills": {
          "type": "object",
          "properties": {
            "selected": {
              "type": "array",
              "items": {
                "type": "object",
                "properties": {
                  "expected_catalog": {
                    "anyOf": [
                      {
                        "type": "null"
                      },
                      {
                        "type": "object",
                        "properties": {
                          "digest": {
                            "type": "string"
                          },
                          "reference": {
                            "type": "string"
                          }
                        },
                        "required": [
                          "digest",
                          "reference"
                        ],
                        "additionalProperties": false
                      }
                    ]
                  },
                  "id": {
                    "type": "string"
                  },
                  "version": {
                    "type": "string"
                  }
                },
                "required": [
                  "id",
                  "version"
                ],
                "additionalProperties": false
              }
            }
          },
          "additionalProperties": false
        },
        "startup": {
          "anyOf": [
            {
              "type": "null"
            },
            {
              "type": "object",
              "properties": {
                "script": {
                  "type": "string"
                },
                "timeout_seconds": {
                  "type": "integer",
                  "minimum": 0,
                  "maximum": 9007199254740991
                }
              },
              "required": [
                "script",
                "timeout_seconds"
              ],
              "additionalProperties": false
            }
          ]
        },
        "variables": {
          "type": "object",
          "propertyNames": {
            "type": "string"
          },
          "additionalProperties": {
            "type": "string"
          }
        }
      },
      "required": [
        "name"
      ],
      "additionalProperties": false,
      "description": "Complete proposed environment, not a patch"
    },
    "reason": {
      "type": "string",
      "minLength": 1,
      "description": "Why the change is needed; the operator reads this"
    },
    "environment_id": {
      "type": "string",
      "format": "uuid",
      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$",
      "description": "Environment ID; capsem_access_get lists the allowed ones"
    },
    "base_revision_id": {
      "type": "string",
      "format": "uuid",
      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$",
      "description": "Revision the change was written against, from capsem_environment_get"
    }
  },
  "required": [
    "request_id",
    "specification",
    "reason",
    "environment_id",
    "base_revision_id"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#",
  "additionalProperties": false
}
```

</details>

<details>
<summary>Tool annotations</summary>

```json
{
  "readOnlyHint": false,
  "destructiveHint": false,
  "idempotentHint": true,
  "openWorldHint": false
}
```

</details>

### `capsem_file_list`

List files in a VM. Paths are the guest's: /root/x in a VM, /workspace/x in its container, or x relative to the workspace; other absolute paths are refused.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "vm_id": {
      "type": "string",
      "format": "uuid",
      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$",
      "description": "VM ID returned by capsem_vm_create or capsem_vm_list"
    },
    "path": {
      "default": "",
      "description": "Directory to list; empty means the workspace root",
      "type": "string"
    },
    "depth": {
      "description": "Directory levels to descend",
      "type": "integer",
      "exclusiveMinimum": 0,
      "maximum": 9007199254740991
    }
  },
  "required": [
    "vm_id"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#",
  "additionalProperties": false
}
```

</details>

<details>
<summary>Tool annotations</summary>

```json
{
  "readOnlyHint": true,
  "destructiveHint": false,
  "idempotentHint": true,
  "openWorldHint": false
}
```

</details>

### `capsem_file_read`

Read part of a VM file as UTF-8 text or base64. Paths are the guest's: /root/x in a VM, /workspace/x in its container, or x relative to the workspace; other absolute paths are refused.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "vm_id": {
      "type": "string",
      "format": "uuid",
      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$",
      "description": "VM ID returned by capsem_vm_create or capsem_vm_list"
    },
    "path": {
      "type": "string",
      "minLength": 1,
      "description": "File path as the guest sees it, or relative to the workspace"
    },
    "encoding": {
      "default": "utf8",
      "description": "How `content` is encoded",
      "type": "string",
      "enum": [
        "utf8",
        "base64"
      ]
    },
    "offset": {
      "default": 0,
      "description": "First byte to return",
      "type": "integer",
      "minimum": 0,
      "maximum": 9007199254740991
    },
    "max_bytes": {
      "default": 262144,
      "description": "Most bytes to return",
      "type": "integer",
      "exclusiveMinimum": 0,
      "maximum": 262144
    }
  },
  "required": [
    "vm_id",
    "path"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#",
  "additionalProperties": false
}
```

</details>

<details>
<summary>Tool annotations</summary>

```json
{
  "readOnlyHint": true,
  "destructiveHint": false,
  "idempotentHint": true,
  "openWorldHint": false
}
```

</details>

### `capsem_file_write`

Write a VM file from UTF-8 text or base64, replacing any existing one. Paths are the guest's: /root/x in a VM, /workspace/x in its container, or x relative to the workspace; other absolute paths are refused. Returns the path the guest sees it at.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "vm_id": {
      "type": "string",
      "format": "uuid",
      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$",
      "description": "VM ID returned by capsem_vm_create or capsem_vm_list"
    },
    "path": {
      "type": "string",
      "minLength": 1,
      "description": "File path as the guest sees it, or relative to the workspace"
    },
    "encoding": {
      "default": "utf8",
      "description": "How `content` is encoded",
      "type": "string",
      "enum": [
        "utf8",
        "base64"
      ]
    },
    "content": {
      "type": "string",
      "description": "Complete new file content"
    }
  },
  "required": [
    "vm_id",
    "path",
    "content"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#",
  "additionalProperties": false
}
```

</details>

<details>
<summary>Tool annotations</summary>

```json
{
  "readOnlyHint": false,
  "destructiveHint": true,
  "idempotentHint": true,
  "openWorldHint": false
}
```

</details>

### `capsem_mcp_get`

Read one version of a published MCP server template.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "mcp_id": {
      "type": "string",
      "minLength": 1,
      "description": "Template ID from the list or search result"
    },
    "version": {
      "type": "string",
      "minLength": 1,
      "description": "Version from the list or search result"
    },
    "catalog": {
      "type": "object",
      "properties": {
        "reference": {
          "type": "string"
        },
        "digest": {
          "type": "string"
        },
        "snapshot": {
          "type": "string"
        }
      },
      "required": [
        "reference",
        "digest",
        "snapshot"
      ],
      "additionalProperties": false,
      "description": "The catalog object from the same list or search result"
    }
  },
  "required": [
    "mcp_id",
    "version",
    "catalog"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#",
  "additionalProperties": false
}
```

</details>

<details>
<summary>Tool annotations</summary>

```json
{
  "readOnlyHint": true,
  "destructiveHint": false,
  "idempotentHint": true,
  "openWorldHint": false
}
```

</details>

### `capsem_mcp_list`

List published MCP server templates.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "after": {
      "description": "next_cursor from the previous page",
      "type": "string"
    },
    "limit": {
      "description": "Most entries to return",
      "type": "integer",
      "minimum": 1,
      "maximum": 64
    }
  },
  "$schema": "http://json-schema.org/draft-07/schema#",
  "additionalProperties": false
}
```

</details>

<details>
<summary>Tool annotations</summary>

```json
{
  "readOnlyHint": true,
  "destructiveHint": false,
  "idempotentHint": true,
  "openWorldHint": false
}
```

</details>

### `capsem_mcp_search`

Search published MCP server templates.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "after": {
      "description": "next_cursor from the previous page",
      "type": "string"
    },
    "limit": {
      "description": "Most entries to return",
      "type": "integer",
      "minimum": 1,
      "maximum": 64
    },
    "search": {
      "type": "string",
      "minLength": 1,
      "description": "Text to find in names and metadata"
    }
  },
  "required": [
    "search"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#",
  "additionalProperties": false
}
```

</details>

<details>
<summary>Tool annotations</summary>

```json
{
  "readOnlyHint": true,
  "destructiveHint": false,
  "idempotentHint": true,
  "openWorldHint": false
}
```

</details>

### `capsem_mcp_server_list`

List the MCP servers of a running VM and whether each is connected.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "vm_id": {
      "type": "string",
      "format": "uuid",
      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$",
      "description": "VM ID returned by capsem_vm_create or capsem_vm_list"
    }
  },
  "required": [
    "vm_id"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#",
  "additionalProperties": false
}
```

</details>

<details>
<summary>Tool annotations</summary>

```json
{
  "readOnlyHint": true,
  "destructiveHint": false,
  "idempotentHint": true,
  "openWorldHint": false
}
```

</details>

### `capsem_mcp_server_refresh`

Rediscover the tools of one MCP server in a running VM.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "vm_id": {
      "type": "string",
      "format": "uuid",
      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$",
      "description": "VM ID returned by capsem_vm_create or capsem_vm_list"
    },
    "server_id": {
      "type": "string",
      "minLength": 1,
      "description": "Server name from capsem_mcp_server_list"
    }
  },
  "required": [
    "vm_id",
    "server_id"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#",
  "additionalProperties": false
}
```

</details>

<details>
<summary>Tool annotations</summary>

```json
{
  "readOnlyHint": false,
  "destructiveHint": false,
  "idempotentHint": true,
  "openWorldHint": false
}
```

</details>

### `capsem_mcp_tool_call`

Call an MCP tool through a running VM, under that VM's MCP policy.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "vm_id": {
      "type": "string",
      "format": "uuid",
      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$",
      "description": "VM ID returned by capsem_vm_create or capsem_vm_list"
    },
    "server_id": {
      "type": "string",
      "minLength": 1,
      "description": "Server name from capsem_mcp_server_list"
    },
    "tool_id": {
      "type": "string",
      "minLength": 1,
      "description": "Original tool name from capsem_mcp_tool_list"
    },
    "arguments": {
      "type": "object",
      "propertyNames": {
        "type": "string"
      },
      "additionalProperties": {
        "$ref": "#/definitions/__schema0"
      },
      "description": "Arguments the tool expects"
    }
  },
  "required": [
    "vm_id",
    "server_id",
    "tool_id",
    "arguments"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#",
  "additionalProperties": false,
  "definitions": {
    "__schema0": {
      "anyOf": [
        {
          "type": "string"
        },
        {
          "type": "number"
        },
        {
          "type": "boolean"
        },
        {
          "type": "null"
        },
        {
          "type": "array",
          "items": {
            "$ref": "#/definitions/__schema0"
          }
        },
        {
          "type": "object",
          "propertyNames": {
            "type": "string"
          },
          "additionalProperties": {
            "$ref": "#/definitions/__schema0"
          }
        }
      ]
    }
  }
}
```

</details>

<details>
<summary>Tool annotations</summary>

```json
{
  "readOnlyHint": false,
  "destructiveHint": true,
  "idempotentHint": false,
  "openWorldHint": true
}
```

</details>

### `capsem_mcp_tool_list`

List the tools of one MCP server in a running VM.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "vm_id": {
      "type": "string",
      "format": "uuid",
      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$",
      "description": "VM ID returned by capsem_vm_create or capsem_vm_list"
    },
    "server_id": {
      "type": "string",
      "minLength": 1,
      "description": "Server name from capsem_mcp_server_list"
    }
  },
  "required": [
    "vm_id",
    "server_id"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#",
  "additionalProperties": false
}
```

</details>

<details>
<summary>Tool annotations</summary>

```json
{
  "readOnlyHint": true,
  "destructiveHint": false,
  "idempotentHint": true,
  "openWorldHint": false
}
```

</details>

### `capsem_mcp_tool_search`

Search tool names and descriptions on one MCP server in a running VM.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "vm_id": {
      "type": "string",
      "format": "uuid",
      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$",
      "description": "VM ID returned by capsem_vm_create or capsem_vm_list"
    },
    "server_id": {
      "type": "string",
      "minLength": 1,
      "description": "Server name from capsem_mcp_server_list"
    },
    "search": {
      "type": "string",
      "minLength": 1,
      "description": "Text to find in tool names and descriptions"
    }
  },
  "required": [
    "vm_id",
    "server_id",
    "search"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#",
  "additionalProperties": false
}
```

</details>

<details>
<summary>Tool annotations</summary>

```json
{
  "readOnlyHint": true,
  "destructiveHint": false,
  "idempotentHint": true,
  "openWorldHint": false
}
```

</details>

### `capsem_request_cancel`

Withdraw your own pending proposal.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "request_id": {
      "type": "string",
      "format": "uuid",
      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-4[0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12})$",
      "description": "request_id of a proposal made with this access"
    },
    "observed_revision": {
      "type": "string",
      "minLength": 1,
      "description": "observed_revision from the proposal or capsem_request_get"
    },
    "reason": {
      "type": "string",
      "minLength": 1,
      "description": "Why it is withdrawn"
    }
  },
  "required": [
    "request_id",
    "observed_revision",
    "reason"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#",
  "additionalProperties": false
}
```

</details>

<details>
<summary>Tool annotations</summary>

```json
{
  "readOnlyHint": false,
  "destructiveHint": false,
  "idempotentHint": true,
  "openWorldHint": false
}
```

</details>

### `capsem_request_get`

Read whether your proposal is pending, approved, denied or applied.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "request_id": {
      "type": "string",
      "format": "uuid",
      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-4[0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12})$",
      "description": "request_id of a proposal made with this access"
    }
  },
  "required": [
    "request_id"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#",
  "additionalProperties": false
}
```

</details>

<details>
<summary>Tool annotations</summary>

```json
{
  "readOnlyHint": true,
  "destructiveHint": false,
  "idempotentHint": true,
  "openWorldHint": false
}
```

</details>

### `capsem_rule_get`

Read the definition and parameters of one published rule version.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "rule_id": {
      "type": "string",
      "minLength": 1,
      "description": "Rule ID from the list or search result"
    },
    "version": {
      "type": "string",
      "minLength": 1,
      "description": "Version from the list or search result"
    },
    "catalog": {
      "type": "object",
      "properties": {
        "reference": {
          "type": "string"
        },
        "digest": {
          "type": "string"
        },
        "snapshot": {
          "type": "string"
        }
      },
      "required": [
        "reference",
        "digest",
        "snapshot"
      ],
      "additionalProperties": false,
      "description": "The catalog object from the same list or search result"
    }
  },
  "required": [
    "rule_id",
    "version",
    "catalog"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#",
  "additionalProperties": false
}
```

</details>

<details>
<summary>Tool annotations</summary>

```json
{
  "readOnlyHint": true,
  "destructiveHint": false,
  "idempotentHint": true,
  "openWorldHint": false
}
```

</details>

### `capsem_rule_list`

List published security rules.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "after": {
      "description": "next_cursor from the previous page",
      "type": "string"
    },
    "limit": {
      "description": "Most entries to return",
      "type": "integer",
      "minimum": 1,
      "maximum": 64
    }
  },
  "$schema": "http://json-schema.org/draft-07/schema#",
  "additionalProperties": false
}
```

</details>

<details>
<summary>Tool annotations</summary>

```json
{
  "readOnlyHint": true,
  "destructiveHint": false,
  "idempotentHint": true,
  "openWorldHint": false
}
```

</details>

### `capsem_rule_search`

Search published security rules.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "after": {
      "description": "next_cursor from the previous page",
      "type": "string"
    },
    "limit": {
      "description": "Most entries to return",
      "type": "integer",
      "minimum": 1,
      "maximum": 64
    },
    "search": {
      "type": "string",
      "minLength": 1,
      "description": "Text to find in names and metadata"
    }
  },
  "required": [
    "search"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#",
  "additionalProperties": false
}
```

</details>

<details>
<summary>Tool annotations</summary>

```json
{
  "readOnlyHint": true,
  "destructiveHint": false,
  "idempotentHint": true,
  "openWorldHint": false
}
```

</details>

### `capsem_skill_get`

Read the files of one published skill version.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "skill_id": {
      "type": "string",
      "minLength": 1,
      "description": "Skill ID from the list or search result"
    },
    "version": {
      "type": "string",
      "minLength": 1,
      "description": "Version from the list or search result"
    },
    "catalog": {
      "type": "object",
      "properties": {
        "reference": {
          "type": "string"
        },
        "digest": {
          "type": "string"
        },
        "snapshot": {
          "type": "string"
        }
      },
      "required": [
        "reference",
        "digest",
        "snapshot"
      ],
      "additionalProperties": false,
      "description": "The catalog object from the same list or search result"
    }
  },
  "required": [
    "skill_id",
    "version",
    "catalog"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#",
  "additionalProperties": false
}
```

</details>

<details>
<summary>Tool annotations</summary>

```json
{
  "readOnlyHint": true,
  "destructiveHint": false,
  "idempotentHint": true,
  "openWorldHint": false
}
```

</details>

### `capsem_skill_list`

List published skills.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "after": {
      "description": "next_cursor from the previous page",
      "type": "string"
    },
    "limit": {
      "description": "Most entries to return",
      "type": "integer",
      "minimum": 1,
      "maximum": 64
    }
  },
  "$schema": "http://json-schema.org/draft-07/schema#",
  "additionalProperties": false
}
```

</details>

<details>
<summary>Tool annotations</summary>

```json
{
  "readOnlyHint": true,
  "destructiveHint": false,
  "idempotentHint": true,
  "openWorldHint": false
}
```

</details>

### `capsem_skill_search`

Search published skills.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "after": {
      "description": "next_cursor from the previous page",
      "type": "string"
    },
    "limit": {
      "description": "Most entries to return",
      "type": "integer",
      "minimum": 1,
      "maximum": 64
    },
    "search": {
      "type": "string",
      "minLength": 1,
      "description": "Text to find in names and metadata"
    }
  },
  "required": [
    "search"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#",
  "additionalProperties": false
}
```

</details>

<details>
<summary>Tool annotations</summary>

```json
{
  "readOnlyHint": true,
  "destructiveHint": false,
  "idempotentHint": true,
  "openWorldHint": false
}
```

</details>

### `capsem_vm_create`

Launch a VM from the current revision of an allowed environment and return its ID. The environment decides its image, variables, tools and network policy.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "environment_id": {
      "type": "string",
      "format": "uuid",
      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$",
      "description": "Environment ID; capsem_access_get lists the allowed ones"
    },
    "name": {
      "description": "Name for a VM that is kept when it stops; omit for a temporary one",
      "type": "string",
      "minLength": 1
    }
  },
  "required": [
    "environment_id"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#",
  "additionalProperties": false
}
```

</details>

<details>
<summary>Tool annotations</summary>

```json
{
  "readOnlyHint": false,
  "destructiveHint": false,
  "idempotentHint": false,
  "openWorldHint": false
}
```

</details>

### `capsem_vm_delete`

Delete a VM and everything stored in it.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "vm_id": {
      "type": "string",
      "format": "uuid",
      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$",
      "description": "VM ID returned by capsem_vm_create or capsem_vm_list"
    }
  },
  "required": [
    "vm_id"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#",
  "additionalProperties": false
}
```

</details>

<details>
<summary>Tool annotations</summary>

```json
{
  "readOnlyHint": false,
  "destructiveHint": true,
  "idempotentHint": true,
  "openWorldHint": false
}
```

</details>

### `capsem_vm_exec`

Run a shell command in a running VM and return stdout, stderr and exit code.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "vm_id": {
      "type": "string",
      "format": "uuid",
      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$",
      "description": "VM ID returned by capsem_vm_create or capsem_vm_list"
    },
    "command": {
      "type": "string",
      "minLength": 1,
      "description": "Shell command to run"
    },
    "timeout_secs": {
      "description": "Seconds the command may run; omitted means the service default of one hour",
      "type": "integer",
      "exclusiveMinimum": 0,
      "maximum": 9007199254740991
    }
  },
  "required": [
    "vm_id",
    "command"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#",
  "additionalProperties": false
}
```

</details>

<details>
<summary>Tool annotations</summary>

```json
{
  "readOnlyHint": false,
  "destructiveHint": true,
  "idempotentHint": false,
  "openWorldHint": true
}
```

</details>

### `capsem_vm_history`

Read the commands run in a VM, a page at a time.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "vm_id": {
      "type": "string",
      "format": "uuid",
      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$",
      "description": "VM ID returned by capsem_vm_create or capsem_vm_list"
    },
    "limit": {
      "description": "Most entries to return",
      "type": "integer",
      "exclusiveMinimum": 0,
      "maximum": 9007199254740991
    },
    "offset": {
      "description": "Entries to skip",
      "type": "integer",
      "minimum": 0,
      "maximum": 9007199254740991
    },
    "search": {
      "description": "Only commands containing this text",
      "type": "string"
    }
  },
  "required": [
    "vm_id"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#",
  "additionalProperties": false
}
```

</details>

<details>
<summary>Tool annotations</summary>

```json
{
  "readOnlyHint": true,
  "destructiveHint": false,
  "idempotentHint": true,
  "openWorldHint": false
}
```

</details>

### `capsem_vm_info`

Read lifecycle, environment, resource, network and telemetry details for a VM.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "vm_id": {
      "type": "string",
      "format": "uuid",
      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$",
      "description": "VM ID returned by capsem_vm_create or capsem_vm_list"
    }
  },
  "required": [
    "vm_id"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#",
  "additionalProperties": false
}
```

</details>

<details>
<summary>Tool annotations</summary>

```json
{
  "readOnlyHint": true,
  "destructiveHint": false,
  "idempotentHint": true,
  "openWorldHint": false
}
```

</details>

### `capsem_vm_list`

List the VMs launched with this access, with lifecycle, resources and telemetry.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {},
  "$schema": "http://json-schema.org/draft-07/schema#",
  "additionalProperties": false
}
```

</details>

<details>
<summary>Tool annotations</summary>

```json
{
  "readOnlyHint": true,
  "destructiveHint": false,
  "idempotentHint": true,
  "openWorldHint": false
}
```

</details>

### `capsem_vm_logs`

Read the serial and process logs of a VM.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "vm_id": {
      "type": "string",
      "format": "uuid",
      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$",
      "description": "VM ID returned by capsem_vm_create or capsem_vm_list"
    },
    "grep": {
      "description": "Only lines containing this text",
      "type": "string"
    },
    "tail": {
      "description": "Only the last lines",
      "type": "integer",
      "exclusiveMinimum": 0,
      "maximum": 9007199254740991
    },
    "max_bytes": {
      "description": "Most log bytes to return",
      "type": "integer",
      "exclusiveMinimum": 0,
      "maximum": 9007199254740991
    }
  },
  "required": [
    "vm_id"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#",
  "additionalProperties": false
}
```

</details>

<details>
<summary>Tool annotations</summary>

```json
{
  "readOnlyHint": true,
  "destructiveHint": false,
  "idempotentHint": true,
  "openWorldHint": false
}
```

</details>

### `capsem_vm_persist`

Keep a temporary VM under a name.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "vm_id": {
      "type": "string",
      "format": "uuid",
      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$",
      "description": "VM ID returned by capsem_vm_create or capsem_vm_list"
    },
    "name": {
      "type": "string",
      "minLength": 1,
      "description": "Name to keep the VM under"
    }
  },
  "required": [
    "vm_id",
    "name"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#",
  "additionalProperties": false
}
```

</details>

<details>
<summary>Tool annotations</summary>

```json
{
  "readOnlyHint": false,
  "destructiveHint": false,
  "idempotentHint": true,
  "openWorldHint": false
}
```

</details>

### `capsem_vm_run`

Run one command in a fresh VM from an allowed environment, delete the VM, and return stdout, stderr and exit code.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "environment_id": {
      "type": "string",
      "format": "uuid",
      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$",
      "description": "Environment ID; capsem_access_get lists the allowed ones"
    },
    "command": {
      "type": "string",
      "minLength": 1,
      "description": "Shell command to run"
    },
    "timeout_secs": {
      "description": "Seconds the command may run; omitted means the service default of one hour",
      "type": "integer",
      "exclusiveMinimum": 0,
      "maximum": 9007199254740991
    }
  },
  "required": [
    "environment_id",
    "command"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#",
  "additionalProperties": false
}
```

</details>

<details>
<summary>Tool annotations</summary>

```json
{
  "readOnlyHint": false,
  "destructiveHint": true,
  "idempotentHint": false,
  "openWorldHint": true
}
```

</details>

### `capsem_vm_start`

Start a stopped VM.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "vm_id": {
      "type": "string",
      "format": "uuid",
      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$",
      "description": "VM ID returned by capsem_vm_create or capsem_vm_list"
    }
  },
  "required": [
    "vm_id"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#",
  "additionalProperties": false
}
```

</details>

<details>
<summary>Tool annotations</summary>

```json
{
  "readOnlyHint": false,
  "destructiveHint": false,
  "idempotentHint": true,
  "openWorldHint": false
}
```

</details>

### `capsem_vm_stats`

Read request, token, cost and tool-call totals for a VM.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "vm_id": {
      "type": "string",
      "format": "uuid",
      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$",
      "description": "VM ID returned by capsem_vm_create or capsem_vm_list"
    }
  },
  "required": [
    "vm_id"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#",
  "additionalProperties": false
}
```

</details>

<details>
<summary>Tool annotations</summary>

```json
{
  "readOnlyHint": true,
  "destructiveHint": false,
  "idempotentHint": true,
  "openWorldHint": false
}
```

</details>

### `capsem_vm_stats_detail`

Read the security, network, file, process, tool and model events of a VM.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "vm_id": {
      "type": "string",
      "format": "uuid",
      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$",
      "description": "VM ID returned by capsem_vm_create or capsem_vm_list"
    }
  },
  "required": [
    "vm_id"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#",
  "additionalProperties": false
}
```

</details>

<details>
<summary>Tool annotations</summary>

```json
{
  "readOnlyHint": true,
  "destructiveHint": false,
  "idempotentHint": true,
  "openWorldHint": false
}
```

</details>

### `capsem_vm_stop`

Stop a VM. A temporary VM is deleted when it stops.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "vm_id": {
      "type": "string",
      "format": "uuid",
      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$",
      "description": "VM ID returned by capsem_vm_create or capsem_vm_list"
    }
  },
  "required": [
    "vm_id"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#",
  "additionalProperties": false
}
```

</details>

<details>
<summary>Tool annotations</summary>

```json
{
  "readOnlyHint": false,
  "destructiveHint": true,
  "idempotentHint": true,
  "openWorldHint": false
}
```

</details>

### `capsem_vm_timeline`

Read the correlated command, tool, network, file and model timeline of a VM.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "vm_id": {
      "type": "string",
      "format": "uuid",
      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$",
      "description": "VM ID returned by capsem_vm_create or capsem_vm_list"
    },
    "limit": {
      "description": "Most entries to return",
      "type": "integer",
      "exclusiveMinimum": 0,
      "maximum": 9007199254740991
    },
    "trace_id": {
      "description": "Only events of this trace",
      "type": "string"
    },
    "since": {
      "description": "Only events newer than this age, such as 5m or 1h",
      "type": "string"
    },
    "layers": {
      "description": "Only these kinds of event",
      "type": "array",
      "items": {
        "type": "string",
        "enum": [
          "exec",
          "tool",
          "net",
          "fs",
          "model"
        ]
      }
    }
  },
  "required": [
    "vm_id"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#",
  "additionalProperties": false
}
```

</details>

<details>
<summary>Tool annotations</summary>

```json
{
  "readOnlyHint": true,
  "destructiveHint": false,
  "idempotentHint": true,
  "openWorldHint": false
}
```

</details>

<!-- MCP-TOOLS:END -->

`capsem_vm_create` launches the current revision of an allowed environment. A
name keeps the VM when it stops; without one the VM is temporary.
`capsem_vm_run` executes one finite command in a fresh VM and deletes it.

File tools preserve UTF-8/base64 bytes. Guest paths are workspace-relative or
within the VM/container workspace; a single read returns a bounded window.

## Guest tools

Configured tool names are namespaced as `SERVER__TOOL`. Permission checks use
the server identity and tool identity, not a tool name alone.

The guest-local `capsem__expose_port` tool requires an explicit `vm` or
`container` target and guest/host port values. The VM owner supplies identity,
policy admission, and audit records. This tool does not pass through the
generic external-server aggregator.

See [Enforce security policy](/guides/enterprise/enforce-security-policy/) to
restrict a server or tool, and [Security architecture](/architecture/security/)
for the native worker sandboxes.

## Results, errors, and cancellation

Successful host calls return `structuredContent` and the same complete JSON as
text content. Unknown arguments are errors. Failures set MCP `isError` and
return a machine-readable error kind, with an HTTP status and known `code` when
available, without HTTP response bodies or low-level causes. A `scope_denied`
code means the access does not cover that request; status 401 means the access
has ended.

`timeout_secs` bounds guest execution; `--timeout-ms` bounds HTTP.
Cancellation closes the request, but does not reverse an accepted mutation.
Mutations are not automatically retried.
