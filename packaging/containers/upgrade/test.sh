#!/bin/bash
# Upgrading Blueteeth from its window (docs/releases.md, "Upgrading from the
# window"), for real: containers with systemd and polkit, an older package
# installed, and a newer one at an update address of the test's own, signed
# with a made-up release key.
#
#   main (Fedora, .rpm), desk (Debian, .deb) and attic (Fedora) are servers,
#   couch (Ubuntu, .deb) is a client.
#
#   1. On main and desk: releases that must not be installed aren't.
#   2. The root part refuses the same from a service that was broken into,
#      and nobody else may start it.
#   3. All in one cluster, attic switched off: "Check now and upgrade all
#      servers" on main upgrades desk, then couch, then main, and names attic.
#   4. attic, back, upgrades itself.
#
#   ENGINE=podman|docker test.sh DIR
#
# DIR holds this folder's files, and old/ and new/ with a
# .rpm and a .deb each (packaging/test-release.sh puts them there). Exits 1 if
# a check failed.
set -uo pipefail

dir=$(cd "$1" && pwd)
engine=${ENGINE:-podman}
net=blueteeth-upgrade
all=(main desk attic couch)
fails=0

pass() { echo "PASS  $*"; }
fail() { echo "FAIL  $*"; fails=$((fails + 1)); }
on() { local c=$1; shift; $engine exec "blueteeth-up-$c" "$@"; }
# As the service's own user, which is what a broken service would be.
as_service() { local c=$1; shift; $engine exec -u blueteeth "blueteeth-up-$c" "$@"; }
# api COMPUTER METHOD PATH [JSON]: sets $status and $body.
api() {
    local out
    out=$(on "$1" rapi "${@:2}" 2>&1)
    status=${out##*$'\n'}
    body=${out%$'\n'*}
}
state() { on "$1" bash -c 'rapi GET /api/v1/state | head -n -1 | jq -r "$0"' "$2" 2>/dev/null; }
state_has() { on "$1" bash -c 'rapi GET /api/v1/state | head -n -1 | jq -e "$0" >/dev/null' "$2" 2>/dev/null; }
wait_for() {
    local what=$1 end=$((SECONDS + $2))
    shift 2
    while ((SECONDS < end)); do
        if "$@"; then pass "$what"; return 0; fi
        sleep 1
    done
    fail "$what (not in time)"
    return 1
}
expect_ok() { if [[ $status == 200 ]]; then pass "$1"; else fail "$1 (HTTP $status: $body)"; fi; }
installed() {
    on "$1" bash -c 'if command -v rpm >/dev/null && rpm -q blueteeth >/dev/null 2>&1; then rpm -q --qf "%{VERSION}" blueteeth
        else dpkg-query -W -f "\${Version}" blueteeth | cut -d- -f1; fi' | sed 's/~/-/' # a dev build's, as Blueteeth says it
}
still_old() {
    local now
    now=$(installed "$1")
    if [[ $now == "$old" ]]; then pass "$1: still on $old"; else fail "$1: is on $now, not $old"; fi
}
is_new() { [[ $(installed "$1") == "$new" ]] && state_has "$1" ".service.version == \"$new\""; }
finished='.update.upgrade.one.state | IN("up_to_date", "done", "failed")'

cleanup() {
    if ((fails)); then
        for c in "${all[@]}"; do
            echo "---- $c: journal"
            on "$c" journalctl --no-pager -n 80 -u blueteeth.service -u blueteeth-upgrade.service 2>&1 | grep -v "can.t list USB" | sed 's/^/      /'
        done
    fi
    if [[ -z ${KEEP:-} ]]; then
        for c in "${all[@]}" updates; do $engine rm -f -t 2 "blueteeth-up-$c" >/dev/null 2>&1; done
        $engine network rm "$net" >/dev/null 2>&1
    fi
}
trap cleanup EXIT

rpm_old=$(basename "$dir"/old/*.rpm)
rpm_new=$(basename "$dir"/new/*.rpm)
deb_new=$(basename "$dir"/new/*.deb)
version_in() { sed -E 's/^blueteeth-([0-9.]+(-dev\.[0-9]+)?)-.*/\1/' <<<"$1"; }
old=$(version_in "$rpm_old")
new=$(version_in "$rpm_new")
echo "== from $old to $new"

# --- The CA, the made-up release keys and the releases ----------------------------
echo "== making keys and releases"
$engine build -q -t localhost/blueteeth-up-tools:test - >/dev/null <<'TOOLS' || { echo "FAIL  tools image"; exit 1; }
FROM registry.fedoraproject.org/fedora:latest
RUN dnf -y install --setopt=install_weak_deps=False openssl jq python3 cpio libusb1 && dnf clean all
TOOLS
$engine run --rm --security-opt label=disable -v "$dir:/t" localhost/blueteeth-up-tools:test bash -euc '
    cd /t
    old=$1 new=$2 rpm_new=$3 deb_new=$4
    openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 30 -subj "/CN=Blueteeth test CA" \
        -keyout ca.key -out ca.pem 2>/dev/null
    openssl req -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -subj "/CN=updates.test" -keyout web.key -out web.csr 2>/dev/null
    openssl x509 -req -in web.csr -CA ca.pem -CAkey ca.key -CAcreateserial -days 30 -out web.pem \
        -extfile <(echo "subjectAltName=DNS:updates.test") 2>/dev/null
    # The new program signs, as at a real release.
    rpm2cpio "new/$rpm_new" | (mkdir -p /x && cd /x && cpio -idm --quiet ./usr/bin/blueteeth-service)
    tool=/x/usr/bin/blueteeth-service
    mkdir -p /k/good /k/other
    HOME=/k/good $tool --make-signing-key /t/release-key.pub
    HOME=/k/other $tool --make-signing-key /k/other.pub
    release() { # NAME VERSION KEY RPM DEB
        mkdir -p "web/$1"
        cp "$4" "web/$1/blueteeth-$2-1.fc1.x86_64.rpm"
        cp "$5" "web/$1/blueteeth_$2-1_amd64.deb"
        jq -n --arg v "$2" "{version: \$v, notes_url: \"https://updates.test/notes\", service_sha256: (\"ab\" * 32), firmware_version: \"0.1.0\"}" \
            > "web/$1/release-manifest.json"
        HOME=/k/$3 $tool --sign-release-manifest "web/$1/release-manifest.json" "web/$1/blueteeth-$2-1.fc1.x86_64.rpm" "web/$1/blueteeth_$2-1_amd64.deb"
    }
    release good "$new" good "new/$rpm_new" "new/$deb_new"
    release otherkey "$new" other "new/$rpm_new" "new/$deb_new"
    release same "$old" good "new/$rpm_new" "new/$deb_new"
    release downgrade 0.0.1 good "new/$rpm_new" "new/$deb_new"
    # Signed as newer, but the package inside is another version.
    release mislabelled 99.0.0 good "new/$rpm_new" "new/$deb_new"
    # The signed size, other bytes.
    release wronghash "$new" good "new/$rpm_new" "new/$deb_new"
    for f in web/wronghash/*.rpm web/wronghash/*.deb; do printf X | dd of="$f" bs=1 seek=100000 conv=notrunc status=none; done
    # An installer swapped in the manifest after signing.
    release edited "$new" good "new/$rpm_new" "new/$deb_new"
    jq ".installers |= map_values(.sha256 = \"$(printf "00%.0s" {1..32})\")" web/edited/release-manifest.json > /tmp/m && cp /tmp/m web/edited/release-manifest.json
    # As v0.7.0: says a version exists, names no installers.
    release bare "$new" good "new/$rpm_new" "new/$deb_new"
    jq "del(.installers, .installers_signature)" web/bare/release-manifest.json > /tmp/m && cp /tmp/m web/bare/release-manifest.json
' _ "$old" "$new" "$rpm_new" "$deb_new" >"$dir/make.log" 2>&1 ||
    { echo "FAIL  making the releases"; tail -n 20 "$dir/make.log"; exit 1; }

# --- The computers ----------------------------------------------------------------
echo "== building the images and starting ${all[*]}"
$engine build -q -t localhost/blueteeth-up-rpm:test -f "$dir/Containerfile.rpm" "$dir" >/dev/null || { echo "FAIL  image rpm"; exit 1; }
for name in debian ubuntu; do
    base=docker.io/library/debian:stable
    [[ $name == ubuntu ]] && base=docker.io/library/ubuntu:24.04
    $engine build -q -t "localhost/blueteeth-up-$name:test" --build-arg BASE="$base" -f "$dir/Containerfile.deb" "$dir" >/dev/null ||
        { echo "FAIL  image $name"; exit 1; }
done
for c in "${all[@]}" updates; do $engine rm -f -t 2 "blueteeth-up-$c" >/dev/null 2>&1; done
$engine network rm "$net" >/dev/null 2>&1
$engine network create "$net" >/dev/null || { echo "FAIL  network"; exit 1; }
$engine run -d --name blueteeth-up-updates --network "$net" --network-alias updates.test --security-opt label=disable \
    -v "$dir:/t:ro" localhost/blueteeth-up-tools:test python3 -I /t/serve.py /t/web /t/web.pem /t/web.key >/dev/null ||
    { echo "FAIL  the update address"; exit 1; }
image() { case $1 in desk) echo debian ;; couch) echo ubuntu ;; *) echo rpm ;; esac; }
for c in "${all[@]}"; do
    # systemd needs the capability for the units' own sandboxes: without it
    # polkitd doesn't start, and ProtectSystem= is left out.
    options=(--security-opt label=disable --cap-add SYS_ADMIN)
    [[ $engine == podman ]] && options+=(--systemd=always)
    $engine run -d --name "blueteeth-up-$c" --hostname "$c" --network "$net" --network-alias "$c" "${options[@]}" \
        "localhost/blueteeth-up-$(image "$c"):test" >/dev/null || { echo "FAIL  starting $c"; exit 1; }
done
for c in "${all[@]}"; do
    wait_for "$c: the service runs under systemd" 90 state_has "$c" ".service.version == \"$old\""
    if on "$c" systemctl start polkit.service; then pass "$c: polkit runs"; else fail "$c: polkit doesn't run"; fi
    if as_service "$c" true && ! on "$c" bash -c 'nsenter -t "$(systemctl show -P MainPID blueteeth.service)" -m touch /usr/blueteeth-test' 2>/dev/null; then
        pass "$c: the service's sandbox is on"; else fail "$c: the service can write to /usr"; fi
    wait_for "$c: can upgrade itself" 10 state_has "$c" '.update.upgrade.why_not == null'
done

# --- 1. What must not be installed ---------------------------------------------------
update_from() { api "$1" PATCH /api/v1/settings "{\"advanced\": {\"update_url\": \"https://updates.test/$2/release-manifest.json\"}}"; }
# refused COMPUTER RELEASE STATE WORDS
refused() {
    local c=$1 release=$2 want=$3 words=$4 before said
    update_from "$c" "$release"
    before=$(state "$c" '.update.upgrade.one.id')
    api "$c" POST /api/v1/upgrade '{"url": "https://updates.test/good/release-manifest.json", "version": "99.9.9"}'
    expect_ok "$c, $release: asked"
    wait_for "$c, $release: ended" 120 state_has "$c" "(.update.upgrade.one.id != \"$before\") and ($finished)"
    said=$(state "$c" '.update.upgrade.one | .state + ": " + (.error // "")')
    if [[ $said == "$want"*"$words"* ]]; then pass "$c, $release: $said"; else fail "$c, $release: said \"$said\""; fi
    still_old "$c"
}
for c in main desk; do
    refused "$c" wronghash failed "isn't the file the release was signed with"
    refused "$c" edited failed "can't be trusted"
    refused "$c" otherkey failed "can't be trusted"
    refused "$c" bare failed "by hand"
    refused "$c" missing failed "nothing at that address (404)"
    refused "$c" same up_to_date ""
    refused "$c" downgrade up_to_date ""
    refused "$c" mislabelled failed "isn't Blueteeth 99.0.0"
done

# --- 2. A service that was broken into ------------------------------------------------
# plant COMPUTER RELEASE: what the service would leave, without its checks.
plant() {
    as_service "$1" bash -c '
        d=/var/lib/blueteeth/upgrade; rm -rf $d; mkdir -m 0700 $d; cd $d
        curl -fsS -o release-manifest.json "https://updates.test/$0/release-manifest.json"
        case $1 in main|attic) f=$(jq -r .installers.rpm_x86_64.file release-manifest.json) ;; *) f=$(jq -r .installers.deb_amd64.file release-manifest.json) ;; esac
        curl -fsS -o package "https://updates.test/$0/$f"' "$2" "$1"
}
# root_refuses COMPUTER WHAT WORDS
root_refuses() {
    local said
    if as_service "$1" systemctl start --no-ask-password blueteeth-upgrade.service >/dev/null 2>&1; then
        fail "$1, root part, $2: ran without an error"
    else
        said=$(on "$1" jq -r .error /run/blueteeth-upgrade/result.json)
        if [[ $said == *"$3"* ]]; then pass "$1, root part, $2: $said"; else fail "$1, root part, $2: said \"$said\""; fi
    fi
    still_old "$1"
}
for c in main desk; do
    plant "$c" wronghash && root_refuses "$c" "another file of the signed size" "isn't the file"
    plant "$c" edited && root_refuses "$c" "an edited manifest" "can't be trusted"
    plant "$c" otherkey && root_refuses "$c" "another key's signature" "can't be trusted"
    plant "$c" downgrade && root_refuses "$c" "an older version" "isn't newer"
    plant "$c" same && root_refuses "$c" "the same version" "isn't newer"
    plant "$c" mislabelled && root_refuses "$c" "a package of another version" "isn't Blueteeth 99.0.0"
    # The service's own key folder isn't believed.
    plant "$c" good
    as_service "$c" bash -c 'export HOME=/var/lib/blueteeth; cd $HOME/upgrade
        blueteeth-service --make-signing-key && blueteeth-service --sign-release-manifest release-manifest.json' >/dev/null 2>&1 ||
        fail "$c: can't sign with a key of its own"
    root_refuses "$c" "signed with the service's own key" "can't be trusted"
    # A link to a file only root can read tells nothing.
    as_service "$c" bash -c 'cd /var/lib/blueteeth/upgrade && ln -sf /etc/shadow release-manifest.json'
    root_refuses "$c" "a link to /etc/shadow" "Can't read release-manifest.json"
    if as_service "$c" systemctl stop --no-ask-password blueteeth-upgrade.service >/dev/null 2>&1; then
        fail "$c: the service may stop the unit"; else pass "$c: the service may only start the unit"; fi
    if as_service "$c" systemctl start --no-ask-password systemd-tmpfiles-clean.service >/dev/null 2>&1; then
        fail "$c: the service may start other units"; else pass "$c: the service may start no other unit"; fi
    if $engine exec -u nobody "blueteeth-up-$c" systemctl start --no-ask-password blueteeth-upgrade.service >/dev/null 2>&1; then
        fail "$c: another user may start the unit"; else pass "$c: another user may not start the unit"; fi
    if as_service "$c" blueteeth-service --install-upgrade >/dev/null 2>&1; then
        fail "$c: the root part runs as the service's user"; else pass "$c: the root part refuses to run without root"; fi
    if as_service "$c" ls /var/cache/blueteeth-upgrade >/dev/null 2>&1; then
        fail "$c: the service can look into root's folder"; else pass "$c: the service can't look into root's folder"; fi
    # A key anybody else can change isn't trusted either.
    plant "$c" good
    on "$c" chmod 0666 /etc/blueteeth/release-key.pub
    root_refuses "$c" "a key file others can write" "can't be trusted"
    on "$c" chmod 0644 /etc/blueteeth/release-key.pub
    as_service "$c" rm -rf /var/lib/blueteeth/upgrade
done

# --- 3. Every server and client -------------------------------------------------------
on couch runuser -u blueteeth -- env HOME=/var/lib/blueteeth blueteeth-service --set-role client >/dev/null
on couch systemctl restart blueteeth.service
wait_for "couch: is a client" 30 state_has couch '.service.role == "client"'
api main PATCH /api/v1/settings '{"network": {"wifi_nodes": true}, "general": {"check_updates": false}}'
expect_ok "main: listens for other computers"
declare -A ids=()
for c in "${all[@]}"; do ids[$c]=$(state "$c" .computers.this.id); done
address=$(on desk getent hosts main | head -n 1 | cut -d' ' -f1)
listens() { on desk bash -c "</dev/tcp/$address/47130" 2>/dev/null; }
wait_for "main: listening" 30 listens
for c in desk attic couch; do
    api main POST /api/v1/computers/join-code
    code=$(on main jq -rn "$body | .code")
    api "$c" POST /api/v1/computers "{\"code\": \"$code\", \"address\": \"$address\"}"
    expect_ok "$c: joined"
    wait_for "main: $c is there" 40 state_has main ".computers.cluster.members[] | select(.id == \"${ids[$c]}\" and .state == \"connected\")"
done
if state_has main ".computers.cluster.members[] | select(.id == \"${ids[couch]}\" and .role == \"client\")"; then
    pass "main: knows couch is a client"; else fail "main: doesn't know couch is a client"; fi
# The address is each server's own setting.
for c in main desk; do update_from "$c" good; expect_ok "$c: update address"; done
api main PATCH /api/v1/settings '{"general": {"theme": "light"}}'
# couch takes no changes in its own window; its settings file is changed as its owner would.
api couch POST /api/v1/upgrade '{}'
if [[ $status == 403 ]]; then pass "couch: a client's own window can't upgrade it"; else fail "couch: HTTP $status from its own window"; fi
on couch systemctl stop blueteeth.service
on couch bash -c 'f=/var/lib/blueteeth/.config/blueteeth/config.toml
    if grep -q "^update_url" $f; then sed -i "s|^update_url.*|update_url = \"https://updates.test/good/release-manifest.json\"|" $f
    elif grep -q "^\[settings.advanced\]" $f; then sed -i "s|^\[settings.advanced\]|&\nupdate_url = \"https://updates.test/good/release-manifest.json\"|" $f
    else printf "\n[settings.advanced]\nupdate_url = \"https://updates.test/good/release-manifest.json\"\n" >> $f; fi'
on couch systemctl start blueteeth.service
wait_for "main: couch is back" 60 state_has main ".computers.cluster.members[] | select(.id == \"${ids[couch]}\" and .state == \"connected\")"
$engine stop -t 5 blueteeth-up-attic >/dev/null
wait_for "main: attic is off" 60 state_has main ".computers.cluster.members[] | select(.id == \"${ids[attic]}\" and .state != \"connected\")"
sleep 8 # what attic last said is too old by now

api main POST /api/v1/upgrade/all '{}'
expect_ok "main: upgrading every server, with the daily check off"
wait_for "main: the round has ended, known after its own restart" 400 \
    state_has main ".service.version == \"$new\" and .update.upgrade.all.running == false"
round=$(state main '[.update.upgrade.all.servers[] | .name + "=" + .state] | join(" ")')
if [[ $round == "attic=skipped desk=done couch=done main=done" ]]; then pass "main: $round"; else
    fail "main: the round was \"$round\""; state main '.update.upgrade'; fi
why=$(state main '.update.upgrade.all.servers[0].why')
if [[ $why == *offline* ]]; then pass "main: attic was skipped: $why"; else fail "main: attic: \"$why\""; fi
for c in desk couch main; do
    if is_new "$c"; then pass "$c: on $new"; else fail "$c: package $(installed "$c"), service $(state "$c" .service.version)"; fi
done
ended() { on "$1" bash -c 'date -d "$(systemctl show -P ExecMainExitTimestamp blueteeth-upgrade.service)" +%s'; }
if (($(ended desk) <= $(ended couch) && $(ended couch) <= $(ended main))); then pass "one after the other: desk, couch, main"; else
    fail "the order was desk $(ended desk), couch $(ended couch), main $(ended main)"; fi
if state_has couch '.service.role == "client"'; then pass "couch: still a client"; else fail "couch: isn't a client any more"; fi
wait_for "main: desk and couch linked on the new version" 40 state_has main \
    "[.computers.cluster.members[] | select(.state == \"connected\" and .version == \"$new\")] | length == 2"
api main GET /api/v1/settings
if [[ $(on main jq -rn "$body | .general.theme") == light ]]; then pass "main: settings kept"; else fail "main: settings lost"; fi

# --- 4. The one that was off ------------------------------------------------------------
$engine start blueteeth-up-attic >/dev/null
wait_for "attic: back, on $old" 60 state_has attic ".service.version == \"$old\""
update_from attic good
# "missing" for main, so that only attic is upgraded now.
api attic POST /api/v1/upgrade '{}'
expect_ok "attic: upgrading itself"
wait_for "attic: on $new, and says so" 200 state_has attic ".service.version == \"$new\" and .update.upgrade.one.state == \"done\""
api attic POST /api/v1/upgrade '{}'
wait_for "attic: then up to date" 60 state_has attic '.update.upgrade.one.state == "up_to_date"'
if on attic systemctl is-enabled blueteeth.service >/dev/null; then pass "attic: the service still starts at boot"; else fail "attic: the service isn't enabled"; fi

echo "== failed: $fails"
((fails == 0))
