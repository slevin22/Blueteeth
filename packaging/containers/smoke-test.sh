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
for path in /usr/bin/blueteeth-service /usr/bin/blueteeth-setup /usr/bin/blueteeth-tray /usr/libexec/blueteeth/blueteeth-usbip \
    /usr/libexec/blueteeth/software-node/blueteeth-pc /usr/libexec/blueteeth/software-node/rtl8761bu_fw \
    /usr/libexec/blueteeth/software-node/rtl8761bu_config /usr/share/licenses/blueteeth/THIRD-PARTY-LICENSES-software-node.txt \
    /usr/lib/systemd/system/blueteeth.service /usr/lib/sysusers.d/blueteeth.conf /usr/lib/systemd/system/blueteeth-usbip@.service \
    /usr/share/polkit-1/rules.d/50-blueteeth-usbip.rules /usr/lib/modules-load.d/blueteeth.conf \
    /usr/lib/udev/rules.d/70-blueteeth.rules /usr/share/applications/blueteeth.desktop \
    /usr/libexec/blueteeth/blueteeth-wifi-quiet /usr/lib/systemd/system/blueteeth-wifi-quiet@.service \
    /usr/share/polkit-1/rules.d/50-blueteeth-wifi-quiet.rules \
    /usr/lib/systemd/system/blueteeth-upgrade.service /usr/share/polkit-1/rules.d/50-blueteeth-upgrade.rules /etc/xdg/autostart/blueteeth-tray.desktop /usr/share/icons/hicolor/scalable/apps/blueteeth.svg \
    /usr/share/licenses/blueteeth/LICENSE.txt /usr/share/licenses/blueteeth/LICENSE-EXCEPTION.txt /usr/share/licenses/blueteeth/THIRD-PARTY-LICENSES.txt; do
    check "installed: $path" test -s "$path"
done
check "programs are executable" test -x /usr/bin/blueteeth-service -a -x /usr/bin/blueteeth-setup -a -x /usr/bin/blueteeth-tray -a -x /usr/libexec/blueteeth/blueteeth-usbip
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
check "every library the programs need is there" bash -c '! ldd /usr/bin/blueteeth-service /usr/bin/blueteeth-setup /usr/bin/blueteeth-tray /usr/libexec/blueteeth/software-node/blueteeth-pc | grep "not found"'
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
check "system unit parses (systemd-analyze verify)" \
    systemd-analyze verify --man=no /usr/lib/systemd/system/blueteeth.service
mkdir -p /tmp/units
cp /usr/lib/systemd/system/blueteeth-usbip@.service '/tmp/units/blueteeth-usbip@3240-1-1.service'
check "attach unit parses (systemd-analyze verify, instance 3240-1-1)" \
    systemd-analyze verify --man=no '/tmp/units/blueteeth-usbip@3240-1-1.service'
cp /usr/lib/systemd/system/blueteeth-wifi-quiet@.service '/tmp/units/blueteeth-wifi-quiet@wlan0.service'
check "Wi-Fi quiet unit parses (systemd-analyze verify, instance wlan0)" \
    systemd-analyze verify --man=no '/tmp/units/blueteeth-wifi-quiet@wlan0.service'
check "upgrade unit parses (systemd-analyze verify)" \
    systemd-analyze verify --man=no /usr/lib/systemd/system/blueteeth-upgrade.service
check "upgrade polkit rule only names its unit, for the service's user" \
    bash -c 'f=/usr/share/polkit-1/rules.d/50-blueteeth-upgrade.rules; grep -q "=== \"blueteeth-upgrade.service\"" $f && grep -q "subject.user === \"blueteeth\"" $f'
check "Wi-Fi quiet helper refuses a bad interface name" bash -c '/usr/libexec/blueteeth/blueteeth-wifi-quiet "wlan0;id"; [ $? -eq 2 ]'
check "Wi-Fi quiet helper refuses one that isn't Wi-Fi" bash -c '/usr/libexec/blueteeth/blueteeth-wifi-quiet lo; [ $? -eq 2 ]'
check "Wi-Fi quiet polkit rule only names its unit" \
    grep -q '\^blueteeth-wifi-quiet@\[A-Za-z0-9\]' /usr/share/polkit-1/rules.d/50-blueteeth-wifi-quiet.rules
