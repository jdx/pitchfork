#!/usr/bin/env bats

setup() {
  load test_helper/common_setup
  _common_setup
}

teardown() {
  _common_teardown
}

# ============================================================================
# Fail task tests
# ============================================================================

@test "instant fail task fails start command quickly" {
  local fail_script
  fail_script="$(script_path fail.sh)"

  create_pitchfork_toml <<EOF
[daemons.instant_fail]
run = 'bash $fail_script 0'
ready_delay = 3
EOF

  run pitchfork start instant_fail
  assert_failure

  wait_for_logs instant_fail "Failed after 0!" 5
  run pitchfork logs instant_fail --raw
  assert_output --partial "Failed after 0!"
}

@test "two second fail task fails before default ready check" {
  local fail_script
  fail_script="$(script_path fail.sh)"

  create_pitchfork_toml <<EOF
[daemons.two_sec_fail]
run = 'bash $fail_script 2'
retry = 0
ready_delay = 3
EOF

  local start_time elapsed
  start_time=$(date +%s)
  run pitchfork start two_sec_fail
  elapsed=$(($(date +%s) - start_time))

  assert_failure
  [[ $elapsed -ge 2 ]]

  wait_for_logs two_sec_fail "Failed after 2!" 5
}

@test "four second fail task passes ready check before failing" {
  local fail_script
  fail_script="$(script_path fail.sh)"

  create_pitchfork_toml <<EOF
[daemons.four_sec_fail]
run = 'bash $fail_script 4'
retry = 0
EOF

  local start_time elapsed
  start_time=$(date +%s)
  run pitchfork start four_sec_fail
  elapsed=$(($(date +%s) - start_time))

  assert_success
  [[ $elapsed -ge 3 ]]

  pitchfork stop four_sec_fail
}

# ============================================================================
# CLI command tests
# ============================================================================

@test "list command shows running daemon" {
  create_pitchfork_toml <<EOF
[daemons.test_list]
run = "sleep 10"
EOF

  run pitchfork start test_list
  assert_success

  run pitchfork list
  assert_success
  assert_output --partial "test_list"

  pitchfork stop test_list
}

@test "list shows error messages for failed daemons" {
  local fail_script
  fail_script="$(script_path fail.sh)"

  create_pitchfork_toml <<EOF
[daemons.list_error_test]
run = 'bash $fail_script 0'
EOF

  run pitchfork start list_error_test
  assert_failure

  sleep 0.5

  run pitchfork list
  assert_success
  assert_output --partial "list_error_test"
  assert_output --partial "exit code"
}

@test "list shows available daemons" {
  create_pitchfork_toml <<EOF
[daemons.available_daemon]
run = "sleep 10"

[daemons.running_daemon]
run = "sleep 10"
EOF

  run pitchfork start running_daemon
  assert_success
  sleep 0.5

  run pitchfork list
  assert_success
  assert_output --partial "available_daemon"
  assert_output --partial "running_daemon"
  assert_output --partial "available"

  local running_line
  running_line=$(grep "running_daemon" <<< "$output")
  [[ "$running_line" != *available* ]]

  pitchfork stop running_daemon
}

@test "wait command waits for daemon to exit" {
  local slowly_output_script
  slowly_output_script="$(script_path slowly_output.sh)"

  create_pitchfork_toml <<EOF
[daemons.test_wait]
run = 'bash $slowly_output_script 1 3'
ready_delay = 0
EOF

  local start_time elapsed
  start_time=$(date +%s)
  run pitchfork start test_wait
  elapsed=$(($(date +%s) - start_time))

  assert_success
  [[ $elapsed -lt 2 ]]

  start_time=$(date +%s)
  pitchfork wait test_wait &
  local wait_pid=$!
  wait $wait_pid
  assert_success
  elapsed=$(($(date +%s) - start_time))

  [[ $elapsed -ge 2 ]]
  [[ $elapsed -lt 6 ]]
}

@test "status command returns running daemon info" {
  create_pitchfork_toml <<EOF
[daemons.test_status]
run = "sleep 10"
EOF

  run pitchfork start test_status
  assert_success
  sleep 1

  run pitchfork status test_status
  assert_success
  assert_output --partial "running"
  assert_output --partial "test_status"

  pitchfork stop test_status
}

# ============================================================================
# Retry tests
# ============================================================================

@test "retry zero fails immediately with one attempt" {
  local fail_script
  fail_script="$(script_path fail.sh)"

  create_pitchfork_toml <<EOF
[daemons.retry_zero]
run = 'bash $fail_script 0'
retry = 0
EOF

  local start_time elapsed
  start_time=$(date +%s)
  run pitchfork start retry_zero
  elapsed=$(($(date +%s) - start_time))

  assert_failure
  [[ $elapsed -lt 3 ]]

  wait_for_logs retry_zero "Failed after 0!" 5
  run pitchfork logs retry_zero --raw
  local count
  count=$(grep -c "Failed after 0!" <<< "$output")
  [[ $count -eq 1 ]]
}

@test "retry three retries with exponential backoff" {
  local fail_script
  fail_script="$(script_path fail.sh)"

  create_pitchfork_toml <<EOF
[daemons.retry_three]
run = 'bash $fail_script 0'
ready_delay = 1
retry = 3
EOF

  local start_time elapsed
  start_time=$(date +%s)
  run pitchfork start retry_three
  elapsed=$(($(date +%s) - start_time))

  assert_failure
  [[ $elapsed -ge 7 ]]

  wait_for_logs retry_three "Failed after 0!" 10
  run pitchfork logs retry_three --raw
  local count
  count=$(grep -c "Failed after 0!" <<< "$output")
  [[ $count -eq 4 ]]
}

