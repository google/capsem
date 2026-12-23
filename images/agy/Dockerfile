# check=skip=InvalidDefaultArgInFrom
# Antigravity (agy) on the Capsem base. BASE is the base image by digest. The
# Capsem sandbox is the protection, so agy runs commands without asking, and can
# change or delete anything in the shared workspace. settings.json says so as
# ordinary user settings: a user's own edit wins.
ARG BASE
FROM ${BASE}
ARG TARGETARCH
ARG AGY_VERSION=1.6.3
LABEL org.capsem.software.version="${AGY_VERSION}"
USER root
RUN set -eu; \
    case "$TARGETARCH" in \
        arm64) asset=agy_cli_linux_arm64.tar.gz sha256=5706f8bdf8214035790e93fd4c334a330c139fe1b1812ec56eb41c0d322e6fac ;; \
        amd64) asset=agy_cli_linux_x64.tar.gz sha256=1896de6a1430d1d3d2441dacba76750fa1c525186acb7bdba4fd1a17d727417d ;; \
        *) echo "unsupported architecture: $TARGETARCH" >&2; exit 1 ;; \
    esac; \
    work="$(mktemp -d)"; \
    curl -fsSL "https://github.com/google-antigravity/antigravity-cli/releases/download/$AGY_VERSION/$asset" -o "$work/$asset"; \
    echo "$sha256  $work/$asset" | sha256sum -c -; \
    tar -xzf "$work/$asset" -C "$work"; \
    install -m 555 "$work/antigravity" /usr/local/bin/agy; \
    rm -rf "$work"
USER capsem
# The image pins the version; agy otherwise replaces itself in the background.
ENV AGY_CLI_DISABLE_AUTO_UPDATE=1
RUN agy --version | grep -F "$AGY_VERSION"
# always-proceed alone still asks before writing outside the workspace, so the
# allow rules name every action.
COPY --chown=capsem:capsem settings.json /home/capsem/.gemini/antigravity-cli/settings.json
# Capsem's MCP tools, at the name the session's proxy answers on the host. A
# container cannot reach the in-guest vsock relay; plain HTTP is enough
# because the connection ends at the VM's own proxy, never on a network.
RUN mkdir -p /home/capsem/.gemini/config \
    && echo '{"mcpServers": {"capsem": {"serverUrl": "http://mcp.capsem.internal/mcp"}}}' \
        > /home/capsem/.gemini/config/mcp_config.json
RUN mkdir -p /home/capsem/.gemini/config/skills \
    && ln -s /usr/local/share/capsem/skills/capsem-sandbox /home/capsem/.gemini/config/skills/capsem-sandbox
CMD ["agy"]
