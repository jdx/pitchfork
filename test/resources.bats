#!/usr/bin/env bats

setup() {
  load test_helper/common_setup
  _common_setup
  # The supervisor is already running: `settings set` makes it reload.
  pitchfork settings set supervisor.resources.cpu 4 --global >/dev/null
}

teardown() {
  _common_teardown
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

@test "exec runs the command and passes its exit status through" {
  run pitchfork exec --cpu 1 -- sh -c "echo hello from exec; exit 7"
  assert_failure 7
  assert_output --partial "hello from exec"
}

@test "exec waits for a reservation held by another exec" {
  order="$TEST_TEMP_DIR/order"
  pitchfork exec --cpu 4 -- sh -c "echo first-start >> '$order'; sleep 2; echo first-end >> '$order'" &
  first=$!
  wait_for_file_content "$order" "first-start"

  run pitchfork exec --cpu 4 -- sh -c "echo second-start >> '$order'"
  assert_success
  assert_output --partial "waiting for 4 cores"

  wait "$first"
  run cat "$order"
  assert_output "first-start
first-end
second-start"
}

@test "reservations that fit together run at the same time" {
  pitchfork exec --cpu 2 -- sleep 3 &
  first=$!
  wait_for_resources "Holding"

  run pitchfork exec --cpu 2 -- echo alongside
  assert_success
  assert_line "alongside"
  refute_output --partial "waiting for"
  wait "$first"
}

@test "resources lists holders and waiters" {
  pitchfork exec --cpu 3 -- sleep 3 &
  first=$!
  wait_for_resources "Holding"
  pitchfork exec --quiet --cpu 3 -- true &
  second=$!
  wait_for_resources "Waiting"

  run pitchfork resources
  assert_success
  assert_output --partial "Budget: 4 cpu"
  assert_output --partial "In use: 3 cpu"
  assert_output --partial "exec sleep 3"
  assert_output --partial "1. exec true"

  run pitchfork resources --json
  assert_success
  assert_output --partial '"queued"'

  wait "$first"
  wait "$second"
}

@test "a daemon with resources waits for them before starting" {
  create_pitchfork_toml <<EOF
[daemons.job]
run = "echo job ran"
oneshot = true
resources = { cpu = 4 }
EOF
  marker="$TEST_TEMP_DIR/exec-done"
  pitchfork exec --cpu 4 -- sh -c "sleep 2; touch '$marker'" &
  holder=$!
  wait_for_resources "Holding"

  run pitchfork start job
  assert_success
  # The task could only start once the exec command had finished.
  assert_file_exists "$marker"
  run pitchfork status job
  assert_output --partial "completed"
  wait "$holder"
}

@test "stop calls off a daemon start that is waiting for resources" {
  create_pitchfork_toml <<EOF
[daemons.api]
run = "$(default_shell_sleep_command)"
resources = { cpu = 4 }
EOF
  pitchfork exec --cpu 4 -- sleep 30 &
  holder=$!
  wait_for_resources "Holding"

  pitchfork start api >"$TEST_TEMP_DIR/start.out" 2>&1 &
  starter=$!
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

  kill "$holder" 2>/dev/null || true
  wait "$holder" 2>/dev/null || true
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
