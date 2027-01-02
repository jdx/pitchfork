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

@test "mise uses each start client's MISE_ENV unless the daemon sets it" {
  skip_on_windows "the stand-in for mise is a shell script"
  create_fake_mise
  create_pitchfork_toml <<'EOF'
[settings.general]
mise = true

[daemons.api]
run = 'echo "${MISE_ENV-unset}:$CLIENT_ONLY" > api.out; echo ready; sleep 60'
ready_output = "ready"

[daemons.web]
run = 'echo "${MISE_ENV-unset}" > web.out; echo ready; sleep 60'
ready_output = "ready"

[daemons.worker]
run = 'echo "${MISE_ENV-unset}" > worker.out; echo ready; sleep 60'
ready_output = "ready"

[daemons.pinned]
env = { MISE_ENV = "fixed" }
run = 'echo "${MISE_ENV-unset}" > pinned.out; echo ready; sleep 60'
ready_output = "ready"
EOF

  MISE_ENV=stale pitchfork supervisor start --force
  MISE_ENV=agent CLIENT_ONLY=dummy pitchfork start api pinned
  MISE_ENV=staging pitchfork start web
  unset MISE_ENV
  pitchfork start worker

  assert_equal "$(cat api.out)" "agent:"
  assert_equal "$(cat web.out)" staging
  assert_equal "$(cat worker.out)" unset
  assert_equal "$(cat pinned.out)" fixed
}

@test "mise uses the current selector for ad-hoc runs and restarts" {
  skip_on_windows "the stand-in for mise is a shell script"
  create_fake_mise
  PITCHFORK_MISE=true MISE_ENV=stale pitchfork supervisor start --force
  MISE_ENV=agent pitchfork run adhoc --output ready -- sh -c 'echo "${MISE_ENV-unset}" > adhoc.out; echo ready; sleep 60'
  assert_equal "$(cat adhoc.out)" agent
  MISE_ENV=staging pitchfork restart adhoc
  assert_equal "$(cat adhoc.out)" staging
  unset MISE_ENV
  pitchfork restart adhoc
  assert_equal "$(cat adhoc.out)" unset
}

@test "mise keeps the supervisor selector for boot starts" {
  skip_on_windows "the stand-in for mise is a shell script"
  create_fake_mise
  create_pitchfork_toml <<'EOF'
[daemons.boot]
mise = true
boot_start = true
run = 'echo "$MISE_ENV" > boot.out; sleep 60'
EOF

  pitchfork supervisor stop
  MISE_ENV=service pitchfork supervisor run --boot >boot.log 2>&1 3>&- 4>&- &
  local sup_pid=$!
  wait_for_file boot.out 10
  assert_equal "$(cat boot.out)" service
  pitchfork supervisor stop
  wait "$sup_pid" || true
}
