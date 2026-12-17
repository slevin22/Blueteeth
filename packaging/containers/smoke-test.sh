#!/bin/bash
# Installs a Blueteeth package in a clean container, checks it, runs the
# service, and removes the package again (packaging/test-release.sh).
#
#   smoke-test.sh /pkg/blueteeth_<version>-1_amd64.deb | /pkg/blueteeth-<version>-1.fcNN.x86_64.rpm
#
# Prints PASS/FAIL per check; exits 1 if any failed.
set -uo pipefail

pkg=$1
fails=0
port=47800
user=tester
home=/home/$user

pass() { echo "PASS  $*"; }
fail() { echo "FAIL  $*"; fails=$((fails + 1)); }
# check "what" command...: passes if the command succeeds; shows its output if not.
check() {
    local what=$1
    shift
    if "$@" >/tmp/check.out 2>&1; then
        pass "$what"
    else
        fail "$what"
        tail -n 25 /tmp/check.out | sed 's/^/      /'
    fi
}
mode_is() { [[ $(stat -c %a "$2") == "$1" ]] || { echo "$2 is $(stat -c %a "$2"), not $1"; return 1; }; }
api() { curl -fsS -H "X-Blueteeth-Token: $token" "$@"; }

case $pkg in
*.deb) kind=deb ;;
*.rpm) kind=rpm ;;
*) echo "usage: smoke-test.sh PACKAGE.deb|PACKAGE.rpm" >&2; exit 2 ;;
esac
echo "== $(. /etc/os-release && echo "$PRETTY_NAME"): $(basename "$pkg")"

# --- Install ------------------------------------------------------------------
if [[ $kind == deb ]]; then
    apt-get update -qq >/dev/null
    check "package installs (with its dependencies)" \
        env DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends "$pkg"
    files=$(dpkg -L blueteeth 2>/dev/null)
else
    check "package installs (with its dependencies)" \
        dnf -y install --setopt=install_weak_deps=False "$pkg"
    files=$(rpm -ql blueteeth 2>/dev/null)
fi
if [[ -z $files ]]; then
    echo "the package isn't installed; stopping"
    exit 1
fi

# --- Files ----------------------------------------------------------------------
for path in /usr/bin/blueteeth-service /usr/bin/blueteeth-tray /usr/libexec/blueteeth/blueteeth-usbip \
    /usr/lib/systemd/user/blueteeth.service /usr/lib/systemd/system/blueteeth-usbip@.service \
    /usr/share/polkit-1/rules.d/50-blueteeth-usbip.rules /usr/lib/modules-load.d/blueteeth.conf \
    /usr/lib/udev/rules.d/70-blueteeth.rules /usr/share/applications/blueteeth.desktop \
    /etc/xdg/autostart/blueteeth-tray.desktop /usr/share/icons/hicolor/scalable/apps/blueteeth.svg \
    /usr/share/licenses/blueteeth/LICENSE.txt /usr/share/licenses/blueteeth/LICENSE-EXCEPTION.txt /usr/share/licenses/blueteeth/THIRD-PARTY-LICENSES.txt; do
    check "installed: $path" test -s "$path"
done
check "programs are executable" test -x /usr/bin/blueteeth-service -a -x /usr/bin/blueteeth-tray -a -x /usr/libexec/blueteeth/blueteeth-usbip
no_setuid() {
    local path
    while read -r path; do
        if [[ -f $path && ( -u $path || -g $path ) ]]; then
            echo "setuid/setgid: $path"
            return 1
        fi
    done <<<"$files"
}
check "no setuid or setgid files" no_setuid
check "every library the programs need is there" bash -c '! ldd /usr/bin/blueteeth-service /usr/bin/blueteeth-tray | grep "not found"'
check "usbip is installed (dependency)" bash -c 'command -v usbip'
check "vhci-hcd is loaded at boot" grep -qx vhci-hcd /usr/lib/modules-load.d/blueteeth.conf
if [[ -d /usr/share/blueteeth/firmware ]]; then
    check "firmware for the Pimoroni board" test -s /usr/share/blueteeth/firmware/pimoroni/blueteeth_m4.uf2
    echo "      boards: $(ls /usr/share/blueteeth/firmware | tr '\n' ' ')"
    for esp in /usr/share/blueteeth/firmware/esp32_*/; do
        [[ -d $esp ]] || continue
        check "ESP32 firmware $(basename "$esp"): app image and flashing files" \
            test -s "$esp/flasher_args.json" -a -s "$esp/bootloader/bootloader.bin" \
            -a -s "$esp/partition_table/partition-table.bin" -a -s "$esp/ota_data_initial.bin"
    done
else
    echo "NOTE  no firmware in this package (built without packaging/build-release.ps1's UF2 files)"
fi

