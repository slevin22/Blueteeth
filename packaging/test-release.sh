#!/bin/bash
# Builds Blueteeth's Linux packages from source in containers and tests them
# (docs/packaging.md, "Container tests"). Release work only: nothing that
# runs day to day calls this.
#
#   packaging/test-release.sh [--engine podman|docker] [--only fedora,debian,ubuntu,multi]
#                             [--firmware DIR] [--out DIR]
#
#   --engine    podman (preferred when both are there) or docker.
#   --only      which tests to run (default: all four).
#   --firmware  a folder of <board>/blueteeth_m4.uf2 (+ blueteeth_pt.uf2) to bundle,
#               as packaging/build-release.ps1 leaves in its output's firmware/.
#   --out       where the packages and logs go
#               (default: $BLUETEETH_DIST or ~/.cache/blueteeth/dist/linux).
#
# Tests:
#   fedora  the .rpm, built on the current Fedora, installed in a clean Fedora
#   debian  the .deb, built on Ubuntu LTS, installed in a clean Debian stable
#   ubuntu  the same .deb in a clean Ubuntu LTS
#   multi   three services in containers on one network (built from the .rpm):
#           join, routing, outputs and removal (containers/multi-computer/)
#
# Cargo's downloads and build output are kept in volumes (blueteeth-cargo-*,
# blueteeth-target-*) so a second run is quick. Exits 1 if any test failed.
set -euo pipefail

repo=$(cd "$(dirname "$0")/.." && pwd)
engine=""
only="fedora,debian,ubuntu,multi"
firmware=""
out=${BLUETEETH_DIST:-$HOME/.cache/blueteeth/dist/linux}

while (($#)); do
    case $1 in
    --engine) engine=$2; shift 2 ;;
    --only) only=$2; shift 2 ;;
    --firmware) firmware=$(cd "$2" && pwd); shift 2 ;;
    --out) out=$2; shift 2 ;;
    -h | --help) sed -n '2,24p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "unknown option $1 (see --help)" >&2; exit 2 ;;
    esac
done
wants() { [[ ",$only," == *",$1,"* ]]; }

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
containers="$repo/packaging/containers"
# (A Windows checkout may have CRLF.)
rust_version=$(tr -d '\r' < "$repo/service/rust-toolchain.toml" | sed -n 's/^channel = "\(.*\)"$/\1/p')
declare -A result=()

step() { echo; echo "######## $*"; }
# record NAME command...: runs it with its output in logs/NAME.log too.
record() {
    local name=$1
    shift
    if "$@" 2>&1 | tee "$out/logs/$name.log"; then
        result[$name]=PASS
    else
        result[$name]=FAIL
    fi
}

# --- The source, off the Windows drive (Cargo is slow on /mnt/c) -----------------
step "copying the source ($repo)"
src="$work/src"
mkdir -p "$src"
parts=(service tray packaging protocol docs/brand docs/packaging.md firmware/signing
    firmware/pc firmware/src firmware/CMakeLists.txt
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
# A Windows checkout may have CRLF; the scripts that run here need LF.
find "$src/packaging" -type f \( -name '*.sh' -o -path '*/linux/*' -o -name '*.py' -o -name '*.lock' \) \
    -exec sed -i 's/\r$//' {} +
fw_mount=()
fw_arg=()
if [[ -n $firmware ]]; then
    fw_mount=(-v "$firmware:/firmware:ro")
    fw_arg=(/firmware)
fi

# build_package deb|rpm: builds the builder image and the package in it.
build_package() {
    local format=$1
    $engine build -t "blueteeth-build-$format" -f "$containers/Containerfile.build-$format" \
        --build-arg RUST_VERSION="$rust_version" "$containers" &&
        rm -f "$out/$format"/blueteeth* &&
        $engine run --rm "${run_opts[@]}" \
            -v "$src:/src:ro" \
            -v blueteeth-cargo-registry:/usr/local/cargo/registry \
            -v blueteeth-cargo-git:/usr/local/cargo/git \
            -v blueteeth-sources:/sources -e BLUETEETH_SOURCES=/sources \
            -v "blueteeth-target-$format:/target" -e CARGO_TARGET_DIR=/target \
            -v "$out/$format:/out" "${fw_mount[@]}" \
            "blueteeth-build-$format" /src/packaging/linux/build-packages.sh "$format" /out "${fw_arg[@]}"
}

# smoke NAME TEST_IMAGE_ARGS... -- PACKAGE: builds the clean image and runs the smoke test in it.
# SYS_PTRACE, which root has outside containers: the attach helper looks at
# the service's process.
smoke() {
    local name=$1 containerfile=$2 base=$3 package=$4
    local build_args=()
    [[ -n $base ]] && build_args=(--build-arg BASE="$base")
    $engine build -t "blueteeth-test-$name" -f "$containers/$containerfile" "${build_args[@]}" "$containers" &&
        $engine run --rm "${run_opts[@]}" --cap-add SYS_PTRACE \
            -v "$(dirname "$package"):/pkg:ro" \
            -v "$src/packaging/containers/smoke-test.sh:/smoke-test.sh:ro" \
            "blueteeth-test-$name" bash /smoke-test.sh "/pkg/$(basename "$package")"
}

newest() { ls -t "$@" 2>/dev/null | head -1 || true; }

if wants fedora || wants multi; then
    step "building the .rpm (Fedora)"
    record build-rpm build_package rpm
fi
if wants debian || wants ubuntu; then
    step "building the .deb (Ubuntu LTS)"
    record build-deb build_package deb
fi
rpm_file=$(newest "$out"/rpm/blueteeth-*.x86_64.rpm)
deb_file=$(newest "$out"/deb/blueteeth_*_amd64.deb)

if wants fedora; then
    step "test: Fedora"
    if [[ -n $rpm_file ]]; then
        record fedora smoke fedora Containerfile.test-rpm "" "$rpm_file"
    else
        result[fedora]="FAIL (no .rpm)"
    fi
fi
if wants debian; then
    step "test: Debian stable"
    if [[ -n $deb_file ]]; then
        record debian smoke debian Containerfile.test-deb docker.io/library/debian:stable "$deb_file"
    else
        result[debian]="FAIL (no .deb)"
    fi
fi
if wants ubuntu; then
    step "test: Ubuntu LTS"
    if [[ -n $deb_file ]]; then
        record ubuntu smoke ubuntu Containerfile.test-deb docker.io/library/ubuntu:24.04 "$deb_file"
    else
        result[ubuntu]="FAIL (no .deb)"
    fi
fi
if wants multi; then
    step "test: several computers on one network"
    if [[ -n $rpm_file && -x $out/rpm/test-tools/blueteeth-fake-node ]]; then
        mc="$work/mc"
        mkdir -p "$mc"
        cp "$src"/packaging/containers/multi-computer/* "$mc/"
        cp "$rpm_file" "$mc/blueteeth.rpm"
        cp "$out/rpm/test-tools/blueteeth-fake-node" "$mc/"
        record multi env ENGINE="$engine" bash "$mc/test.sh" "$mc"
    else
        result[multi]="FAIL (no .rpm or fake node)"
    fi
fi

step "results (logs in $out/logs)"
failed=0
for name in build-rpm build-deb fedora debian ubuntu multi; do
    [[ -n ${result[$name]:-} ]] || continue
    printf '  %-10s %s\n' "$name" "${result[$name]}"
    [[ ${result[$name]} == PASS ]] || failed=1
done
[[ -n $rpm_file ]] && echo "  rpm: $rpm_file"
[[ -n $deb_file ]] && echo "  deb: $deb_file"
exit $failed
