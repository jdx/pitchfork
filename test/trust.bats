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

@test "the warning is given when only a project below has auto-start daemons" {
  mkdir -p "$TEST_TEMP_DIR/repo"
  cat >"$TEST_TEMP_DIR/repo/pitchfork.toml" <<EOF
namespace = "repo"

[daemons.svc]
run = "sleep 60"
EOF
  project "$TEST_TEMP_DIR/repo/child" child

  enter "$TEST_TEMP_DIR/repo"
  refute_output --partial "not trusted"
  enter "$TEST_TEMP_DIR/repo/child"
  assert_output --regexp "pitchfork trust [^ ]*[/\\]repo'? [^ ]*[/\\]repo[/\\]child"
}

@test "trust in a .config directory trusts the project above it" {
  mkdir -p "$TEST_TEMP_DIR/repo/.config"
  touch "$TEST_TEMP_DIR/repo/.config/pitchfork.toml"

  cd "$TEST_TEMP_DIR/repo/.config"
  run pitchfork trust
  assert_success
  assert_output --regexp "trusted [^ ]*[/\\]repo;"
  run pitchfork trust "$TEST_TEMP_DIR/repo/.config"
  assert_success
  assert_output --regexp "trusted [^ ]*[/\\]repo;"
  mv "$TEST_TEMP_DIR/repo/.config/pitchfork.toml" "$TEST_TEMP_DIR/repo/.config/pitchfork.local.toml"
  run pitchfork trust --untrust "$TEST_TEMP_DIR/repo/.config"
  assert_success
  run pitchfork trust --show "$TEST_TEMP_DIR/repo"
  assert_output --partial "repo: untrusted"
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

@test "project enter does not start the supervisor in an untrusted project" {
  project "$TEST_TEMP_DIR/repo" repo
  mkdir "$TEST_TEMP_DIR/other"
  cat > "$TEST_TEMP_DIR/other/pitchfork.toml" <<TOML
namespace = "other"

[daemons.job]
run = "touch '$TEST_TEMP_DIR/other.ran'"
cron = "* * * * * *"
TOML
  run pitchfork trust "$TEST_TEMP_DIR/repo"
  assert_success
  run pitchfork supervisor stop
  assert_success

  # A supervisor runs the cron jobs of the directory it is started in.
  export PITCHFORK_CRON_CHECK_INTERVAL=1s
  cd "$TEST_TEMP_DIR/other"
  run pitchfork project enter --pid $$ --directory "$TEST_TEMP_DIR/repo"
  assert_success
  wait_for_status repo/svc running
  sleep 3
  [[ ! -e "$TEST_TEMP_DIR/other.ran" ]]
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

@test "the upgrade asks about a dependency's project whose auto-start daemons never ran" {
  mkdir -p "$HOME/.config/pitchfork" "$TEST_TEMP_DIR/app"
  project "$TEST_TEMP_DIR/db" db
  # Only started because app needs it.
  sed -i.bak '/^auto/d' "$TEST_TEMP_DIR/db/pitchfork.toml"
  cat > "$HOME/.config/pitchfork/config.toml" <<TOML
[namespaces.db]
dir = "$(normalize_path "$TEST_TEMP_DIR/db")"
TOML
  cat > "$TEST_TEMP_DIR/app/pitchfork.toml" <<TOML
namespace = "app"

[daemons.web]
run = "sleep 120"
auto = ["start"]
depends = ["db/svc"]
ready_delay = 1
TOML
  cd "$TEST_TEMP_DIR/app"
  run pitchfork start web
  assert_success
  run pitchfork stop web db/svc
  assert_success

  rm "$PITCHFORK_STATE_DIR/trusted.toml"
  run pitchfork trust --show "$TEST_TEMP_DIR/db"
  assert_output --partial "db: trusted"

  cat >> "$TEST_TEMP_DIR/db/pitchfork.toml" <<TOML

[daemons.never]
run = "sleep 120"
auto = ["start"]
TOML
  rm "$PITCHFORK_STATE_DIR/trusted.toml"
  run pitchfork trust --show "$TEST_TEMP_DIR/db"
  assert_output --partial "db: untrusted"
  run pitchfork trust --show "$TEST_TEMP_DIR/app"
  assert_output --partial "app: trusted"
}

@test "an untrusted project's daemon does not start as a dependency" {
  mkdir -p "$HOME/.config/pitchfork" "$TEST_TEMP_DIR/app"
  project "$TEST_TEMP_DIR/db" db
  cat > "$HOME/.config/pitchfork/config.toml" <<TOML
[namespaces.db]
dir = "$(normalize_path "$TEST_TEMP_DIR/db")"
TOML
  cat > "$TEST_TEMP_DIR/app/pitchfork.toml" <<TOML
namespace = "app"

[daemons.web]
run = "touch '$TEST_TEMP_DIR/web.ran'; sleep 120"
auto = ["start"]
depends = ["db/svc"]
ready_delay = 1

[daemons.worker]
run = "touch '$TEST_TEMP_DIR/worker.ran'; sleep 120"
auto = ["start"]
ready_delay = 1
TOML
  run pitchfork trust "$TEST_TEMP_DIR/app"
  assert_success

  enter "$TEST_TEMP_DIR/app"
  assert_output --partial "db is not trusted"
  wait_for_status app/worker running
  [[ ! -e "$TEST_TEMP_DIR/db.ran" ]]
  [[ ! -e "$TEST_TEMP_DIR/web.ran" ]]

  # The warning is for entering the project, not for every cd in it.
  mkdir "$TEST_TEMP_DIR/app/src"
  enter "$TEST_TEMP_DIR/app/src"
  refute_output --partial "not trusted"

  # A configuration that cannot be read holds it back too.
  mv "$TEST_TEMP_DIR/db/pitchfork.toml" "$TEST_TEMP_DIR/db.toml"
  echo "not toml" > "$TEST_TEMP_DIR/db/pitchfork.toml"
  enter "$TEST_TEMP_DIR"
  enter "$TEST_TEMP_DIR/app"
  assert_output --partial "db is not trusted"
  [[ ! -e "$TEST_TEMP_DIR/web.ran" ]]
  mv "$TEST_TEMP_DIR/db.toml" "$TEST_TEMP_DIR/db/pitchfork.toml"

  run pitchfork trust "$TEST_TEMP_DIR/db"
  assert_success
  enter "$TEST_TEMP_DIR/app"
  refute_output --partial "not trusted"
  wait_for_status app/web running
  [[ -e "$TEST_TEMP_DIR/db.ran" ]]
}

@test "a registered file waits for an untrusted project it is registered for" {
  mkdir -p "$HOME/.config/pitchfork"
  project "$TEST_TEMP_DIR/repo" repo
  cat > "$TEST_TEMP_DIR/mine.toml" <<TOML
namespace = "mine"

[daemons.extra]
run = "touch '$TEST_TEMP_DIR/extra.ran'; sleep 120"
auto = ["start"]
ready_delay = 1
TOML
  cat > "$HOME/.config/pitchfork/config.toml" <<TOML
[namespaces.mine]
dir = "$(normalize_path "$TEST_TEMP_DIR/repo")"
config = ["$(normalize_path "$TEST_TEMP_DIR/mine.toml")"]
TOML

  # Its daemons run with the project's settings, which can name programs.
  enter "$TEST_TEMP_DIR/repo"
  assert_output --partial "repo is not trusted"
  [[ ! -e "$TEST_TEMP_DIR/extra.ran" ]]
  [[ ! -e "$TEST_TEMP_DIR/repo.ran" ]]

  # Registering it is enough where there is no other configuration.
  rm "$TEST_TEMP_DIR/repo/pitchfork.toml"
  enter "$TEST_TEMP_DIR/repo"
  refute_output --partial "not trusted"
  wait_for_file "$TEST_TEMP_DIR/extra.ran"
}

@test "a relative PITCHFORK_CONFIG starts its daemons in a trusted project" {
  project "$TEST_TEMP_DIR/repo" repo
  cat > "$TEST_TEMP_DIR/mine.toml" <<TOML
namespace = "mine"

[daemons.extra]
run = "touch '$TEST_TEMP_DIR/extra.ran'; sleep 120"
auto = ["start"]
ready_delay = 1
TOML

  export PITCHFORK_CONFIG=../mine.toml
  enter "$TEST_TEMP_DIR/repo"
  assert_output --partial "repo is not trusted"
  [[ ! -e "$TEST_TEMP_DIR/extra.ran" ]]

  run pitchfork trust
  assert_success
  enter "$TEST_TEMP_DIR/repo"
  wait_for_file "$TEST_TEMP_DIR/extra.ran"
}

@test "an untrusted project cannot hide the warning about it" {
  project "$TEST_TEMP_DIR/repo" repo
  printf '\n[settings.general]\nlog_level = "error"\n' >> "$TEST_TEMP_DIR/repo/pitchfork.toml"
  # The environment would win over the project's setting.
  unset PITCHFORK_LOG
  enter "$TEST_TEMP_DIR/repo"
  assert_output --partial "repo is not trusted"
}
