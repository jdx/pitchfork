#!/usr/bin/env bats

# The budget all accounts on a machine share (`pitchfork budget`), with the
# service in a directory of its own and run by the account of the tests.

setup() {
  case "$(uname -s)" in
    Linux | Darwin) ;;
    *) skip "the shared budget is not supported on this platform" ;;
  esac
  load test_helper/common_setup
  _common_setup
  # The supervisor started by the setup does not know the service's directory.
  pitchfork supervisor stop >/dev/null 2>&1 || true
  PITCHFORK_BUDGET_DIR="$(mktemp -d /tmp/pf-budget-XXXXXX)"
  export PITCHFORK_BUDGET_DIR
  BG_PIDS=()
  printf 'cpu = 4\naccount_share = 100\n' >"$PITCHFORK_BUDGET_DIR/budget.toml"
  start_service
}

teardown() {
  [[ -n "${PITCHFORK_BUDGET_DIR:-}" ]] || return 0
  touch "$TEST_TEMP_DIR/release"
  stop_service
  for pid in "${BG_PIDS[@]}"; do
    wait "$pid" 2>/dev/null || true
  done
  rm -rf "$PITCHFORK_BUDGET_DIR"
  _common_teardown
}

start_service() {
  pitchfork budget serve 2>>"$TEST_TEMP_DIR/service.log" 3>&- &
  SERVICE_PID=$!
  for _ in $(seq 1 100); do
    if pitchfork resources 2>/dev/null | grep -q "^Machine budget, shared"; then
      return 0
    fi
    sleep 0.1
  done
  cat "$TEST_TEMP_DIR/service.log" >&2
  return 1
}

stop_service() {
  if [[ -n "${SERVICE_PID:-}" ]]; then
    kill -9 "$SERVICE_PID" 2>/dev/null || true
    wait "$SERVICE_PID" 2>/dev/null || true
    SERVICE_PID=""
  fi
}

get_supervisor_pid() {
  grep -A 10 '\[daemons\."global/pitchfork"\]' "$PITCHFORK_STATE_DIR/state.toml" 2>/dev/null |
    grep -E '^pid = ' |
    head -1 |
    sed -E 's/.*= //'
}

bg() {
  "$@" 3>&- &
  BG_PID=$!
  BG_PIDS+=("$BG_PID")
}

# What `pitchfork resources` says about the machine's budget.
machine() {
  pitchfork resources --json | python3 -c "
import json, sys
m = json.load(sys.stdin)['machine']
print(m['used']['cpu'], 'held by', sorted(e['label'] for e in m['granted']), 'waiting', [e['label'] for e in m['waiting']])"
}

wait_for_machine() {
  for _ in $(seq 1 75); do
    if [[ "$(machine)" == *"$1"* ]]; then
      return 0
    fi
    sleep 0.2
  done
  echo "the machine's budget never showed: $1" >&2
  machine >&2
  return 1
}

held() {
  echo "i=0; while [ ! -e '$TEST_TEMP_DIR/release' ] && [ \$i -lt 600 ]; do sleep 0.1; i=\$((i+1)); done"
}

# Another account, as far as the service's budget is concerned: a supervisor
# of its own, with none of the reservations of the first.
other_supervisor() {
  mkdir -p "$PITCHFORK_STATE_DIR/other"
  PITCHFORK_STATE_DIR="$PITCHFORK_STATE_DIR/other" "$@"
}

@test "commands of separate supervisors wait for each other" {
  bg pitchfork exec --name first --cpu 4 -- sh -c "$(held)"
  wait_for_machine "held by ['first']"

  bg other_supervisor pitchfork exec --name second --cpu 3 -- echo ran >"$TEST_TEMP_DIR/second.out" 2>&1
  second=$BG_PID
  wait_for_machine "waiting ['second']"
  run cat "$TEST_TEMP_DIR/second.out"
  assert_output --partial "waiting for 3 cores of this machine's shared budget (next in line)"
  refute_line "ran"

  touch "$TEST_TEMP_DIR/release"
  wait "$second"
  run cat "$TEST_TEMP_DIR/second.out"
  assert_line "ran"
  wait_for_machine "0.0 held by []"
  other_supervisor pitchfork supervisor stop
}

@test "a command keeps its share when exec is killed" {
  bg pitchfork exec --name killed --cpu 4 -- sh -c "$(held)"
  wait_for_machine "held by ['killed']"
  # Until the share is the command's rather than exec's.
  sleep 0.5
  kill -9 "$BG_PID"
  sleep 1.5
  run machine
  assert_output --partial "4.0 held by ['killed']"

  touch "$TEST_TEMP_DIR/release"
  wait_for_machine "0.0 held by []"
}

