#!/usr/bin/env bats
# bats file_tags=unix

setup() {
  load test_helper/common_setup
  _common_setup
}

teardown() {
  _common_teardown
}

# Stands in for mise: `x -- cmd...` runs cmd with a tool on PATH that is not
# there otherwise.
create_fake_mise() {
  mkdir -p "$TEST_TEMP_DIR/tools"
  printf '#!/bin/sh\ntouch "$1"\n' >"$TEST_TEMP_DIR/tools/project-tool"
  printf '#!/bin/sh\nshift 2\nPATH="%s:$PATH" exec "$@"\n' "$TEST_TEMP_DIR/tools" \
    >"$TEST_TEMP_DIR/fake-mise"
  chmod +x "$TEST_TEMP_DIR/tools/project-tool" "$TEST_TEMP_DIR/fake-mise"
  export PITCHFORK_MISE_BIN="$TEST_TEMP_DIR/fake-mise"
}

@test "mise = true wraps ready_cmd, health_cmd and hooks" {
  skip_on_windows "the stand-in for mise is a shell script"
  create_fake_mise
  create_pitchfork_toml <<EOF
[daemons.api]
run = "sleep 60"
mise = true
ready_cmd = "project-tool $TEST_TEMP_DIR/ready"
health_cmd = { run = ["project-tool", "$TEST_TEMP_DIR/health"], interval = "200ms" }

[daemons.api.hooks]
on_ready = "project-tool $TEST_TEMP_DIR/on_ready"
on_stop = "project-tool $TEST_TEMP_DIR/on_stop"
EOF

  pitchfork supervisor start
  run pitchfork start api
  assert_success

  wait_for_file "$TEST_TEMP_DIR/ready"
  wait_for_file "$TEST_TEMP_DIR/on_ready"
  # Health checks start on the supervisor's next interval tick (10s).
  wait_for_file "$TEST_TEMP_DIR/health" 30

  pitchfork stop api
  wait_for_file "$TEST_TEMP_DIR/on_stop"
}
