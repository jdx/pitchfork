#!/usr/bin/env bash
# Install the machine's budget service for real and have two accounts compete
# for it. Creates accounts and a system service and removes them again, so it
# runs only where that is wanted: CI, or a throwaway container.
#
#   PITCHFORK_TEST_INSTALL=1 test/budget-install.sh [directory with pitchfork]
#
# The directory is where cargo puts what it builds. It also needs the example of
# the client library: cargo build --package pitchfork-client --example reserve
set -euo pipefail

if [[ "${CI:-}" != true && "${PITCHFORK_TEST_INSTALL:-}" != 1 ]]; then
  echo "This changes the machine it runs on: set PITCHFORK_TEST_INSTALL=1 to run it." >&2
  exit 2
fi

SUDO=$([[ "$(id -u)" == 0 ]] || echo sudo)
A=pftesta
B=pftestb
WORK="$(mktemp -d /tmp/pf-install-XXXXXX)"
chmod 755 "$WORK"
PF="$WORK/pitchfork"
BUILT="${1:-target/debug}"
cp "$BUILT/pitchfork" "$PF"
cp "$BUILT/examples/reserve" "$WORK/reserve"
chmod 755 "$PF" "$WORK/reserve"
[[ "$(uname -s)" == Darwin ]] && MAC=1 || MAC=
RUN_DIR=$([[ -n "$MAC" ]] && echo /var/run/pitchfork || echo /run/pitchfork)

ok() { echo "ok - $*"; }
fail() {
  echo "not ok - $*" >&2
  $SUDO "$PF" resources >&2 || true
  if [[ -n "$MAC" ]]; then
    $SUDO tail -20 /var/log/pitchfork-budget.log >&2 || true
  else
    $SUDO journalctl -u pitchfork-budget --no-pager -n 30 >&2 || true
  fi
  exit 1
}

# Run as another account, in its home.
as() {
  local who=$1
  shift
  (cd / && $SUDO su "$who" -c "cd; export PATH='$WORK':\$PATH; $*")
}

add_account() {
  if [[ -n "$MAC" ]]; then
    $SUDO sysadminctl -addUser "$1" -password "$(uuidgen)" -home "/Users/$1" >/dev/null 2>&1
    $SUDO createhomedir -c -u "$1" >/dev/null 2>&1 || true
  else
    $SUDO useradd --create-home --shell /bin/bash "$1"
  fi
}

cleanup() {
  for who in $A $B; do
    $SUDO pkill -9 -u "$who" 2>/dev/null || true
  done
  $SUDO "$PF" budget disable >/dev/null 2>&1 || true
  for who in $A $B; do
    if [[ -n "$MAC" ]]; then
      $SUDO sysadminctl -deleteUser "$who" >/dev/null 2>&1 || true
    else
      $SUDO userdel -r "$who" >/dev/null 2>&1 || true
    fi
  done
  $SUDO rm -rf "$WORK"
}

for who in $A $B; do
  if id "$who" >/dev/null 2>&1; then
    echo "there is an account $who already" >&2
    exit 2
  fi
done
if [[ -e /etc/pitchfork/budget.toml ]]; then
  echo "a budget service is installed here already" >&2
  exit 2
fi
trap cleanup EXIT

# A field of what root sees of the budget.
seen() {
  $SUDO "$PF" resources --json 2>/dev/null | python3 -c "
import json, sys
m = json.load(sys.stdin).get('machine') or dict(used={'cpu': None}, granted=[], waiting=[])
print($1)"
}

wait_for() {
  local what=$1 expected=$2
  for _ in $(seq 1 60); do
    [[ "$(seen "$what")" == "$expected" ]] && return 0
    sleep 0.25
  done
  fail "expected $what to be $expected, and it is $(seen "$what")"
}
HOLDING="[e['account'] + ':' + e['label'] for e in m['granted']]"
WAITING="[e['account'] + ':' + e['label'] for e in m['waiting']]"

# The service, spoken to directly.
cat >"$WORK/raw.py" <<'PY'
import json, os, socket, sys
s = socket.socket(socket.AF_UNIX)
s.settimeout(10)
s.connect(sys.argv[1])
f = s.makefile("rw")
def ask(**request):
    f.write(json.dumps({"id": 1, **request}) + "\n")
    f.flush()
    while True:
        answer = json.loads(f.readline())
        if "event" not in answer:
            return answer
assert "ok" in ask(op="hello", protocol=1, pid=os.getpid())
answer = ask(**json.loads(sys.argv[2]))
print(answer["error"]["code"] if "error" in answer else json.dumps(answer["ok"]))
PY
raw() { as "$1" "python3 $WORK/raw.py $RUN_DIR/budget.sock '$2'"; }

add_account $A
add_account $B
# As after an attempt that failed halfway through making the account.
[[ -z "$MAC" ]] || $SUDO dscl . -create /Groups/_pitchfork PrimaryGroupID 477

if "$PF" budget enable --cpu 4 >/dev/null 2>&1 && [[ -n "$SUDO" ]]; then
  fail "enable worked without root"
fi
$SUDO "$PF" budget enable --cpu 4 --account-share 100
ok "installs and answers"

pid=$($SUDO pgrep -f 'budget serve$' | head -1)
[[ "$(ps -o user= -p "$pid" | tr -d ' ')" == _pitchfork* ]] || fail "it runs as $(ps -o user= -p "$pid")"
if raw $A '{"op": "release", "lease": "x"}' >/dev/null && as $A "touch $RUN_DIR/mine" 2>/dev/null; then
  fail "an account can write to $RUN_DIR"
fi
ok "runs as an account of its own"

