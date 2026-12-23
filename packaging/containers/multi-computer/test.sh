#!/bin/bash
# Several Blueteeth computers on one network (docs/packaging.md, "Container
# tests"; docs/multi-computer.md), driven through their HTTP APIs:
#
#   1. desk and den join main's cluster with codes main shows (docs/clustering.md);
#   2. a fake node (blueteeth-fake-node) connects to main over the network link
#      with a DualShock 4;
#   3. the pad is routed to desk: it appears there (and not on den), and
#      desk's player light comes back to the fake node as an output report;
#   4. it moves to den;
#   5. removing den sends it back to main;
#   6. the pad leaving is seen on main.
#
#   ENGINE=podman|docker test.sh DIR
#
# DIR holds this folder's files plus blueteeth.rpm and blueteeth-fake-node
# (packaging/test-release.sh puts them there). Exits 1 if a check failed.
set -uo pipefail

dir=$(cd "$1" && pwd)
engine=${ENGINE:-podman}
pad=28:CD:C1:00:00:00
fails=0

if [[ $engine == podman ]] && command -v podman-compose >/dev/null; then
    compose=(podman-compose)
else
    compose=("$engine" compose)
fi
compose+=(-f "$dir/compose.yaml" -p blueteeth-mc)

pass() { echo "PASS  $*"; }
fail() { echo "FAIL  $*"; fails=$((fails + 1)); }

