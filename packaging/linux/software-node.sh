#!/bin/bash
# Builds the software node (a computer's own Bluetooth adapter as a node,
# docs/software-node.md) for Linux, with Realtek's firmware beside it. Run by
# build-packages.sh in a builder container.
#
#   software-node.sh REPO OUT_DIR [BUILD_DIR]
#
# BUILD_DIR is kept for the next run; without it the build is a temporary one.
# BTstack and Realtek's files aren't in the repository: they are fetched at
# pinned versions (BTstack by firmware/libs.cmake, as for every other node,
# Realtek's files by SHA-256 from
# packaging/windows/realtek-firmware.lock) and kept in $BLUETEETH_SOURCES.
set -euo pipefail

repo=$1
out=$2
build=${3:-}
sources=${BLUETEETH_SOURCES:-$(mktemp -d)}
lock="$repo/packaging/windows/realtek-firmware.lock"
rules="$repo/packaging/linux/70-blueteeth.rules"
mkdir -p "$out"

# The service may only open the adapters the udev rules name.
echo "== software node: the adapter list and the udev rules agree"
sed -n 's/^ *{0x\([0-9A-F]\{4\}\), 0x\([0-9A-F]\{4\}\)}.*/\1:\2/p' "$repo/firmware/pc/pc_adapter.h" |
    tr 'A-F' 'a-f' | sort > "$out/.models"
sed -n 's/.*idVendor}=="\([0-9a-f]*\)", ATTR{idProduct}=="\([0-9a-f]*\)", GROUP=.*/\1:\2/p' "$rules" |
    sort > "$out/.rules"
[[ -s $out/.models ]] && diff "$out/.models" "$out/.rules" || {
    echo "firmware/pc/pc_adapter.h and packaging/linux/70-blueteeth.rules name different adapters" >&2
    exit 1
}
rm "$out/.models" "$out/.rules"

# Builds that run at once share the folder: one fetches, the others wait.
exec 9>"$sources/.lock"
flock 9
echo "== software node: BTstack, fetched if it isn't here yet, and checked"
export BLUETEETH_LIBS_DIR="$sources/libs"
btstack=$(cmake -P "$repo/firmware/libs.cmake" | sed -n 's/^-- BTSTACK=//p')
[[ -f $btstack/LICENSE ]] || { echo "BTstack couldn't be fetched or checked" >&2; exit 1; }

locked() { tr -d '\r' < "$lock" | sed -n "s/^$1=//p"; }
# realtek KEY FILE: the file the lock names, checked, as FILE.
realtek() {
    local hash
    hash=$(locked "$1_sha256")
    local kept="$sources/$hash"
    if ! echo "$hash  $kept" | sha256sum -c --status 2>/dev/null; then
        curl -fsSL --retry 3 -o "$kept" "$(locked base)/$(locked commit)/$(locked "$1")"
        echo "$hash  $kept" | sha256sum -c --quiet
    fi
    install -m0644 "$kept" "$2"
}
# Under the names BTstack looks for, without ".bin" (as build-release.ps1).
realtek fw "$out/rtl8761bu_fw"
realtek config "$out/rtl8761bu_config"
realtek licence "$out/.realtek-licence"
flock -u 9

echo "== software node: building"
temporary=""
if [[ -z $build ]]; then
    build=$(mktemp -d)
    temporary=1
fi
# A kept folder is only good for the tools that made it: a newer builder image
# (compiler, CMake or libraries) starts again.
tools=$(cc --version | head -n 1; cmake --version | head -n 1; ldd --version | head -n 1; pkg-config --modversion libusb-1.0)
[[ -f $build/.tools && $(cat "$build/.tools") == "$tools" ]] || rm -rf "$build"
mkdir -p "$build"
echo "$tools" > "$build/.tools"
cmake -S "$repo/firmware/pc" -B "$build" -DCMAKE_BUILD_TYPE=Release \
    -DBLUETEETH_PC_TUNNEL=ON > "$build/configure.log" || { cat "$build/configure.log"; exit 1; }
cmake --build "$build" -j "$(nproc)" --target blueteeth-pc > "$build/build.log" 2>&1 || { tail -n 40 "$build/build.log"; exit 1; }
strip -o "$out/blueteeth-pc" "$build/blueteeth-pc"
[[ -z $temporary ]] || rm -rf "$build"

rule=$(printf '=%.0s' {1..78})
{
    cat <<TEXT
The software node (software-node/blueteeth-pc) runs a computer's own Bluetooth adapter as a
Blueteeth node. It is built with BTstack, by BlueKitchen GmbH, which is licensed for
personal, non-commercial use only (clause 4 below): so is the software node. Blueteeth's
other parts are not limited this way.

It uses the system's own libusb (GNU Lesser General Public License 2.1), which isn't
included here.

Realtek's firmware for the adapter (rtl8761bu_fw and rtl8761bu_config: linux-firmware's
rtl8761bu_fw.bin and rtl8761bu_config.bin, named as BTstack looks for them, version
$(locked version)) is included unmodified from linux-firmware:
$(locked source)
It is under Realtek's licence, reproduced below: redistribution in binary form only, without
modification; no reverse engineering.

$rule
BTstack
$rule

TEXT
    tr -d '\r' < "$btstack/LICENSE"
    printf '\n%s\nRealtek Bluetooth firmware\n%s\n\n' "$rule" "$rule"
    tr -d '\r' < "$out/.realtek-licence"
} > "$out/THIRD-PARTY-LICENSES.txt"
rm "$out/.realtek-licence"