@test "retry succeeds on third attempt" {
  local success_script
  success_script="$(script_path success_on_third.sh)"

  create_pitchfork_toml <<EOF
[daemons.retry_success]
run = 'bash $success_script'
ready_delay = 1
retry = 2

[daemons.retry_success.env]
TEST_SUCCESS_ON_THIRD_TIMESTAMP = "$BATS_TEST_NAME"
EOF

  run pitchfork start retry_success
  assert_success

  wait_for_logs retry_success "Success!" 10
  run pitchfork logs retry_success --raw
  local count
  count=$(grep -c "Attempt" <<< "$output")
  [[ $count -eq 3 ]]

  pitchfork stop retry_success
}

# ============================================================================
# Ready check tests
# ============================================================================

@test "custom ready delay shortens startup wait" {
  # A default far above the custom delay, so a slow runner's overhead on top of
  # the 1s delay cannot be mistaken for the default being used.
  create_pitchfork_toml <<EOF
[daemons.custom_delay]
run = "echo 'Starting' && sleep 20"
ready_delay = 1

[settings.general]
ready_delay = "10s"
EOF

  local start_time elapsed
  start_time=$(date +%s)
  run pitchfork start custom_delay
  elapsed=$(($(date +%s) - start_time))

  assert_success
  [[ $elapsed -lt 6 ]] || return 1

  pitchfork stop custom_delay
}

@test "ready output pattern matches and returns early" {
  create_pitchfork_toml <<EOF
[daemons.ready_pattern]
run = "echo 'Starting...' && sleep 1 && echo 'Server is READY' && sleep 10"
ready_output = "READY"
EOF

  local start_time elapsed
  start_time=$(date +%s)
  run pitchfork start ready_pattern
  elapsed=$(($(date +%s) - start_time))

  assert_success
  # Without the match the start would wait for the daemon to exit, 11s in.
  [[ $elapsed -lt 6 ]] || return 1

  wait_for_logs ready_pattern "READY" 5

  pitchfork stop ready_pattern
}

@test "ready output regex matches and returns early" {
  create_pitchfork_toml <<EOF
[daemons.ready_regex]
run = "echo 'Starting server on port 8080' && sleep 1 && echo 'Listening on http://localhost:8080' && sleep 10"
ready_output = 'Listening on http://.*:(\\d+)'
EOF

  local start_time elapsed
  start_time=$(date +%s)
  run pitchfork start ready_regex
  elapsed=$(($(date +%s) - start_time))

  assert_success
  local max_elapsed=3
  if [[ "$(uname -s)" == MINGW* || "$(uname -s)" == MSYS* ]]; then
    max_elapsed=5
  fi
  [[ $elapsed -lt $max_elapsed ]]

  wait_for_logs ready_regex "Listening on" 5

  pitchfork stop ready_regex
}

@test "ready output never matching blocks until daemon exits" {
  local slowly_output_script
  slowly_output_script="$(script_path slowly_output.sh)"

  create_pitchfork_toml <<EOF
[daemons.ready_no_match]
run = 'bash $slowly_output_script 1 3'
ready_output = "NEVER_APPEARS"
EOF

  local start_time elapsed
  start_time=$(date +%s)
  run pitchfork start ready_no_match
  elapsed=$(($(date +%s) - start_time))

  assert_success
  [[ $elapsed -ge 3 ]]

  wait_for_logs ready_no_match "Output 3/3" 5
}

@test "ready output beats ready delay" {
  create_pitchfork_toml <<EOF
[daemons.ready_both]
run = 'echo "READY NOW" && sleep 10'
ready_output = "READY"
ready_delay = 5
EOF

  local start_time elapsed
  start_time=$(date +%s)
  run pitchfork start ready_both
  elapsed=$(($(date +%s) - start_time))

  assert_success
  [[ $elapsed -lt 2 ]]

  pitchfork stop ready_both
}

@test "a start of a daemon that is still starting waits for its ready check" {
  create_pitchfork_toml <<EOF
[daemons.slow_ready]
run = "echo starting && sleep 5 && echo 'Server is READY' && sleep 30"
ready_output = "READY"
EOF

  # Start the daemon, then start it again while the first start still waits
  # for the ready output. The daemon is recorded running from the moment it
  # spawns, but the second start must wait for the same check rather than
  # report it already running.
  pitchfork start slow_ready >/dev/null 2>&1 &
  local first_start=$!
  wait_for_status slow_ready running 10

  run pitchfork start slow_ready
  assert_success
  refute_output --regexp "slow_ready (is )?already running"

  # Checked before reaping the first start: waiting for it first would let the
  # daemon get ready on its own, and the check could never fail.
  run pitchfork logs slow_ready --raw
  assert_output --partial "Server is READY"

  wait "$first_start"

  pitchfork stop slow_ready
}

