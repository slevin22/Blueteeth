#!/bin/bash
# Builds Roamba's Linux package from source (docs/packaging.md). Run inside
# a builder container (packaging/containers/Containerfile.build-*), at
# release time only (packaging/test-release.sh).
#
#   build-packages.sh deb|rpm OUT_DIR [FIRMWARE_DIR]
#
# Writes OUT_DIR/roamba_<version>-1_amd64.deb or
# OUT_DIR/roamba-<version>-1.<dist>.x86_64.rpm, and the test-only fake node
# (never packaged) to OUT_DIR/test-tools/roamba-fake-node.
set -euo pipefail

format=$1
out=$2
firmware=${3:-}
repo=$(cd "$(dirname "$0")/../.." && pwd)
here="$repo/packaging/linux"
target=x86_64-unknown-linux-gnu
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-/tmp/roamba-target}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

version_of() { sed -n 's/^version = "\(.*\)"$/\1/p' "$1" | head -1; }
version=$(version_of "$repo/service/Cargo.toml")
tray_version=$(version_of "$repo/tray/Cargo.toml")
if [[ $version != "$tray_version" ]]; then
    echo "service is $version but tray is $tray_version: give them the same version (docs/packaging.md)" >&2
    exit 1
fi
echo "== Roamba $version: building ($format)"

(cd "$repo/service" && cargo build --release --locked --target "$target" --bin roamba-service)
(cd "$repo/tray" && cargo build --release --locked --target "$target" --bin roamba-tray)
(cd "$repo/service" && cargo build --release --locked --target "$target" --features fake-node --bin roamba-fake-node)

bin="$work/bin"
mkdir -p "$bin" "$out/test-tools"
release="$CARGO_TARGET_DIR/$target/release"
cp "$release/roamba-service" "$release/roamba-tray" "$bin/"
cp "$release/roamba-fake-node" "$out/test-tools/"
python3 "$repo/packaging/third-party-licenses.py" --target "$target" \
    --out "$bin/THIRD-PARTY-LICENSES.txt" "$repo/service/Cargo.toml" "$repo/tray/Cargo.toml"

stage="$work/stage"
"$here/stage.sh" "$stage" "$bin" "$repo" "$firmware"
if [[ -z $firmware || ! -d $firmware ]]; then
    echo "== no firmware folder given: the package has no UF2 files (build-release.ps1 makes them)"
fi

summary="Bluetooth controllers that roam between rooms"
description="Roamba presents Bluetooth controllers and other devices, connected through
small Roamba nodes around the home, as if they were plugged into this
computer, and hands them between nodes as you move. This package holds the
service (a systemd user service), the tray icon and the firmware for the
nodes."

case $format in
deb)
    pkg="$work/deb"
    cp -a "$stage" "$pkg"
    mkdir -p "$pkg/DEBIAN"
    shlibs=$(cd "$work" && mkdir -p debian && : > debian/control &&
        dpkg-shlibdeps -O -e"$pkg/usr/bin/roamba-service" -e"$pkg/usr/bin/roamba-tray" 2>/dev/null |
        sed -n 's/^shlibs:Depends=//p')
    {
        echo "Package: roamba"
        echo "Version: $version-1"
        echo "Architecture: amd64"
        echo "Maintainer: Roamba <packaging@roamba.invalid>"
        echo "Installed-Size: $(du -sk --exclude=DEBIAN "$pkg" | cut -f1)"
        echo "Depends: $shlibs, systemd, polkitd | policykit-1, usbip | linux-tools-generic, kmod"
        echo "Recommends: libnotify-bin, xdg-utils"
        echo "Section: utils"
        echo "Priority: optional"
        echo "Description: $summary"
        echo "$description" | sed 's/^/ /'
    } > "$pkg/DEBIAN/control"
    echo "/etc/xdg/autostart/roamba-tray.desktop" > "$pkg/DEBIAN/conffiles"
    install -m0755 "$here/maintainer/postinst" "$pkg/DEBIAN/postinst"
    install -m0755 "$here/maintainer/prerm" "$pkg/DEBIAN/prerm"
    install -m0755 "$here/maintainer/postrm" "$pkg/DEBIAN/postrm"
    file="$out/roamba_${version}-1_amd64.deb"
    dpkg-deb --root-owner-group -Zxz --build "$pkg" "$file"
    ;;
rpm)
    list="$work/files.list"
    (cd "$stage" && find . -type f -o -type l | sed 's|^\.||' | sort) | while read -r path; do
        case $path in
        /etc/*) echo "%config(noreplace) $path" ;;
        *) echo "$path" ;;
        esac
    done > "$list"
    # The folders that are Roamba's own (the firmware one only when bundled).
    for own in usr/libexec/roamba usr/share/doc/roamba usr/share/licenses/roamba usr/share/roamba; do
        if [[ -d $stage/$own ]]; then
            (cd "$stage" && find "./$own" -type d | sed 's|^\.|%dir |') >> "$list"
        fi
    done
    rpmbuild -bb \
        --define "_topdir $work/rpm" \
        --define "roamba_version $version" \
        --define "roamba_stage $stage" \
        --define "roamba_filelist $list" \
        --define "roamba_summary $summary" \
        "$here/roamba.spec"
    find "$work/rpm/RPMS" -name '*.rpm' -exec cp {} "$out/" \;
    file=$(ls "$out"/roamba-"$version"-*.rpm)
    ;;
*)
    echo "usage: build-packages.sh deb|rpm OUT_DIR [FIRMWARE_DIR]" >&2
    exit 2
    ;;
esac
echo "== built $file"
