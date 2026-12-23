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
| `@capsem/mcp` / `capsem-mcp` | Host stdio MCP → TypeScript SDK → authenticated gateway HTTP. | API operations allowed to its host caller. No direct VM-owner, database, or virtualization access. |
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

An operator issues scoped access through `POST /agent-access` and can revoke
it with `DELETE /agent-access/{id}`. The server constructs the delegated bearer
from the explicit access ID and managed capability. It does not start Capsem,
discover a local gateway, read operator token files, or use
`CAPSEM_GATEWAY_TOKEN`. Credentials are not accepted as command-line values.
Keep the capability in the host client's secret configuration, never in a VM
environment or tool argument. Expiry and service restart revoke live access.

## Host tools

VM tools use `vm_id`, the immutable ID returned by create/list.
The catalogue below is generated from the host server's `tools/list` response.
Expand a tool's input schema for required arguments, types, defaults, and limits.
Output schemas and annotations appear when declared by the server. See
[Results, errors, and cancellation](#results-errors-and-cancellation) to interpret
returned results.

<!-- MCP-TOOLS:START -->

<!-- Generated from @capsem/mcp tools/list. Do not edit this block. -->

### `capsem_container_status`

Read the current pull, staging, startup, running, exit, or failure state of a VM container.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "vm_id": {
      "type": "string",
      "minLength": 1,
      "description": "Immutable VM ID returned by capsem_list or capsem_create"
    }
  },
  "required": [
    "vm_id"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#"
}
```

</details>

### `capsem_create`

Create a detached VM and return its immutable ID.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "name": {
      "type": "string",
      "minLength": 1
    },
    "cpus": {
      "type": "integer",
      "exclusiveMinimum": 0,
      "maximum": 9007199254740991
    },
    "memory": {
      "description": "Guest memory in GiB",
      "type": "integer",
      "exclusiveMinimum": 0,
      "maximum": 9007199254740991
    },
    "env": {
      "type": "object",
      "propertyNames": {
        "type": "string"
      },
      "additionalProperties": {
        "type": "string"
      }
    },
    "network_ids": {
      "type": "array",
      "items": {
        "type": "string",
        "minLength": 1
      }
    },
    "image": {
      "type": "string",
      "minLength": 1
    },
    "command": {
      "type": "array",
      "items": {
        "type": "string"
      }
    },
    "registry": {
      "type": "object",
      "properties": {
        "username": {
          "type": "string"
        },
        "password": {
          "type": "string"
        },
        "ca_pem": {
          "type": "string"
        }
      }
    }
  },
  "$schema": "http://json-schema.org/draft-07/schema#"
}
```

</details>

### `capsem_delete`

Delete a VM and destroy its owned state.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "vm_id": {
      "type": "string",
      "minLength": 1,
      "description": "Immutable VM ID returned by capsem_list or capsem_create"
    }
  },
  "required": [
    "vm_id"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#"
}
```

</details>

### `capsem_environment_create`

Propose a new environment for the selected running sandbox. Operator approval creates its isolated fork.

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
      "description": "Keep this ID when retrying the same request"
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
      "additionalProperties": false
    },
    "reason": {
      "type": "string",
      "minLength": 1
    },
    "requesting_sandbox": {
      "type": "object",
      "properties": {
        "session_id": {
          "type": "string",
          "format": "uuid",
          "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$"
        },
        "generation": {
          "type": "string",
          "format": "uuid",
          "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$"
        }
      },
      "required": [
        "session_id",
        "generation"
      ],
      "additionalProperties": false
    }
  },
  "required": [
    "request_id",
    "specification",
    "reason",
    "requesting_sandbox"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#",
  "additionalProperties": false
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
      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$"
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

### `capsem_environment_list`

List saved environments visible to this caller. Follow next_cursor to continue a search.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "search": {
      "type": "string",
      "minLength": 1
    },
    "after": {
      "type": "string",
      "minLength": 1
    },
    "limit": {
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

### `capsem_environment_update`

Propose changes to the exact saved revision of the requesting sandbox for operator review.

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
      "description": "Keep this ID when retrying the same request"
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
      "additionalProperties": false
    },
    "reason": {
      "type": "string",
      "minLength": 1
    },
    "environment_id": {
      "type": "string",
      "format": "uuid",
      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$"
    },
    "base_revision_id": {
      "type": "string",
      "format": "uuid",
      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$"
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

### `capsem_exec`

Run a shell command in an existing VM and return stdout, stderr, and exit code.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "vm_id": {
      "type": "string",
      "minLength": 1,
      "description": "Immutable VM ID returned by capsem_list or capsem_create"
    },
    "command": {
      "type": "string",
      "minLength": 1
    },
    "timeout_secs": {
      "type": "integer",
      "exclusiveMinimum": 0,
      "maximum": 9007199254740991
    }
  },
  "required": [
    "vm_id",
    "command"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#"
}
```