@test "a start waiting on another start's ready check fails with it" {
  create_pitchfork_toml <<EOF
[daemons.never_ready]
run = "echo starting && sleep 5 && exit 3"
ready_output = "READY"
retry = 0
EOF

  pitchfork start never_ready >/dev/null 2>&1 &
  local first_start=$!
  wait_for_status never_ready running 10

  # The process exits before its ready output appears, which fails the start
  # under way, and the start waiting on the same check with it.
  run pitchfork start never_ready
  assert_failure
  assert_output --partial "exit code 3"

  local first_status=0
  wait "$first_start" || first_status=$?
  [[ $first_status -ne 0 ]]
}

@test "a start waiting on another start's ready check follows its retries" {
  local retry_script key
  retry_script="$(script_path fail_then_succeed.sh)"
  key="$(date +%s%N)"

  # Hold the first attempt until the supervisor accepts the waiting start.
  create_pitchfork_toml <<TOML
[daemons.flaky]
run = 'bash $retry_script $key 0 release_attempt && sleep 30'
ready_output = "succeeded"
retry = 2
TOML

  pitchfork start flaky >/dev/null 2>&1 &
  local first_start=$!
  wait_for_logs flaky "attempt 1 started" 10

  pitchfork start flaky >waiting_start.log 2>&1 &
  local waiting_start=$!
  wait_for_readiness_waiter flaky
  touch release_attempt
  wait "$waiting_start"
  run cat waiting_start.log
  refute_output --regexp "flaky (is )?already running"

  run pitchfork logs flaky --raw
  assert_output --partial "failing attempt 1"
  assert_output --partial "succeeded on attempt 2"

  wait "$first_start"

  pitchfork stop flaky
}

@test "a start waits for a background retry to become ready" {
  cat > retry_ready.sh <<'SCRIPT'
if [ ! -e first_attempt ]; then
  touch first_attempt
  echo READY
  while [ ! -e fail_attempt ]; do sleep 0.1; done
  exit 3
fi
echo "retry started"
while [ ! -e ready ]; do sleep 0.1; done
echo READY
sleep 30
SCRIPT
  create_pitchfork_toml <<'TOML'
[daemons.background_retry]
run = "sh retry_ready.sh"
ready_output = "READY"
retry = 1
TOML

  run pitchfork start background_retry
  assert_success
  touch fail_attempt
  wait_for_logs background_retry "retry started" 20

  pitchfork start background_retry >waiting_start.log 2>&1 &
  local waiting_start=$!
  wait_for_readiness_waiter background_retry
  touch ready
  wait "$waiting_start"
  run cat waiting_start.log
  refute_output --regexp "background_retry (is )?already running"

  pitchfork stop background_retry
}

@test "a start waits through failed background retry attempts" {
  cat > background_retries.sh <<'SCRIPT'
count=0
test ! -f attempts || count=$(cat attempts)
count=$((count + 1))
echo "$count" >attempts
case "$count" in
  1)
    echo READY
    while test ! -e crash; do sleep 0.1; done
    exit 3
    ;;
  2)
    echo "first background attempt"
    while test ! -e release_failure; do sleep 0.1; done
    exit 4
    ;;
  *)
    echo "last background attempt"
    while test ! -e ready; do sleep 0.1; done
    echo READY
    sleep 30
    ;;
esac
SCRIPT
  create_pitchfork_toml <<'TOML'
[daemons.background_retries]
run = "sh background_retries.sh"
ready_output = "READY"
retry = 2

[daemons.background_retries.hooks]
on_ready = 'echo "$PITCHFORK_RETRY_COUNT" >last_ready_retry'
TOML

  run pitchfork start background_retries
  assert_success
  touch crash
  wait_for_logs background_retries "first background attempt" 20

  (
    local start_status=0
    pitchfork start background_retries >waiting_start.log 2>&1 || start_status=$?
    echo "$start_status" >result
  ) &
  local waiting_start=$!
  wait_for_readiness_waiter background_retries
  touch release_failure
  wait_for_logs background_retries "last background attempt" 20
  assert_file_not_exist result
  touch ready
  wait "$waiting_start"
  run cat result
  assert_output "0"
  wait_for_file_content last_ready_retry "2"

  pitchfork stop background_retries
}

@test "ready output can satisfy readiness while an HTTP probe is pending" {
  export PITCHFORK_READY_CHECK_INTERVAL=100ms
  pitchfork supervisor start --force >/dev/null 2>&1 3>&- 4>&-
  local port
  port="$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')"
  cat > slow_probe.py <<'PYTHON'
import sys
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        print("READY", flush=True)
        time.sleep(1)
        self.send_response(503)
        self.end_headers()

    def log_message(self, *args):
        pass

ThreadingHTTPServer(("127.0.0.1", int(sys.argv[1])), Handler).serve_forever()
PYTHON
  create_pitchfork_toml <<TOML
[daemons.mixed_ready]
run = "python3 slow_probe.py $port"
ready_output = { pattern = "^READY$", timeout = "10s" }
ready_http = "http://127.0.0.1:$port/health"
TOML

  (
    local start_status=0
    pitchfork start mixed_ready --quiet >start.log 2>&1 || start_status=$?
    echo "$start_status" >result
  ) &
  local start_pid=$!
  wait_for_file result 15
  wait "$start_pid"
  run cat result
  assert_output "0"

  pitchfork stop mixed_ready
}

