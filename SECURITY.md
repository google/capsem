# Security Policy

## Supported versions

Security fixes land on the latest release on `main`. Older versions are not supported. Upgrade to the latest release to receive fixes.

## Reporting a vulnerability

Please report security issues **privately** via GitHub Security Advisories:

<https://github.com/google/capsem/security/advisories/new>

You can expect:

- An acknowledgement within 7 days.
- An initial assessment and severity classification within 14 days.
- A fix or mitigation plan within 90 days for high-severity issues.
- Public disclosure coordinated with the reporter after a fix is available.

Do **not** file public GitHub issues for security reports.

## Scope

Capsem is a security tool whose job is to isolate AI coding agents inside hardware-backed Linux VMs. The following are in scope:

- **Sandbox escape** -- any path for guest code to reach the host beyond the documented interfaces (vsock ports 5000--5005, VirtioFS mount, MITM proxy egress).
- **MITM proxy bypass** -- guest traffic that reaches the internet without passing through the policy engine.
- **Host-side privilege escalation** -- any way for a guest or local unprivileged user to elevate privileges on the host via the `capsem` service daemon, gateway, or per-VM process.
- **Credential / key exposure** -- disclosure of release publication credentials or user session credentials.
- **Supply-chain integrity** -- tampering with downloaded VM assets (kernel, rootfs, initrd) undetected by the manifest hash check.
- **Gateway authentication bypass** -- unauthenticated calls that reach the service daemon via `capsem-gateway`.

## Release trust

The Capsem-published release manifest is the root of trust for official updates.
Using Capsem requires trusting its release publisher and manifest origin.
Authenticated manifest retrieval, artifact verification against its declared
digests, and protection of publication credentials are security requirements.
Independent manifest signing is not part of this model. See the
[release trust boundary](https://docs.capsem.org/architecture/security/#release-trust)
for the guarantees and limits.

The release manifest or enforcing corporate source authorizes the exact
SHA-256 OCI manifest digest for an MCP catalog. An environment's approved
configuration and applicable policy govern server launches and tool calls.

## Out of scope

- The MITM CA private key being public. It is committed on purpose: interception is never done with a secret key, so anyone can inspect exactly what the guest trusts. Only Capsem guests trust this CA. Do not install it on a host or in an image used outside Capsem. See [why the CA key is public](https://docs.capsem.org/architecture/mitm-proxy/#why-the-ca-key-is-public).
- Anything running inside the guest VM **by design**. The guest is an attacker-controlled environment; arbitrary code execution inside the guest is the whole point of the product.
- Vulnerabilities in third-party MCP servers configured by the user.
- Denial-of-service against a single VM (guests are cheap to re-create).
- Bugs in unreleased code on development branches.

## Disclosure

Once a fix is released, we will publish an advisory describing the issue, affected versions, and mitigation. Credit is given to reporters unless they request anonymity.