# api COMPUTER METHOD PATH [JSON]: sets $body and $status (HTTP, or 000
# when there was no answer). Not to be called in a subshell.
api() {
    local computer=$1
    shift
    local out problem
    problem=$(mktemp)
    # Kept apart: the engine may print warnings of its own.
    out=$($engine exec "blueteeth-mc-$computer" rapi "$@" 2>"$problem")
    status=${out##*$'\n'}
    body=${out%$'\n'*}
    if [[ ! $status =~ ^[0-9]{3}$ || $status == 000 ]]; then
        status=000
        body=$(<"$problem")
    fi
    rm -f "$problem"
}
# state_has COMPUTER JQ: whether the state matches the jq test.
state_has() {
    $engine exec "blueteeth-mc-$1" bash -c 'rapi GET /api/v1/state | head -n -1 | jq -e "$0" >/dev/null' "$2" 2>/dev/null
}
# wait_for WHAT SECONDS COMMAND...: passes once the command succeeds.
wait_for() {
    local what=$1 seconds=$2
    shift 2
    local end=$((SECONDS + seconds))
    while ((SECONDS < end)); do
        if "$@"; then
            pass "$what"
            return 0
        fi
        sleep 1
    done
    fail "$what (not within ${seconds} s)"
    return 1
}
expect_ok() {
    local what=$1
    if [[ $status == 200 ]]; then pass "$what"; else fail "$what (HTTP $status: $2)"; fi
}
# Connected here: every server lists every device, another's with held_by.
device_on() { state_has "$1" ".devices[] | select(.address == \"$pad\" and .connected and .held_by == null)"; }
device_not_on() { ! device_on "$1"; }
fake_log() { $engine exec blueteeth-mc-main cat /tmp/fake-node.log 2>/dev/null; }
# jq, from inside a container (the host may have none).
jqx() { $engine exec -i blueteeth-mc-main jq "$@"; }
den_listed() { state_has main ".computers.joined[] | select(.id == \"${ids[den]}\")"; }
den_not_listed() { ! den_listed; }

cleanup() {
    if ((fails)); then
        for computer in main desk den; do
            echo "---- $computer: service log (last 150 lines, USB listing left out)"
            $engine logs "blueteeth-mc-$computer" 2>&1 | grep -v "can.t list USB devices" | tail -n 150 | sed 's/^/      /'
        done
        echo "---- fake node"
        fake_log | tail -n 20 | sed 's/^/      /'
    fi
    "${compose[@]}" down -t 2 >/dev/null 2>&1
}

echo "== building the image and starting main, desk and den"
$engine build -q -t localhost/blueteeth-mc:test "$dir" >/dev/null || { echo "FAIL  image build"; exit 1; }
"${compose[@]}" down -t 2 >/dev/null 2>&1
"${compose[@]}" up -d >/dev/null 2>&1 || { echo "FAIL  compose up"; "${compose[@]}" up -d; exit 1; }
trap cleanup EXIT

for computer in main desk den; do
    wait_for "$computer: service answers" 60 state_has "$computer" '.devices'
done

# --- 1. Joining ------------------------------------------------------------------
api main PATCH /api/v1/settings '{"network": {"wifi_nodes": true}}'
expect_ok "main: Wi-Fi nodes on" "$body"
declare -A ids=() addresses=()
for computer in main desk den; do
    addresses[$computer]=$($engine inspect -f '{{range .NetworkSettings.Networks}}{{.IPAddress}} {{end}}' "blueteeth-mc-$computer" | cut -d' ' -f1)
    ids[$computer]=$($engine exec "blueteeth-mc-$computer" bash -c 'rapi GET /api/v1/state | head -n -1 | jq -r ".computers.this.id"')
done
# Clusters (docs/clustering.md): a server already in the cluster (main) shows
# a code, and the new server joins with it and main's address.
api main POST /api/v1/computers/join-code
shown=$(jqx -r '.address // empty' <<<"$body")
[[ -n $shown ]] && addresses[main]=$shown
[[ -n ${addresses[main]} ]] ||
    addresses[main]=$($engine exec blueteeth-mc-desk getent hosts main | cut -d' ' -f1)
echo "      main's address: ${addresses[main]:-none}"
# The setting is taken up within a few seconds, the time it takes a person to
# type the code on the other computer.
main_listens() { $engine exec blueteeth-mc-desk bash -c "</dev/tcp/${addresses[main]%:*}/47130" 2>/dev/null; }
wait_for "main: listening for other computers" 20 main_listens
for computer in desk den; do
    if [[ $computer == den ]]; then
        # A code with one character changed is refused first.
        api main POST /api/v1/computers/join-code
        code=$(jqx -r '.code' <<<"$body")
        last=${code: -1}
        [[ $last == A ]] && other=B || other=A
        api den POST /api/v1/computers "{\"code\": \"${code%?}$other\", \"address\": \"${addresses[main]}\"}"
        if [[ $status != 200 && $status != 000 ]]; then
            pass "a wrong code is refused (HTTP $status)"
        else
            fail "a wrong code wasn't refused (HTTP $status: $body)"
        fi
    fi
    api main POST /api/v1/computers/join-code
    answer=$body
    expect_ok "main: join code shown for $computer" "$answer"
    code=$(jqx -r '.code' <<<"$answer")
    # The address main shows beside the code, as a person would type it.
    shown=$(jqx -r '.address // empty' <<<"$answer")
    [[ -n $shown ]] && addresses[main]=$shown
    api "$computer" POST /api/v1/computers "{\"code\": \"$code\", \"address\": \"${addresses[main]}\"}"
    expect_ok "$computer: joined main's cluster with its code (${addresses[main]})" "$body"
    wait_for "main: link to $computer connected" 30 \
        state_has main ".computers.joined[] | select(.id == \"${ids[$computer]}\" and .state == \"connected\")"
    wait_for "$computer: link to main connected" 30 \
        state_has "$computer" ".computers.joined[] | select(.id == \"${ids[main]}\" and .state == \"connected\")"
done

# The setup command (docs/headless.md): den leaves, then joins again from a
# terminal, as a server without a desktop does.
setup() {
    local computer=$1
    shift
    $engine exec "blueteeth-mc-$computer" blueteeth-setup "$@" 2>&1
}
api den POST /api/v1/computers/leave
expect_ok "den: left the cluster" "$body"
wait_for "den: alone again" 20 state_has den '.computers.cluster.in_cluster == false'
wait_for "main: den gone" 30 den_not_listed
said=$(setup main add-server)
code=$(grep -oE '[A-Z0-9]{4}(-[A-Z0-9]{4}){4}' <<<"$said" | head -n 1)
if [[ -n $code ]]; then pass "main: setup command shows a join code"; else fail "main: no join code ($said)"; fi
if said=$(setup den join "$code" main); then
    pass "den: setup command joins by main's name"
else
    fail "den: setup command didn't join ($said)"
fi
wait_for "main: link to den connected again" 30 \
    state_has main ".computers.joined[] | select(.id == \"${ids[den]}\" and .state == \"connected\")"
if said=$(setup den join "$code" main); then
    fail "den: joined twice ($said)"
elif grep -q "in a cluster already" <<<"$said"; then
    pass "den: joining twice is refused, with the reason"
else
    fail "den: joining twice was refused without the reason ($said)"
fi
# Phone access on den only: main keeps its own value.
if said=$(setup den phone-access on) && grep -q 'https://' <<<"$said"; then
    pass "den: setup command turns phone access on"
else
    fail "den: phone access didn't start ($said)"
fi
sleep 5 # long enough for a shared setting to reach main
if state_has main '.lan.on == false'; then pass "main: its own phone access is untouched"; else fail "main: phone access changed too"; fi

# --- 2. The fake node --------------------------------------------------------------
$engine exec -d blueteeth-mc-main bash -c \
    'blueteeth-fake-node --seconds 600 --stop-file /tmp/stop-fake-node --press-file /tmp/press >/tmp/fake-node.log 2>&1'
wait_for "main: the fake node's pad connected" 30 device_on main

# --- 3. Routed to desk -----------------------------------------------------------------
api main PATCH "/api/v1/devices/$pad" "{\"computer\": \"${ids[desk]}\"}"
expect_ok "main: pad set to play on desk" "$body"
wait_for "desk: the pad appears" 30 device_on desk
wait_for "main: the pad plays on desk" 30 \
    state_has main ".devices[] | select(.address == \"$pad\" and .plays_on == \"${ids[desk]}\")"
if device_not_on den; then pass "den: the pad isn't there"; else fail "den: the pad is there too"; fi
# Player 3 on desk: its light bar goes green (bytes 8..10 of the DS4 output, 00 C0 00).
api desk PATCH "/api/v1/devices/$pad" '{"player": "3"}'
expect_ok "desk: pad pinned to player 3" "$body"
green() { fake_log | grep -q '^output dev=0 type=2 report=.\{16\}00c000'; }
wait_for "outputs come back: desk's player light reaches the node" 20 green

# "Steal device" (the tray's menu): asked on the computer that wants it.
offers() { $engine exec "blueteeth-mc-$1" bash -c 'rapi GET /api/v1/status | head -n -1 | jq -e "$0" >/dev/null' "$2" 2>/dev/null; }
wait_for "den: the pad can be stolen from desk" 30 \
    offers den ".devices[] | select(.address == \"$pad\" and .plays_on == \"desk-pc\" and .can_steal)"
api den POST "/api/v1/devices/$pad/play-here"
expect_ok "den: pad stolen" "$body"
wait_for "den: the stolen pad appears" 30 device_on den
wait_for "desk: the stolen pad is gone" 30 device_not_on desk
wait_for "main: the pad plays on den" 30 \
    state_has main ".devices[] | select(.address == \"$pad\" and .plays_on == \"${ids[den]}\")"
api den POST "/api/v1/devices/$pad/play-here"
if [[ $status == 409 ]]; then pass "den: stealing it twice is refused"; else fail "den: stealing it twice (HTTP $status: $body)"; fi
api main POST "/api/v1/devices/$pad/play-here"
expect_ok "main: pad stolen back by the server whose node holds it" "$body"
wait_for "den: the pad is gone again" 30 device_not_on den

# Quick switching (docs/quick-switching.md): set up on desk; L1 and R1 on the
# pad move it from main to den, and back with the next press.
press() { $engine exec blueteeth-mc-main touch /tmp/press; }
let_go() { $engine exec blueteeth-mc-main rm -f /tmp/press; sleep 2; }
api desk POST /api/v1/quick-switches "{\"name\": \"Pad\", \"device\": \"$pad\", \"devices\": [\"$pad\"],
    \"buttons\": [\"pad:LB\", \"pad:RB\"], \"computers\": [\"${ids[main]}\", \"${ids[den]}\"]}"
expect_ok "desk: quick switch added" "$body"
quick=$(jqx -r '.id' <<<"$body")
wait_for "main: has the quick switch" 30 state_has main ".quick_switches[] | select(.id == \"$quick\")"
let_go
press
wait_for "den: the pad's buttons brought it" 30 device_on den
sleep 3
if device_on den; then pass "den: still held, the pad stays"; else fail "den: held buttons sent the pad on"; fi
let_go
press
wait_for "main: the next press brought the pad back" 30 device_on main
let_go
api desk DELETE "/api/v1/quick-switches/$quick"
expect_ok "desk: quick switch removed" "$body"
wait_for "main: the quick switch is gone" 30 state_has main '.quick_switches == []'

# --- 4. Moved to den -------------------------------------------------------------------
api main PATCH "/api/v1/devices/$pad" "{\"computer\": \"${ids[den]}\"}"
expect_ok "main: pad set to play on den" "$body"
wait_for "den: the pad appears" 30 device_on den
wait_for "desk: the pad is gone" 30 device_not_on desk

# --- 5. Removing den ---------------------------------------------------------------------
api main DELETE "/api/v1/computers/${ids[den]}"
expect_ok "main: den removed" "$body"
wait_for "main: den no longer listed" 10 \
    den_not_listed
wait_for "main: the pad plays here again" 30 \
    state_has main ".devices[] | select(.address == \"$pad\" and .connected and .plays_on == null)"
wait_for "den: the pad is gone" 60 device_not_on den

# --- 6. The pad leaves -------------------------------------------------------------------
$engine exec blueteeth-mc-main touch /tmp/stop-fake-node
wait_for "main: the pad disconnected" 60 device_not_on main

echo "== $fails failed"
((fails == 0))