# Regression: https://github.com/jdx/pitchfork/pull/1108#discussion_r4505580969
@test "a start during background retry backoff joins the existing retry budget" {
  cat > backoff_start.sh <<'SCRIPT'
count=0
test ! -e attempts || count=$(cat attempts)
count=$((count + 1))
echo "$count" >attempts
case "$count" in
  1)
    echo READY
    while test ! -e crash; do sleep 0.1; done
    exit 3
    ;;
  2) exit 4 ;;
  *)
    touch final_attempt
    while test ! -e ready; do sleep 0.1; done
    echo READY
    sleep 30
    ;;
esac
SCRIPT
  create_pitchfork_toml <<'TOML'
[daemons.backoff_start]
run = "sh backoff_start.sh"
ready_output = "READY"
retry = 2

[daemons.backoff_start.hooks]
on_ready = 'echo "$PITCHFORK_RETRY_COUNT" >ready_retry_count'
TOML

  run pitchfork start backoff_start
  assert_success
  wait_for_file_content ready_retry_count "0"
  touch crash
  wait_for_supervisor_log "daemon .*backoff_start failed (attempt 2/3), retrying in 2s" 20
  pitchfork start backoff_start >waiting_start.log 2>&1 &
  local waiting_start=$!
  wait_for_supervisor_log "daemon .*backoff_start.*; waiting for it"
  wait_for_file final_attempt 15
  # Still waiting: the final attempt has not printed READY yet.
  kill -0 "$waiting_start"
  touch ready
  wait "$waiting_start"
  wait_for_file_content ready_retry_count "2"
  run cat attempts
  assert_output "3"
}

@test "a stop cancels a background startup during its retry backoff" {
  create_pitchfork_toml <<'TOML'
[daemons.stop_background_retry]
run = "if test -e started; then echo retrying; exit 4; else touch started; echo READY; while ! test -e crash; do sleep 0.1; done; exit 3; fi"
ready_output = "READY"
retry = 2
TOML

  run pitchfork start stop_background_retry
  assert_success
  touch crash
  wait_for_supervisor_log "daemon .*stop_background_retry failed (attempt 2/3), retrying in 2s" 20

  run pitchfork stop stop_background_retry
  assert_success
  sleep 3
  wait_for_status stop_background_retry stopped
}

# ============================================================================
# Integration tests
# ============================================================================

@test "multiple daemons can start and list together" {
  create_pitchfork_toml <<EOF
[daemons.daemon1]
run = "echo 'Daemon 1' && sleep 10"

[daemons.daemon2]
run = "echo 'Daemon 2' && sleep 10"

[daemons.daemon3]
run = "echo 'Daemon 3' && sleep 10"
EOF

  run pitchfork start --all
  assert_success
  sleep 4

  run pitchfork list
  assert_success
  assert_output --partial "daemon1"
  assert_output --partial "daemon2"
  assert_output --partial "daemon3"

  pitchfork stop --all
}
# ============================================================================
# HTTP / port / cmd ready checks
# ============================================================================

@test "ready http check waits for server to be ready" {
  kill_port 18081
  local http_script
  http_script="$(script_path http_server.py)"

  create_pitchfork_toml <<EOF
[daemons.http_test]
run = 'python3 -u $http_script 1 18081'
ready_http = "http://localhost:18081/health"
EOF

  local start_time elapsed
  start_time=$(date +%s)
  run pitchfork start http_test
  elapsed=$(($(date +%s) - start_time))

  assert_success
  [[ $elapsed -ge 1 ]]
  [[ $elapsed -lt 30 ]]

  wait_for_logs http_test "Server listening" 5

  pitchfork stop http_test
}

@test "ready http check with custom status" {
  kill_port 18084
  local http_script
  http_script="$(script_path http_server.py)"

  create_pitchfork_toml <<EOF
[daemons.http_status_test]
run = 'python3 -u $http_script 1 18084 401'
ready_http = { url = "http://localhost:18084/health", status = [401] }
EOF

  local start_time elapsed
  start_time=$(date +%s)
  run pitchfork start http_status_test
  elapsed=$(($(date +%s) - start_time))

  assert_success
  [[ $elapsed -ge 1 ]]
  [[ $elapsed -lt 30 ]]

  pitchfork stop http_status_test
}

@test "ready port check waits for port to be listening" {
  kill_port 18082
  local http_script
  http_script="$(script_path http_server.py)"

  create_pitchfork_toml <<EOF
[daemons.port_test]
run = 'python3 -u $http_script 1 18082'
ready_port = 18082
EOF

  local start_time elapsed
  start_time=$(date +%s)
  run pitchfork start port_test
  elapsed=$(($(date +%s) - start_time))

  assert_success
  [[ $elapsed -ge 1 ]]
  [[ $elapsed -lt 30 ]]

  wait_for_logs port_test "Server listening" 5

  pitchfork stop port_test
}

@test "ready port timeout fails daemon" {
  kill_port 18083

  create_pitchfork_toml <<EOF
[daemons.port_timeout_test]
run = "sleep 30"
ready_port = { port = 18083, timeout = "3s" }
retry = 0
EOF

  local start_time elapsed
  start_time=$(date +%s)
  run pitchfork start port_timeout_test
  elapsed=$(($(date +%s) - start_time))

  assert_failure
  [[ $elapsed -ge 2 ]]
  # Windows needs more time for taskkill /F /T + output drain after the
  # ready-check timeout fires.
  local max_elapsed=10
  if [[ "$(uname -s)" == MINGW* || "$(uname -s)" == MSYS* ]]; then
    max_elapsed=30
  fi
  [[ $elapsed -lt $max_elapsed ]]

  wait_for_status port_timeout_test errored
}

