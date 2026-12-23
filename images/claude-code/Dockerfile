# check=skip=InvalidDefaultArgInFrom
# Claude Code on the Capsem base. BASE is the base image by digest.
ARG BASE
FROM ${BASE}
ARG TARGETARCH
ARG CLAUDE_VERSION=2.1.352
LABEL org.capsem.software.version="${CLAUDE_VERSION}"
USER root
RUN set -eu; \
    case "$TARGETARCH" in \
        arm64) platform=linux-arm64 sha256=c8cb45c2b0d99c8ff8c8d5c82bee3164a367da500de74635afb656278edf8588 ;; \
        amd64) platform=linux-x64 sha256=8bc94a846d365351c589c3e249b3c15de0f4fa7b17e32b903ad137d9cfdfa2fa ;; \
        *) echo "unsupported architecture: $TARGETARCH" >&2; exit 1 ;; \
    esac; \
    curl -fsSL "https://downloads.claude.ai/claude-code-releases/$CLAUDE_VERSION/$platform/claude" -o /usr/local/bin/claude; \
    echo "$sha256  /usr/local/bin/claude" | sha256sum -c -; \
    chmod 555 /usr/local/bin/claude
USER capsem
# The image pins the version: no background update, and no `claude update`
# that would shadow the verified binary from the user's home.
ENV DISABLE_UPDATES=1 DISABLE_AUTOUPDATER=1
RUN claude --version | grep -F "$CLAUDE_VERSION"
# The Capsem sandbox is the protection, so Claude runs commands without asking,
# and can change or delete anything in the shared workspace. These are ordinary
# user settings: a user's own edit, or a mode given at startup, wins.
COPY --chown=capsem:capsem settings.json /home/capsem/.claude/settings.json
RUN mkdir -p /home/capsem/.claude/skills \
    && ln -s /usr/local/share/capsem/skills/capsem-sandbox /home/capsem/.claude/skills/capsem-sandbox
# Capsem's MCP tools, at the name the session's proxy answers on the host. A
# container cannot reach the in-guest vsock relay; plain HTTP is enough
# because the connection ends at the VM's own proxy, never on a network.
RUN f=/home/capsem/.claude.json; \
    [ -f "$f" ] || echo '{}' > "$f"; \
    jq '.mcpServers.capsem = {type: "http", url: "http://mcp.capsem.internal/mcp"}' "$f" > "$f.new"; \
    mv "$f.new" "$f"
CMD ["claude"]
