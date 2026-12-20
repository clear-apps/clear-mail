#!/usr/bin/env bash
# Checks the Linux packages in clean containers: the .deb installs with its dependencies on
# Ubuntu 22.04 / 24.04 and Debian 12 and every library resolves; the AppImage's binary resolves
# its libraries on Fedora and openSUSE; the app starts (headless X server) and stays up.
#   bash scripts/linux-check.sh release/linux/<version>
set -uo pipefail
DIR="$(cd "${1:?folder with the .deb and .AppImage}" && pwd)"
ENGINE="$(command -v podman || command -v docker)"
DEB="$(basename "$(ls "$DIR"/*.deb | head -1)")"
APP="$(basename "$(ls "$DIR"/*.AppImage | head -1)")"
fail=0

run_deb() { # image
  echo "== .deb on $1"
  "$ENGINE" run --rm -v "$DIR":/pkg:ro "$1" bash -c "
    export DEBIAN_FRONTEND=noninteractive
    apt-get update -qq >/dev/null && apt-get install -y -qq /pkg/$DEB xvfb xauth >/dev/null 2>&1 || { echo 'install FAILED'; exit 1; }
    missing=\$(ldd /usr/bin/clear-suite | grep 'not found')
    [ -z \"\$missing\" ] || { echo \"missing libraries: \$missing\"; exit 1; }
    ls /usr/share/applications | grep -i clear
    HOME=/tmp timeout 12 xvfb-run -a /usr/bin/clear-suite >/tmp/out.log 2>&1; code=\$?
    # 124 = still running when the timeout stopped it (good)
    [ \$code -eq 124 ] && echo 'started and kept running' || { echo \"exited early (\$code)\"; tail -20 /tmp/out.log; exit 1; }
  " || fail=1
}

run_appimage() { # image install-cmd
  echo "== AppImage on $1"
  "$ENGINE" run --rm -v "$DIR":/pkg:ro "$1" bash -c "
    $2 >/dev/null 2>&1
    cd /tmp && cp /pkg/$APP . && chmod +x $APP && ./$APP --appimage-extract >/dev/null || { echo 'extract FAILED'; exit 1; }
    missing=\$(LD_LIBRARY_PATH=/tmp/squashfs-root/usr/lib ldd /tmp/squashfs-root/usr/bin/clear-suite | grep 'not found')
    [ -z \"\$missing\" ] || { echo \"missing libraries: \$missing\"; exit 1; }
    HOME=/tmp APPIMAGE_EXTRACT_AND_RUN=1 timeout 12 xvfb-run -a ./$APP >/tmp/out.log 2>&1; code=\$?
    [ \$code -eq 124 ] && echo 'started and kept running' || { echo \"exited early (\$code)\"; tail -20 /tmp/out.log; exit 1; }
  " || fail=1
}

run_deb docker.io/library/ubuntu:22.04
run_deb docker.io/library/ubuntu:24.04
run_deb docker.io/library/debian:12
run_appimage registry.fedoraproject.org/fedora:41 "dnf install -y -q xorg-x11-server-Xvfb xauth which file gtk3 mesa-dri-drivers mesa-libGLES mesa-libEGL"
run_appimage registry.opensuse.org/opensuse/tumbleweed:latest "zypper -n -q install xvfb-run gtk3-tools libgtk-3-0 Mesa-dri"
exit $fail