@test "ready output timeout fails daemon" {
  create_pitchfork_toml <<EOF
[daemons.output_timeout_test]
run = "while true; do echo 'still starting'; sleep 1; done"
ready_output = { pattern = "READY", timeout = "3s" }
retry = 0
EOF

  local start_time elapsed
  start_time=$(date +%s)
  run pitchfork start output_timeout_test
  elapsed=$(($(date +%s) - start_time))

  assert_failure
  [[ $elapsed -ge 2 ]]
  [[ $elapsed -lt 30 ]]

  wait_for_status output_timeout_test errored
}

@test "ready cmd check waits for command to succeed" {
  local marker
  marker="$TEST_TEMP_DIR/ready_marker"

  create_pitchfork_toml <<EOF
[daemons.cmd_test]
run = "echo Starting; sleep 1; touch $marker; echo Ready; sleep 60"
ready_cmd = 'test -f $marker'
EOF

  local start_time elapsed
  start_time=$(date +%s)
  run pitchfork start cmd_test
  elapsed=$(($(date +%s) - start_time))

  assert_success
  [[ $elapsed -ge 1 ]]
  [[ $elapsed -lt 30 ]]

  assert_file_exists "$marker"

  wait_for_logs cmd_test "Ready" 5
  run pitchfork logs cmd_test --raw
  assert_output --partial "Starting"
  assert_output --partial "Ready"

  pitchfork stop cmd_test
}

@test "ready cmd array runs its program without a shell" {
  # The marker's name has a space and a `$`: as one argument of the array it
  # reaches the program unchanged, where a shell would split and expand it.
  create_pitchfork_toml <<'EOF'
[daemons.cmd_array_test]
run = "echo Starting; sleep 1; touch 'ready $marker'; echo Ready; sleep 60"
ready_cmd = ["python3", "-c", "import os, sys; sys.exit(0 if os.path.exists(sys.argv[1]) else 1)", "ready $marker"]
EOF

  local start_time elapsed
  start_time=$(date +%s)
  run pitchfork start cmd_array_test
  elapsed=$(($(date +%s) - start_time))

  assert_success
  [[ $elapsed -ge 1 ]] || return 1
  [[ $elapsed -lt 30 ]] || return 1
  assert_file_exists "ready \$marker"

  pitchfork stop cmd_array_test
}

@test "ready cmd timeout fails daemon and blocks dependent" {
  create_pitchfork_toml <<EOF
[daemons.never_ready]
run = "sleep 30"
ready_cmd = { run = "false", timeout = "3s" }
retry = 0

[daemons.dependent]
run = "sleep 30"
depends = ["never_ready"]
ready_delay = 1
retry = 0
EOF

  local start_time elapsed
  start_time=$(date +%s)
  run pitchfork start never_ready
  elapsed=$(($(date +%s) - start_time))

  assert_failure
  [[ $elapsed -ge 2 ]]
  [[ $elapsed -lt 30 ]]

  wait_for_status never_ready errored

  start_time=$(date +%s)
  run pitchfork start dependent
  elapsed=$(($(date +%s) - start_time))

  assert_failure
  [[ $elapsed -lt 30 ]]

  run pitchfork status dependent
  refute_output --partial "running"
}

@test "ready cmd timeout names the failing command and quotes its output" {
  create_pitchfork_toml <<EOF
[daemons.missing_probe]
run = "sleep 30"
ready_cmd = { run = "pitchfork-no-such-probe --check", timeout = "3s" }
retry = 0
EOF

  run pitchfork start missing_probe

  assert_failure
  assert_output --partial "pitchfork-no-such-probe --check\` did not succeed within 3s"
  assert_output --regexp "last finished attempt: exit (status|code): [0-9]+: .*pitchfork-no-such-probe"
}

@test "ready cmd that keeps failing is reported while start waits" {
  local marker
  marker="$TEST_TEMP_DIR/ready_notice_marker"
  # No timeout, so the start keeps waiting; the daemon lets the check succeed
  # after the notice is due.
  create_pitchfork_toml <<EOF
[daemons.slow_probe]
run = "sleep 35; touch '$marker'; sleep 60"
ready_cmd = "echo probe says not yet; test -f '$marker'"
EOF

  run pitchfork start slow_probe

  assert_success
  assert_output --partial "still waiting for ready_cmd"
  assert_output --partial "probe says not yet"

  pitchfork stop slow_probe
}

@test "ready cmd probe survives concurrent output lines" {
  create_pitchfork_toml <<EOF
[daemons.cmd_output_race]
run = "while true; do echo tick; sleep 0.05; done"
ready_cmd = "sleep 1; true"
EOF

  local start_time elapsed
  start_time=$(date +%s)
  run pitchfork start cmd_output_race
  elapsed=$(($(date +%s) - start_time))

  assert_success
  [[ $elapsed -ge 1 ]]
  [[ $elapsed -lt 15 ]]

  pitchfork stop cmd_output_race
}

# ============================================================================
# Dir and env tests
# ============================================================================

@test "daemon dir relative sets working directory" {
  mkdir -p mysubdir
  local marker
  marker="$TEST_TEMP_DIR/dir_test_marker"

  create_pitchfork_toml <<EOF
[daemons.dir_test]
run = "pwd > $marker && sleep 60"
dir = "mysubdir"
ready_delay = 1
EOF

  run pitchfork start dir_test
  assert_success

  sleep 0.5

  run cat "$marker"
  assert_path_equal "$(cd mysubdir && pwd)" "$output"

  pitchfork stop dir_test
}