</details>

### `capsem_fork`

Fork a VM into a new stopped VM.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "vm_id": {
      "type": "string",
      "minLength": 1,
      "description": "Immutable VM ID returned by capsem_list or capsem_create"
    },
    "name": {
      "type": "string",
      "minLength": 1
    },
    "description": {
      "type": "string"
    }
  },
  "required": [
    "vm_id",
    "name"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#"
}
```

</details>

### `capsem_history`

Read paginated command and audit history for a VM.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "vm_id": {
      "type": "string",
      "minLength": 1,
      "description": "Immutable VM ID returned by capsem_list or capsem_create"
    },
    "limit": {
      "type": "integer",
      "exclusiveMinimum": 0,
      "maximum": 9007199254740991
    },
    "offset": {
      "type": "integer",
      "minimum": 0,
      "maximum": 9007199254740991
    },
    "search": {
      "type": "string"
    }
  },
  "required": [
    "vm_id"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#"
}
```

</details>

### `capsem_host_logs`

Read an allowlisted host log through the authenticated gateway.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "source": {
      "default": "service",
      "type": "string",
      "enum": [
        "service",
        "mcp",
        "gateway",
        "tray",
        "app"
      ]
    },
    "grep": {
      "type": "string"
    },
    "tail": {
      "type": "integer",
      "exclusiveMinimum": 0,
      "maximum": 9007199254740991
    },
    "max_bytes": {
      "type": "integer",
      "exclusiveMinimum": 0,
      "maximum": 9007199254740991
    }
  },
  "$schema": "http://json-schema.org/draft-07/schema#"
}
```

</details>

### `capsem_image_list`

Read the service-admitted image catalog, compatible immutable pins and reported cache state. Unknown cache state does not prove readiness.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "refresh": {
      "type": "boolean"
    }
  },
  "$schema": "http://json-schema.org/draft-07/schema#",
  "additionalProperties": false
}
```

</details>

### `capsem_image_pull`

Prefetch an image through service admission and return its resolved pin. Does not create a VM; private access remains service-owned.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "image": {
      "type": "string",
      "minLength": 1
    }
  },
  "required": [
    "image"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#",
  "additionalProperties": false
}
```

</details>

### `capsem_info`

Read lifecycle, resource, storage, network, and telemetry details for a VM.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "vm_id": {
      "type": "string",
      "minLength": 1,
      "description": "Immutable VM ID returned by capsem_list or capsem_create"
    }
  },
  "required": [
    "vm_id"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#"
}
```

</details>

### `capsem_list`

List VMs with identity, lifecycle, resources, and telemetry.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {}
}
```

</details>

### `capsem_list_credentials`

List credential binding IDs, HTTPS origins, and placements already authorized for this running sandbox.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "session_id": {
      "type": "string",
      "format": "uuid",
      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$"
    }
  },
  "required": [
    "session_id"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#",
  "additionalProperties": false
}
```

</details>

### `capsem_list_files`

List files in a VM using the gateway file API. Paths are the guest's: /root/x in a VM, /workspace/x in its container, or x relative to the workspace; other absolute paths are refused. An empty path lists the workspace root.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "vm_id": {
      "type": "string",
      "minLength": 1,
      "description": "Immutable VM ID returned by capsem_list or capsem_create"
    },
    "path": {
      "default": "",
      "type": "string"
    },
    "depth": {
      "type": "integer",
      "exclusiveMinimum": 0,
      "maximum": 9007199254740991
    }
  },
  "required": [
    "vm_id"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#"
}
```

</details>

### `capsem_mcp_get`

Read one version of a published MCP template using the catalog snapshot from list or search.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "mcp_id": {
      "type": "string",
      "minLength": 1
    },
    "version": {
      "type": "string",
      "minLength": 1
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
      "additionalProperties": false
    }
  },
  "required": [
    "mcp_id",
    "version",
    "catalog"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#"
}
```

