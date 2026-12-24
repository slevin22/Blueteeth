#!/bin/bash
# Lays out the Blueteeth Linux package's files under DESTDIR, the same for the
# .deb and the .rpm (docs/packaging.md).
#
#   stage.sh DESTDIR BIN_DIR REPO [FIRMWARE_DIR]
#
# BIN_DIR holds the release blueteeth-service, blueteeth-setup and
# blueteeth-tray, and software-node/ (software-node.sh); REPO is the
# source tree; FIRMWARE_DIR (optional) holds <board>/blueteeth_m4.uf2 and
# blueteeth_pt.uf2 for each Pico board built, and for each ESP32 board
# esp32_<board>/ with flasher_args.json and the files it names
# (packaging/build-release.ps1).
set -euo pipefail

dest=$1
bin=$2
repo=$3
firmware=${4:-}
here="$repo/packaging/linux"

install -Dm0755 "$bin/blueteeth-service" "$dest/usr/bin/blueteeth-service"
install -Dm0755 "$bin/blueteeth-setup" "$dest/usr/bin/blueteeth-setup"
install -Dm0755 "$bin/blueteeth-tray" "$dest/usr/bin/blueteeth-tray"
install -Dm0755 "$here/blueteeth-usbip" "$dest/usr/libexec/blueteeth/blueteeth-usbip"
install -Dm0755 "$here/blueteeth-wifi-quiet" "$dest/usr/libexec/blueteeth/blueteeth-wifi-quiet"
install -Dm0755 "$bin/software-node/blueteeth-pc" "$dest/usr/libexec/blueteeth/software-node/blueteeth-pc"
install -m0644 "$bin/software-node/rtl8761bu_fw" "$bin/software-node/rtl8761bu_config" "$dest/usr/libexec/blueteeth/software-node/"
install -Dm0644 "$bin/software-node/THIRD-PARTY-LICENSES.txt" "$dest/usr/share/licenses/blueteeth/THIRD-PARTY-LICENSES-software-node.txt"
install -Dm0644 "$here/blueteeth.service" "$dest/usr/lib/systemd/system/blueteeth.service"
install -Dm0644 "$here/blueteeth.sysusers" "$dest/usr/lib/sysusers.d/blueteeth.conf"
install -Dm0644 "$here/blueteeth-usbip@.service" "$dest/usr/lib/systemd/system/blueteeth-usbip@.service"
install -Dm0644 "$here/50-blueteeth-usbip.rules" "$dest/usr/share/polkit-1/rules.d/50-blueteeth-usbip.rules"
install -Dm0644 "$here/blueteeth-wifi-quiet@.service" "$dest/usr/lib/systemd/system/blueteeth-wifi-quiet@.service"
install -Dm0644 "$here/50-blueteeth-wifi-quiet.rules" "$dest/usr/share/polkit-1/rules.d/50-blueteeth-wifi-quiet.rules"
install -Dm0644 "$here/blueteeth-upgrade.service" "$dest/usr/lib/systemd/system/blueteeth-upgrade.service"
install -Dm0644 "$here/50-blueteeth-upgrade.rules" "$dest/usr/share/polkit-1/rules.d/50-blueteeth-upgrade.rules"
install -Dm0644 "$here/modules-load.conf" "$dest/usr/lib/modules-load.d/blueteeth.conf"
install -Dm0644 "$here/70-blueteeth.rules" "$dest/usr/lib/udev/rules.d/70-blueteeth.rules"
install -Dm0644 "$here/blueteeth.desktop" "$dest/usr/share/applications/blueteeth.desktop"
install -Dm0644 "$here/blueteeth-tray.desktop" "$dest/etc/xdg/autostart/blueteeth-tray.desktop"
install -Dm0644 "$repo/docs/brand/blueteeth-mark.svg" "$dest/usr/share/icons/hicolor/scalable/apps/blueteeth.svg"
install -Dm0644 "$repo/docs/packaging.md" "$dest/usr/share/doc/blueteeth/packaging.md"
install -Dm0644 "$repo/LICENSE" "$dest/usr/share/licenses/blueteeth/LICENSE.txt"
install -Dm0644 "$repo/LICENSE-EXCEPTION.txt" "$dest/usr/share/licenses/blueteeth/LICENSE-EXCEPTION.txt"
install -Dm0644 "$bin/THIRD-PARTY-LICENSES.txt" "$dest/usr/share/licenses/blueteeth/THIRD-PARTY-LICENSES.txt"

if [[ -n $firmware && -d $firmware ]]; then
    if [[ -f $firmware/THIRD-PARTY-LICENSES.txt ]]; then
        install -Dm0644 "$firmware/THIRD-PARTY-LICENSES.txt" "$dest/usr/share/licenses/blueteeth/THIRD-PARTY-LICENSES-firmware.txt"
    fi
    for board in "$firmware"/*/; do
        name=$(basename "$board")
        for file in blueteeth_m4.uf2 blueteeth_pt.uf2; do
            if [[ -f $board/$file ]]; then
                install -Dm0644 "$board/$file" "$dest/usr/share/blueteeth/firmware/$name/$file"
            fi
        done
        # An ESP32 board: its whole folder (app image, flasher_args.json,
        # bootloader, partition table, update data).
        if [[ -f $board/flasher_args.json ]]; then
            (cd "$board" && find . -type f -print0) | while IFS= read -r -d '' file; do
                install -Dm0644 "$board/${file#./}" "$dest/usr/share/blueteeth/firmware/$name/${file#./}"
            done
        fi
    done
fi