@test "daemon dir absolute sets working directory" {
  local abs_dir marker
  abs_dir="$TEST_TEMP_DIR/absolute_dir"
  abs_dir="$(normalize_path "$abs_dir")"
  mkdir -p "$abs_dir"
  marker="$TEST_TEMP_DIR/dir_abs_test_marker"

  create_pitchfork_toml <<EOF
[daemons.dir_abs_test]
run = "pwd > $marker && sleep 60"
dir = "$abs_dir"
ready_delay = 1
EOF

  run pitchfork start dir_abs_test
  assert_success

  sleep 0.5

  run cat "$marker"
  assert_path_equal "$abs_dir" "$output"

  pitchfork stop dir_abs_test
}

@test "daemon env vars are passed to process" {
  local marker
  marker="$TEST_TEMP_DIR/env_test_marker"

  create_pitchfork_toml <<EOF
[daemons.env_test]
run = "echo \$MY_TEST_VAR > $marker && sleep 60"
ready_delay = 1

[daemons.env_test.env]
MY_TEST_VAR = "hello_from_pitchfork"
EOF

  run pitchfork start env_test
  assert_success

  sleep 0.5

  run cat "$marker"
  assert_output "hello_from_pitchfork"

  pitchfork stop env_test
}

@test "daemon multiple env vars are passed to process" {
  local marker
  marker="$TEST_TEMP_DIR/multi_env_test_marker"

  create_pitchfork_toml <<EOF
[daemons.multi_env_test]
run = "echo \$VAR_A:\$VAR_B:\$VAR_C > $marker && sleep 60"
ready_delay = 1

[daemons.multi_env_test.env]
VAR_A = "alpha"
VAR_B = "beta"
VAR_C = "gamma"
EOF

  run pitchfork start multi_env_test
  assert_success

  sleep 0.5

  run cat "$marker"
  assert_output "alpha:beta:gamma"

  pitchfork stop multi_env_test
}

@test "daemon dir and env work together" {
  mkdir -p combined_test_dir
  local marker
  marker="$TEST_TEMP_DIR/combined_test_marker"

  create_pitchfork_toml <<EOF
[daemons.combined_test]
run = "echo \$MY_PORT:\$(pwd) > $marker && sleep 60"
dir = "combined_test_dir"
ready_delay = 1

[daemons.combined_test.env]
MY_PORT = "8080"
EOF

  run pitchfork start combined_test
  assert_success

  sleep 0.5

  local expected_dir
  expected_dir="$(cd combined_test_dir && pwd)"

  run cat "$marker"
  assert_path_equal "8080:$expected_dir" "$output"

  pitchfork stop combined_test
}

# ============================================================================
# Stop command tests
# ============================================================================

@test "stop transitions daemon to stopped" {
  create_pitchfork_toml <<EOF
[daemons.stop_test]
run = "sleep 60"
ready_delay = 1
EOF

  run pitchfork start stop_test
  assert_success

  wait_for_status stop_test running

  local start_time elapsed
  start_time=$(date +%s)
  run pitchfork stop stop_test
  elapsed=$(($(date +%s) - start_time))

  assert_success
  [[ $elapsed -lt 5 ]]

  wait_for_status stop_test stopped
}

@test "stop kills child processes" {
  create_pitchfork_toml <<EOF
[daemons.stop_children_test]
run = "sleep 60 & sleep 60 & wait"
ready_delay = 1
EOF

  run pitchfork start stop_children_test
  assert_success

  wait_for_status stop_children_test running

  local start_time elapsed
  start_time=$(date +%s)
  run pitchfork stop stop_children_test
  elapsed=$(($(date +%s) - start_time))

  assert_success
  [[ $elapsed -lt 30 ]]

  wait_for_status stop_children_test stopped
}

@test "stop already stopped daemon is handled gracefully" {
  create_pitchfork_toml <<EOF
[daemons.already_stopped_test]
run = "sleep 60"
ready_delay = 1
EOF

  run pitchfork start already_stopped_test
  assert_success

  run pitchfork stop already_stopped_test
  assert_success

  wait_for_status already_stopped_test stopped

  run pitchfork stop already_stopped_test
  wait_for_status already_stopped_test stopped
}

# ============================================================================
# Ad-hoc daemon tests
# ============================================================================

@test "ad-hoc daemon can be restarted" {
  create_pitchfork_toml <<EOF
EOF

  run pitchfork run adhoc_test --delay 1 -- sleep 60
  assert_success

  wait_for_status adhoc_test running

  local original_pid
  original_pid=$(get_daemon_pid adhoc_test)
  [[ -n "$original_pid" ]]

  run pitchfork restart adhoc_test
  assert_success

  sleep 2

  wait_for_status adhoc_test running

  local new_pid
  new_pid=$(get_daemon_pid adhoc_test)
  [[ "$new_pid" != "$original_pid" ]]

  pitchfork stop adhoc_test
}

