#!/bin/bash
# Builds Blueteeth's Linux packages from source in containers and runs the
# critical tests on them (docs/packaging.md, "Container tests"). Release work
# only: nothing that runs day to day calls this.
#
#   packaging/test-release.sh --firmware DIR | --no-firmware
#                             [--engine podman|docker] [--upgrade-test | --no-test] [--out DIR]
#
#   --engine        podman (preferred when both are there) or docker.
#   --upgrade-test  also test upgrading from the window. Needed when upgrading
#                   itself changed (packaging/build-release.ps1 says so).
#   --firmware      a folder of <board>/blueteeth_m4.uf2 (+ blueteeth_pt.uf2) to
#                   bundle, as build-release.ps1 leaves in its output's firmware/.
#   --wait-firmware the firmware is still being built: compile meanwhile, and take
#                   it once DIR/firmware-version.txt is there. DIR.failed says it
#                   won't come.
#   --no-test       only build the packages
#   --no-firmware   build packages with no node firmware in them (not for a
#                   release). One of these two must be given.
#   --out           where the packages and logs go
#                   (default: $BLUETEETH_DIST or ~/.cache/blueteeth/dist/linux).
#
# At the same time:
#   the .rpm, built on the current Fedora, then installed in a clean Fedora
#   the .deb, built on Ubuntu LTS, then installed in a clean Debian stable
# With --upgrade-test also both packages one version higher, then three servers
# and a client under systemd upgrade themselves to them, and refuse what isn't
# signed or isn't newer (containers/upgrade/).
#
# Cargo's downloads and build output are kept in volumes (blueteeth-cargo-*,
# blueteeth-target-rpm and -deb) so a second run is quick. Exits 1 if anything failed.
set -euo pipefail

repo=$(cd "$(dirname "$0")/.." && pwd)
engine=""
upgrade=""
no_test=""
firmware=""
wait_firmware=""
no_firmware=""
out=${BLUETEETH_DIST:-$HOME/.cache/blueteeth/dist/linux}

while (($#)); do
    case $1 in
    --engine) engine=$2; shift 2 ;;
    --upgrade-test) upgrade=1; shift ;;
    --no-test) no_test=1; shift ;;
    --firmware) firmware=$2; shift 2 ;;
    --wait-firmware) wait_firmware=1; shift ;;
    --no-firmware) no_firmware=1; shift ;;
    --out) out=$2; shift 2 ;;
    -h | --help) sed -n '2,30p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "unknown option $1 (see --help)" >&2; exit 2 ;;
    esac
done

if [[ -n $firmware && -n $no_firmware ]] || [[ -z $firmware && -z $no_firmware ]]; then
    echo "give one of --firmware DIR (build-release.ps1's firmware/) or --no-firmware (see --help)" >&2
    exit 2
fi
if [[ -n $firmware && -z $wait_firmware ]]; then
    if [[ ! -f $firmware/pimoroni/blueteeth_m4.uf2 ]]; then
        echo "no firmware images in $firmware" >&2
        exit 2
    fi
    firmware=$(cd "$firmware" && pwd)
fi

if [[ -z $engine ]]; then
    if command -v podman >/dev/null; then engine=podman
    elif command -v docker >/dev/null; then engine=docker
    else echo "neither podman nor docker is installed" >&2; exit 1
    fi
fi
run_opts=()
[[ $engine == podman ]] && run_opts+=(--security-opt label=disable)

