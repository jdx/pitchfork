#!/usr/bin/env bats

setup() {
  load test_helper/common_setup
  _common_setup
  # The supervisor is already running: `settings set` makes it reload.
  pitchfork settings set supervisor.resources.cpu 4 --global >/dev/null
  # Background processes this test started (see `bg`), for teardown.
  BG_PIDS=()
}

teardown() {
  # Let every holder go, even after a failed assertion, and wait for what
  # this test started (not every job: the helpers start their own).
  release_holders
  for pid in "${BG_PIDS[@]}"; do
    wait "$pid" 2>/dev/null || true
  done
  _common_teardown
}

# Run a command in the background, remembered for teardown. Its PID is left
# in $BG_PID.
bg() {
  "$@" &
  BG_PID=$!
  BG_PIDS+=("$BG_PID")
}

# Wait until `pitchfork resources` lists something matching a pattern.
wait_for_resources() {
  local pattern="$1"
  local timeout_secs="${2:-10}"
  for _ in $(seq 1 "$((timeout_secs * 5))"); do
    if pitchfork resources 2>/dev/null | grep -q "$pattern"; then
      return 0
    fi
    sleep 0.2
  done
  echo "Timed out waiting for resources to show: $pattern" >&2
  pitchfork resources >&2 || true
  return 1
}

# A shell script that runs until `release_holders` is called (at most a
# minute), so a reservation is held for exactly as long as a test needs it.
held() {
  echo "i=0; while [ ! -e '$TEST_TEMP_DIR/release' ] && [ \$i -lt 600 ]; do sleep 0.1; i=\$((i+1)); done"
}

release_holders() {
  touch "$TEST_TEMP_DIR/release"
}

@test "exec runs the command and passes its exit status through" {
  run pitchfork exec --cpu 1 -- sh -c "echo hello from exec; exit 7"
  assert_failure 7
  assert_output --partial "hello from exec"
}

@test "exec waits for a reservation held by another exec" {
  order="$TEST_TEMP_DIR/order"
  bg pitchfork exec --cpu 4 -- sh -c "echo first-start >> '$order'; $(held); echo first-end >> '$order'" first
  wait_for_file_content "$order" "first-start"

  bg pitchfork exec --cpu 4 -- sh -c "echo second-start >> '$order'" second >"$TEST_TEMP_DIR/second.out" 2>&1
  second=$BG_PID
  wait_for_resources "1. exec .*second"
  run cat "$order"
  assert_output "first-start"

  release_holders
  wait "$second"
  run cat "$TEST_TEMP_DIR/second.out"
  assert_output --partial "waiting for 4 cores"
  run cat "$order"
  assert_output "first-start
first-end
second-start"
}

@test "reservations that fit together run at the same time" {
  bg pitchfork exec --cpu 2 -- sh -c "$(held)" holder
  first=$BG_PID
  wait_for_resources "exec .*holder"

  run pitchfork exec --cpu 2 -- echo alongside
  assert_success
  assert_line "alongside"
  refute_output --partial "waiting for"
  # It ran while the first was still holding its share.
  kill -0 "$first"
}

@test "exec --name is the label shown by resources" {
  bg pitchfork exec --name wt2/app-tests --cpu 3 -- sh -c "$(held)" holder
  wait_for_resources "wt2/app-tests"
  run pitchfork resources
  assert_success
  assert_output --partial "wt2/app-tests"
  refute_output --partial "exec "
}

@test "resources lists holders and waiters" {
  bg pitchfork exec --cpu 3 -- sh -c "$(held)" holder
  wait_for_resources "exec .*holder"
  bg pitchfork exec --quiet --cpu 3 -- true
  wait_for_resources "Waiting"

  run pitchfork resources
  assert_success
  assert_output --partial "Budget: 4 cpu"
  assert_output --partial "In use: 3 cpu"
  assert_output --partial "holder"
  assert_output --partial "1. exec true"

  run pitchfork resources --json
  assert_success
  assert_output --partial '"queued"'
}

@test "a daemon with resources waits for them before starting" {
  create_pitchfork_toml <<EOF
[daemons.job]
run = "echo job ran"
oneshot = true
resources = { cpu = 4 }
EOF
  bg pitchfork exec --cpu 4 -- sh -c "$(held)" holder
  wait_for_resources "exec .*holder"

  bg pitchfork start job >"$TEST_TEMP_DIR/start.out" 2>&1
  starter=$BG_PID
  wait_for_resources "1. .*job"
  run pitchfork status job
  refute_output --partial "completed"

  release_holders
  wait "$starter"
  run pitchfork status job
  assert_output --partial "completed"
}

@test "stop calls off a daemon start that is waiting for resources" {
  create_pitchfork_toml <<EOF
[daemons.api]
run = "$(default_shell_sleep_command)"
resources = { cpu = 4 }
EOF
  bg pitchfork exec --cpu 4 -- sh -c "$(held)" holder
  wait_for_resources "exec .*holder"

  bg pitchfork start api >"$TEST_TEMP_DIR/start.out" 2>&1
  starter=$BG_PID
  wait_for_resources "1. .*api"

  run pitchfork stop api
  assert_success
  # `wait` has to run in this shell, which `run` would not do.
  start_status=0
  wait "$starter" || start_status=$?
  [ "$start_status" -ne 0 ]
  run cat "$TEST_TEMP_DIR/start.out"
  assert_output --partial "waiting for resources"
  run pitchfork resources
  refute_output --partial "Waiting"
}

@test "stop --all calls off a daemon start that is waiting for resources" {
  create_pitchfork_toml <<EOF
[daemons.api]
run = "$(default_shell_sleep_command)"
resources = { cpu = 4 }
EOF
  bg pitchfork exec --cpu 4 -- sh -c "$(held)" holder
  wait_for_resources "exec .*holder"

  bg pitchfork start api >"$TEST_TEMP_DIR/start.out" 2>&1
  starter=$BG_PID
  wait_for_resources "1. .*api"

  run pitchfork stop --all
  assert_success
  start_status=0
  wait "$starter" || start_status=$?
  [ "$start_status" -ne 0 ]
  run pitchfork resources
  refute_output --partial "Waiting"
}

@test "settings set accepts a fractional cpu budget and rejects a non-number" {
  run pitchfork settings set supervisor.resources.cpu 2.5 --global
  assert_success
  run pitchfork resources
  assert_output --partial "Budget: 2.5 cpu"

  run pitchfork settings set supervisor.resources.cpu lots --global
  assert_failure
  assert_output --partial "invalid number value 'lots'"
}
