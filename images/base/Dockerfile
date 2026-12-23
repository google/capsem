# The Capsem base image. Every official terminal and graphical app builds
# FROM this one by digest, so its layers are stored and pulled once. Common
# tools, Xpra/Xdummy, keyring and graphical launch policy live here; descendants
# install and select their application, without another graphical base.
FROM debian:bookworm-slim@sha256:8fc23199a66929a35c183c2592c022cd5a99f07fd512fc0e1b9cee4b7329fe2c

ARG TARGETARCH
# Debian packages come from one dated snapshot, so a rebuild resolves the same
# package versions. Plain http: the slim image has no CA bundle yet, and apt
# verifies every package against Debian's signing keys regardless. The upgrade
# brings the parent image's own packages to the same date, so moving this one
# value picks up every Debian security fix published before it.
ARG DEBIAN_SNAPSHOT=20261223T000000Z

RUN set -eux; \
    rm -f /etc/apt/sources.list.d/debian.sources; \
    for suite in bookworm bookworm-updates; do \
        echo "deb [check-valid-until=no] http://snapshot.debian.org/archive/debian/$DEBIAN_SNAPSHOT $suite main"; \
    done > /etc/apt/sources.list; \
    echo "deb [check-valid-until=no] http://snapshot.debian.org/archive/debian-security/$DEBIAN_SNAPSHOT bookworm-security main" \
        >> /etc/apt/sources.list; \
    apt-get -o Acquire::Check-Valid-Until=false update; \
    apt-get upgrade -y --no-install-recommends; \
    apt-get install -y --no-install-recommends \
        bash ca-certificates curl git jq less openssh-client procps \
        python3 python3-venv ripgrep tar xz-utils zstd; \
    rm -rf /var/lib/apt/lists/*

COPY install-tools.sh /tmp/install-tools.sh
RUN sh /tmp/install-tools.sh "$TARGETARCH" && rm /tmp/install-tools.sh

COPY install-xpra.sh /tmp/install-xpra.sh
RUN sh /tmp/install-xpra.sh "$TARGETARCH" && rm /tmp/install-xpra.sh
COPY --chmod=0555 gui-entrypoint.sh /usr/local/bin/capsem-gui

# Shared tools are one base layer, including git and GitHub CLI for every app.
COPY developer-tools.json install-developer-tools.py /tmp/
RUN python3 /tmp/install-developer-tools.py "$TARGETARCH" /tmp/developer-tools.json \
    && rm /tmp/install-developer-tools.py /tmp/developer-tools.json

COPY skills/capsem-sandbox/SKILL.md /usr/local/share/capsem/skills/capsem-sandbox/SKILL.md

# Agents refuse to skip their permission prompts as root, and nothing in a
# session needs it. Container root still owns the workspace, which is mounted
# at /workspace.
RUN chmod 0444 /usr/local/share/capsem/skills/capsem-sandbox/SKILL.md \
    && useradd --create-home --uid 1000 --shell /bin/bash capsem
USER capsem
# `npm install -g` lands beside pip's and uv's user tools in ~/.local, already
# on PATH. An npmrc rather than NPM_CONFIG_PREFIX: descendants that install
# their agent as root must keep the root-owned default prefix.
RUN mkdir -p /home/capsem/.local/bin \
    && echo 'prefix=/home/capsem/.local' > /home/capsem/.npmrc
WORKDIR /workspace
ENV PATH=/home/capsem/.local/bin:/usr/local/bin:/usr/bin:/bin \
    LANG=C.UTF-8 \
    EDITOR=vim \
    OLLAMA_HOST=127.0.0.1:11434
CMD ["/bin/bash"]
