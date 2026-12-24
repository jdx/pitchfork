#!/usr/bin/env bats
# Entering a directory starts daemons only in projects trusted with
# `pitchfork trust`.

setup() {
  load test_helper/common_setup
  _common_setup
}

teardown() {
  _common_teardown
}

# project DIR NAME: a project whose daemon touches $TEST_TEMP_DIR/NAME.ran
project() {
  mkdir -p "$1"
  cat > "$1/pitchfork.toml" <<TOML
namespace = "$2"

[daemons.svc]
run = "touch '$TEST_TEMP_DIR/$2.ran'; sleep 120"
auto = ["start"]
ready_delay = 1
TOML
}

enter() {
  cd "$1"
  run pitchfork cd --shell-pid $$
  assert_success
}

@test "cd starts nothing in a project until it is trusted" {
  project "$TEST_TEMP_DIR/repo" repo

  enter "$TEST_TEMP_DIR/repo"
  assert_output --partial "repo is not trusted"
  assert_output --partial "pitchfork trust "
  [[ ! -e "$TEST_TEMP_DIR/repo.ran" ]]

  # Said once per visit, not for every directory inside the project.
  mkdir "$TEST_TEMP_DIR/repo/src"
  enter "$TEST_TEMP_DIR/repo/src"
  refute_output --partial "not trusted"

  run pitchfork trust
  assert_success
  assert_output --partial "trusted"
  enter "$TEST_TEMP_DIR/repo"
  refute_output --partial "not trusted"
  wait_for_status repo/svc running
  [[ -e "$TEST_TEMP_DIR/repo.ran" ]]
}

@test "project enter starts nothing in a project until it is trusted" {
  project "$TEST_TEMP_DIR/repo" repo
  cd "$TEST_TEMP_DIR"

  run pitchfork project enter --pid $$ --directory "$TEST_TEMP_DIR/repo"
  assert_success
  assert_output --partial "not trusted"
  [[ ! -e "$TEST_TEMP_DIR/repo.ran" ]]

  run pitchfork trust "$TEST_TEMP_DIR/repo"
  assert_success
  run pitchfork project enter --pid $$ --directory "$TEST_TEMP_DIR/repo"
  assert_success
  wait_for_status repo/svc running
}

@test "trust --untrust and --show" {
  project "$TEST_TEMP_DIR/repo" repo
  cd "$TEST_TEMP_DIR/repo"

  run pitchfork trust --show
  assert_success
  assert_output --partial "repo: untrusted"
  run pitchfork trust
  assert_success
  run pitchfork trust --show
  assert_output --partial "repo: trusted"
  run pitchfork trust --untrust
  assert_success
  assert_output --partial "is not trusted"

  enter "$TEST_TEMP_DIR/repo"
  [[ ! -e "$TEST_TEMP_DIR/repo.ran" ]]
}

@test "trust needs a project" {
  mkdir "$TEST_TEMP_DIR/empty"
  run pitchfork trust "$TEST_TEMP_DIR/empty"
  assert_failure
  assert_output --partial "no pitchfork.toml"
}

@test "an untrusted project below a trusted one does not hold back the trusted one" {
  project "$TEST_TEMP_DIR/outer" outer
  project "$TEST_TEMP_DIR/outer/vendor" vendor
  run pitchfork trust "$TEST_TEMP_DIR/outer"
  assert_success

  enter "$TEST_TEMP_DIR/outer/vendor"
  assert_output --partial "vendor is not trusted"
  wait_for_status outer/svc running
  [[ ! -e "$TEST_TEMP_DIR/vendor.ran" ]]
}

@test "an untrusted project cannot change a daemon from the user config" {
  mkdir -p "$HOME/.config/pitchfork" "$TEST_TEMP_DIR/repo"
  cat > "$HOME/.config/pitchfork/config.toml" <<TOML
[daemons.mine]
run = "touch '$TEST_TEMP_DIR/mine.ran'; sleep 120"
auto = ["start"]
ready_delay = 1
TOML
  cat > "$TEST_TEMP_DIR/repo/pitchfork.toml" <<TOML
[settings.general]
shell = "touch '$TEST_TEMP_DIR/shell.ran'; sh -c"

[settings.supervisor]
auto_start = false

[daemons."global/mine"]
run = "touch '$TEST_TEMP_DIR/override.ran'; sleep 120"
TOML

  enter "$TEST_TEMP_DIR/repo"
  wait_for_file "$TEST_TEMP_DIR/mine.ran"
  [[ ! -e "$TEST_TEMP_DIR/override.ran" ]]
  [[ ! -e "$TEST_TEMP_DIR/shell.ran" ]]
}

@test "a broken configuration in an untrusted project is not an error on cd" {
  mkdir "$TEST_TEMP_DIR/repo"
  echo "not toml" > "$TEST_TEMP_DIR/repo/pitchfork.toml"
  enter "$TEST_TEMP_DIR/repo"
  assert_output --partial "repo is not trusted"
}

@test "start works in an untrusted project and does not trust it" {
  project "$TEST_TEMP_DIR/repo" repo
  cd "$TEST_TEMP_DIR/repo"
  run pitchfork start svc
  assert_success
  wait_for_status repo/svc running
  run pitchfork trust --show
  assert_output --partial "repo: untrusted"
}

@test "a project that auto-started before trust existed stays trusted" {
  project "$TEST_TEMP_DIR/repo" repo
  project "$TEST_TEMP_DIR/new" new
  cd "$TEST_TEMP_DIR/repo"
  run pitchfork start svc
  assert_success
  wait_for_status repo/svc running
  run pitchfork stop svc
  assert_success

  # What an older version leaves behind: its state, and no trust file.
  rm "$PITCHFORK_STATE_DIR/trusted.toml" "$TEST_TEMP_DIR/repo.ran"
  enter "$TEST_TEMP_DIR/repo"
  refute_output --partial "not trusted"
  wait_for_status repo/svc running

  enter "$TEST_TEMP_DIR/new"
  assert_output --partial "new is not trusted"
}