</details>

### `capsem_mcp_list`

List published MCP templates and the current catalog snapshot.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "after": {
      "type": "string"
    },
    "limit": {
      "type": "integer",
      "minimum": 1,
      "maximum": 64
    }
  },
  "$schema": "http://json-schema.org/draft-07/schema#"
}
```

</details>

### `capsem_mcp_refresh`

Refresh discovery for one MCP server in the selected running sandbox.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "vm_id": {
      "type": "string",
      "format": "uuid",
      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$"
    },
    "server_id": {
      "type": "string",
      "minLength": 1
    }
  },
  "required": [
    "vm_id",
    "server_id"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#"
}
```

</details>

### `capsem_mcp_search`

Search published MCP templates by entry metadata.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "after": {
      "type": "string"
    },
    "limit": {
      "type": "integer",
      "minimum": 1,
      "maximum": 64
    },
    "search": {
      "type": "string",
      "minLength": 1
    }
  },
  "required": [
    "search"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#"
}
```

</details>

### `capsem_mcp_servers`

List MCP servers and discovery status in the selected running sandbox.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "vm_id": {
      "type": "string",
      "format": "uuid",
      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$"
    }
  },
  "required": [
    "vm_id"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#"
}
```

</details>

### `capsem_mcp_tool_call`

Call a configured MCP tool through the selected running sandbox and its MCP policy.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "vm_id": {
      "type": "string",
      "format": "uuid",
      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$"
    },
    "server_id": {
      "type": "string",
      "minLength": 1
    },
    "tool_id": {
      "type": "string",
      "minLength": 1,
      "description": "Original tool name from the sandbox MCP inventory"
    },
    "arguments": {
      "type": "object",
      "propertyNames": {
        "type": "string"
      },
      "additionalProperties": {
        "$ref": "#/definitions/__schema0"
      }
    }
  },
  "required": [
    "vm_id",
    "server_id",
    "tool_id",
    "arguments"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#",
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

### `capsem_mcp_tool_list`

List live tool definitions from one MCP server in the selected running sandbox.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "vm_id": {
      "type": "string",
      "format": "uuid",
      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$"
    },
    "server_id": {
      "type": "string",
      "minLength": 1
    }
  },
  "required": [
    "vm_id",
    "server_id"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#"
}
```

</details>

### `capsem_mcp_tool_search`

Search live tool names and descriptions on one MCP server in the selected running sandbox.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "vm_id": {
      "type": "string",
      "format": "uuid",
      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$"
    },
    "server_id": {
      "type": "string",
      "minLength": 1
    },
    "search": {
      "type": "string",
      "minLength": 1
    }
  },
  "required": [
    "vm_id",
    "server_id",
    "search"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#"
}
```

</details>

### `capsem_network_attach`

Attach a VM to a private network and return actual membership state.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "network_id": {
      "type": "string",
      "minLength": 1,
      "description": "Immutable network ID"
    },
    "vm_id": {
      "type": "string",
      "minLength": 1,
      "description": "Immutable VM ID"
    }
  },
  "required": [
    "network_id",
    "vm_id"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#"
}
```

</details>

### `capsem_network_create`

Create a private VM network and return its immutable ID and assigned subnet.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "name": {
      "type": "string",
      "minLength": 1
    }
  },
  "required": [
    "name"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#"
}
```

</details>

### `capsem_network_delete`

Retire a private network by immutable ID.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "network_id": {
      "type": "string",
      "minLength": 1,
      "description": "Immutable network ID"
    }
  },
  "required": [
    "network_id"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#"
}
```

</details>

### `capsem_network_detach`

Detach a VM from a private network and return actual membership state.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "network_id": {
      "type": "string",
      "minLength": 1,
      "description": "Immutable network ID"
    },
    "vm_id": {
      "type": "string",
      "minLength": 1,
      "description": "Immutable VM ID"
    }
  },
  "required": [
    "network_id",
    "vm_id"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#"
}
```

</details>

### `capsem_network_inspect`

