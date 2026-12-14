#!/usr/bin/env bats

setup() {
  load test_helper/common_setup
  _common_setup
  # Keep the file watcher from restarting daemons itself, so only
  # `--if-changed` can
  export PITCHFORK_WATCH_POLL_INTERVAL=1h
  restart_supervisor
}

# The supervisor reads these settings from the environment it starts in
restart_supervisor() {
  pitchfork supervisor start --force >/dev/null 2>&1 3>&- 4>&-
}

teardown() {
  _common_teardown
}

write_config() {
  create_pitchfork_toml <<TOML
[daemons.api]
run = "$1"
watch = ["server.sh"]
watch_mode = "poll"
ready_delay = 0

[daemons.plain]
run = "sleep 60"
ready_delay = 0
TOML
}

@test "start --if-changed keeps an unchanged daemon and restarts a redefined one" {
  write_config "sleep 60"
  echo one > server.sh

  run pitchfork start api --if-changed
  assert_success
  local first
  first="$(get_daemon_pid api)"

  run pitchfork start api --if-changed
  assert_success
  assert_output --partial "already running and unchanged"
  [[ "$(get_daemon_pid api)" == "$first" ]]

  write_config "sleep 61"
  run pitchfork start api
  assert_success
  [[ "$(get_daemon_pid api)" == "$first" ]]

  run pitchfork start api --if-changed
  assert_success
  local second
  second="$(get_daemon_pid api)"
  [[ -n "$second" && "$second" != "$first" ]]

  run pitchfork start api --if-changed
  assert_success
  [[ "$(get_daemon_pid api)" == "$second" ]]
}

@test "start --if-changed restarts when a watched file changes" {
  write_config "sleep 60"
  echo one > server.sh

  run pitchfork start api --if-changed
  assert_success
  local first
  first="$(get_daemon_pid api)"

  # Rewritten with the same contents
  echo one > server.sh
  run pitchfork start api --if-changed
  assert_success
  [[ "$(get_daemon_pid api)" == "$first" ]]

  echo two > server.sh
  run pitchfork start api --if-changed
  assert_success
  [[ "$(get_daemon_pid api)" != "$first" ]]
}

@test "a forced start keeps recording watched files" {
  write_config "sleep 60"
  echo one > server.sh

  run pitchfork start api --if-changed
  assert_success
  run pitchfork start api --force
  assert_success
  local forced
  forced="$(get_daemon_pid api)"

  run pitchfork start api --if-changed
  assert_success
  [[ "$(get_daemon_pid api)" == "$forced" ]]
}

@test "start --if-changed restarts once a watched daemon started without it" {
  write_config "sleep 60"
  echo one > server.sh

  run pitchfork start api plain
  assert_success
  local api plain
  api="$(get_daemon_pid api)"
  plain="$(get_daemon_pid plain)"

  run pitchfork start api plain --if-changed
  assert_success
  [[ "$(get_daemon_pid api)" != "$api" ]]
  # Nothing to read for a daemon without `watch`
  [[ "$(get_daemon_pid plain)" == "$plain" ]]

  api="$(get_daemon_pid api)"
  run pitchfork start api --if-changed
  assert_success
  [[ "$(get_daemon_pid api)" == "$api" ]]
}

@test "start --if-changed leaves a daemon the file watcher already restarted" {
  export PITCHFORK_WATCH_POLL_INTERVAL=200ms
  restart_supervisor
  write_config "sleep 60"
  echo one > server.sh

  run pitchfork start api --if-changed
  assert_success
  local first current
  first="$(get_daemon_pid api)"

  sleep 2
  echo two > server.sh
  for _ in $(seq 1 30); do
    current="$(get_daemon_pid api)"
    [[ -n "$current" && "$current" != "$first" ]] && break
    sleep 1
  done
  [[ -n "$current" && "$current" != "$first" ]]
  wait_for_status api running

  run pitchfork start api --if-changed
  assert_success
  [[ "$(get_daemon_pid api)" == "$current" ]]
}

@test "start --if-changed keeps an unchanged daemon the schedule started" {
  export PITCHFORK_CRON_CHECK_INTERVAL=1s
  export PITCHFORK_INTERVAL=1s
  create_pitchfork_toml <<TOML
[daemons.scheduled]
run = "sleep 60"
cron = { schedule = "* * * * * *", retrigger = "finish", immediate = true }
ready_delay = 0
TOML

  restart_supervisor
  wait_for_status scheduled running 30
  local first
  first="$(get_daemon_pid scheduled)"

  run pitchfork start scheduled --if-changed
  assert_success
  [[ "$(get_daemon_pid scheduled)" == "$first" ]]
}

@test "a retry of an older start leaves a newer definition running" {
  create_pitchfork_toml <<TOML
[daemons.api]
run = "echo attempt >> attempts; exit 1"
retry = 3
TOML
  pitchfork start api --if-changed >/dev/null 2>&1 3>&- 4>&- &
  local older=$!
  wait_for_file attempts

  create_pitchfork_toml <<TOML
[daemons.api]
run = "sleep 60"
ready_delay = 0
TOML
  run pitchfork start api --if-changed
  assert_success
  local newer
  newer="$(get_daemon_pid api)"

  wait "$older" || true
  [[ "$(get_daemon_pid api)" == "$newer" ]]
  wait_for_status api running
}