mkdir -p "$out/deb" "$out/rpm" "$out/logs"
out=$(cd "$out" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir "$work/results"
containers="$repo/packaging/containers"
# (A Windows checkout may have CRLF.)
rust_version=$(tr -d '\r' < "$repo/service/rust-toolchain.toml" | sed -n 's/^channel = "\(.*\)"$/\1/p')

# record NAME command...: runs it with its output in logs/NAME.log, and says how
# it went. Several run at once, so each keeps its result in a file.
record() {
    local name=$1 from=$SECONDS said=PASS
    shift
    echo "  $name..."
    "$@" >"$out/logs/$name.log" 2>&1 || said=FAIL
    echo "$said" >"$work/results/$name"
    echo "  $name: $said ($((SECONDS - from)) s)"
    if [[ $said == FAIL ]]; then
        tail -n 30 "$out/logs/$name.log" | sed "s/^/    $name | /"
        return 1
    fi
}

# --- The source, off the Windows drive (Cargo is slow on /mnt/c) -----------------
echo "== copying the source ($repo)"
src="$work/src"
mkdir -p "$src"
parts=(service tray packaging protocol docs/brand docs/packaging.md firmware/signing
    firmware/pc firmware/src firmware/CMakeLists.txt firmware/libs.cmake
    LICENSE LICENSE-EXCEPTION.txt)
if command -v git >/dev/null && git -C "$repo" -c safe.directory='*' rev-parse >/dev/null 2>&1; then
    # Tracked and new files, as git sees them (nothing ignored).
    (cd "$repo" && git -c safe.directory='*' ls-files -co --exclude-standard -z -- \
        "${parts[@]}" ':(exclude)*/target/**') |
        (cd "$repo" && tar --null -T - --ignore-failed-read -cf - 2>/dev/null) | tar -C "$src" -xf -
else
    # No git here (a bare WSL distro): the same folders without build output.
    (cd "$repo" && tar --exclude=target --exclude='.git' -cf - "${parts[@]}") | tar -C "$src" -xf -
fi
# The cluster crate reads the version when this file is newer than its last build,
# and the upgrade test's newer package was built in the same target volume.
touch "$src/service/Cargo.toml"
# A Windows checkout may have CRLF; the scripts that run here need LF.
find "$src/packaging" -type f \( -name '*.sh' -o -path '*/linux/*' -o -name '*.py' -o -name '*.lock' -o -name rapi \) \
    -exec sed -i 's/\r$//' {} +
fw_mount=()
fw_arg=(--no-firmware)
if [[ -n $firmware && -n $wait_firmware ]]; then
    # The packages compile without it, and wait for "ready" or "failed" here
    # (build-packages.sh) before they are put together.
    mkdir "$work/fw"
    fw_mount=(-v "$work/fw:/fw:ro" -e BLUETEETH_FIRMWARE_WAIT=/fw)
    fw_arg=(/fw/firmware)
    fetch_firmware() {
        local until=$((SECONDS + 1800))
        while [[ ! -s $firmware/firmware-version.txt ]]; do
            if [[ -e $firmware.failed ]] || ((SECONDS > until)); then
                touch "$work/fw/failed"
                return
            fi
            sleep 1
        done
        if [[ -f $firmware/pimoroni/blueteeth_m4.uf2 ]] && cp -r "$firmware" "$work/fw/firmware"; then
            touch "$work/fw/ready"
        else
            touch "$work/fw/failed"
        fi
    }
    fetch_firmware &
elif [[ -n $firmware ]]; then
    fw_mount=(-v "$firmware:/firmware:ro")
    fw_arg=(/firmware)
fi
# A dev build's crates are compiled with lighter optimization, in volumes of
# their own (as build-release.ps1 does): releases never are.
target_kind=""
dev_opts=()
if grep -q '^version = ".*-dev\.' "$src/service/Cargo.toml"; then
    target_kind="-dev"
    dev_opts=(-e CARGO_PROFILE_RELEASE_LTO=off)
fi

# build_package deb|rpm SOURCE OUT_DIR TARGET_VOLUME: builds the builder image
# and the package in it. Builds that run at once each need their own volume.
build_package() {
    local format=$1 source=$2 to=$3 target=$4
    $engine build -t "blueteeth-build-$format" -f "$containers/Containerfile.build-$format" \
        --build-arg RUST_VERSION="$rust_version" "$containers" &&
        mkdir -p "$to" && rm -f "$to"/blueteeth* &&
        $engine run --rm "${run_opts[@]}" \
            -v "$source:/src:ro" \
            -v blueteeth-cargo-registry:/usr/local/cargo/registry \
            -v blueteeth-cargo-git:/usr/local/cargo/git \
            -v blueteeth-sources:/sources -e BLUETEETH_SOURCES=/sources \
            -v "$target:/target" -e CARGO_TARGET_DIR=/target \
            -v "$to:/out" "${fw_mount[@]}" "${dev_opts[@]}" \
            "blueteeth-build-$format" /src/packaging/linux/build-packages.sh "$format" /out "${fw_arg[@]}"
}

# smoke FORMAT PACKAGE: installs the package in a clean image and runs it.
smoke() {
    local format=$1 package=$2
    $engine build -t "blueteeth-test-$format" -f "$containers/Containerfile.test-$format" "$containers" &&
        $engine run --rm "${run_opts[@]}" \
            -v "$(dirname "$package"):/pkg:ro" \
            -v "$src/packaging/containers/smoke-test.sh:/smoke-test.sh:ro" \
            "blueteeth-test-$format" bash /smoke-test.sh "/pkg/$(basename "$package")"
}

newest() { ls -t "$@" 2>/dev/null | head -1 || true; }
rpm_file() { newest "$1"/blueteeth-*.x86_64.rpm; }
deb_file() { newest "$1"/blueteeth_*_amd64.deb; }

# The same source as one version higher, for the upgrade test only.
newer_source() {
    local version next
    version=$(tr -d '\r' < "$src/service/Cargo.toml" | sed -n 's/^version = "\(.*\)"$/\1/p' | head -1)
    next=${version%.*}.$((${version##*.} + 1))
    cp -a "$src" "$work/newer"
    sed -i "0,/^version = \"$version\"/s//version = \"$next\"/" "$work"/newer/{service,tray}/Cargo.toml
    sed -i "/^name = \"blueteeth-\(service\|tray\)\"/{n;s/\"$version\"/\"$next\"/}" "$work"/newer/{service,tray}/Cargo.lock
}

# --- Each package, and its test as soon as it is there -------------------------------
echo "== building and testing (logs in $out/logs)"
expected=(build-rpm fedora build-deb debian)
[[ -z $no_test ]] || expected=(build-rpm build-deb)
if [[ -n $upgrade ]]; then
    expected+=(build-rpm-newer build-deb-newer upgrade)
    newer_source
fi
# build_and_test rpm|deb DISTRO. The upgrade test's newer package is built in the
# same target volume, so only Blueteeth's own crates compile again: after the
# normal one, and beside its test.
build_and_test() {
    local format=$1 distro=$2
    record "build-$format" build_package "$format" "$src" "$out/$format" "blueteeth-target$target_kind-$format" || return 0
    if [[ -n $upgrade ]]; then
        record "build-$format-newer" build_package "$format" "$work/newer" "$out/newer/$format" "blueteeth-target$target_kind-$format" &
    fi
    [[ -n $no_test ]] || record "$distro" smoke "$format" "$("${format}_file" "$out/$format")" || true
    wait
}
build_and_test rpm fedora &
build_and_test deb debian &
wait

passed() { [[ $(cat "$work/results/$1" 2>/dev/null) == PASS ]]; }
if [[ -n $upgrade ]] && passed build-rpm && passed build-deb && passed build-rpm-newer && passed build-deb-newer; then
    up="$work/up"
    mkdir -p "$up/old" "$up/new"
    cp "$src"/packaging/containers/upgrade/* "$up/"
    cp "$(rpm_file "$out/rpm")" "$(deb_file "$out/deb")" "$up/old/"
    cp "$(rpm_file "$out/newer/rpm")" "$(deb_file "$out/newer/deb")" "$up/new/"
    record upgrade env ENGINE="$engine" bash "$up/test.sh" "$up" || true
fi

echo "== results after $SECONDS s"
failed=0
for name in "${expected[@]}"; do
    said=$(cat "$work/results/$name" 2>/dev/null || echo "FAIL (not run)")
    printf '  %-16s %s\n' "$name" "$said"
    [[ $said == PASS ]] || failed=1
done
# Named only if this run built them: an older one may still be in the folder.
passed build-rpm && echo "  rpm: $(rpm_file "$out/rpm")"
passed build-deb && echo "  deb: $(deb_file "$out/deb")"
if [[ -n $no_firmware ]]; then
    echo "  WARNING: --no-firmware: these packages have NO node firmware in them; don't release them"
fi
exit $failed
