#!/bin/bash
# Lays out the Roam BT Linux package's files under DESTDIR, the same for the
# .deb and the .rpm (docs/packaging.md).
#
#   stage.sh DESTDIR BIN_DIR REPO [FIRMWARE_DIR]
#
# BIN_DIR holds the release roambt-service and roambt-tray; REPO is the
# source tree; FIRMWARE_DIR (optional) holds <board>/roambt_m4.uf2 and
# roambt_pt.uf2 for each Pico board built, and for each ESP32 board
# esp32_<board>/ with flasher_args.json and the files it names
# (packaging/build-release.ps1).
set -euo pipefail

dest=$1
bin=$2
repo=$3
firmware=${4:-}
here="$repo/packaging/linux"

install -Dm0755 "$bin/roambt-service" "$dest/usr/bin/roambt-service"
install -Dm0755 "$bin/roambt-tray" "$dest/usr/bin/roambt-tray"
install -Dm0755 "$here/roambt-usbip" "$dest/usr/libexec/roambt/roambt-usbip"
install -Dm0644 "$here/roambt.service" "$dest/usr/lib/systemd/user/roambt.service"
install -Dm0644 "$here/roambt-usbip@.service" "$dest/usr/lib/systemd/system/roambt-usbip@.service"
install -Dm0644 "$here/50-roambt-usbip.rules" "$dest/usr/share/polkit-1/rules.d/50-roambt-usbip.rules"
install -Dm0644 "$here/modules-load.conf" "$dest/usr/lib/modules-load.d/roambt.conf"
install -Dm0644 "$here/70-roambt.rules" "$dest/usr/lib/udev/rules.d/70-roambt.rules"
install -Dm0644 "$here/roambt.desktop" "$dest/usr/share/applications/roambt.desktop"
install -Dm0644 "$here/roambt-tray.desktop" "$dest/etc/xdg/autostart/roambt-tray.desktop"
install -Dm0644 "$repo/docs/brand/roambt-mark.svg" "$dest/usr/share/icons/hicolor/scalable/apps/roambt.svg"
install -Dm0644 "$repo/docs/packaging.md" "$dest/usr/share/doc/roambt/packaging.md"
install -Dm0644 "$repo/packaging/LICENSE.txt" "$dest/usr/share/licenses/roambt/LICENSE.txt"
install -Dm0644 "$bin/THIRD-PARTY-LICENSES.txt" "$dest/usr/share/licenses/roambt/THIRD-PARTY-LICENSES.txt"

if [[ -n $firmware && -d $firmware ]]; then
    for board in "$firmware"/*/; do
        name=$(basename "$board")
        for file in roambt_m4.uf2 roambt_pt.uf2; do
            if [[ -f $board/$file ]]; then
                install -Dm0644 "$board/$file" "$dest/usr/share/roambt/firmware/$name/$file"
            fi
        done
        # An ESP32 board: its whole folder (app image, flasher_args.json,
        # bootloader, partition table, update data).
        if [[ -f $board/flasher_args.json ]]; then
            (cd "$board" && find . -type f -print0) | while IFS= read -r -d '' file; do
                install -Dm0644 "$board/${file#./}" "$dest/usr/share/roambt/firmware/$name/${file#./}"
            done
        fi
    done
fi