Inspect a private network by immutable ID.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "network_id": {
      "type": "string",
      "minLength": 1,
      "description": "Immutable network ID"
    }
  },
  "required": [
    "network_id"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#"
}
```

</details>

### `capsem_network_list`

List private VM networks and their current members.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {}
}
```

</details>

### `capsem_network_logs`

Read a cursor-based private-network audit stream with optional correlation filters.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "network_id": {
      "type": "string",
      "minLength": 1,
      "description": "Immutable network ID"
    },
    "cursor": {
      "type": "string"
    },
    "limit": {
      "type": "integer",
      "exclusiveMinimum": 0,
      "maximum": 9007199254740991
    },
    "vm_id": {
      "type": "string",
      "minLength": 1,
      "description": "Immutable VM ID"
    },
    "connection_id": {
      "type": "string",
      "minLength": 1
    },
    "event_type": {
      "type": "string",
      "minLength": 1
    },
    "decision": {
      "type": "string",
      "enum": [
        "allowed",
        "denied",
        "error",
        "redirected"
      ]
    },
    "since_unix_ms": {
      "type": "integer",
      "minimum": 0,
      "maximum": 9007199254740991
    },
    "until_unix_ms": {
      "type": "integer",
      "minimum": 0,
      "maximum": 9007199254740991
    }
  },
  "required": [
    "network_id"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#"
}
```

</details>

### `capsem_panics`

Read structured host panics, newest first.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "since": {
      "type": "string"
    },
    "limit": {
      "type": "integer",
      "exclusiveMinimum": 0,
      "maximum": 9007199254740991
    }
  },
  "$schema": "http://json-schema.org/draft-07/schema#"
}
```

</details>

### `capsem_pause`

Pause a running VM.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "vm_id": {
      "type": "string",
      "minLength": 1,
      "description": "Immutable VM ID returned by capsem_list or capsem_create"
    }
  },
  "required": [
    "vm_id"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#"
}
```

</details>

### `capsem_persist`

Persist an ephemeral VM under a stable name.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "vm_id": {
      "type": "string",
      "minLength": 1,
      "description": "Immutable VM ID returned by capsem_list or capsem_create"
    },
    "name": {
      "type": "string",
      "minLength": 1
    }
  },
  "required": [
    "vm_id",
    "name"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#"
}
```

</details>

### `capsem_port_close`

Close a live workload port.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "vm_id": {
      "type": "string",
      "minLength": 1,
      "description": "Immutable VM ID returned by capsem_list or capsem_create"
    },
    "port_id": {
      "type": "string",
      "minLength": 1
    }
  },
  "required": [
    "vm_id",
    "port_id"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#"
}
```

</details>

### `capsem_port_list`

List the live ports owned by a workload.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "vm_id": {
      "type": "string",
      "minLength": 1,
      "description": "Immutable VM ID returned by capsem_list or capsem_create"
    }
  },
  "required": [
    "vm_id"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#"
}
```

</details>

### `capsem_port_open`

Open a workload port; the SDK selects its VM or container namespace.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "vm_id": {
      "type": "string",
      "minLength": 1,
      "description": "Immutable VM ID returned by capsem_list or capsem_create"
    },
    "guest_port": {
      "type": "integer",
      "minimum": 1,
      "maximum": 65535
    },
    "host_port": {
      "type": "integer",
      "minimum": 0,
      "maximum": 65535
    },
    "authenticate": {
      "type": "boolean"
    }
  },
  "required": [
    "vm_id",
    "guest_port"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#"
}
```

</details>

### `capsem_purge`

Purge VMs that the service reports as purgeable.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "all": {
      "type": "boolean"
    }
  },
  "$schema": "http://json-schema.org/draft-07/schema#"
}
```

</details>

### `capsem_read_file`