check "system service enabled (starts at boot)" \
    test -L /etc/systemd/system/multi-user.target.wants/blueteeth.service
check "no user service left enabled" test ! -e /etc/systemd/user/default.target.wants/blueteeth.service
check "the service's own user exists, in dialout" bash -c 'id blueteeth && id -nG blueteeth | grep -qw dialout'
check "the service's user can't sign in" bash -c 'getent passwd blueteeth | grep -Eq ":(/usr)?/s?bin/nologin$|:/bin/false$"'
check "polkit rule lets the service's user attach" grep -q 'subject.user === "blueteeth"' /usr/share/polkit-1/rules.d/50-blueteeth-usbip.rules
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

check "software node lists adapters (as JSON)" \
    bash -c '/usr/libexec/blueteeth/software-node/blueteeth-pc --list-json | tail -n 1 | grep -qx "{\"ok\":true}"'
check "software node refuses an adapter that isn't there (exit 3)" \
    bash -c '/usr/libexec/blueteeth/software-node/blueteeth-pc --adapter usb-none --data /tmp/none; [ $? -eq 3 ] && [ ! -e /tmp/none ]'

check "setup command says the service isn't running" \
    bash -c 'blueteeth-setup status 2>&1 | grep -q "isn.t running"'
check "setup command refuses one it doesn't know (exit 2)" bash -c 'blueteeth-setup nonsense 2>/dev/null; [ $? -eq 2 ]'

# --- The service, as the system unit runs it --------------------------------------------
# No systemd in these containers: run it as the unit does (User=, Environment=,
# StateDirectory=, RuntimeDirectory=).
state=/var/lib/blueteeth
shared=/run/blueteeth-window
install -d -m 0700 -o blueteeth -g blueteeth "$state"
install -d -m 0755 -o blueteeth -g blueteeth "$shared"
runuser -u blueteeth -- env HOME="$state" BLUETEETH_WINDOW_DIR="$shared" RUST_LOG=info \
    bash -c 'nohup blueteeth-service --no-attach >/tmp/service.log 2>&1 & echo $! >/tmp/service.pid'
for _ in $(seq 60); do
    curl -s -o /dev/null "http://127.0.0.1:$port/" && break
    sleep 0.5
done
check "service starts as the blueteeth user and serves the window on 127.0.0.1:$port" \
    curl -fsS -o /dev/null "http://127.0.0.1:$port/"
id "$user" >/dev/null 2>&1 || useradd -m "$user"
# Anyone signed in reads the token, as their tray does.
token=$(runuser -u "$user" -- cat "$shared/window-token" 2>/dev/null)
check "window token written where everyone signed in can read it" test -n "$token"
check "window port written beside it" runuser -u "$user" -- grep -qx "$port" "$shared/window-port"
check "token file is 0644" mode_is 644 "$shared/window-token"
check "API answers with the token" bash -c "curl -fsS -H 'X-Blueteeth-Token: $token' http://127.0.0.1:$port/api/v1/state | jq -e '.devices | type == \"array\"'"
check "API refuses without the token (401)" \
    bash -c "[ \"\$(curl -s -o /dev/null -w '%{http_code}' http://127.0.0.1:$port/api/v1/state)\" = 401 ]"
check "API refuses another site, token or not (403)" \
    bash -c "[ \"\$(curl -s -o /dev/null -w '%{http_code}' -H 'X-Blueteeth-Token: $token' -H 'Sec-Fetch-Site: cross-site' http://127.0.0.1:$port/api/v1/state)\" = 403 ]"
check "the window offers this computer's adapters as nodes" \
    bash -c "curl -fsS -H 'X-Blueteeth-Token: $token' http://127.0.0.1:$port/api/v1/adapters | jq -e '.supported and .system == \"Linux\"'"
check "a setting saves" api -X PATCH -H 'Content-Type: application/json' \
    -d '{"network": {"discovery": "manual"}}' "http://127.0.0.1:$port/api/v1/settings"
