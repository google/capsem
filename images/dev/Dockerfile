# check=skip=InvalidDefaultArgInFrom
# A development session without an agent: the Capsem base, which carries the
# compiler toolchain and editor, plus everyday debugging tools. BASE is the base image by digest.
ARG BASE
FROM ${BASE}
USER root
RUN set -eux; \
    apt-get -o Acquire::Check-Valid-Until=false update; \
    apt-get install -y --no-install-recommends \
        diffutils file lsof man-db pkg-config psmisc strace; \
    rm -rf /var/lib/apt/lists/*
USER capsem