Read a bounded window of a VM file as UTF-8 text or base64 through the gateway file API. Paths are the guest's: /root/x in a VM, /workspace/x in its container, or x relative to the workspace; other absolute paths are refused.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "vm_id": {
      "type": "string",
      "minLength": 1,
      "description": "Immutable VM ID returned by capsem_list or capsem_create"
    },
    "path": {
      "type": "string",
      "minLength": 1
    },
    "encoding": {
      "default": "utf8",
      "type": "string",
      "enum": [
        "utf8",
        "base64"
      ]
    },
    "offset": {
      "default": 0,
      "type": "integer",
      "minimum": 0,
      "maximum": 9007199254740991
    },
    "max_bytes": {
      "default": 262144,
      "type": "integer",
      "exclusiveMinimum": 0,
      "maximum": 262144
    }
  },
  "required": [
    "vm_id",
    "path"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#"
}
```

</details>

### `capsem_request_credential`

Request a credential using a registered binding ID or an exact HTTPS origin and request placement. Repeat the request to check the same sandbox review or retrieve the approved reference.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "session_id": {
      "type": "string",
      "format": "uuid",
      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$"
    },
    "binding_id": {
      "type": "string",
      "format": "uuid",
      "pattern": "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$"
    },
    "binding": {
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
    "session_id"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#",
  "additionalProperties": false
}
```

</details>

### `capsem_resume`

Resume a stopped or paused VM.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "vm_id": {
      "type": "string",
      "minLength": 1,
      "description": "Immutable VM ID returned by capsem_list or capsem_create"
    }
  },
  "required": [
    "vm_id"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#"
}
```

</details>

### `capsem_rule_get`

Read the definition and parameters for one published rule version using the catalog snapshot from list or search.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "rule_id": {
      "type": "string",
      "minLength": 1
    },
    "version": {
      "type": "string",
      "minLength": 1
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
      "additionalProperties": false
    }
  },
  "required": [
    "rule_id",
    "version",
    "catalog"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#"
}
```

</details>

### `capsem_rule_list`

List published rules and the current catalog snapshot.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "after": {
      "type": "string"
    },
    "limit": {
      "type": "integer",
      "minimum": 1,
      "maximum": 64
    }
  },
  "$schema": "http://json-schema.org/draft-07/schema#"
}
```

</details>

### `capsem_rule_search`

Search published rules by entry metadata.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "after": {
      "type": "string"
    },
    "limit": {
      "type": "integer",
      "minimum": 1,
      "maximum": 64
    },
    "search": {
      "type": "string",
      "minLength": 1
    }
  },
  "required": [
    "search"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#"
}
```

</details>

### `capsem_run`

Run a command in a fresh service-managed VM and return stdout, stderr, and exit code.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "command": {
      "type": "string",
      "minLength": 1
    },
    "timeout_secs": {
      "type": "integer",
      "exclusiveMinimum": 0,
      "maximum": 9007199254740991
    },
    "cpus": {
      "type": "integer",
      "exclusiveMinimum": 0,
      "maximum": 9007199254740991
    },
    "memory": {
      "description": "Guest memory in GiB",
      "type": "integer",
      "exclusiveMinimum": 0,
      "maximum": 9007199254740991
    },
    "env": {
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
    "command"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#"
}
```

</details>

### `capsem_skill_get`

Read the files for one published skill version using the catalog snapshot from list or search.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "skill_id": {
      "type": "string",
      "minLength": 1
    },
    "version": {
      "type": "string",
      "minLength": 1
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
      "additionalProperties": false
    }
  },
  "required": [
    "skill_id",
    "version",
    "catalog"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#"
}
```

</details>

### `capsem_skill_list`

List published skills and the current catalog snapshot.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "after": {
      "type": "string"
    },
    "limit": {
      "type": "integer",
      "minimum": 1,
      "maximum": 64
    }
  },
  "$schema": "http://json-schema.org/draft-07/schema#"
}
```

</details>

### `capsem_skill_search`

Search published skills by entry metadata.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "after": {
      "type": "string"
    },
    "limit": {
      "type": "integer",
      "minimum": 1,
      "maximum": 64
    },
    "search": {
      "type": "string",
      "minLength": 1
    }
  },
  "required": [
    "search"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#"
}
```

</details>

### `capsem_start`

Start a stopped VM.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "vm_id": {
      "type": "string",
      "minLength": 1,
      "description": "Immutable VM ID returned by capsem_list or capsem_create"
    }
  },
  "required": [
    "vm_id"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#"
}
```

</details>

### `capsem_stats`

Read aggregate telemetry statistics for a VM.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "vm_id": {
      "type": "string",
      "minLength": 1,
      "description": "Immutable VM ID returned by capsem_list or capsem_create"
    }
  },
  "required": [
    "vm_id"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#"
}
```

</details>

### `capsem_stats_detail`

