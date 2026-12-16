#!/bin/bash
# Lays out the Roamba Linux package's files under DESTDIR, the same for the
# .deb and the .rpm (docs/packaging.md).
#
#   stage.sh DESTDIR BIN_DIR REPO [FIRMWARE_DIR]
#
# BIN_DIR holds the release roamba-service and roamba-tray; REPO is the
# source tree; FIRMWARE_DIR (optional) holds <board>/roamba_m4.uf2 and
# roamba_pt.uf2 for each board built (packaging/build-release.ps1).
set -euo pipefail

dest=$1
bin=$2
repo=$3
firmware=${4:-}
here="$repo/packaging/linux"

install -Dm0755 "$bin/roamba-service" "$dest/usr/bin/roamba-service"
install -Dm0755 "$bin/roamba-tray" "$dest/usr/bin/roamba-tray"
install -Dm0755 "$here/roamba-usbip" "$dest/usr/libexec/roamba/roamba-usbip"
install -Dm0644 "$here/roamba.service" "$dest/usr/lib/systemd/user/roamba.service"
install -Dm0644 "$here/roamba-usbip@.service" "$dest/usr/lib/systemd/system/roamba-usbip@.service"
install -Dm0644 "$here/50-roamba-usbip.rules" "$dest/usr/share/polkit-1/rules.d/50-roamba-usbip.rules"
install -Dm0644 "$here/modules-load.conf" "$dest/usr/lib/modules-load.d/roamba.conf"
install -Dm0644 "$here/70-roamba.rules" "$dest/usr/lib/udev/rules.d/70-roamba.rules"
install -Dm0644 "$here/roamba.desktop" "$dest/usr/share/applications/roamba.desktop"
install -Dm0644 "$here/roamba-tray.desktop" "$dest/etc/xdg/autostart/roamba-tray.desktop"
install -Dm0644 "$repo/docs/brand/roamba-mark.svg" "$dest/usr/share/icons/hicolor/scalable/apps/roamba.svg"
install -Dm0644 "$repo/docs/packaging.md" "$dest/usr/share/doc/roamba/packaging.md"
install -Dm0644 "$repo/packaging/LICENSE.txt" "$dest/usr/share/licenses/roamba/LICENSE.txt"
install -Dm0644 "$bin/THIRD-PARTY-LICENSES.txt" "$dest/usr/share/licenses/roamba/THIRD-PARTY-LICENSES.txt"

if [[ -n $firmware && -d $firmware ]]; then
    for board in "$firmware"/*/; do
        name=$(basename "$board")
        for file in roamba_m4.uf2 roamba_pt.uf2; do
            if [[ -f $board/$file ]]; then
                install -Dm0644 "$board/$file" "$dest/usr/share/roamba/firmware/$name/$file"
            fi
        done
    done
fi