@test "restarting an ad-hoc daemon waits for the ready output it was run with" {
  create_pitchfork_toml <<EOF
EOF

  # READY comes 4s after each start, later than the default ready delay.
  run pitchfork run adhoc_ready --output READY -- sh -c 'sleep 4; echo READY; sleep 60'
  assert_success

  run pitchfork restart adhoc_ready
  assert_success
  # Both runs were judged ready by their output, not by a delay. Only the file
  # logger's timestamped lines count: on Unix the supervisor's stderr goes to
  # the same file, so each message appears there a second time without one.
  local sup_log="$PITCHFORK_LOGS_DIR/pitchfork/pitchfork.log"
  run grep -cE '^[0-9]{4}-[0-9]{2}-[0-9]{2} [0-9:]{8} .*adhoc_ready ready: output matched pattern' "$sup_log"
  assert_output "2"
  run grep -cE '^[0-9]{4}-[0-9]{2}-[0-9]{2} [0-9:]{8} .*adhoc_ready ready: delay elapsed' "$sup_log"
  assert_output "0"
  # Logs reach the store asynchronously; wait for the restarted run's line.
  local count=0
  for _ in $(seq 1 50); do
    count=$(pitchfork logs adhoc_ready --raw 2>/dev/null | grep -c READY || true)
    [[ "$count" -ge 2 ]] && break
    sleep 0.2
  done
  [[ "$count" -eq 2 ]]

  pitchfork stop adhoc_ready
}

@test "restarting an ad-hoc daemon keeps the port and retry it was run with" {
  create_pitchfork_toml <<EOF
EOF

  local port
  _test_phase "free_port begin"
  port="$(free_port)"
  _test_phase "free_port returned port=$port"
  _test_phase "run adhoc_port begin"
  run pitchfork run adhoc_port --expected-port "$port" --retry 2 --delay 1 -- sh -c 'echo "PORT=[$PORT]"; sleep 60'
  _test_phase "run adhoc_port returned status=$status"
  assert_success

  _test_phase "restart adhoc_port begin"
  run pitchfork restart adhoc_port
  _test_phase "restart adhoc_port returned status=$status"
  assert_success

  # Logs reach the store asynchronously; wait for the restarted run's line.
  local count=0
  for _ in $(seq 1 50); do
    _test_phase "logs adhoc_port begin"
    count=$(pitchfork logs adhoc_port --raw 2>/dev/null | grep -c "PORT=\[$port\]" || true)
    _test_phase "logs adhoc_port returned count=$count"
    [[ "$count" -ge 2 ]] && break
    sleep 0.2
  done
  [[ "$count" -eq 2 ]]
  _test_phase "state retry assertion begin"
  run awk '/^\[daemons\."[^"]*\/adhoc_port"\]/{on=1; next} /^\[/{on=0} on && /^retry =/' "$PITCHFORK_STATE_DIR/state.toml"
  assert_output "retry = 2"

  _test_phase "stop adhoc_port begin"
  pitchfork stop adhoc_port
  _test_phase "stop adhoc_port returned"
}

@test "a readiness flag on an ad-hoc restart replaces the saved ready check" {
  kill_port 18086
  local http_script
  http_script="$(script_path http_server.py)"
  create_pitchfork_toml <<EOF
EOF

  # The server listens 10s after each start.
  run pitchfork run adhoc_http --http http://localhost:18086/health -- python3 -u "$http_script" 10 18086
  assert_success

  run pitchfork restart adhoc_http --delay 1
  assert_success
  # Ready after the delay, without waiting for the restarted server.
  run bash -c "pitchfork logs adhoc_http --raw 2>/dev/null | grep -c 'Starting HTTP server'"
  assert_output "1"

  # The delay is now how the daemon is waited for: a later restart without
  # flags does not bring the replaced HTTP check back.
  run pitchfork restart adhoc_http
  assert_success
  run bash -c "pitchfork logs adhoc_http --raw 2>/dev/null | grep -c 'Starting HTTP server'"
  assert_output "1"

  pitchfork stop adhoc_http
}

@test "overriding one port setting on an ad-hoc restart keeps the other" {
  create_pitchfork_toml <<EOF
EOF

  local port
  port="$(free_port_run 2)"
  run pitchfork run adhoc_bump --expected-port "$port" --bump 5 --delay 1 -- sleep 60
  assert_success

  run pitchfork start adhoc_bump --force --expected-port "$((port + 1))"
  assert_success
  run bash -c "grep -A3 '/adhoc_bump\"\.port\]' \"\$PITCHFORK_STATE_DIR/state.toml\" | grep -E '^(expect|bump) =' | tr '\n' ' '"
  assert_output "expect = [$((port + 1))] bump = 5 "

  run pitchfork start adhoc_bump --force --bump 3
  assert_success
  run bash -c "grep -A3 '/adhoc_bump\"\.port\]' \"\$PITCHFORK_STATE_DIR/state.toml\" | grep -E '^(expect|bump) =' | tr '\n' ' '"
  assert_output "expect = [$((port + 1))] bump = 3 "

  pitchfork stop adhoc_bump
}

@test "a stopped ad-hoc daemon can be started again" {
  create_pitchfork_toml <<EOF
EOF

  run pitchfork run adhoc_again --delay 1 -- sleep 60
  assert_success
  local original_pid
  original_pid=$(get_daemon_pid adhoc_again)
  run pitchfork stop adhoc_again
  assert_success
  wait_for_status adhoc_again stopped

  run pitchfork start adhoc_again
  assert_success
  wait_for_status adhoc_again running
  local new_pid
  new_pid=$(get_daemon_pid adhoc_again)
  [[ -n "$new_pid" && "$new_pid" != "$original_pid" ]]

  run pitchfork stop adhoc_again
  assert_success
  wait_for_status adhoc_again stopped

  run pitchfork restart adhoc_again
  assert_success
  wait_for_status adhoc_again running

  pitchfork stop adhoc_again
}