as $A "pitchfork exec --name first --cpu 3 -- sleep 300" >"$WORK/a.out" 2>&1 &
wait_for "$HOLDING" "['$A:first']"
as $B "pitchfork exec --name second --cpu 3 -- echo second ran" >"$WORK/b.out" 2>&1 &
second=$!
wait_for "$WAITING" "['$B:second']"
grep -q "waiting for 3 cores of this machine's shared budget" "$WORK/b.out" || fail "it does not say what it waits for"
ok "one account waits for another"

others=$(as $B "pitchfork resources")
if grep -q first <<<"$others"; then
  fail "$B sees what $A runs"
fi
grep -q "^  $A  *3 cpu" <<<"$others" || fail "$B does not see that $A holds 3 cores"
lease=$(seen "m['granted'][0]['lease']")
holder=$(seen "m['granted'][0]['pid']")
[[ "$(raw $B '{"op": "release", "lease": "'"$lease"'"}')" == '{"released": false}' ]] || fail "$B released a share of $A"
[[ "$(raw $B '{"op": "claim", "lease": "'"$lease"'"}')" == lease_lost ]] || fail "$B claimed a share of $A"
for other in "$holder" 1; do
  [[ "$(raw $B '{"op": "reserve", "label": "x", "cpu": 1, "pid": '"$other"'}')" == invalid_holder ]] ||
    fail "$B reserved for process $other"
done
wait_for "$HOLDING" "['$A:first']"
ok "an account cannot see into or change another's share"

$SUDO kill -9 "$pid"
wait_for "$HOLDING" "['$A:first']"
wait_for "$WAITING" "['$B:second']"
[[ "$($SUDO pgrep -f 'budget serve$' | head -1)" != "$pid" ]] || fail "it was not killed"
[[ "$(seen "m['granted'][0]['lease']")" == "$lease" ]] || fail "the share is not the same one"
ok "killed, it is started again and knows who holds what"

$SUDO "$PF" budget enable --cpu 2
wait_for "$HOLDING" "['$A:first']"
[[ "$(seen "m['budget']['cpu'], m['used']['cpu']")" == "2.0 3.0" ]] || fail "wrong budget"
ok "a smaller budget leaves shares alone"

$SUDO kill -9 "$holder"
for _ in $(seq 1 40); do
  kill -0 "$second" 2>/dev/null || break
  sleep 0.25
done
wait "$second" || fail "the second command failed"
grep -q "^second ran" "$WORK/b.out" || fail "the second command did not run"
wait_for "$HOLDING" "[]"
ok "a killed holder's share goes to the next"

# A program that uses the client library, against pitchfork in another account.
as $A "reserve 2 0 sleep 300" >"$WORK/e.out" 2>&1 &
wait_for "$HOLDING" "['$A:sleep']"
as $B "pitchfork exec --name third --cpu 1 -- echo third ran" >"$WORK/f.out" 2>&1 &
third=$!
wait_for "$WAITING" "['$B:third']"
as $B "reserve 100 0 echo fourth ran" >"$WORK/g.out" 2>&1 &
fourth=$!
wait_for "$WAITING" "['$B:third', '$B:echo']"
$SUDO pkill -9 -u "$A" -x reserve
wait "$third" || fail "the third command failed"
wait "$fourth" || fail "the program with the library failed"
grep -q "^third ran" "$WORK/f.out" || fail "the third command did not run"
grep -q "^waiting: 1 ahead" "$WORK/g.out" || fail "the library does not say that it waits: $(cat "$WORK/g.out")"
grep -q "^reserved 2 cores" "$WORK/g.out" || fail "more than the budget was not reduced: $(cat "$WORK/g.out")"
grep -q "^fourth ran" "$WORK/g.out" || fail "the program with the library did not run"
wait_for "$HOLDING" "[]"
ok "programs with the client library take part"

group=$(id -gn "$A")
if [[ "$group" != "$(id -gn "$B")" ]]; then
  $SUDO "$PF" budget enable --group "$group"
  [[ "$(raw $A '{"op": "release", "lease": "x"}')" == '{"released": false}' ]] || fail "a member cannot connect"
  if raw $B '{"op": "release", "lease": "x"}' >/dev/null 2>&1; then
    fail "an account outside the group can connect"
  fi
  if as $B "reserve 1 0 true" >"$WORK/h.out" 2>&1 || ! grep -q NotPermitted "$WORK/h.out"; then
    fail "the library does not say that it may not connect: $(cat "$WORK/h.out")"
  fi
  as $B "pitchfork exec --cpu 1 -- echo ran" >"$WORK/c.out" 2>&1
  grep -q "^ran" "$WORK/c.out" || fail "an account outside the group cannot work"
  ok "a group limits who takes part"
fi

for who in $A $B; do
  as "$who" "pitchfork supervisor stop" >/dev/null 2>&1 || true
done
$SUDO "$PF" budget disable
[[ ! -e /etc/pitchfork/budget.toml && ! -e "$RUN_DIR" ]] || fail "disable left files behind"
as $A "reserve 1 0 true" >"$WORK/i.out" 2>&1 || fail "the program with the library failed without a budget"
grep -q "no shared budget here" "$WORK/i.out" || fail "the library finds a budget that is gone: $(cat "$WORK/i.out")"
as $A "pitchfork exec --cpu 1 -- echo ran" >"$WORK/d.out" 2>&1
[[ "$(grep -v '^pitchfork Starting\|^$' "$WORK/d.out" | tail -1)" == ran ]] || fail "work does not go on"
if grep -q "shared budget" "$WORK/d.out"; then
  fail "it still speaks of a shared budget"
fi
as $A "pitchfork supervisor stop" >/dev/null 2>&1 || true
ok "removed without a trace"
