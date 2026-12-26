#!/bin/bash
# Installs a Blueteeth package in a clean container and checks what would leave
# a computer without a working or safe Blueteeth (packaging/test-release.sh):
# it installs, it starts and answers, it starts at boot, strangers get nothing,
# and it installs over an older one.
#
#   smoke-test.sh /pkg/blueteeth_<version>-1_amd64.deb | /pkg/blueteeth-<version>-1.fcNN.x86_64.rpm
#
# Prints PASS/FAIL per check; exits 1 if any failed.
set -uo pipefail

pkg=$1
fails=0
port=47800
state=/var/lib/blueteeth
shared=/run/blueteeth-window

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

case $pkg in
*.deb) kind=deb ;;
*.rpm) kind=rpm ;;
*) echo "usage: smoke-test.sh PACKAGE.deb|PACKAGE.rpm" >&2; exit 2 ;;
esac
echo "== $(. /etc/os-release && echo "$PRETTY_NAME"): $(basename "$pkg")"

# --- It installs, with everything it needs -----------------------------------------
if [[ $kind == deb ]]; then
    export DEBIAN_FRONTEND=noninteractive
    apt-get update -qq >/dev/null
    check "package installs (with its dependencies)" apt-get install -y --no-install-recommends "$pkg"
    files=$(dpkg -L blueteeth 2>/dev/null)
else
    check "package installs (with its dependencies)" dnf -y install --setopt=install_weak_deps=False "$pkg"
    files=$(rpm -ql blueteeth 2>/dev/null)
fi
if [[ -z $files ]]; then
    echo "the package isn't installed; stopping"
    exit 1
fi
check "every library the programs need is there" bash -c '! ldd /usr/bin/blueteeth-service /usr/bin/blueteeth-setup /usr/bin/blueteeth-tray /usr/libexec/blueteeth/software-node/blueteeth-pc | grep "not found"'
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

# --- systemd would run it (none in these containers) ---------------------------------
check "the units parse" systemd-analyze verify --man=no \
    /usr/lib/systemd/system/blueteeth.service /usr/lib/systemd/system/blueteeth-upgrade.service
enabled=/etc/systemd/system/multi-user.target.wants/blueteeth.service
check "the service starts at boot" test -L "$enabled"

# --- The programs run ------------------------------------------------------------------
check "the software node runs" \
    bash -c '/usr/libexec/blueteeth/software-node/blueteeth-pc --list-json | tail -n 1 | grep -qx "{\"ok\":true}"'
check "the tray runs" bash -c '/usr/bin/blueteeth-tray --no-such-option 2>&1 | grep -q "usage: blueteeth-tray"'
# As the unit runs it (User=, Environment=, StateDirectory=, RuntimeDirectory=).
install -d -m 0700 -o blueteeth -g blueteeth "$state"
install -d -m 0755 -o blueteeth -g blueteeth "$shared"
runuser -u blueteeth -- env HOME="$state" BLUETEETH_WINDOW_DIR="$shared" RUST_LOG=info \
    bash -c 'nohup blueteeth-service --no-attach >/tmp/service.log 2>&1 & echo $! >/tmp/service.pid'
for _ in $(seq 60); do
    curl -s -o /dev/null "http://127.0.0.1:$port/" && break
    sleep 0.5
done
# The administrators' (root reads it), and the one everyone may read.
token=$(cat "$state/admin-token" 2>/dev/null)
everyone=$(cat "$shared/window-token" 2>/dev/null)
api=http://127.0.0.1:$port/api/v1
check "the service starts as its own user and answers" \
    bash -c "curl -fsS -H 'X-Blueteeth-Token: $token' $api/state | jq -e '.devices | type == \"array\"'"
check "a setting saves" curl -fsS -X PATCH -H "X-Blueteeth-Token: $token" -H 'Content-Type: application/json' \
    -d '{"network": {"discovery": "manual"}}' "$api/settings"

# --- Strangers get nothing -------------------------------------------------------------
check "nothing without the token (401)" \
    bash -c "[ \"\$(curl -s -o /dev/null -w '%{http_code}' $api/state)\" = 401 ]"
check "other users can't read the administrators' token" \
    bash -c "[ -s $state/admin-token ] && ! runuser -u nobody -- cat $state/admin-token"
limited() { # USER METHOD PATH WANTED_STATUS
    bash -c "[ \"\$(runuser -u $1 -- curl -s -o /dev/null -w '%{http_code}' -X $2 -H 'X-Blueteeth-Token: $everyone' $api$3)\" = $4 ]"
}
check "another account gets a limited window" limited nobody GET /state 200
check "without the log" limited nobody GET /log 403
check "and can't change settings" limited nobody PATCH /settings 403
admins=sudo
getent group wheel >/dev/null && admins=wheel
useradd -M -G "$admins" blueteeth-test-admin
check "an administrator's account has full control" limited blueteeth-test-admin GET /log 200
userdel blueteeth-test-admin
check "blueteeth-setup finds the administrators' token" bash -c "blueteeth-setup window | grep -q '#t='"
check "other users can't read its settings and keys" \
    bash -c "[ -s $state/.config/blueteeth/config.toml ] && ! runuser -u nobody -- cat $state/.config/blueteeth/config.toml"
kill "$(cat /tmp/service.pid)" 2>/dev/null
if ((fails)); then
    echo "---- service log (last 30 lines)"
    tail -n 30 /tmp/service.log | sed 's/^/      /'
fi

# --- An upgrade --------------------------------------------------------------------------
if [[ $kind == deb ]]; then
    check "package installs over itself" apt-get install -y --reinstall "$pkg"
else
    check "package installs over itself" rpm -U --replacepkgs --nosignature "$pkg"
fi
check "and still starts at boot" test -L "$enabled"

echo "== $fails failed"
((fails == 0))
