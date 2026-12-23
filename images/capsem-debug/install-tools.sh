#!/bin/sh
# capsem-debug's downloaded tools: Node (and npm), uv, Ollama on CPU, Claude
# Code and Antigravity (agy). Every download is pinned by version and SHA-256,
# the same pins as images/base/install-tools.sh and the claude-code and agy
# images. A mismatch fails the build.
set -eu

arch="${1:?usage: install-tools.sh <arm64|amd64>}"

NODE_VERSION=24.24.0
UV_VERSION=0.12.3
OLLAMA_VERSION=0.40.25
CLAUDE_VERSION=2.1.352
AGY_VERSION=1.6.3

case "$arch" in
    arm64)
        node_asset="node-v$NODE_VERSION-linux-arm64.tar.xz"
        node_sha256=1d72b6c0f94bed300f455af7a57c373b1b899cf6768c51176b336a200db5de31
        uv_asset="uv-aarch64-unknown-linux-gnu.tar.gz"
        uv_sha256=bb66cb52e7b1823aed1183630d8d8e5c958840d584a4c55ec10a4cfc168dcca2
        ollama_asset="ollama-linux-arm64.tar.zst"
        ollama_sha256=cdc2e8b70f6550fc42979eafc2dc1b8d1d2ed9343f430660696bb0a81027c373
        claude_platform=linux-arm64
        claude_sha256=c8cb45c2b0d99c8ff8c8d5c82bee3164a367da500de74635afb656278edf8588
        agy_asset=agy_cli_linux_arm64.tar.gz
        agy_sha256=5706f8bdf8214035790e93fd4c334a330c139fe1b1812ec56eb41c0d322e6fac
        ;;
    amd64)
        node_asset="node-v$NODE_VERSION-linux-x64.tar.xz"
        node_sha256=e18f625c59096773a08eabc889e41a9b44a265478ca3ad36441b66f8216dde17
        uv_asset="uv-x86_64-unknown-linux-gnu.tar.gz"
        uv_sha256=600cf9a742aca00d292673b16b5acffaa7b8c269a364ad0c2e79498dcb1fe101
        ollama_asset="ollama-linux-amd64.tar.zst"
        ollama_sha256=48dae470e2cf4a5d42d36dcf8a9364facef4bd277bf2a7a5e7518a9991d4ef99
        claude_platform=linux-x64
        claude_sha256=8bc94a846d365351c589c3e249b3c15de0f4fa7b17e32b903ad137d9cfdfa2fa
        agy_asset=agy_cli_linux_x64.tar.gz
        agy_sha256=1896de6a1430d1d3d2441dacba76750fa1c525186acb7bdba4fd1a17d727417d
        ;;
    *)
        echo "unsupported architecture: $arch" >&2
        exit 1
        ;;
esac

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

fetch() {
    curl -fsSL "$1" -o "$work/$2"
    printf '%s  %s\n' "$3" "$work/$2" | sha256sum -c -
}

fetch "https://nodejs.org/dist/v$NODE_VERSION/$node_asset" "$node_asset" "$node_sha256"
tar -xJf "$work/$node_asset" -C /usr/local --strip-components=1 --no-same-owner \
    --exclude='*/CHANGELOG.md' --exclude='*/README.md' --exclude='*/include'

fetch "https://github.com/astral-sh/uv/releases/download/$UV_VERSION/$uv_asset" "$uv_asset" "$uv_sha256"
tar -xzf "$work/$uv_asset" -C "$work"
install -m 555 "$work"/uv-*/uv "$work"/uv-*/uvx /usr/local/bin/

fetch "https://downloads.claude.ai/claude-code-releases/$CLAUDE_VERSION/$claude_platform/claude" claude "$claude_sha256"
install -m 555 "$work/claude" /usr/local/bin/claude

fetch "https://github.com/ollama/ollama/releases/download/v$OLLAMA_VERSION/$ollama_asset" "$ollama_asset" "$ollama_sha256"
zstd -dc "$work/$ollama_asset" | tar -xf - -C /usr --no-same-owner
# CPU only, as in the base image: a GPU runtime is dead weight in a VM.
rm -rf /usr/lib/ollama/cuda* /usr/lib/ollama/hip* /usr/lib/ollama/jetpack* \
    /usr/lib/ollama/oneapi* /usr/lib/ollama/opencl* /usr/lib/ollama/rocm* \
    /usr/lib/ollama/vulkan* /usr/lib/ollama/mlx*

fetch "https://github.com/google-antigravity/antigravity-cli/releases/download/$AGY_VERSION/$agy_asset" "$agy_asset" "$agy_sha256"
tar -xzf "$work/$agy_asset" -C "$work"
install -m 555 "$work/antigravity" /usr/local/bin/agy

node --version | grep -Fx "v$NODE_VERSION"
uv --version | grep -F "$UV_VERSION"
ollama --version 2>&1 | grep -F "$OLLAMA_VERSION"
claude --version | grep -F "$CLAUDE_VERSION"
