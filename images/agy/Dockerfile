# check=skip=InvalidDefaultArgInFrom
# Antigravity (agy) on the Capsem base. BASE is the base image by digest. The
# Capsem sandbox is the protection, so agy runs commands without asking, and can
# change or delete anything in the shared workspace. settings.json says so as
# ordinary user settings: a user's own edit wins.
ARG BASE
FROM ${BASE}
ARG TARGETARCH
ARG AGY_VERSION=1.1.3
LABEL org.capsem.software.version="${AGY_VERSION}"
USER root
RUN set -eu; \
    case "$TARGETARCH" in \
        arm64) asset=agy_cli_linux_arm64.tar.gz sha256=453f9c5530877ab6369e2536e576cfab2bbbcb45923a9bc776678142538e419d ;; \
        amd64) asset=agy_cli_linux_x64.tar.gz sha256=7a7239a69b65d3cf3af7e75f27b2ff4e9cce696a7b9a9e5c37c695f1c74eec34 ;; \
        *) echo "unsupported architecture: $TARGETARCH" >&2; exit 1 ;; \
    esac; \
    work="$(mktemp -d)"; \
    curl -fsSL "https://github.com/google-antigravity/antigravity-cli/releases/download/$AGY_VERSION/$asset" -o "$work/$asset"; \
    echo "$sha256  $work/$asset" | sha256sum -c -; \
    tar -xzf "$work/$asset" -C "$work"; \
    install -m 555 "$work/antigravity" /usr/local/bin/agy; \
    rm -rf "$work"
USER capsem
# Capsem's MCP tools, at the name the session's proxy answers on the host. A
# container cannot reach the in-guest vsock relay; plain HTTP is enough
# because the connection ends at the VM's own proxy, never on a network.
RUN mkdir -p /home/capsem/.gemini/config \
    && echo '{"mcpServers": {"capsem": {"serverUrl": "http://mcp.capsem.internal/mcp"}}}' \
        > /home/capsem/.gemini/config/mcp_config.json
CMD ["agy"]