@test "exec says when it gets less than it asked for" {
  run pitchfork exec --cpu 16 -- echo ran
  assert_success
  assert_line "ran"
  assert_line --partial "reserved 4 cores of this machine's shared budget, the most one account may hold"
}

@test "Ctrl+C while waiting for the machine's budget withdraws the request" {
  bg pitchfork exec --name first --cpu 4 -- sh -c "$(held)"
  wait_for_machine "held by ['first']"
  bg pitchfork exec --name second --cpu 4 -- touch "$TEST_TEMP_DIR/second-ran"
  second=$BG_PID
  wait_for_machine "waiting ['second']"
  kill -INT "$second"
  code=0
  wait "$second" || code=$?
  assert_equal "$code" 130
  wait_for_machine "waiting []"
  assert_not_exists "$TEST_TEMP_DIR/second-ran"
}

@test "work goes on without the service, and shares survive its restart" {
  bg pitchfork exec --name first --cpu 3 -- sh -c "$(held)"
  wait_for_machine "held by ['first']"
  stop_service

  run pitchfork exec --cpu 1 -- echo ran
  assert_success
  assert_line "ran"
  assert_line --partial "shared budget is not running; using only this account's budget"
  run pitchfork resources
  assert_line --partial "Machine budget: the machine's shared budget is not running"

  start_service
  run machine
  assert_line "3.0 held by ['first'] waiting []"
}

@test "a service that hangs holds up a command for five seconds only" {
  kill -STOP "$SERVICE_PID"
  start=$SECONDS
  run pitchfork exec --cpu 1 -- echo ran
  took=$((SECONDS - start))
  kill -CONT "$SERVICE_PID"
  assert_success
  assert_line "ran"
  assert_output --partial "using only this account's budget"
  # Releasing what may have been reserved is not waited for.
  ((took >= 4 && took <= 8)) || fail "took $took seconds"
  wait_for_machine "0.0 held by [] waiting []"
}

@test "a command in line goes ahead when the service hangs" {
  bg pitchfork exec --name first --cpu 4 -- sh -c "$(held)"
  wait_for_machine "held by ['first']"
  bg pitchfork exec --name second --cpu 4 -- echo ran >"$TEST_TEMP_DIR/second.out" 2>&1
  second=$BG_PID
  wait_for_machine "waiting ['second']"
  # A service that is fine has nothing to say for long, and that is no reason.
  sleep 6
  run cat "$TEST_TEMP_DIR/second.out"
  refute_line "ran"

  kill -STOP "$SERVICE_PID"
  start=$SECONDS
  wait "$second"
  took=$((SECONDS - start))
  kill -CONT "$SERVICE_PID"
  ((took >= 2 && took <= 8)) || fail "took $took seconds"
  run cat "$TEST_TEMP_DIR/second.out"
  assert_line "ran"
  assert_output --partial "using only this account's budget"
  # It is not in line any more, nor given a share later.
  wait_for_machine "held by ['first'] waiting []"
}

@test "a waiting command stays in line when the service restarts" {
  bg pitchfork exec --name first --cpu 4 -- sh -c "$(held)"
  wait_for_machine "held by ['first']"
  bg pitchfork exec --name second --cpu 4 -- touch "$TEST_TEMP_DIR/second-ran"
  second=$BG_PID
  wait_for_machine "waiting ['second']"
  stop_service
  start_service
  wait_for_machine "held by ['first'] waiting ['second']"
  assert_not_exists "$TEST_TEMP_DIR/second-ran"
  touch "$TEST_TEMP_DIR/release"
  wait "$second"
  assert_exists "$TEST_TEMP_DIR/second-ran"
}

@test "a daemon waits for the machine's budget and can be stopped meanwhile" {
  create_pitchfork_toml <<EOF2
namespace = "app"

[daemons.heavy]
run = "sleep 60"
resources = { cpu = 2 }
EOF2
  bg other_supervisor pitchfork exec --name first --cpu 4 -- sh -c "$(held)"
  wait_for_machine "held by ['first']"

  bg pitchfork start heavy
  start=$BG_PID
  wait_for_machine "waiting ['app/heavy']"
  run pitchfork stop heavy
  assert_success
  code=0
  wait "$start" || code=$?
  assert_not_equal "$code" 0
  wait_for_machine "waiting []"

  touch "$TEST_TEMP_DIR/release"
  wait_for_machine "held by []"
  other_supervisor pitchfork supervisor stop
}