# Phone access from a terminal, as whoever is signed in (docs/headless.md).
setup() { runuser -u "$user" -- env -u BLUETEETH_WINDOW_DIR blueteeth-setup "$@"; }
# says TEXT ARG...: whether it says that, done or refused.
says() {
    local want=$1 said
    shift
    said=$(setup "$@" 2>&1)
    echo "$said"
    grep -qE "$want" <<<"$said"
}
check "setup command shows the server's status" says "^Phone access: off" status
check "no sign-in code before phone access is on" says "phone-access on" sign-in-code
check "setup command turns phone access on, with its address" says "https://.*:47801" phone-access on
check "the window answers over HTTPS" curl -ksS -o /dev/null "https://127.0.0.1:47801/"
check "setup command shows a sign-in code" says "^  [0-9]{6}$" sign-in-code
check "setup command turns phone access off" says "is off" phone-access off
check "a server on its own has to play its devices" says "on its own" play-devices off
check "settings file is 0600, the blueteeth user's" bash -c "[ \"\$(stat -c '%a %U' $state/.config/blueteeth/config.toml)\" = '600 blueteeth' ]"
check "settings folder is 0700" mode_is 700 "$state/.config/blueteeth"
check "the data folder is 0700" mode_is 700 "$state"
if [[ -d $state/.config/blueteeth/secrets ]]; then
    check "secrets folder is 0700" mode_is 700 "$state/.config/blueteeth/secrets"
    for secret in "$state"/.config/blueteeth/secrets/*; do
        [[ -f $secret ]] && check "secret $(basename "$secret") is 0600" mode_is 600 "$secret"
    done
fi
check "someone signed in can't read the service's settings" bash -c "! runuser -u $user -- cat $state/.config/blueteeth/config.toml"
check "attach helper accepts the service's own server" \
    bash -c '! /usr/libexec/blueteeth/blueteeth-usbip attach "3240-1-999999" 2>&1 | grep -q "isn.t the Blueteeth service"'
check "service still running" kill -0 "$(cat /tmp/service.pid)"
kill "$(cat /tmp/service.pid)" 2>/dev/null
sleep 1
runuser -u "$user" -- bash -c 'cd; nohup blueteeth-service --no-attach >/dev/null 2>&1 & echo $! >/tmp/own.pid'
for _ in $(seq 60); do
    grep -q " 0100007F:0CA8 [0-9A-F:]* 0A " /proc/net/tcp && break
    sleep 0.5
done
refused() {
    local said
    said=$(/usr/libexec/blueteeth/blueteeth-usbip attach 3240-1-1 2>&1)
    [[ $said == *"isn't the Blueteeth service"* ]]
}
check "attach helper refuses a user's own run of the service" refused
allowed() { ! BLUETEETH_USBIP_USERS="nobody $user" refused; }
check "attach helper accepts it once the administrator names the user" allowed
kill "$(cat /tmp/own.pid)" 2>/dev/null
if ((fails)); then
    echo "---- service log (last 30 lines)"
    tail -n 30 /tmp/service.log | sed 's/^/      /'
fi

# --- Upgrade ------------------------------------------------------------------------
enabled=/etc/systemd/system/multi-user.target.wants/blueteeth.service
systemctl disable blueteeth.service >/dev/null 2>&1
if [[ $kind == deb ]]; then
    check "package installs over itself" env DEBIAN_FRONTEND=noninteractive apt-get install -y --reinstall "$pkg"
else
    check "package installs over itself" rpm -U --replacepkgs --nosignature "$pkg"
fi
check "a service turned off stays off over an upgrade" test ! -e "$enabled"
if [[ $kind == deb ]]; then
    env DEBIAN_FRONTEND=noninteractive apt-get remove -y blueteeth >/dev/null 2>&1
    check "package installs again after its removal" env DEBIAN_FRONTEND=noninteractive apt-get install -y "$pkg"
    check "and enables the service again" test -L "$enabled"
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
check "system service no longer enabled" test ! -e /etc/systemd/system/multi-user.target.wants/blueteeth.service

echo "== $fails failed"
((fails == 0))
