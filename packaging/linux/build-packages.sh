#!/bin/bash
# Builds Blueteeth's Linux package from source (docs/packaging.md). Run inside
# a builder container (packaging/containers/Containerfile.build-*), at
# release time only (packaging/test-release.sh).
#
#   build-packages.sh deb|rpm OUT_DIR FIRMWARE_DIR|--no-firmware
#
# Writes OUT_DIR/blueteeth_<version>-1_amd64.deb or
# OUT_DIR/blueteeth-<version>-1.<dist>.x86_64.rpm. The service, the tray and the
# software node are built at the same time.
set -euo pipefail

format=$1
out=$2
firmware=${3:?a firmware folder, or --no-firmware}
if [[ $firmware == --no-firmware ]]; then
    firmware=""
elif [[ -z ${BLUETEETH_FIRMWARE_WAIT:-} && ! -d $firmware ]]; then
    echo "no firmware folder $firmware" >&2
    exit 1
fi
repo=$(cd "$(dirname "$0")/../.." && pwd)
here="$repo/packaging/linux"
target=x86_64-unknown-linux-gnu
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-/tmp/blueteeth-target}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

version_of() { tr -d '\r' < "$1" | sed -n 's/^version = "\(.*\)"$/\1/p' | head -1; }
version=$(version_of "$repo/service/Cargo.toml")
tray_version=$(version_of "$repo/tray/Cargo.toml")
if [[ $version != "$tray_version" ]]; then
    echo "service is $version but tray is $tray_version: give them the same version (docs/packaging.md)" >&2
    exit 1
fi
# A dev build, 0.9.7-dev.3, is 0.9.7~dev.3 to the packages: before 0.9.7, and
# with no hyphen, which they don't allow. File names keep the hyphen: GitHub
# would change a ~ in them, and they are signed.
package_version=${version/-/\~}
echo "== Blueteeth $version: building ($format)"

bin="$work/bin"
mkdir -p "$bin"
# A folder each: Cargo lets only one build at a time into one.
build_crate() { # CRATE_DIR PROGRAM...
    local crate=$1 program programs=()
    shift
    for program in "$@"; do programs+=(--bin "$program"); done
    (cd "$repo/$crate" && cargo build --release --locked --target "$target" \
        --target-dir "$CARGO_TARGET_DIR/$crate" "${programs[@]}") || return 1
    for program in "$@"; do
        cp "$CARGO_TARGET_DIR/$crate/$target/release/$program" "$bin/" || return 1
    done
}
declare -A running=()
start() { # NAME COMMAND...
    local name=$1
    shift
    "$@" >"$work/$name.log" 2>&1 &
    running[$name]=$!
}
start service build_crate service blueteeth-service blueteeth-setup
start tray build_crate tray blueteeth-tray
# Its build folder is kept with the crates' (test-release.sh's target volume).
start software-node "$here/software-node.sh" "$repo" "$bin/software-node" "$CARGO_TARGET_DIR/software-node"
failed=""
for name in service tray software-node; do
    wait "${running[$name]}" || failed+=" $name"
    echo "== $name"
    cat "$work/$name.log"
done
if [[ -n $failed ]]; then
    echo "didn't build:$failed" >&2
    exit 1
fi
python3 "$repo/packaging/third-party-licenses.py" --target "$target" \
    --out "$bin/THIRD-PARTY-LICENSES.txt" "$repo/service/Cargo.toml" "$repo/tray/Cargo.toml"

# Firmware that was still being built when this started (test-release.sh).
if [[ -n $firmware && -n ${BLUETEETH_FIRMWARE_WAIT:-} ]]; then
    from=$SECONDS
    while [[ ! -e $BLUETEETH_FIRMWARE_WAIT/ready ]]; do
        if [[ -e $BLUETEETH_FIRMWARE_WAIT/failed ]]; then
            echo "the firmware didn't build: no package" >&2
            exit 1
        fi
        sleep 1
    done
    echo "== waited $((SECONDS - from)) s for the firmware"
fi