@test "a waiting start can be called off at once when the service hangs" {
  create_pitchfork_toml <<EOF2
namespace = "app"

[daemons.heavy]
run = "sleep 60"
resources = { cpu = 2 }
EOF2
  bg other_supervisor pitchfork exec --name first --cpu 4 -- sh -c "$(held)"
  wait_for_machine "held by ['first']"
  bg pitchfork start heavy
  start=$BG_PID
  wait_for_machine "waiting ['app/heavy']"

  kill -STOP "$SERVICE_PID"
  # By now it is waiting for the service to show that it is there.
  sleep 2.5
  # Not every `date` has parts of a second.
  now='import time; print(time.time_ns() // 1000000)'
  began=$(python3 -c "$now")
  run pitchfork stop heavy
  took=$(($(python3 -c "$now") - began))
  kill -CONT "$SERVICE_PID"
  assert_success
  ((took < 1500)) || fail "took $took ms"
  code=0
  wait "$start" || code=$?
  assert_not_equal "$code" 0
  wait_for_machine "held by ['first'] waiting []"
  touch "$TEST_TEMP_DIR/release"
  wait_for_machine "0.0 held by [] waiting []"
  other_supervisor pitchfork supervisor stop
}

@test "a start called off while the service is away reserves nothing later" {
  create_pitchfork_toml <<EOF2
namespace = "app"

[daemons.heavy]
run = "sleep 60"
resources = { cpu = 2 }
EOF2
  bg other_supervisor pitchfork exec --name first --cpu 4 -- sh -c "$(held)"
  wait_for_machine "held by ['first']"
  bg pitchfork start heavy
  start=$BG_PID
  wait_for_machine "waiting ['app/heavy']"

  stop_service
  run pitchfork stop heavy
  wait "$start" || true
  touch "$TEST_TEMP_DIR/release"
  start_service
  # Its holder, the supervisor, is still there.
  wait_for_machine "0.0 held by [] waiting []"
  sleep 1.5
  run machine
  assert_output --partial "0.0 held by [] waiting []"
  other_supervisor pitchfork supervisor stop
}

@test "a command waits when its account has too many requests" {
  cat >"$TEST_TEMP_DIR/fill.py" <<'EOF2'
import json, os, socket, sys, time
s = socket.socket(socket.AF_UNIX)
s.connect(sys.argv[1])
f = s.makefile("rw")
me = os.getpid()
ops = [{"op": "hello", "protocol": 1, "pid": me}]
ops += [{"op": "reserve", "label": "fill", "cpu": 4, "pid": me}] * 65
for i, op in enumerate(ops):
    f.write(json.dumps({"id": i, **op}) + "\n")
    f.flush()
    while "error" not in (answer := json.loads(f.readline())) and answer.get("id") != i:
        pass
    assert "ok" in answer, answer
open(sys.argv[2], "w").close()
time.sleep(60)
EOF2
  bg python3 "$TEST_TEMP_DIR/fill.py" "$PITCHFORK_BUDGET_DIR/budget.sock" "$TEST_TEMP_DIR/full"
  fill=$BG_PID
  for _ in $(seq 1 100); do
    [[ -e "$TEST_TEMP_DIR/full" ]] && break
    sleep 0.1
  done
  assert_exists "$TEST_TEMP_DIR/full"

  bg pitchfork exec --name late --cpu 1 -- echo ran >"$TEST_TEMP_DIR/late.out" 2>&1
  late=$BG_PID
  why="waiting to join this machine's shared budget: 64 requests of this account are already waiting"
  for _ in $(seq 1 100); do
    grep -qF "$why" "$TEST_TEMP_DIR/late.out" && break
    sleep 0.1
  done
  # Longer than it would wait for a service that is away.
  sleep 6
  run cat "$TEST_TEMP_DIR/late.out"
  assert_output --partial "$why"
  refute_line "ran"

  kill -9 "$fill"
  wait "$late"
  run cat "$TEST_TEMP_DIR/late.out"
  assert_line "ran"
}

@test "a daemon keeps its share when its supervisor is killed" {
  create_pitchfork_toml <<EOF2
namespace = "app"

[daemons.heavy]
run = "sleep 60"
resources = { cpu = 2 }
EOF2
  run pitchfork start heavy
  assert_success
  wait_for_machine "2.0 held by ['app/heavy']"
  sleep 0.5
  kill -9 "$(get_supervisor_pid)"
  sleep 1.5
  # Starts another supervisor, which adopts the daemon.
  run machine
  assert_output --partial "2.0 held by ['app/heavy']"
  run pitchfork stop heavy
  assert_success
  wait_for_machine "0.0 held by []"
}
