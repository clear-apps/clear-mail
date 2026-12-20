#!/usr/bin/env bash
# Builds Clear for Linux (.deb + AppImage, optionally .rpm) in an Ubuntu 22.04 container, so the
# packages run on any distribution with glibc 2.35 or newer (Ubuntu 22.04+, Debian 12+, Fedora 36+, ...).
#
# Run from WSL (or any Linux with podman or docker):
#   bash scripts/linux-build.sh [bundles]      # bundles default: deb,appimage
# Output: release/linux/<version>/
#
# No updater signing key and no OAuth secrets go into these builds: .deb / .rpm installs under /usr
# are updated by the operating system (updates::os_managed); the AppImage checks the update folder
# set in Settings like the Windows build.
set -euo pipefail

BUNDLES="${1:-deb,appimage}"
REPO="$(cd "$(dirname "$0")/.." && pwd)"
VERSION="$(sed -n 's/.*"version": *"\([^"]*\)".*/\1/p' "$REPO/apps/desktop/src-tauri/tauri.conf.json" | head -1)"
OUT="$REPO/release/linux/$VERSION"
mkdir -p "$OUT"
ENGINE="$(command -v podman || command -v docker)"

# Caches survive between runs (toolchains, crates, node modules, compiled target).
for v in clear-lin-cargo clear-lin-rustup clear-lin-target clear-lin-pnpm; do
  "$ENGINE" volume exists "$v" 2>/dev/null || "$ENGINE" volume create "$v" >/dev/null
done

"$ENGINE" run --rm \
  -v "$REPO":/src:ro \
  -v "$OUT":/out \
  -v clear-lin-cargo:/root/.cargo \
  -v clear-lin-rustup:/root/.rustup \
  -v clear-lin-target:/build-target \
  -v clear-lin-pnpm:/root/.local/share/pnpm \
  -e BUNDLES="$BUNDLES" \
  -e APPIMAGE_EXTRACT_AND_RUN=1 \
  -e NO_STRIP=true \
  docker.io/library/ubuntu:22.04 bash -euo pipefail -c '
    export DEBIAN_FRONTEND=noninteractive
    apt-get update -qq
    apt-get install -y -qq --no-install-recommends \
      build-essential curl ca-certificates file git pkg-config rsync xdg-utils \
      libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev patchelf libdbus-1-dev \
      libssl-dev libgtk-3-dev libsoup-3.0-dev libjavascriptcoregtk-4.1-dev rpm >/dev/null
    if ! command -v node >/dev/null || ! node -v | grep -q "^v22"; then
      curl -fsSL https://deb.nodesource.com/setup_22.x | bash - >/dev/null
      apt-get install -y -qq nodejs >/dev/null
    fi
    [ -x /root/.cargo/bin/cargo ] || curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal >/dev/null
    export PATH=/root/.cargo/bin:$PATH
    rustup update stable >/dev/null 2>&1 || true
    corepack enable >/dev/null 2>&1
    export COREPACK_ENABLE_DOWNLOAD_PROMPT=0

    # Work on a copy: no Windows node_modules / target, and the repo stays read-only.
    rsync -a --delete \
      --exclude node_modules --exclude target --exclude release --exclude "docs/archive" --exclude .git \
      /src/ /build/
    cd /build
    pnpm install --frozen-lockfile >/dev/null
    export CARGO_TARGET_DIR=/build-target
    cd apps/desktop
    pnpm tauri build --bundles "$BUNDLES" --config "{\"bundle\":{\"createUpdaterArtifacts\":false}}"

    B=/build-target/release/bundle
    find "$B" -maxdepth 2 -type f \( -name "*.deb" -o -name "*.AppImage" -o -name "*.rpm" \) -newer /build/package.json -exec cp -v {} /out/ \;
  '

cd "$OUT"
sha256sum ./*.deb ./*.AppImage ./*.rpm 2>/dev/null > SHA256SUMS || true
ls -la "$OUT"