# --- Units, rules, desktop files ---------------------------------------------------
check "user unit parses (systemd-analyze verify)" \
    systemd-analyze verify --man=no /usr/lib/systemd/user/blueteeth.service
mkdir -p /tmp/units
cp /usr/lib/systemd/system/blueteeth-usbip@.service '/tmp/units/blueteeth-usbip@3240-1-1.service'
check "attach unit parses (systemd-analyze verify, instance 3240-1-1)" \
    systemd-analyze verify --man=no '/tmp/units/blueteeth-usbip@3240-1-1.service'
check "user service enabled for every user" \
    test -L /etc/systemd/user/default.target.wants/blueteeth.service
if udevadm verify --help >/dev/null 2>&1; then
    check "udev rule parses (udevadm verify)" udevadm verify --no-style /usr/lib/udev/rules.d/70-blueteeth.rules
else
    echo "NOTE  this udevadm has no 'verify'"
fi
check "desktop entries are valid" desktop-file-validate /usr/share/applications/blueteeth.desktop /etc/xdg/autostart/blueteeth-tray.desktop
check "attach helper refuses a bad bus ID" bash -c '/usr/libexec/blueteeth/blueteeth-usbip attach "3240-1-1;id"; [ $? -eq 2 ]'
check "attach helper refuses a server that isn't the service" \
    bash -c '/usr/libexec/blueteeth/blueteeth-usbip attach "47999-1-1" 2>&1 | grep -q "isn.t the Blueteeth service"'
check "polkit rule only names the attach unit" \
    grep -q '\^blueteeth-usbip@\[0-9\]' /usr/share/polkit-1/rules.d/50-blueteeth-usbip.rules
check "tray runs (prints its usage)" bash -c '/usr/bin/blueteeth-tray --no-such-option 2>&1 | grep -q "usage: blueteeth-tray"'

# --- The service, as a user ------------------------------------------------------------
id "$user" >/dev/null 2>&1 || useradd -m "$user"
runuser -u "$user" -- env HOME="$home" RUST_LOG=info \
    bash -c 'nohup blueteeth-service --no-attach >"$HOME/service.log" 2>&1 & echo $! >"$HOME/service.pid"'
for _ in $(seq 60); do
    curl -s -o /dev/null "http://127.0.0.1:$port/" && break
    sleep 0.5
done
check "service starts with --no-attach and serves the window on 127.0.0.1:$port" \
    curl -fsS -o /dev/null "http://127.0.0.1:$port/"
token=$(cat "$home/.local/share/blueteeth/window-token" 2>/dev/null)
check "window token written" test -n "$token"
check "API answers with the token" bash -c "curl -fsS -H 'X-Blueteeth-Token: $token' http://127.0.0.1:$port/api/v1/state | jq -e '.devices | type == \"array\"'"
check "API refuses without the token (401)" \
    bash -c "[ \"\$(curl -s -o /dev/null -w '%{http_code}' http://127.0.0.1:$port/api/v1/state)\" = 401 ]"
check "a setting saves" api -X PATCH -H 'Content-Type: application/json' \
    -d '{"network": {"discovery": "manual"}}' "http://127.0.0.1:$port/api/v1/settings"
check "token file is 0600" mode_is 600 "$home/.local/share/blueteeth/window-token"
check "token folder is 0700" mode_is 700 "$home/.local/share/blueteeth"
check "settings file is 0600" mode_is 600 "$home/.config/blueteeth/config.toml"
check "settings folder is 0700" mode_is 700 "$home/.config/blueteeth"
if [[ -d $home/.config/blueteeth/secrets ]]; then
    check "secrets folder is 0700" mode_is 700 "$home/.config/blueteeth/secrets"
    for secret in "$home"/.config/blueteeth/secrets/*; do
        [[ -f $secret ]] && check "secret $(basename "$secret") is 0600" mode_is 600 "$secret"
    done
fi
check "service still running" kill -0 "$(cat "$home/service.pid")"
kill "$(cat "$home/service.pid")" 2>/dev/null
sleep 1
if ((fails)); then
    echo "---- service log (last 30 lines)"
    tail -n 30 "$home/service.log" | sed 's/^/      /'
fi

# --- Removal ------------------------------------------------------------------------
if [[ $kind == deb ]]; then
    check "package removes (purge)" env DEBIAN_FRONTEND=noninteractive apt-get purge -y blueteeth
else
    check "package removes" dnf -y remove blueteeth
fi
left=$(echo "$files" | while read -r path; do
    [[ -n $path && ( -f $path || -L $path ) ]] && echo "$path"
done)
check "no packaged file is left" test -z "$left"
[[ -n $left ]] && echo "$left" | sed 's/^/      left: /'
check "user service no longer enabled" test ! -e /etc/systemd/user/default.target.wants/blueteeth.service

echo "== $fails failed"
((fails == 0))