@test "a daemon removed from config is not started again as ad-hoc" {
  create_pitchfork_toml <<EOF
[daemons.removed]
run = "sleep 60"
ready_delay = 1
EOF

  run pitchfork start removed
  assert_success
  run pitchfork stop removed
  assert_success
  wait_for_status removed stopped

  create_pitchfork_toml <<EOF
EOF

  run pitchfork start removed
  assert_failure
  assert_output --partial "is in state but has no config entry"
  run pitchfork status removed
  refute_output --partial "running"
}

@test "a former config cron daemon run ad hoc can be started again from its command" {
  # Keep the schedule sync from clearing the old schedule first.
  export PITCHFORK_CRON_CHECK_INTERVAL=60s
  pitchfork supervisor start --force >/dev/null 2>&1 3>&- 4>&-

  create_pitchfork_toml <<EOF
[daemons.former_cron]
run = "sleep 60"
cron = "0 0 0 1 1 *"
ready_delay = 1
EOF

  run pitchfork start former_cron
  assert_success
  run pitchfork stop former_cron
  assert_success
  wait_for_status former_cron stopped

  create_pitchfork_toml <<EOF
EOF

  run pitchfork run former_cron --delay 1 -- sleep 61
  assert_success
  run pitchfork stop former_cron
  assert_success
  wait_for_status former_cron stopped

  run pitchfork start former_cron
  assert_success
  wait_for_status former_cron running

  pitchfork stop former_cron
}

@test "starting a daemon that never existed fails" {
  create_pitchfork_toml <<EOF
EOF

  # A short name is resolved, and rejected, before the start.
  run pitchfork start never_existed
  assert_failure
  assert_output --partial "daemon 'never_existed' not found"
  # A qualified id reaches the start itself.
  run pitchfork start global/never_existed
  assert_failure
  assert_output --partial "global/never_existed not found in config or state"
}

@test "a start naming a known daemon and an unknown one starts the known one and fails" {
  create_pitchfork_toml <<EOF
[daemons.good]
run = "sleep 60"
ready_delay = 1
EOF

  run pitchfork start good global/typo
  assert_failure
  assert_output --partial "global/typo not found in config or state"
  wait_for_status good running

  pitchfork stop good
}

@test "a former config daemon run ad hoc can be started again from its command" {
  create_pitchfork_toml <<EOF
[daemons.former]
run = "sleep 60"
ready_delay = 1
EOF

  run pitchfork start former
  assert_success
  run pitchfork stop former
  assert_success
  wait_for_status former stopped

  create_pitchfork_toml <<EOF
EOF

  run pitchfork run former --delay 1 -- sleep 61
  assert_success
  run pitchfork stop former
  assert_success
  wait_for_status former stopped

  run pitchfork start former
  assert_success
  wait_for_status former running

  pitchfork stop former
}

@test "restart all includes ad-hoc daemons" {
  create_pitchfork_toml <<EOF
[daemons.config_daemon]
run = "sleep 60"
ready_delay = 1
EOF

  run pitchfork start config_daemon
  assert_success

  run pitchfork run adhoc_daemon --delay 1 -- sleep 60
  assert_success

  wait_for_status config_daemon running
  wait_for_status adhoc_daemon running

  local config_pid adhoc_pid
  config_pid=$(get_daemon_pid config_daemon)
  adhoc_pid=$(get_daemon_pid adhoc_daemon)
  [[ -n "$config_pid" ]]
  [[ -n "$adhoc_pid" ]]

  run pitchfork restart --all
  assert_success

  sleep 2

  wait_for_status config_daemon running
  wait_for_status adhoc_daemon running

  local new_config_pid new_adhoc_pid
  new_config_pid=$(get_daemon_pid config_daemon)
  new_adhoc_pid=$(get_daemon_pid adhoc_daemon)
  [[ "$new_config_pid" != "$config_pid" ]]
  [[ "$new_adhoc_pid" != "$adhoc_pid" ]]

  pitchfork stop --all
}

@test "stop during a retry backoff ends the retries" {
  local fail_script
  fail_script="$(script_path fail.sh)"

  create_pitchfork_toml <<EOF
[daemons.retry_stop]
run = "bash $fail_script 0"
retry = 8
ready_delay = 10
EOF

  pitchfork start retry_stop >/dev/null 2>&1 &
  local start_job=$!

  # Let a couple of attempts fail so the start is sleeping out a backoff with
  # no process of its own when the stop arrives.
  wait_for_log_lines retry_stop 2

  run pitchfork stop retry_stop
  assert_success

  local before
  before=$(pitchfork logs retry_stop --raw 2>/dev/null | grep -c "Failed after 0!" || true)

  # Well past the backoff that was running: the stop has to have ended the
  # sequence rather than let it start another attempt.
  sleep 8

  local after
  after=$(pitchfork logs retry_stop --raw 2>/dev/null | grep -c "Failed after 0!" || true)
  [[ "$after" -eq "$before" ]]

  run pitchfork status retry_stop
  refute_output --partial "running"

  kill "$start_job" 2>/dev/null || true
  wait "$start_job" 2>/dev/null || true
}