Read typed security, network, file, process, tool, and model events for a VM.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "vm_id": {
      "type": "string",
      "minLength": 1,
      "description": "Immutable VM ID returned by capsem_list or capsem_create"
    }
  },
  "required": [
    "vm_id"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#"
}
```

</details>

### `capsem_status`

Read gateway, VM asset, update, and service status.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {}
}
```

</details>

### `capsem_stop`

Stop a VM.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "vm_id": {
      "type": "string",
      "minLength": 1,
      "description": "Immutable VM ID returned by capsem_list or capsem_create"
    }
  },
  "required": [
    "vm_id"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#"
}
```

</details>

### `capsem_timeline`

Read the correlated exec, tool, network, file, and model timeline for a VM.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "vm_id": {
      "type": "string",
      "minLength": 1,
      "description": "Immutable VM ID returned by capsem_list or capsem_create"
    },
    "trace_id": {
      "type": "string"
    },
    "since": {
      "type": "string"
    },
    "limit": {
      "type": "integer",
      "exclusiveMinimum": 0,
      "maximum": 9007199254740991
    },
    "layers": {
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
  "$schema": "http://json-schema.org/draft-07/schema#"
}
```

</details>

### `capsem_triage`

Correlate recent host failures, optionally with one VM's session.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "vm_id": {
      "type": "string",
      "minLength": 1,
      "description": "Immutable VM ID returned by capsem_list or capsem_create"
    },
    "since": {
      "type": "string"
    },
    "limit": {
      "type": "integer",
      "exclusiveMinimum": 0,
      "maximum": 9007199254740991
    }
  },
  "$schema": "http://json-schema.org/draft-07/schema#"
}
```

</details>

### `capsem_vm_logs`

Read serial and process logs for a VM.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "vm_id": {
      "type": "string",
      "minLength": 1,
      "description": "Immutable VM ID returned by capsem_list or capsem_create"
    },
    "grep": {
      "type": "string"
    },
    "tail": {
      "type": "integer",
      "exclusiveMinimum": 0,
      "maximum": 9007199254740991
    },
    "max_bytes": {
      "type": "integer",
      "exclusiveMinimum": 0,
      "maximum": 9007199254740991
    }
  },
  "required": [
    "vm_id"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#"
}
```

</details>

### `capsem_write_file`

Write UTF-8 text or base64 bytes to a VM through the gateway file API. Paths are the guest's: /root/x in a VM, /workspace/x in its container, or x relative to the workspace; other absolute paths are refused. Returns the path the guest sees it at.

<details>
<summary>Input schema</summary>

```json
{
  "type": "object",
  "properties": {
    "vm_id": {
      "type": "string",
      "minLength": 1,
      "description": "Immutable VM ID returned by capsem_list or capsem_create"
    },
    "path": {
      "type": "string",
      "minLength": 1
    },
    "content": {
      "type": "string"
    },
    "encoding": {
      "default": "utf8",
      "type": "string",
      "enum": [
        "utf8",
        "base64"
      ]
    }
  },
  "required": [
    "vm_id",
    "path",
    "content"
  ],
  "$schema": "http://json-schema.org/draft-07/schema#"
}
```

</details>

<!-- MCP-TOOLS:END -->

`capsem_create` accepts name, CPU count, memory in GiB, environment, network
IDs, image, command, and optional registry access. Names retain VMs; omitted
names create temporary VMs. `capsem_run` executes a finite command in a
service-managed VM.

File tools preserve UTF-8/base64 bytes. Guest paths are workspace-relative or
within the VM/container workspace; a single read returns a bounded window.
Host log sources are allowlisted: service, mcp, gateway, tray, app.

Port creation accepts `guest_port`, optional `host_port` (0 selects one),
and optional `authenticate`. The SDK selects the VM or container namespace.
Authenticated publication returns browser bootstrap material to the caller;
do not put it into ordinary logs.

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

Successful host calls include `structuredContent`. Failures set MCP
`isError` and return a machine-readable error kind without HTTP response
bodies or low-level causes.

`timeout_secs` bounds guest execution; `--timeout-ms` bounds HTTP.
Cancellation closes the request, but does not reverse an accepted mutation.
Mutations are not automatically retried. Canonical host tool names are
`capsem_pause` and `capsem_status`; legacy suspend/version duplicates are absent.