stage="$work/stage"
"$here/stage.sh" "$stage" "$bin" "$repo" "$firmware"
if [[ -z $firmware ]]; then
    echo "== WARNING: --no-firmware: the package has no UF2 files (build-release.ps1 makes them)"
fi

summary="Bluetooth controllers that roam between rooms"
description="Blueteeth presents Bluetooth controllers and other devices, connected through
small Blueteeth nodes around the home, as if they were plugged into this
computer, and hands them between nodes as you move. This package holds the
service (a systemd system service, started at boot), the tray icon and the firmware for the
nodes."

case $format in
deb)
    pkg="$work/deb"
    cp -a "$stage" "$pkg"
    mkdir -p "$pkg/DEBIAN"
    shlibs=$(cd "$work" && mkdir -p debian && : > debian/control &&
        dpkg-shlibdeps -O -e"$pkg/usr/bin/blueteeth-service" -e"$pkg/usr/bin/blueteeth-setup" -e"$pkg/usr/bin/blueteeth-tray" \
            -e"$pkg/usr/libexec/blueteeth/software-node/blueteeth-pc" 2>/dev/null |
        sed -n 's/^shlibs:Depends=//p')
    {
        echo "Package: blueteeth"
        echo "Version: $package_version-1"
        echo "Architecture: amd64"
        echo "Maintainer: Blueteeth <packaging@blueteeth.invalid>"
        echo "Homepage: https://github.com/slevin22/Blueteeth"
        # The package was called roambt, and roamba before that
        # (docs/rename.md): this one replaces them on upgrade.
        echo "Replaces: roambt, roamba"
        echo "Conflicts: roambt, roamba"
        echo "Provides: roambt, roamba"
        echo "Installed-Size: $(du -sk --exclude=DEBIAN "$pkg" | cut -f1)"
        # The X libraries are loaded by name when the tray starts, which
        # dpkg-shlibdeps can't see. xprop (x11-utils) is for automations.
        echo "Depends: $shlibs, systemd, polkitd | policykit-1, usbip | linux-tools-generic, kmod, libx11-6, libx11-xcb1, libxcursor1, libxi6, libxkbcommon-x11-0"
        echo "Recommends: libnotify-bin, xdg-utils, x11-utils"
        echo "Section: utils"
        echo "Priority: optional"
        echo "Description: $summary"
        echo "$description" | sed 's/^/ /'
    } > "$pkg/DEBIAN/control"
    echo "/etc/xdg/autostart/blueteeth-tray.desktop" > "$pkg/DEBIAN/conffiles"
    install -m0755 "$here/maintainer/preinst" "$pkg/DEBIAN/preinst"
    install -m0755 "$here/maintainer/postinst" "$pkg/DEBIAN/postinst"
    install -m0755 "$here/maintainer/prerm" "$pkg/DEBIAN/prerm"
    install -m0755 "$here/maintainer/postrm" "$pkg/DEBIAN/postrm"
    file="$out/blueteeth_${version}-1_amd64.deb"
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
    # The folders that are Blueteeth's own (the firmware one only when bundled).
    for own in usr/libexec/blueteeth usr/share/doc/blueteeth usr/share/licenses/blueteeth usr/share/blueteeth; do
        if [[ -d $stage/$own ]]; then
            (cd "$stage" && find "./$own" -type d | sed 's|^\.|%dir |') >> "$list"
        fi
    done
    rpmbuild -bb \
        --define "_topdir $work/rpm" \
        --define "blueteeth_version $package_version" \
        --define "blueteeth_stage $stage" \
        --define "blueteeth_filelist $list" \
        --define "blueteeth_summary $summary" \
        "$here/blueteeth.spec"
    find "$work/rpm/RPMS" -name '*.rpm' | while read -r built; do
        name=$(basename "$built")
        cp "$built" "$out/${name/\~/-}"
    done
    file=$(ls "$out"/blueteeth-"$version"-*.rpm)
    ;;
*)
    echo "usage: build-packages.sh deb|rpm OUT_DIR [FIRMWARE_DIR]" >&2
    exit 2
    ;;
esac
echo "== built $file"
