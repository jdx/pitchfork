#!/usr/bin/env bats

setup() {
  load test_helper/common_setup
  _common_setup
}

teardown() {
  _common_teardown
}

# ============================================================================
# Slug resolution tests
# ============================================================================

@test "slug start/stop resolves daemon by slug" {
  local proj="$TEST_TEMP_DIR/slugtest"
  mkdir -p "$proj"
  cd "$proj"

  create_pitchfork_toml <<'EOF'
[daemons.api-server]
run = "sleep 60"
EOF

  run pitchfork proxy add api --daemon api-server
  assert_success

  run pitchfork start api
  assert_success

  sleep 1

  run pitchfork status api
  assert_success
  assert_output --partial "running"

  run pitchfork stop api
  assert_success

  sleep 1

  run pitchfork status api
  [[ "$output" == *"stopped"* || "$output" == *"exited"* ]]
}

@test "slug resolves from a different directory" {
  local proj="$TEST_TEMP_DIR/cross-slug"
  local other_dir="$TEST_TEMP_DIR/other"
  mkdir -p "$proj" "$other_dir"

  cd "$proj"
  create_pitchfork_toml <<'EOF'
[daemons.backend]
run = "sleep 60"
EOF

  run pitchfork proxy add be --daemon backend
  assert_success

  run pitchfork start backend
  assert_success

  sleep 1

  cd "$other_dir"
  run pitchfork status be
  assert_success
  assert_output --partial "running"

  run pitchfork stop be
  assert_success
}

@test "slug that is not a valid daemon name still resolves" {
  local proj="$TEST_TEMP_DIR/invalid-name-slug"
  local other_dir="$TEST_TEMP_DIR/invalid-name-other"
  mkdir -p "$proj" "$other_dir"

  cd "$proj"
  create_pitchfork_toml <<'EOF'
[daemons.backend]
run = "sleep 60"
EOF

  # `--` is allowed in a slug but not in a daemon name.
  run pitchfork proxy add my--alias --daemon backend
  assert_success

  run pitchfork start my--alias
  assert_success

  cd "$other_dir"
  run pitchfork status my--alias
  assert_success
  assert_output --partial "invalid-name-slug/backend"
  assert_output --partial "running"

  run pitchfork stop my--alias
  assert_success
}

@test "proxy add accepts a dotted slug and rejects empty labels" {
  local proj="$TEST_TEMP_DIR/dotted-slug"
  mkdir -p "$proj"
  cd "$proj"
  create_pitchfork_toml <<'EOF'
[daemons.emails]
run = "sleep 60"
EOF

  run pitchfork proxy add emails.w537 --daemon emails
  assert_success

  run pitchfork start emails.w537
  assert_success
  run pitchfork status emails.w537
  assert_success
  assert_output --partial "dotted-slug/emails"
  run pitchfork stop emails.w537
  assert_success

  local bad
  for bad in .w537 w537. emails..w537; do
    run pitchfork proxy add "$bad" --daemon emails
    assert_failure
    assert_output --partial "empty label"
  done

  run pitchfork proxy remove emails.w537
  assert_success
}

@test "slug takes priority over daemon name in another namespace" {
  local proj_a="$TEST_TEMP_DIR/proj-a"
  local proj_b="$TEST_TEMP_DIR/proj-b"
  mkdir -p "$proj_a" "$proj_b"

  cd "$proj_a"
  create_pitchfork_toml <<'EOF'
[daemons.web]
run = "sleep 60"
EOF
  run pitchfork proxy add frontend --daemon web
  assert_success

  cd "$proj_b"
  create_pitchfork_toml <<'EOF'
[daemons.frontend]
run = "sleep 60"
EOF

  cd "$proj_a"
  run pitchfork start web
  assert_success
  sleep 0.5

  cd "$proj_b"
  run pitchfork start frontend
  assert_success
  sleep 1

  cd "$proj_a"
  run pitchfork status frontend
  assert_success
  assert_output --partial "running"
  [[ "$output" != *"proj-b"* ]]
  [[ "$output" == *"proj-a"* || "$output" == *"web"* ]]

  cd "$proj_a"
  run pitchfork stop web || true
  cd "$proj_b"
  run pitchfork stop frontend || true
}

@test "local daemon takes priority over another project's slug of the same name" {
  local proj_a="$TEST_TEMP_DIR/slug-owner"
  local proj_b="$TEST_TEMP_DIR/slug-local"
  mkdir -p "$proj_a" "$proj_b"

  cd "$proj_a"
  create_pitchfork_toml <<'EOF'
[daemons.api]
run = "sleep 60"
EOF
  run pitchfork proxy add api --daemon api
  assert_success

  cd "$proj_b"
  create_pitchfork_toml <<'EOF'
[daemons.api]
run = "sleep 60"
EOF

  run pitchfork start api
  assert_success
  refute_output --partial "not found"

  run pitchfork status api
  assert_success
  assert_output --partial "slug-local/api"
  assert_output --partial "running"

  run pitchfork stop api
  assert_success

  cd "$proj_a"
  run pitchfork status api
  assert_success
  assert_output --partial "slug-owner/api"
  refute_output --partial "running"
}

@test "slug takes priority over same-named daemon in another namespace" {
  local proj_c="$TEST_TEMP_DIR/proj-c"
  local proj_d="$TEST_TEMP_DIR/proj-d"
  mkdir -p "$proj_c" "$proj_d"

  cd "$proj_c"
  create_pitchfork_toml <<'EOF'
[daemons.frontend]
run = "sleep 60"
EOF
  run pitchfork proxy add frontend-slug --daemon frontend
  assert_success

  cd "$proj_d"
  create_pitchfork_toml <<'EOF'
[daemons.frontend]
run = "sleep 60"
EOF

  cd "$proj_c"
  run pitchfork start frontend
  assert_success
  sleep 0.5

  cd "$proj_d"
  run pitchfork start frontend
  assert_success
  sleep 1

  cd "$proj_d"
  run pitchfork status frontend-slug
  assert_success
  assert_output --partial "running"
  assert_output --partial "proj-c"
  [[ "$output" != *"proj-d"* ]]

  cd "$proj_c"
  run pitchfork stop frontend || true
  cd "$proj_d"
  run pitchfork stop frontend || true
}

@test "logs command resolves daemon by slug" {
  local proj="$TEST_TEMP_DIR/slug-logs"
  mkdir -p "$proj"
  cd "$proj"

  create_pitchfork_toml <<'EOF'
[daemons.myservice]
run = "echo 'slug log test' && sleep 30"
EOF

  run pitchfork proxy add svc --daemon myservice
  assert_success

  run pitchfork start svc
  assert_success

  sleep 2

  run pitchfork logs svc -n 10
  assert_success
  assert_output --partial "slug log test"

  run pitchfork stop myservice || true
}

@test "restart command resolves daemon by slug" {
  local proj="$TEST_TEMP_DIR/slug-restart"
  mkdir -p "$proj"
  cd "$proj"

  create_pitchfork_toml <<'EOF'
[daemons.worker]
run = "sleep 60"
EOF

  run pitchfork proxy add w --daemon worker
  assert_success

  run pitchfork start w
  assert_success

  sleep 1

  run pitchfork restart w
  assert_success

  sleep 1

  run pitchfork status w
  assert_success
  assert_output --partial "running"

  run pitchfork stop worker || true
}

# ============================================================================
# Proxy URL display tests
# ============================================================================

@test "list shows proxy URL when proxy is enabled" {
  local proj="$TEST_TEMP_DIR/proxy-list"
  mkdir -p "$proj"
  cd "$proj"

  local port
  port=$(free_port)

  local http_script
  http_script="$(script_path http_server.py)"

  create_pitchfork_toml <<EOF
[daemons.api]
run = "python3 -u $http_script 0 $port"
port = $port
EOF

  run pitchfork proxy add api
  assert_success

  run pitchfork start api
  assert_success
  sleep 2

  run env PITCHFORK_PROXY_ENABLE=true PITCHFORK_PROXY_TLD=localhost PITCHFORK_PROXY_PORT=7777 pitchfork list
  assert_success
  assert_output --partial "localhost:7777"

  run pitchfork stop api || true
  kill_port "$port"
}

@test "status shows proxy URL when proxy is enabled" {
  local proj="$TEST_TEMP_DIR/proxy-status"
  mkdir -p "$proj"
  cd "$proj"

  local port
  port=$(free_port)

  local http_script
  http_script="$(script_path http_server.py)"

  create_pitchfork_toml <<EOF
[daemons.server]
run = "python3 -u $http_script 0 $port"
port = $port
EOF

  run pitchfork proxy add server
  assert_success

  run pitchfork start server
  assert_success
  sleep 2

  run env PITCHFORK_PROXY_ENABLE=true PITCHFORK_PROXY_TLD=localhost PITCHFORK_PROXY_PORT=7777 pitchfork status server
  assert_success
  assert_output --partial "Proxy:"
  assert_output --partial "localhost:7777"

  run pitchfork stop server || true
  kill_port "$port"
}

@test "start shows proxy URL when proxy is enabled" {
  local proj="$TEST_TEMP_DIR/proxy-start"
  mkdir -p "$proj"
  cd "$proj"

  local port
  port=$(free_port)

  local http_script
  http_script="$(script_path http_server.py)"

  create_pitchfork_toml <<EOF
[daemons.app]
run = "python3 -u $http_script 0 $port"
port = $port
EOF

  run pitchfork proxy add app
  assert_success

  run env PITCHFORK_PROXY_ENABLE=true PITCHFORK_PROXY_TLD=localhost PITCHFORK_PROXY_PORT=7777 pitchfork start app
  assert_success
  [[ "$output" == *"Proxy:"* || "$output" == *"localhost:7777"* ]]

  run pitchfork stop app || true
  kill_port "$port"
}

# ============================================================================
# Proxy command tests
# ============================================================================

@test "proxy status shows disabled when proxy is off" {
  create_pitchfork_toml <<'EOF'
[daemons.dummy]
run = "sleep 1"
EOF

  run env PITCHFORK_PROXY_ENABLE=false pitchfork proxy status
  assert_success
  assert_output --partial "disabled"
}

@test "proxy status shows enabled when proxy is on" {
  create_pitchfork_toml <<'EOF'
[daemons.dummy]
run = "sleep 1"
EOF

  run env PITCHFORK_PROXY_ENABLE=true PITCHFORK_PROXY_TLD=localhost PITCHFORK_PROXY_PORT=7777 pitchfork proxy status
  assert_success
  assert_output --partial "enabled"
  assert_output --partial "Scheme:  https"
  assert_output --partial "TLD:     localhost"
  assert_output --partial "Port:    7777"
}

@test "proxy trust fails when certificate is missing" {
  create_pitchfork_toml <<'EOF'
[daemons.dummy]
run = "sleep 1"
EOF

  run pitchfork proxy trust 2>&1
  assert_failure

  assert_output --partial "CA certificate not found at"
}

# ============================================================================
# Proxy URL format tests
# ============================================================================

# A hostname is derived from a daemon's `port`, so a daemon without one is not
# routable and shows no URL, in any namespace.
@test "daemons without a port never show proxy URL regardless of namespace" {
  # Test global namespace
  local proj_dir="$TEST_TEMP_DIR/proj-global"
  mkdir -p "$proj_dir"
  cd "$proj_dir"
  create_pitchfork_toml <<EOF
[daemons.web]
run = "sleep 60"

[daemons.web.ready]
port = 0
EOF
  pitchfork supervisor start
  pitchfork start web
  run pitchfork status web
  assert_success
  [[ "$output" != *"Proxy:"* ]]

  pitchfork stop web
  pitchfork supervisor stop 2>/dev/null || true

  # Test local namespace
  local orig_state_dir="$PITCHFORK_STATE_DIR"
  local proj_local="$TEST_TEMP_DIR/proj-local"
  mkdir -p "$proj_local"
  cd "$proj_local"
  export PITCHFORK_STATE_DIR="$(mktemp -d /tmp/pf-test-XXXXXX)"
  mkdir -p "$PITCHFORK_STATE_DIR/logs"
  create_pitchfork_toml <<EOF
namespace = "myproject"

[daemons.web]
run = "sleep 60"
EOF
  pitchfork supervisor start
  pitchfork start web
  run pitchfork status web
  assert_success
  [[ "$output" != *"Proxy:"* ]]

  pitchfork stop web
  pitchfork supervisor stop 2>/dev/null || true
  rm -rf "$PITCHFORK_STATE_DIR"
  export PITCHFORK_STATE_DIR="$orig_state_dir"
}

# ============================================================================
# Header handling tests
# ============================================================================

@test "proxy rejoins split cookie header fields before forwarding" {
  local proj="$TEST_TEMP_DIR/split-cookie"
  mkdir -p "$proj"
  cd "$proj"

  local echo_script daemon_port proxy_port
  echo_script="$(to_shell_path "$(script_path cookie_echo_server.py)")"
  daemon_port=$(free_port)
  proxy_port=$(free_port)

  create_pitchfork_toml <<EOF
[daemons.cookie-echo]
run = 'python3 -u $echo_script $daemon_port'
port = $daemon_port
ready_http = "http://127.0.0.1:$daemon_port/"
EOF

  run pitchfork proxy add cookies --daemon cookie-echo
  assert_success

  # The supervisor owns the proxy listener, so it needs the settings in its own
  # environment. The one common_setup started predates them. `supervisor start`
  # returns once the socket accepts, and the supervisor binds the proxy before
  # it opens the socket, so no sleep is needed.
  PITCHFORK_PROXY_ENABLE=true \
    PITCHFORK_PROXY_HTTPS=false \
    PITCHFORK_PROXY_TLD=localhost \
    PITCHFORK_PROXY_PORT=$proxy_port \
    pitchfork supervisor start --force >/dev/null 2>&1

  run pitchfork start cookie-echo
  assert_success

  # An HTTP/2 client is allowed to send each cookie as its own field, and
  # browsers do. This sends the two fields over HTTP/1.1, which lands in the
  # proxy's header map in the same shape; the HTTP/2 decoding itself is
  # hyper's and is not exercised here.
  run curl -s -H "Host: cookies.localhost" \
    -H "Cookie: _session=abc123" \
    -H "Cookie: theme=dark" \
    "http://127.0.0.1:$proxy_port/"
  assert_success
  assert_output --partial "fields=1"
  assert_output --partial "cookie=_session=abc123; theme=dark"
}

# ============================================================================
# Automatic hostname tests
# ============================================================================

@test "automatic hostname routes to a daemon without a registered slug" {
  local proj="$TEST_TEMP_DIR/hostproj"
  mkdir -p "$proj"
  cd "$proj"

  local http_script daemon_port proxy_port
  http_script="$(to_shell_path "$(script_path http_server.py)")"
  daemon_port=$(free_port)
  proxy_port=$(free_port)

  create_pitchfork_toml <<EOF
[daemons.api]
run = 'python3 -u $http_script 0 $daemon_port'
port = $daemon_port
ready_http = "http://127.0.0.1:$daemon_port/health"
EOF

  PITCHFORK_PROXY_ENABLE=true \
    PITCHFORK_PROXY_HTTPS=false \
    PITCHFORK_PROXY_TLD=localhost \
    PITCHFORK_PROXY_PORT=$proxy_port \
    pitchfork supervisor start --force >/dev/null 2>&1

  run pitchfork start api
  assert_success

  # The hostname registry is cached for a couple of seconds, so the daemon's
  # directory may not be in it the instant the daemon starts.
  sleep 3

  # <daemon>.<project>.<tld> reaches the daemon itself.
  run curl -s -o /dev/null -w "%{http_code}" \
    -H "Host: api.hostproj.localhost" \
    "http://127.0.0.1:$proxy_port/health"
  assert_success
  assert_output "200"

  # <project>.<tld> is reserved for the project page and never routes to a daemon.
  run curl -s -w '\n%{http_code}' -H "Host: hostproj.localhost" \
    "http://127.0.0.1:$proxy_port/health"
  assert_success
  assert_output --partial "reserved"
  assert_output --partial "api.hostproj.localhost"
  [[ "${lines[-1]}" == "200" ]]

  # An unknown daemon of a known project is a 404 that lists the known names.
  run curl -s -w '\n%{http_code}' -H "Host: nope.hostproj.localhost" \
    "http://127.0.0.1:$proxy_port/health"
  assert_success
  assert_output --partial "Unknown daemon"
  assert_output --partial "api"
  [[ "${lines[-1]}" == "404" ]]

  run pitchfork stop api || true
  kill_port "$daemon_port"
}

@test "worktree hostname routes to the worktree's daemon and reaches it as PITCHFORK_URL" {
  local project="$TEST_TEMP_DIR/wtproj"
  mkdir -p "$project"
  cd "$project"
  git init -q .
  git -c user.email=t@t -c user.name=t commit -q --allow-empty -m init

  local url_script daemon_port proxy_port
  url_script="$(to_shell_path "$(script_path echo_env_server.py)")"
  daemon_port=$(free_port)
  proxy_port=$(free_port)

  create_pitchfork_toml <<EOF
[daemons.api]
run = 'python3 -u $url_script $daemon_port PITCHFORK_URL'
port = $daemon_port
ready_http = "http://127.0.0.1:$daemon_port/"
EOF

  git worktree add -q ../fix-login -b fix-login
  cp pitchfork.toml ../fix-login/

  PITCHFORK_PROXY_ENABLE=true \
    PITCHFORK_PROXY_HTTPS=false \
    PITCHFORK_PROXY_TLD=localhost \
    PITCHFORK_PROXY_PORT=$proxy_port \
    pitchfork supervisor start --force >/dev/null 2>&1

  # Start only the worktree's copy, so the primary checkout's daemon cannot be
  # the one answering.
  cd "$TEST_TEMP_DIR/fix-login"
  run pitchfork start api
  assert_success
  sleep 3

  # The worktree's hostname carries its label, and the daemon received that
  # same URL in its environment.
  run curl -s -H "Host: api.fix-login.wtproj.localhost" "http://127.0.0.1:$proxy_port/"
  assert_success
  assert_output --partial "http://api.fix-login.wtproj.localhost:$proxy_port"

  run pitchfork stop api || true
  kill_port "$daemon_port"
}

@test "a config in a subdirectory gets hostnames in the primary checkout and its worktrees" {
  local project="$TEST_TEMP_DIR/subproj"
  mkdir -p "$project/app"
  cd "$project"
  git init -q .

  local url_script daemon_port proxy_port
  url_script="$(to_shell_path "$(script_path echo_env_server.py)")"
  daemon_port=$(free_port)
  proxy_port=$(free_port)

  # Nothing at the checkout root: the whole stack lives in app/.
  cat > app/pitchfork.toml <<EOF
[daemons.api]
run = 'python3 -u $url_script $daemon_port PITCHFORK_URL'
port = $daemon_port
ready_http = "http://127.0.0.1:$daemon_port/"
EOF
  git add app/pitchfork.toml
  git -c user.email=t@t -c user.name=t commit -q -m init
  git worktree add -q ../fix-login -b fix-login

  export PITCHFORK_PROXY_ENABLE=true PITCHFORK_PROXY_HTTPS=false \
    PITCHFORK_PROXY_TLD=localhost PITCHFORK_PROXY_PORT=$proxy_port
  pitchfork supervisor start --force >/dev/null 2>&1

  # Start only the worktree's copy, so the primary checkout's daemon cannot be
  # the one answering.
  cd "$TEST_TEMP_DIR/fix-login/app"
  run pitchfork start api
  assert_success
  assert_output --partial "http://api.fix-login.subproj.localhost:$proxy_port"
  sleep 3

  run curl -s -H "Host: api.fix-login.subproj.localhost" "http://127.0.0.1:$proxy_port/"
  assert_success
  assert_output --partial "http://api.fix-login.subproj.localhost:$proxy_port"

  # The project is listed, and the primary checkout's app/ has its hostname
  # too, though its daemon was never started.
  run bash -c "pitchfork proxy status --json 2>/dev/null | jq -r '.projects[] | select(.project == \"subproj\") | .daemons[].host'"
  assert_success
  assert_output "api.subproj"

  run pitchfork stop fix-login-app/api || true
  kill_port "$daemon_port"
}

@test "subdirectories and another directory can share one label" {
  local project="$TEST_TEMP_DIR/mono" other="$TEST_TEMP_DIR/elsewhere" gen="$TEST_TEMP_DIR/gen-mono"
  local url_script proxy_port app dir
  url_script="$(to_shell_path "$(script_path echo_env_server.py)")"
  proxy_port=$(free_port)

  mkdir -p "$project/apps/api" "$project/apps/web" "$other" "$gen"
  git init -q "$project"

  local -A ports=([api]="$(free_port)" [web]="$(free_port)" [jobs]="$(free_port)")
  local -A dirs=([api]="$project/apps/api" [web]="$project/apps/web" [jobs]="$other")
  for app in api web jobs; do
    cat > "$gen/$app.toml" <<EOT
[daemons.$app]
run = 'python3 -u $url_script ${ports[$app]} PITCHFORK_URL'
port = ${ports[$app]}
ready_http = "http://127.0.0.1:${ports[$app]}/"
EOT
    run pitchfork config add "$gen/$app.toml" --dir "${dirs[$app]}" \
      --namespace "shop-$app" --label shop --shared
    assert_success
  done

  # A directory that names the label without --shared, but has no daemon with a
  # port, claims nothing.
  local idle="$TEST_TEMP_DIR/idle/shop"
  mkdir -p "$idle"
  printf '[daemons.lint]\nrun = "sleep 60"\n' >"$gen/idle.toml"
  run pitchfork config add "$gen/idle.toml" --dir "$idle" --namespace idle \
    --label shop
  assert_success

  export PITCHFORK_PROXY_ENABLE=true PITCHFORK_PROXY_HTTPS=false \
    PITCHFORK_PROXY_TLD=localhost PITCHFORK_PROXY_PORT=$proxy_port
  pitchfork supervisor start --force >/dev/null 2>&1

  for app in api web jobs; do
    dir="${dirs[$app]}"
    cd "$dir"
    run pitchfork start "$app"
    assert_success
    assert_output --partial "http://$app.shop.localhost:$proxy_port"
  done
  sleep 3

  for app in api web jobs; do
    run curl -s -H "Host: $app.shop.localhost" "http://127.0.0.1:$proxy_port/"
    assert_success
    assert_output --partial "http://$app.shop.localhost:$proxy_port"
  done
  run bash -c "pitchfork proxy status --json 2>/dev/null | jq -r '.conflicts | length'"
  assert_output "0"

  # A shared directory whose daemons all contest a label still contests it for
  # the others, beside the directory that claims nothing.
  local dupe="$TEST_TEMP_DIR/dupe/shop"
  mkdir -p "$dupe"
  printf '[daemons.one]\nrun = "sleep 60"\nport = 3981\nproxy = "api"\n[daemons.two]\nrun = "sleep 60"\nport = 3982\nproxy = "api"\n' >"$gen/dupe.toml"
  run pitchfork config add "$gen/dupe.toml" --dir "$dupe" --namespace dupe \
    --label shop --shared
  assert_success
  cd "${dirs[web]}"
  run bash -c "pitchfork proxy status --json 2>/dev/null | jq -r '.conflicts[]' | grep -c \"label 'api'\""
  assert_success

  for app in api web jobs; do
    run pitchfork stop "shop-$app/$app" || true
    kill_port "${ports[$app]}"
  done
}

# A monorepo whose apps are each registered with a label of their own.
@test "a subdirectory registered with its own label is its own project" {
  local project="$TEST_TEMP_DIR/mono" gen="$TEST_TEMP_DIR/gen-mono"
  local url_script proxy_port app
  url_script="$(to_shell_path "$(script_path echo_env_server.py)")"
  proxy_port=$(free_port)

  mkdir -p "$project/apps/billing" "$project/apps/identity" "$gen"
  cd "$project"
  git init -q .
  git -c user.email=t@t -c user.name=t commit -q --allow-empty -m init

  local -A ports=([billing]="$(free_port)" [identity]="$(free_port)")
  for app in billing identity; do
    cat > "$gen/$app.toml" <<EOT
[daemons.api]
run = 'python3 -u $url_script ${ports[$app]} PITCHFORK_URL'
port = ${ports[$app]}
ready_http = "http://127.0.0.1:${ports[$app]}/"
EOT
    run pitchfork config add "$gen/$app.toml" --dir "$project/apps/$app" \
      --namespace "$app-528f92b1" --label "$app"
    assert_success
  done

  export PITCHFORK_PROXY_ENABLE=true PITCHFORK_PROXY_HTTPS=false \
    PITCHFORK_PROXY_TLD=localhost PITCHFORK_PROXY_PORT=$proxy_port
  pitchfork supervisor start --force >/dev/null 2>&1

  for app in billing identity; do
    cd "$project/apps/$app"
    run pitchfork start api
    assert_success
    assert_output --partial "http://api.$app.localhost:$proxy_port"
  done
  sleep 3

  for app in billing identity; do
    run curl -s -H "Host: api.$app.localhost" "http://127.0.0.1:$proxy_port/"
    assert_success
    assert_output --partial "http://api.$app.localhost:$proxy_port"
  done
  # Neither app is served under the repository's name.
  run curl -s -o /dev/null -w '%{http_code}' -H "Host: api.mono.localhost" "http://127.0.0.1:$proxy_port/"
  assert_output "404"
  run bash -c "pitchfork proxy status --json 2>/dev/null | jq -r '.conflicts | length'"
  assert_output "0"

  for app in billing identity; do
    run pitchfork stop "$app-528f92b1/api" || true
    kill_port "${ports[$app]}"
  done
}

@test "an empty checkout root does not contest a subdirectory's label" {
  local project="$TEST_TEMP_DIR/mono" gen="$TEST_TEMP_DIR/gen-mono"
  local proxy_port api_port url_script
  proxy_port=$(free_port)
  api_port=$(free_port)
  url_script="$(to_shell_path "$(script_path echo_env_server.py)")"

  mkdir -p "$project/apps/a/tools" "$gen"
  cd "$project"
  git init -q .

  printf '[daemons.web]\nrun = "sleep 60"\nport = %s\n' "$(free_port)" >"$gen/a.toml"
  cat >"$gen/tools.toml" <<EOT
[daemons.api]
run = 'python3 -u $url_script $api_port PITCHFORK_URL'
port = $api_port
ready_http = "http://127.0.0.1:$api_port/"
EOT
  run pitchfork config add "$gen/a.toml" --dir "$project/apps/a" --namespace a --label a
  assert_success
  # The same label as the checkout root, which has no daemon of its own.
  run pitchfork config add "$gen/tools.toml" --dir "$project/apps/a/tools" \
    --namespace tools --label mono
  assert_success

  export PITCHFORK_PROXY_ENABLE=true PITCHFORK_PROXY_HTTPS=false \
    PITCHFORK_PROXY_TLD=localhost PITCHFORK_PROXY_PORT=$proxy_port
  pitchfork supervisor start --force >/dev/null 2>&1

  cd "$project/apps/a/tools"
  run pitchfork start api
  assert_success
  assert_output --partial "http://api.mono.localhost:$proxy_port"
  sleep 3
  run curl -s -H "Host: api.mono.localhost" "http://127.0.0.1:$proxy_port/"
  assert_success
  assert_output --partial "http://api.mono.localhost:$proxy_port"
  run bash -c "pitchfork proxy status --json 2>/dev/null | jq -r '.conflicts | length'"
  assert_output "0"
  run pitchfork stop tools/api
}

@test "worktree_label from a registered external config renames the hostname" {
  local project="$TEST_TEMP_DIR/labelproj"
  local generated="$TEST_TEMP_DIR/generated-label"
  mkdir -p "$project" "$generated"
  cd "$project"
  git init -q .
  git -c user.email=t@t -c user.name=t commit -q --allow-empty -m init
  create_pitchfork_toml <<'EOF'
[daemons.api]
run = "sleep 60"
port = 3999
EOF
  git worktree add -q ../wt-raw -b wt-raw
  cp pitchfork.toml ../wt-raw/

  # A generator such as mise writes its config outside the project and
  # registers it for that directory; the label must be honored from there.
  cat > "$generated/pitchfork.toml" <<'EOF'
worktree_label = "renamed"

[daemons.api]
run = "sleep 60"
port = 3999
EOF
  cd "$TEST_TEMP_DIR/wt-raw"
  run pitchfork config add "$generated/pitchfork.toml" --dir "$TEST_TEMP_DIR/wt-raw"
  assert_success

  run env PITCHFORK_PROXY_ENABLE=true PITCHFORK_PROXY_HTTPS=false \
    PITCHFORK_PROXY_TLD=localhost PITCHFORK_PROXY_PORT=7788 pitchfork proxy status
  assert_success
  assert_output --partial "api.renamed.labelproj.localhost:7788"
  refute_output --partial "api.wt-raw.labelproj.localhost"
}

@test "a worktree label equal to a primary daemon label takes the hostname and is reported" {
  local project="$TEST_TEMP_DIR/clashproj"
  local generated="$TEST_TEMP_DIR/generated-clash"
  mkdir -p "$project" "$generated"
  cd "$project"
  git init -q .
  git -c user.email=t@t -c user.name=t commit -q --allow-empty -m init
  create_pitchfork_toml <<'EOF'
[daemons.api]
run = "sleep 60"
port = 3998

[daemons.web]
run = "sleep 60"
port = 3997
EOF
  git worktree add -q ../wt-clash -b wt-clash
  cp pitchfork.toml ../wt-clash/

  # The worktree takes the label `api` from a registered config.
  cat > "$generated/pitchfork.toml" <<'EOF'
worktree_label = "api"

[daemons.api]
run = "sleep 60"
port = 3998
EOF
  cd "$TEST_TEMP_DIR/wt-clash"
  run pitchfork config add "$generated/pitchfork.toml" --dir "$TEST_TEMP_DIR/wt-clash"
  assert_success

  run env PITCHFORK_PROXY_ENABLE=true PITCHFORK_PROXY_HTTPS=false \
    PITCHFORK_PROXY_TLD=localhost PITCHFORK_PROXY_PORT=7789 pitchfork proxy status
  assert_success
  # The worktree page owns api.clashproj, so the primary checkout's api daemon
  # is not listed under it, and the clash is reported with what to change.
  assert_output --partial "Conflicts:"
  assert_output --partial "'api.clashproj' opens that worktree's page"
  assert_output --partial "api — http://api.clashproj.localhost:7789"
  refute_output --partial "http://api.clashproj.localhost:7789 ["
  assert_output --partial "web — http://web.clashproj.localhost:7789 ["
  assert_output --partial "api — no hostname: a worktree has its label (see Conflicts)"
  assert_output --partial "api — http://api.api.clashproj.localhost:7789 ["
}

@test "proxy_host_header = routed sends the routed hostname as Host" {
  if ! command -v python3 >/dev/null 2>&1; then
    skip "python3 not available"
  fi

  local proj="$TEST_TEMP_DIR/routed-host"
  mkdir -p "$proj"
  cd "$proj"

  local echo_script daemon_port proxy_port
  echo_script="$(to_shell_path "$(script_path header_echo_server.py)")"
  daemon_port=$(free_port)
  proxy_port=$(free_port)

  create_pitchfork_toml <<EOF
[daemons.api]
run = 'python3 -u $echo_script $daemon_port'
port = $daemon_port
ready_http = "http://127.0.0.1:$daemon_port/"
proxy_host_header = "routed"
EOF

  PITCHFORK_PROXY_ENABLE=true \
    PITCHFORK_PROXY_HTTPS=false \
    PITCHFORK_PROXY_TLD=localhost \
    PITCHFORK_PROXY_PORT=$proxy_port \
    pitchfork supervisor start --force >/dev/null 2>&1

  run pitchfork start api
  assert_success
  sleep 2

  run curl -s -H "Host: api.routed-host.localhost:$proxy_port" "http://127.0.0.1:$proxy_port/"
  assert_success
  assert_line "host=api.routed-host.localhost:$proxy_port"
  assert_line "x-forwarded-host=api.routed-host.localhost:$proxy_port"
}

@test "proxy_path routes one hostname to several daemons" {
  if ! command -v python3 >/dev/null 2>&1; then
    skip "python3 not available"
  fi

  local proj="$TEST_TEMP_DIR/paths"
  mkdir -p "$proj"
  cd "$proj"

  local echo_script stream_script front_port api_port auth_port ws_port proxy_port base
  echo_script="$(to_shell_path "$(script_path header_echo_server.py)")"
  front_port=$(free_port)
  api_port=$(free_port)
  auth_port=$(free_port)
  ws_port=$(free_port)
  stream_script="$(to_shell_path "$(script_path stream_server.py)")"
  proxy_port=$(free_port)
  base="http://127.0.0.1:$proxy_port"

  create_pitchfork_toml <<EOF
[daemons.front]
run = 'python3 -u $echo_script $front_port'
port = $front_port
ready_http = "http://127.0.0.1:$front_port/"
proxy = "web"

[daemons.api]
run = 'python3 -u $echo_script $api_port'
port = $api_port
ready_http = "http://127.0.0.1:$api_port/"
proxy = "web"
proxy_path = "/api"

[daemons.auth]
run = 'python3 -u $echo_script $auth_port'
port = $auth_port
ready_http = "http://127.0.0.1:$auth_port/"
proxy = "web"
proxy_path = "/auth"
proxy_strip_prefix = true

[daemons.socket]
run = 'python3 -u $stream_script $ws_port'
port = $ws_port
ready_port = $ws_port
proxy = "web"
proxy_path = "/ws"
EOF

  export PITCHFORK_PROXY_ENABLE=true PITCHFORK_PROXY_HTTPS=false \
    PITCHFORK_PROXY_TLD=localhost PITCHFORK_PROXY_PORT=$proxy_port
  pitchfork supervisor start --force >/dev/null 2>&1

  run pitchfork start front api auth socket
  assert_success
  assert_output --partial "http://web.paths.localhost:$proxy_port/api"
  sleep 2

  run curl -s -H "Host: web.paths.localhost:$proxy_port" "$base/api-v2"
  assert_line "port=$front_port"
  assert_line "path=/api-v2"

  run curl -s -H "Host: web.paths.localhost:$proxy_port" \
    -H "X-Forwarded-Prefix: /forged" "$base/api/users?q=1"
  assert_line "port=$api_port"
  assert_line "path=/api/users?q=1"
  assert_line "x-forwarded-host=web.paths.localhost:$proxy_port"
  assert_line "x-forwarded-prefix="

  run curl -s -H "Host: web.paths.localhost:$proxy_port" "$base/auth/login?q=1"
  assert_line "port=$auth_port"
  assert_line "path=/login?q=1"
  assert_line "x-forwarded-prefix=/auth"

  # A protocol upgrade is routed by path too. Git Bash would rewrite `/ws` to a
  # Windows path before python sees it.
  export MSYS2_ARG_CONV_EXCL=/ws
  run python3 "$(script_path hold_upgrade.py)" "$proxy_port" web.paths.localhost /ws 0
  unset MSYS2_ARG_CONV_EXCL
  assert_output --partial "101"

  run pitchfork proxy status
  assert_success
  assert_output --partial "http://web.paths.localhost:$proxy_port/auth"
  refute_output --partial "Conflicts:"

  run pitchfork stop --all || true
  kill_port "$front_port"
  kill_port "$api_port"
  kill_port "$auth_port"
  kill_port "$ws_port"
}

@test "a slug with a public URL forwards that URL's host, scheme and port" {
  local proj="$TEST_TEMP_DIR/slug-public"
  mkdir -p "$proj"
  cd "$proj"

  local echo_script daemon_port proxy_port
  echo_script="$(to_shell_path "$(script_path header_echo_server.py)")"
  daemon_port=$(free_port)
  proxy_port=$(free_port)

  create_pitchfork_toml <<EOF
[daemons.api]
run = 'python3 -u $echo_script $daemon_port'
port = $daemon_port
ready_http = "http://127.0.0.1:$daemon_port/"
EOF

  run pitchfork proxy add shop --daemon api --public-url https://Dev.Example.com
  assert_success
  assert_output --partial "Public: https://dev.example.com"

  # Repointing the slug without --public-url keeps the public URL.
  run pitchfork proxy add shop --daemon api
  assert_success
  assert_output --partial "Public: https://dev.example.com"

  run pitchfork proxy add shop --public-url /not-a-url
  assert_failure

  PITCHFORK_PROXY_ENABLE=true \
    PITCHFORK_PROXY_HTTPS=false \
    PITCHFORK_PROXY_TLD=localhost \
    PITCHFORK_PROXY_PORT=$proxy_port \
    pitchfork supervisor start --force >/dev/null 2>&1

  run pitchfork start api
  assert_success
  sleep 2

  # The slug's own hostname reaches the daemon under the public URL, whatever
  # the client claimed.
  run curl -s -H "Host: shop.localhost" -H "X-Forwarded-Host: evil.example" \
    "http://127.0.0.1:$proxy_port/"
  assert_success
  assert_line "host=dev.example.com"
  assert_line "x-forwarded-host=dev.example.com"
  assert_line "x-forwarded-proto=https"
  assert_line "x-forwarded-port=443"

  # The automatic hostname is not the slug and keeps its local values.
  run curl -s -H "Host: api.slug-public.localhost" "http://127.0.0.1:$proxy_port/"
  assert_success
  assert_line "x-forwarded-host=api.slug-public.localhost"
  assert_line "x-forwarded-proto=http"

  run pitchfork stop api || true
  kill_port "$daemon_port"
}

@test "a slugged daemon receives the slug URL as PITCHFORK_URL" {
  local proj="$TEST_TEMP_DIR/slug-url"
  mkdir -p "$proj"
  cd "$proj"

  local env_script daemon_port proxy_port
  env_script="$(to_shell_path "$(script_path echo_env_server.py)")"
  daemon_port=$(free_port)
  proxy_port=$(free_port)

  create_pitchfork_toml <<EOF
[daemons.api]
run = 'python3 -u $env_script $daemon_port PITCHFORK_URL'
port = $daemon_port
ready_http = "http://127.0.0.1:$daemon_port/"
EOF

  run pitchfork proxy add legacy --daemon api
  assert_success

  PITCHFORK_PROXY_ENABLE=true \
    PITCHFORK_PROXY_HTTPS=false \
    PITCHFORK_PROXY_TLD=localhost \
    PITCHFORK_PROXY_PORT=$proxy_port \
    pitchfork supervisor start --force >/dev/null 2>&1

  run pitchfork start api
  assert_success
  sleep 2

  # The daemon is told the address the proxy actually routes: its slug, not the
  # automatic hostname it would otherwise get.
  run curl -s -H "Host: legacy.localhost" "http://127.0.0.1:$proxy_port/"
  assert_success
  assert_output --partial "http://legacy.localhost:$proxy_port"
  refute_output --partial "api.slug-url"

  run pitchfork stop api || true
  kill_port "$daemon_port"
}


# ============================================================================
# Loopback DNS resolver
# ============================================================================

# Start a supervisor with the proxy and the loopback resolver enabled.
#
# The supervisor owns both listeners, so the settings have to be in *its*
# environment; the one common_setup started predates them.
_start_proxy_with_dns() {
  local proxy_port=$1 dns_port=$2
  PITCHFORK_PROXY_ENABLE=true \
    PITCHFORK_PROXY_HTTPS=false \
    PITCHFORK_PROXY_TLD=localhost \
    PITCHFORK_PROXY_PORT="$proxy_port" \
    PITCHFORK_PROXY_DNS=true \
    PITCHFORK_PROXY_DNS_PORT="$dns_port" \
    PITCHFORK_PROXY_SYNC_HOSTS=false \
    pitchfork supervisor start --force >/dev/null 2>&1
}

@test "dns resolver answers any name under the tld, so curl --resolve is unnecessary" {
  local proj="$TEST_TEMP_DIR/dns-resolver"
  mkdir -p "$proj"
  cd "$proj"

  local daemon_port proxy_port dns_port query
  daemon_port=$(free_port)
  proxy_port=$(free_port)
  dns_port=$(free_dns_port)
  query="$(to_shell_path "$(script_path dns_query.py)")"

  create_pitchfork_toml <<EOF
[daemons.dns-web]
run = 'python3 -u -m http.server $daemon_port --bind 127.0.0.1'
port = $daemon_port
ready_http = "http://127.0.0.1:$daemon_port/"
EOF

  run pitchfork proxy add dnsweb --daemon dns-web
  assert_success

  _start_proxy_with_dns "$proxy_port" "$dns_port"

  run pitchfork start dns-web
  assert_success

  # A name nothing has registered, several labels deep: the resolver answers on
  # the shape of the name, not from a table of slugs.
  local deep="core.some-worktree.some-project.localhost"

  # `dig` is the tool a user would reach for, so prefer it when it is installed.
  if command -v dig >/dev/null 2>&1; then
    run dig +short +time=3 +tries=1 "@127.0.0.1" -p "$dns_port" "$deep" A
    assert_success
    assert_output "127.0.0.1"

    run dig +time=3 +tries=1 "@127.0.0.1" -p "$dns_port" example.com A
    assert_success
    assert_output --partial "status: REFUSED"
  fi

  run python3 "$query" "$dns_port" "$deep" A
  assert_success
  assert_output "NOERROR 127.0.0.1"

  # TCP carries the same answer, which is what a resolver falls back to.
  run python3 "$query" "$dns_port" "$deep" A --tcp
  assert_success
  assert_output "NOERROR 127.0.0.1"

  # AAAA is NODATA while the proxy listens on IPv4 only, which sends the client
  # to the A record instead of an address nothing is bound to.
  run python3 "$query" "$dns_port" "$deep" AAAA
  assert_success
  assert_output "NOERROR -"

  # Anything outside the TLD is REFUSED, so the stub resolver moves on to its
  # other servers. An authoritative NXDOMAIN would end the lookup here instead.
  run python3 "$query" "$dns_port" example.com A
  assert_success
  assert_output "REFUSED -"

  # The address the resolver hands out is the one the proxy answers on, so a
  # client that resolves through it needs no --resolve override.
  local resolved
  resolved=$(python3 "$query" "$dns_port" dnsweb.localhost A | cut -d' ' -f2)
  [ "$resolved" = "127.0.0.1" ]
  run curl -sS -o /dev/null -w '%{http_code}' \
    -H "Host: dnsweb.localhost" "http://$resolved:$proxy_port/"
  assert_success
  assert_output "200"
}

@test "proxy serves a PAC file routing the tld through the proxy" {
  local proxy_port dns_port
  proxy_port=$(free_port)
  dns_port=$(free_dns_port)

  _start_proxy_with_dns "$proxy_port" "$dns_port"

  run curl -sS "http://127.0.0.1:$proxy_port/proxy.pac"
  assert_success
  assert_output --partial "function FindProxyForURL(url, host)"
  assert_output --partial "dnsDomainIs(host, \".localhost\")"
  assert_output --partial "PROXY 127.0.0.1:$proxy_port"
  assert_output --partial 'return "DIRECT";'
}

@test "proxy.advertised_port replaces the listener port in URLs" {
  local daemon_port proxy_port
  daemon_port=$(free_port)
  proxy_port=$(free_port)

  create_pitchfork_toml <<EOF
[daemons.web]
run = 'echo "url=\$PITCHFORK_URL" > url.txt; sleep 60'
port = $daemon_port
EOF

  export PITCHFORK_PROXY_ENABLE=true PITCHFORK_PROXY_TLD=localhost \
    PITCHFORK_PROXY_PORT=$proxy_port PITCHFORK_PROXY_ADVERTISED_PORT=443
  # The supervisor reads the settings PITCHFORK_URL is built from.
  pitchfork supervisor start --force >/dev/null 2>&1

  run pitchfork proxy add web
  assert_success
  assert_line --regexp "URL: +https://web.localhost$"

  run pitchfork start web --delay 1
  assert_success
  assert_output --partial "https://web.localhost"
  refute_output --partial "web.localhost:"
  wait_for_file url.txt 10
  assert_equal "$(cat url.txt)" "url=https://web.localhost"

  run bash -c "pitchfork list --json 2>/dev/null | jq -r '.[].url'"
  assert_success
  assert_output "https://web.localhost"

  run pitchfork proxy status
  assert_success
  assert_line --regexp "Port: +$proxy_port"
  assert_line --regexp "Advertised port: 443"

  # Unset, the listener's port comes back.
  run bash -c "PITCHFORK_PROXY_ADVERTISED_PORT=0 pitchfork list --json 2>/dev/null | jq -r '.[].url'"
  assert_success
  assert_output "https://web.localhost:$proxy_port"

  run pitchfork stop web
}

@test "proxy doctor reports the resolver and the listener" {
  local proxy_port dns_port
  proxy_port=$(free_port)
  dns_port=$(free_dns_port)

  _start_proxy_with_dns "$proxy_port" "$dns_port"

  run env PITCHFORK_PROXY_ENABLE=true \
    PITCHFORK_PROXY_HTTPS=false \
    PITCHFORK_PROXY_TLD=localhost \
    PITCHFORK_PROXY_PORT="$proxy_port" \
    PITCHFORK_PROXY_DNS_PORT="$dns_port" \
    pitchfork proxy doctor
  # Not `assert_success`: whether `*.localhost` resolves through the system
  # resolver depends on the host's DNS, which this test does not configure, and
  # doctor now exits non-zero when any check fails. What it must report is that
  # the listener and the resolver are both answering.
  assert_output --partial "[ok  ] proxy listener"
  assert_output --partial "[ok  ] dns resolver"
}

@test "proxy doctor exits non-zero when a check fails" {
  # So `pitchfork proxy doctor || setup-the-proxy` works, and a CI step gating
  # on this command does not read a broken proxy as a healthy one.
  local proxy_port dns_port
  proxy_port=$(free_port)
  dns_port=$(free_dns_port)

  # Nothing is started, so the listener check fails whatever the host's DNS
  # does. That makes the exit code the same everywhere this runs.
  run env PITCHFORK_PROXY_ENABLE=true \
    PITCHFORK_PROXY_HTTPS=false \
    PITCHFORK_PROXY_TLD=localhost \
    PITCHFORK_PROXY_PORT="$proxy_port" \
    PITCHFORK_PROXY_DNS_PORT="$dns_port" \
    pitchfork proxy doctor
  assert_failure
  assert_output --partial "[fail] proxy listener"
  assert_output --partial "check(s) failed"
}

@test "proxy setup prints its plan and changes nothing with --dry-run" {
  run env PITCHFORK_PROXY_ENABLE=true \
    PITCHFORK_PROXY_TLD=pftest \
    PITCHFORK_PROXY_PORT=8443 \
    pitchfork proxy setup --dry-run
  assert_success
  assert_output --partial "This will do the following:"
  # Whatever the platform decides, the plan names the TLD it is wiring up and
  # does not claim to have done anything.
  assert_output --partial "pftest"
  refute_output --partial "step(s) applied"
}

@test "proxy setup --pac plans no privileged steps" {
  run env PITCHFORK_PROXY_ENABLE=true \
    PITCHFORK_PROXY_TLD=pftest \
    PITCHFORK_PROXY_PORT=8443 \
    PITCHFORK_PROXY_HTTPS=false \
    pitchfork proxy setup --pac --dry-run
  assert_success
  assert_output --partial "/proxy.pac"
  refute_output --partial "[sudo]"
}

@test "PAC clients reach HTTPS proxy URLs through a CONNECT tunnel" {
  local proj="$TEST_TEMP_DIR/pac-connect"
  mkdir -p "$proj"
  cd "$proj"

  local daemon_port proxy_port dns_port
  daemon_port=$(free_port)
  proxy_port=$(free_port)
  dns_port=$(free_dns_port)

  create_pitchfork_toml <<EOF
[daemons.pac-web]
run = 'python3 -u -m http.server $daemon_port --bind 127.0.0.1'
port = $daemon_port
ready_http = "http://127.0.0.1:$daemon_port/"
EOF

  run pitchfork proxy add pacweb --daemon pac-web
  assert_success

  # HTTPS on, which is the configuration the PAC file is documented against:
  # a browser opening https://pacweb.localhost sends CONNECT to the proxy.
  PITCHFORK_PROXY_ENABLE=true \
    PITCHFORK_PROXY_HTTPS=true \
    PITCHFORK_PROXY_TLD=localhost \
    PITCHFORK_PROXY_PORT="$proxy_port" \
    PITCHFORK_PROXY_DNS_PORT="$dns_port" \
    PITCHFORK_PROXY_SYNC_HOSTS=false \
    PITCHFORK_PROXY_AUTO_TRUST=false \
    pitchfork supervisor start --force >/dev/null 2>&1

  run pitchfork start pac-web
  assert_success

  # The PAC file is fetchable over plain HTTP on the TLS port: the browser
  # reads it before it can trust the proxy's certificate.
  run curl -sS "http://127.0.0.1:$proxy_port/proxy.pac"
  assert_success
  assert_output --partial "PROXY 127.0.0.1:$proxy_port"

  # Exactly what a PAC-configured browser does: CONNECT, then TLS inside the
  # tunnel. --proxy-insecure is unrelated to the tunnelled certificate; -k
  # covers that, since the CA is not trusted in the test environment.
  run curl -sS -k -o /dev/null -w '%{http_code}' \
    --proxy "http://127.0.0.1:$proxy_port" \
    "https://pacweb.localhost/"
  assert_success
  assert_output "200"

  # The tunnel is not an open proxy: names outside the TLD are refused.
  run curl -sS -o /dev/null -w '%{http_code}' \
    --proxy "http://127.0.0.1:$proxy_port" \
    "https://example.com/"
  [[ "$output" == "403" || "$status" -ne 0 ]]
}

@test "the PAC path is not served for proxied hostnames, and the CA signs only the tld" {
  local proj="$TEST_TEMP_DIR/pac-host"
  mkdir -p "$proj"
  cd "$proj"

  local daemon_port proxy_port dns_port
  daemon_port=$(free_port)
  proxy_port=$(free_port)
  dns_port=$(free_dns_port)

  create_pitchfork_toml <<EOF
[daemons.pac-host-web]
run = 'python3 -u -m http.server $daemon_port --bind 127.0.0.1'
port = $daemon_port
ready_http = "http://127.0.0.1:$daemon_port/"
EOF

  run pitchfork proxy add pachost --daemon pac-host-web
  assert_success

  PITCHFORK_PROXY_ENABLE=true \
    PITCHFORK_PROXY_HTTPS=true \
    PITCHFORK_PROXY_TLD=localhost \
    PITCHFORK_PROXY_PORT="$proxy_port" \
    PITCHFORK_PROXY_DNS_PORT="$dns_port" \
    PITCHFORK_PROXY_SYNC_HOSTS=false \
    PITCHFORK_PROXY_AUTO_TRUST=false \
    pitchfork supervisor start --force >/dev/null 2>&1

  run pitchfork start pac-host-web
  assert_success

  # Addressed to the listener itself: the PAC file.
  run curl -sS "http://127.0.0.1:$proxy_port/proxy.pac"
  assert_success
  assert_output --partial "FindProxyForURL"

  # Addressed to a proxied hostname: the daemon owns that path, so this is a
  # normal request and gets the redirect to HTTPS, not the PAC file.
  run curl -sS -o /dev/null -w '%{http_code}' \
    -H "Host: pachost.localhost" "http://127.0.0.1:$proxy_port/proxy.pac"
  assert_success
  assert_output "302"

  # The same holds for every method, not just GET. Registering the route for
  # GET alone would have axum answer a POST with 405 before the fall-through
  # ran, taking the path away from the daemon for writes.
  run curl -sS -X POST -o /dev/null -w '%{http_code}' \
    -H "Host: pachost.localhost" "http://127.0.0.1:$proxy_port/proxy.pac"
  assert_success
  assert_output "302"

  # The PAC file itself is read-only, so a write aimed at the listener is
  # refused by the handler, which says what is allowed.
  run curl -sS -X POST -o /dev/null -w '%{http_code}' \
    "http://127.0.0.1:$proxy_port/proxy.pac"
  assert_success
  assert_output "405"

  run curl -sSI -X POST "http://127.0.0.1:$proxy_port/proxy.pac"
  assert_success
  assert_output --partial "GET, HEAD"

  # The TLD apex is not a routable name, so it serves the PAC file rather than
  # being treated as a proxied request that nothing can route.
  run curl -sS -H "Host: localhost" "http://127.0.0.1:$proxy_port/proxy.pac"
  assert_success
  assert_output --partial "FindProxyForURL"

  # The local CA must not mint a certificate for a name it does not serve.
  # `openssl s_client` is the closest thing to what an attacker would do.
  #
  # The subject is read back with `openssl x509` rather than matched in
  # s_client's own output, because the spacing of that line differs between
  # OpenSSL releases (`CN = x` versus `CN=x`).
  if command -v openssl >/dev/null 2>&1; then
    local subject_of="openssl x509 -noout -subject 2>/dev/null"

    # A name under the TLD gets a certificate naming it.
    run bash -c "echo | openssl s_client -connect 127.0.0.1:$proxy_port \
      -servername pachost.localhost 2>/dev/null | $subject_of"
    assert_success
    assert_output --partial "pachost.localhost"

    # A foreign name gets no certificate at all, so there is no subject to
    # read. The assertion above proves this pipeline does yield one when a
    # certificate is issued, so an empty result here is meaningful.
    run bash -c "echo | openssl s_client -connect 127.0.0.1:$proxy_port \
      -servername login.microsoftonline.com 2>/dev/null | $subject_of"
    refute_output --partial "microsoftonline"
  fi
}

@test "setup records what it did, and undo reverses it after settings change" {
  # Exercises the record end to end rather than the plan in isolation: the
  # file has to be written where undo looks for it, survive a settings change,
  # and name only what that configuration actually installed.
  # Windows has no resolver file, pf anchor or iptables rule to install, so
  # setup plans nothing but notes, reports "Nothing to change." and records
  # nothing. There is no round trip to exercise there.
  if [[ "$(uname -s)" == MINGW* || "$(uname -s)" == MSYS* ]]; then
    skip "setup installs nothing on Windows, so there is no record to undo"
  fi

  local first_port second_port
  first_port=$(free_port)
  second_port=$(free_port)

  # An unprivileged port on plain HTTP, so setup has nothing privileged to do
  # beyond the redirect, which fails harmlessly without sudo here.
  run env PITCHFORK_PROXY_ENABLE=true \
    PITCHFORK_PROXY_HTTPS=false \
    PITCHFORK_PROXY_TLD=recordtest \
    PITCHFORK_PROXY_PORT="$first_port" \
    pitchfork proxy setup --yes
  # The redirect needs root, so the run reports failure; the record is written
  # before any step runs precisely so a partial run is still reversible. That
  # only holds when setup found real work to do, so check that first: it makes
  # a platform that plans nothing say so instead of reporting a missing file.
  refute_output --partial "Nothing to change."
  assert_file_exist "$PITCHFORK_STATE_DIR/proxy/setup.toml"
  assert_file_contains "$PITCHFORK_STATE_DIR/proxy/setup.toml" "recordtest"

  # After changing the port, undo knows about both the recorded and current
  # configurations.
  run env PITCHFORK_PROXY_ENABLE=true \
    PITCHFORK_PROXY_HTTPS=false \
    PITCHFORK_PROXY_TLD=recordtest \
    PITCHFORK_PROXY_PORT="$second_port" \
    pitchfork proxy setup --undo --dry-run
  assert_success
  # Only the Linux undo names the ports, in the iptables rule it drops. The
  # macOS equivalent removes a pf anchor, whose summary names paths instead,
  # so assert on whichever this host actually plans.
  if [[ "$(uname -s)" == "Darwin" ]]; then
    assert_output --partial "pf.anchors/pitchfork"
  else
    assert_output --partial "to $first_port"
    assert_output --partial "to $second_port"
  fi

  # Undo claims a resolver file only where that configuration installed one,
  # which on Linux depends on whether systemd-resolved is running here.
  if systemctl is-active --quiet systemd-resolved 2>/dev/null; then
    assert_output --partial "resolved.conf.d"
  else
    refute_output --partial "resolved.conf.d"
  fi
}

# ============================================================================
# TLS passthrough tests
# ============================================================================

# Generate a CA, a server certificate for $1 (with a matching SAN), and a
# client certificate, all in the current directory.
_make_tls_certs() {
  local server_host="$1"
  openssl req -x509 -newkey rsa:2048 -nodes -keyout ca-key.pem -out ca.pem \
    -days 2 -subj "/CN=pitchfork-test-ca" 2>/dev/null
  openssl req -newkey rsa:2048 -nodes -keyout server-key.pem -out server.csr \
    -subj "/CN=$server_host" 2>/dev/null
  printf "subjectAltName=DNS:%s\n" "$server_host" >san.cnf
  openssl x509 -req -in server.csr -CA ca.pem -CAkey ca-key.pem -CAcreateserial \
    -out server.pem -days 2 -extfile san.cnf 2>/dev/null
  openssl req -newkey rsa:2048 -nodes -keyout client-key.pem -out client.csr \
    -subj "/CN=pitchfork-test-client" 2>/dev/null
  openssl x509 -req -in client.csr -CA ca.pem -CAkey ca-key.pem -CAcreateserial \
    -out client.pem -days 2 2>/dev/null
}

@test "passthrough splices an mTLS handshake through to the daemon" {
  skip_on_windows "openssl and python ssl paths differ under MSYS"
  if ! command -v openssl >/dev/null 2>&1; then
    skip "openssl is required to mint test certificates"
  fi

  local proj="$TEST_TEMP_DIR/passthrough-mtls"
  mkdir -p "$proj"
  cd "$proj"

  _make_tls_certs "passthru.localhost"

  local tls_script daemon_port proxy_port
  tls_script="$(to_shell_path "$(script_path mtls_echo_server.py)")"
  daemon_port=$(free_port)
  proxy_port=$(free_port)

  create_pitchfork_toml <<EOF
[daemons.tls-echo]
run = 'python3 -u $tls_script $daemon_port $proj/server.pem $proj/server-key.pem $proj/ca.pem'
port = $daemon_port
proxy_tls = "passthrough"
ready_port = $daemon_port
EOF

  run pitchfork proxy add passthru --daemon tls-echo
  assert_success

  # The supervisor owns the proxy listener, so the proxy settings have to be in
  # its environment. HTTPS is required: passthrough exists only on the TLS
  # listener. Auto-trust is off so the test never touches the system trust
  # store.
  PITCHFORK_PROXY_ENABLE=true \
    PITCHFORK_PROXY_HTTPS=true \
    PITCHFORK_PROXY_AUTO_TRUST=false \
    PITCHFORK_PROXY_TLD=localhost \
    PITCHFORK_PROXY_PORT=$proxy_port \
    pitchfork supervisor start --force >/dev/null 2>&1

  # The daemon is deliberately left stopped: a passthrough request must
  # auto-start it and hold the connection until it is ready, since a raw TLS
  # stream has no "Starting…" page to show.
  run curl -sS --max-time 60 \
    --cacert ca.pem --cert client.pem --key client-key.pem \
    --resolve "passthru.localhost:$proxy_port:127.0.0.1" \
    "https://passthru.localhost:$proxy_port/"
  assert_success
  # The handshake completed against the *daemon's* certificate (validated
  # against our CA, which the proxy does not hold) while presenting a client
  # certificate the daemon required. Neither is possible if the proxy
  # terminated TLS.
  assert_output --partial "client-cn=pitchfork-test-client"
  assert_output --partial "sni=passthru.localhost"

  run pitchfork stop tls-echo || true
  kill_port "$daemon_port"
}

@test "passthrough daemon reports its mode in list and status" {
  local proj="$TEST_TEMP_DIR/passthrough-mode"
  mkdir -p "$proj"
  cd "$proj"

  local port
  port=$(free_port)

  local http_script
  http_script="$(script_path http_server.py)"

  create_pitchfork_toml <<EOF
[daemons.secure]
run = "python3 -u $http_script 0 $port"
port = $port
proxy_tls = "passthrough"
EOF

  run pitchfork proxy add secure
  assert_success

  run pitchfork start secure
  assert_success
  sleep 2

  # The mode is spelled out next to the URL in status …
  run env PITCHFORK_PROXY_ENABLE=true PITCHFORK_PROXY_TLD=localhost \
    PITCHFORK_PROXY_PORT=7777 pitchfork status secure
  assert_success
  assert_output --partial "Proxy:"
  assert_output --partial "passthrough"

  # … and annotates the URL in the list table, where only the non-default
  # mode is called out.
  run env PITCHFORK_PROXY_ENABLE=true PITCHFORK_PROXY_TLD=localhost \
    PITCHFORK_PROXY_PORT=7777 pitchfork list
  assert_success
  assert_output --partial "passthrough"

  run pitchfork stop secure || true
  kill_port "$port"
}

@test "passthrough without a port is rejected as invalid config" {
  local proj="$TEST_TEMP_DIR/passthrough-no-port"
  mkdir -p "$proj"
  cd "$proj"

  create_pitchfork_toml <<'EOF'
[daemons.broken]
run = "sleep 60"
proxy_tls = "passthrough"
EOF

  run pitchfork list
  assert_failure
  assert_output --partial "passthrough"
  assert_output --partial "port"
}

@test "passthrough hostname on a plain-HTTP proxy explains that HTTPS is required" {
  local proj="$TEST_TEMP_DIR/passthrough-http"
  mkdir -p "$proj"
  cd "$proj"

  local daemon_port proxy_port
  daemon_port=$(free_port)
  proxy_port=$(free_port)

  create_pitchfork_toml <<EOF
[daemons.tls-only]
run = "sleep 60"
port = $daemon_port
proxy_tls = "passthrough"
EOF

  run pitchfork proxy add tlsonly --daemon tls-only
  assert_success

  PITCHFORK_PROXY_ENABLE=true \
    PITCHFORK_PROXY_HTTPS=false \
    PITCHFORK_PROXY_TLD=localhost \
    PITCHFORK_PROXY_PORT=$proxy_port \
    pitchfork supervisor start --force >/dev/null 2>&1

  # Forwarding plain HTTP to a daemon that expects a TLS handshake would fail
  # inside the daemon, so the proxy refuses up front and says why.
  run curl -sS --max-time 20 -H "Host: tlsonly.localhost" \
    "http://127.0.0.1:$proxy_port/"
  assert_success
  assert_output --partial "passthrough"
  assert_output --partial "settings.proxy.https = true"
}


# ============================================================================
# Auto-start with dependencies
# ============================================================================

# Start a plain-HTTP proxy with auto-start. Extra `NAME=value` settings are
# passed to the supervisor, which is what reads them.
_start_autostart_proxy() {
  local proxy_port=$1
  shift
  env PITCHFORK_PROXY_ENABLE=true \
    PITCHFORK_PROXY_HTTPS=false \
    PITCHFORK_PROXY_TLD=localhost \
    PITCHFORK_PROXY_PORT="$proxy_port" \
    PITCHFORK_PROXY_AUTO_START=true \
    "$@" \
    pitchfork supervisor start --force >/dev/null 2>&1
}

# Register project directories in the global `[namespaces]` table, which is
# how the proxy knows a project before any of its daemons has run.
_register_projects() {
  local name
  : >"$PITCHFORK_CONFIG_DIR/config.toml"
  for name in "$@"; do
    cat >>"$PITCHFORK_CONFIG_DIR/config.toml" <<EOF
[namespaces.$name]
dir = "$(normalize_path "$TEST_TEMP_DIR/$name")"

EOF
  done
}

@test "requesting an app URL from a stopped state starts its dependencies first" {
  local proj="$TEST_TEMP_DIR/depproj"
  mkdir -p "$proj"
  _register_projects depproj

  local http_script app_port proxy_port order
  http_script="$(to_shell_path "$(script_path http_server.py)")"
  app_port=$(free_port)
  proxy_port=$(free_port)
  order="$(to_shell_path "$proj/order.log")"

  # db takes a moment to become ready, so a dependent started early would
  # record itself first.
  cat >"$proj/pitchfork.toml" <<EOF
[daemons.db]
run = "sleep 1 && echo db >> '$order' && echo 'db ready' && sleep 60"
ready_output = "db ready"

[daemons.migrate]
run = "echo migrate >> '$order'"
oneshot = true
depends = ["db"]

[daemons.app]
run = "echo app >> '$order' && python3 -u $http_script 0 $app_port"
port = $app_port
ready_http = "http://127.0.0.1:$app_port/health"
depends = ["migrate"]
EOF

  _start_autostart_proxy "$proxy_port"

  # The project page is read-only: opening it starts nothing.
  run curl -s -o /dev/null -w "%{http_code}" --max-time 20 \
    -H "Host: depproj.localhost" "http://127.0.0.1:$proxy_port/"
  assert_success
  assert_output "200"
  sleep 1
  assert_file_not_exist "$proj/order.log"
  run pitchfork status depproj/db
  refute_output --partial "running"

  # The first request waits for the whole graph and is then served.
  run curl -s -w '\n%{http_code}' --max-time 60 \
    -H "Host: app.depproj.localhost" "http://127.0.0.1:$proxy_port/health"
  assert_success
  assert_line --index 0 "OK"
  assert_line --index 1 "200"

  run cat "$proj/order.log"
  assert_output "$(printf 'db\nmigrate\napp')"

  run pitchfork status depproj/migrate
  assert_output --partial "completed"
  run pitchfork status depproj/db
  assert_output --partial "running"

  pitchfork stop --all || true
  kill_port "$app_port"
}

@test "proxy_auto_start on a daemon overrides the global auto_start setting" {
  local proj="$TEST_TEMP_DIR/overrideproj"
  mkdir -p "$proj"
  _register_projects overrideproj

  local http_script on_port plain_port off_port proxy_port
  http_script="$(to_shell_path "$(script_path http_server.py)")"
  on_port=$(free_port)
  plain_port=$(free_port)
  off_port=$(free_port)
  proxy_port=$(free_port)

  cat >"$proj/pitchfork.toml" <<EOF
[daemons.on]
run = "python3 -u $http_script 0 $on_port"
port = $on_port
ready_http = "http://127.0.0.1:$on_port/health"
proxy_auto_start = true

[daemons.plain]
run = "python3 -u $http_script 0 $plain_port"
port = $plain_port

[daemons.off]
run = "python3 -u $http_script 0 $off_port"
port = $off_port
proxy_auto_start = false
EOF

  # Globally off: only the daemon that opts in is started.
  _start_autostart_proxy "$proxy_port" PITCHFORK_PROXY_AUTO_START=false

  run curl -s -w '\n%{http_code}' --max-time 60 \
    -H "Host: on.overrideproj.localhost" "http://127.0.0.1:$proxy_port/health"
  assert_success
  assert_line --index 0 "OK"
  assert_line --index 1 "200"

  run curl -s -o /dev/null -w "%{http_code}" --max-time 20 \
    -H "Host: plain.overrideproj.localhost" "http://127.0.0.1:$proxy_port/health"
  assert_success
  assert_output "502"
  run pitchfork status overrideproj/plain
  refute_output --partial "running"

  # Globally on: the daemon that opts out stays stopped, the rest start.
  pitchfork stop --all || true
  _start_autostart_proxy "$proxy_port"

  run curl -s -o /dev/null -w "%{http_code}" --max-time 20 \
    -H "Host: off.overrideproj.localhost" "http://127.0.0.1:$proxy_port/health"
  assert_success
  assert_output "502"
  run pitchfork status overrideproj/off
  refute_output --partial "running"

  run curl -s -o /dev/null -w "%{http_code}" --max-time 60 \
    -H "Host: plain.overrideproj.localhost" "http://127.0.0.1:$proxy_port/health"
  assert_success
  assert_output "200"

  pitchfork stop --all || true
  kill_port "$on_port"
  kill_port "$plain_port"
  kill_port "$off_port"
}

@test "auto-start resolves a dependency in another registered project" {
  mkdir -p "$TEST_TEMP_DIR/shared" "$TEST_TEMP_DIR/web"
  _register_projects shared web

  local http_script app_port proxy_port order
  http_script="$(to_shell_path "$(script_path http_server.py)")"
  app_port=$(free_port)
  proxy_port=$(free_port)
  order="$(to_shell_path "$TEST_TEMP_DIR/order.log")"

  cat >"$TEST_TEMP_DIR/shared/pitchfork.toml" <<EOF
[daemons.db]
run = "sleep 1 && echo db >> '$order' && echo 'db ready' && sleep 60"
ready_output = "db ready"
EOF
  cat >"$TEST_TEMP_DIR/web/pitchfork.toml" <<EOF
[daemons.app]
run = "echo app >> '$order' && python3 -u $http_script 0 $app_port"
port = $app_port
ready_http = "http://127.0.0.1:$app_port/health"
depends = ["shared/db"]
EOF

  _start_autostart_proxy "$proxy_port"

  run curl -s -w '\n%{http_code}' --max-time 60 \
    -H "Host: app.web.localhost" "http://127.0.0.1:$proxy_port/health"
  assert_success
  assert_line --index 1 "200"

  run cat "$TEST_TEMP_DIR/order.log"
  assert_output "$(printf 'db\napp')"
  run pitchfork status shared/db
  assert_output --partial "running"

  pitchfork stop --all || true
  kill_port "$app_port"
}

@test "a dependency in another registered project keeps its own [env]" {
  mkdir -p "$TEST_TEMP_DIR/shared" "$TEST_TEMP_DIR/web"
  _register_projects shared web

  local http_script app_port proxy_port seen
  http_script="$(to_shell_path "$(script_path http_server.py)")"
  app_port=$(free_port)
  proxy_port=$(free_port)
  seen="$(to_shell_path "$TEST_TEMP_DIR/db-env")"

  # db records the environment it was given, both as rendered into its
  # command and as seen by the process.
  cat >"$TEST_TEMP_DIR/shared/pitchfork.toml" <<EOF
[env]
OWNER = "shared"

[daemons.db]
run = 'echo "template={{ env.OWNER }} process=\$OWNER app_only=\${APP_ONLY:-unset}" > "$seen"; echo "db ready"; sleep 60'
ready_output = "db ready"
EOF
  cat >"$TEST_TEMP_DIR/web/pitchfork.toml" <<EOF
[env]
OWNER = "web"
APP_ONLY = "private-to-web"

[daemons.app]
run = "python3 -u $http_script 0 $app_port"
port = $app_port
ready_http = "http://127.0.0.1:$app_port/health"
depends = ["shared/db"]
EOF

  _start_autostart_proxy "$proxy_port"

  run curl -s -w '\n%{http_code}' --max-time 60 \
    -H "Host: app.web.localhost" "http://127.0.0.1:$proxy_port/health"
  assert_success
  assert_line --index 1 "200"

  run cat "$TEST_TEMP_DIR/db-env"
  assert_output "template=shared process=shared app_only=unset"

  pitchfork stop --all || true
  kill_port "$app_port"
}

@test "auto-start reports a failed dependency and leaves the app stopped" {
  local proj="$TEST_TEMP_DIR/failproj"
  mkdir -p "$proj"
  _register_projects failproj

  local app_port proxy_port order
  app_port=$(free_port)
  proxy_port=$(free_port)
  order="$(to_shell_path "$proj/order.log")"

  cat >"$proj/pitchfork.toml" <<EOF
[daemons.migrate]
run = "echo migrate >> '$order' && exit 3"
oneshot = true

[daemons.app]
run = "echo app >> '$order' && sleep 60"
port = $app_port
depends = ["migrate"]
EOF

  _start_autostart_proxy "$proxy_port"

  run curl -s -w '\n%{http_code}' --max-time 60 \
    -H "Host: app.failproj.localhost" "http://127.0.0.1:$proxy_port/"
  assert_success
  assert_output --partial "dependency 'failproj/migrate' failed"
  assert_line --index -1 "502"

  run cat "$proj/order.log"
  assert_output "migrate"
  run pitchfork status failproj/app
  refute_output --partial "running"
}

@test "concurrent auto-starts sharing a dependency wait for it to be ready" {
  local proj="$TEST_TEMP_DIR/sharedeps"
  mkdir -p "$proj"
  _register_projects sharedeps

  local http_script port1 port2 proxy_port order marker
  http_script="$(to_shell_path "$(script_path http_server.py)")"
  port1=$(free_port)
  port2=$(free_port)
  proxy_port=$(free_port)
  order="$(to_shell_path "$proj/order.log")"
  marker="$(to_shell_path "$proj/db.ready")"

  # Each app refuses to start unless db has finished starting, so an app
  # started against a db that is only "running" fails.
  cat >"$proj/pitchfork.toml" <<EOF
[daemons.db]
run = "echo db >> '$order' && sleep 2 && touch '$marker' && echo 'db ready' && sleep 60"
ready_output = "db ready"

[daemons.one]
run = "test -f '$marker' && echo one >> '$order' && python3 -u $http_script 0 $port1"
port = $port1
ready_http = "http://127.0.0.1:$port1/health"
depends = ["db"]

[daemons.two]
run = "test -f '$marker' && echo two >> '$order' && python3 -u $http_script 0 $port2"
port = $port2
ready_http = "http://127.0.0.1:$port2/health"
depends = ["db"]
EOF

  _start_autostart_proxy "$proxy_port"

  curl -s -o "$TEST_TEMP_DIR/one.out" -w '%{http_code}' --max-time 60 \
    -H "Host: one.sharedeps.localhost" "http://127.0.0.1:$proxy_port/health" \
    >"$TEST_TEMP_DIR/one.code" &
  local pid1=$!
  curl -s -o "$TEST_TEMP_DIR/two.out" -w '%{http_code}' --max-time 60 \
    -H "Host: two.sharedeps.localhost" "http://127.0.0.1:$proxy_port/health" \
    >"$TEST_TEMP_DIR/two.code" &
  local pid2=$!
  wait "$pid1" "$pid2"

  run cat "$TEST_TEMP_DIR/one.code"
  assert_output "200"
  run cat "$TEST_TEMP_DIR/two.code"
  assert_output "200"

  # db started once, before either app.
  run grep -c '^db$' "$proj/order.log"
  assert_output "1"
  run head -n 1 "$proj/order.log"
  assert_output "db"

  pitchfork stop --all || true
  kill_port "$port1"
  kill_port "$port2"
}

@test "an auto-start that outlives its request keeps starting the graph" {
  local proj="$TEST_TEMP_DIR/slowdeps"
  mkdir -p "$proj"
  _register_projects slowdeps

  local http_script app_port proxy_port order
  http_script="$(to_shell_path "$(script_path http_server.py)")"
  app_port=$(free_port)
  proxy_port=$(free_port)
  order="$(to_shell_path "$proj/order.log")"

  cat >"$proj/pitchfork.toml" <<EOF
[daemons.db]
run = "sleep 4 && echo db >> '$order' && echo 'db ready' && sleep 60"
ready_output = "db ready"

[daemons.app]
run = "echo app >> '$order' && python3 -u $http_script 0 $app_port"
port = $app_port
ready_http = "http://127.0.0.1:$app_port/health"
depends = ["db"]
EOF

  _start_autostart_proxy "$proxy_port" PITCHFORK_PROXY_AUTO_START_TIMEOUT=1s

  run curl -s -w '\n%{http_code}' --max-time 30 \
    -H "Host: app.slowdeps.localhost" "http://127.0.0.1:$proxy_port/health"
  assert_success
  assert_output --partial "timed out"
  assert_output --partial "continues in the background"

  # No further request is made: the graph finishes on its own, in order.
  wait_for_status slowdeps/app running
  run cat "$proj/order.log"
  assert_output "$(printf 'db\napp')"

  pitchfork stop --all || true
  kill_port "$app_port"
}

@test "directories registered with a shared label serve one project" {
  local gen="$TEST_TEMP_DIR/gen" api_port web_port proxy_port url_script
  url_script="$(to_shell_path "$(script_path echo_env_server.py)")"
  api_port=$(free_port)
  web_port=$(free_port)
  proxy_port=$(free_port)
  mkdir -p "$gen" "$TEST_TEMP_DIR/billing-api" "$TEST_TEMP_DIR/billing-web"

  local svc port
  for svc in api web; do
    port=$api_port
    [ "$svc" = web ] && port=$web_port
    cat > "$gen/$svc.toml" <<EOT
[daemons.$svc]
run = 'python3 -u $url_script $port PITCHFORK_URL'
port = $port
ready_http = "http://127.0.0.1:$port/"
EOT
    run pitchfork config add "$gen/$svc.toml" --dir "$TEST_TEMP_DIR/billing-$svc" \
      --namespace "billing-$svc" --label billing --shared
    assert_success
  done

  local -a proxy_env=(PITCHFORK_PROXY_ENABLE=true PITCHFORK_PROXY_HTTPS=false
    PITCHFORK_PROXY_TLD=localhost "PITCHFORK_PROXY_PORT=$proxy_port")
  env "${proxy_env[@]}" pitchfork supervisor start --force >/dev/null 2>&1

  for svc in api web; do
    cd "$TEST_TEMP_DIR/billing-$svc"
    run env "${proxy_env[@]}" pitchfork start "$svc"
    assert_success
  done
  sleep 3

  for svc in api web; do
    run curl -s -H "Host: $svc.billing.localhost" "http://127.0.0.1:$proxy_port/"
    assert_success
    assert_output --partial "http://$svc.billing.localhost:$proxy_port"
  done

  # Registering one without --shared takes the label away from both.
  run pitchfork config add "$gen/web.toml" --dir "$TEST_TEMP_DIR/billing-web" \
    --namespace billing-web --label billing
  assert_success
  run env "${proxy_env[@]}" pitchfork proxy status
  assert_success
  assert_output --partial "claimed by two directories"
  refute_output --partial "api.billing.localhost"

  pitchfork stop --all || true
  kill_port "$api_port"
  kill_port "$web_port"
}

# mise registers each checkout under a generated namespace that keeps daemon IDs
# unique, and passes the hostname it advertises as --label.
@test "registered label names the project hostname, not the generated namespace" {
  local primary="$TEST_TEMP_DIR/shop" worktree="$TEST_TEMP_DIR/feat-x"
  local gen="$TEST_TEMP_DIR/gen" ns_primary="shop-528f92b13a6784f0" ns_wt="shop-9d3c41aa07be5e12"
  local url_script primary_port wt_port proxy_port
  url_script="$(to_shell_path "$(script_path echo_env_server.py)")"
  primary_port=$(free_port)
  wt_port=$(free_port)
  proxy_port=$(free_port)

  mkdir -p "$primary" "$gen"
  cd "$primary"
  git init -q .
  git -c user.email=t@t -c user.name=t commit -q --allow-empty -m init
  git worktree add -q ../feat-x -b feat-x

  cat > "$gen/primary.toml" <<EOT
[daemons.web]
run = 'python3 -u $url_script $primary_port PITCHFORK_URL'
port = $primary_port
ready_http = "http://127.0.0.1:$primary_port/"
EOT
  cat > "$gen/worktree.toml" <<EOT
[daemons.web]
run = 'python3 -u $url_script $wt_port PITCHFORK_URL'
port = $wt_port
ready_http = "http://127.0.0.1:$wt_port/"
EOT

  run pitchfork config add "$gen/primary.toml" --dir "$primary" --namespace "$ns_primary" --label shop
  assert_success
  run pitchfork config add "$gen/worktree.toml" --dir "$worktree" --namespace "$ns_wt"
  assert_success
  run pitchfork config list --json
  assert_success
  json=$output
  assert_equal "$(jq -r --arg ns "$ns_primary" '.[] | select(.namespace == $ns) | .label' <<< "$json")" shop
  # The key must be present as null, not just read as null because it is absent.
  run jq -e --arg ns "$ns_wt" '.[] | select(.namespace == $ns) | has("label") and (.label == null)' <<< "$json"
  assert_success

  PITCHFORK_PROXY_ENABLE=true \
    PITCHFORK_PROXY_HTTPS=false \
    PITCHFORK_PROXY_TLD=localhost \
    PITCHFORK_PROXY_PORT=$proxy_port \
    pitchfork supervisor start --force >/dev/null 2>&1

  run env PITCHFORK_PROXY_ENABLE=true PITCHFORK_PROXY_HTTPS=false \
    PITCHFORK_PROXY_TLD=localhost PITCHFORK_PROXY_PORT=$proxy_port pitchfork proxy status
  assert_success
  assert_output --partial "web.shop.localhost:$proxy_port"
  refute_output --partial "$ns_primary"

  cd "$worktree"
  run env PITCHFORK_PROXY_ENABLE=true PITCHFORK_PROXY_HTTPS=false \
    PITCHFORK_PROXY_TLD=localhost PITCHFORK_PROXY_PORT=$proxy_port pitchfork proxy status
  assert_success
  assert_output --partial "web.feat-x.shop.localhost:$proxy_port"
  refute_output --partial "$ns_primary"

  run pitchfork start web
  assert_success
  cd "$primary"
  run pitchfork start web
  assert_success
  sleep 3

  # The proxy routes the label, and each daemon was told the URL it is served at.
  run curl -s -H "Host: web.shop.localhost" "http://127.0.0.1:$proxy_port/"
  assert_success
  assert_output --partial "http://web.shop.localhost:$proxy_port"
  run curl -s -H "Host: web.feat-x.shop.localhost" "http://127.0.0.1:$proxy_port/"
  assert_success
  assert_output --partial "http://web.feat-x.shop.localhost:$proxy_port"
  # The generated namespace is an identifier, not a hostname.
  run curl -s -o /dev/null -w '%{http_code}' -H "Host: web.$ns_primary.localhost" "http://127.0.0.1:$proxy_port/"
  assert_output "404"

  run pitchfork stop web || true
  cd "$worktree"
  run pitchfork stop web || true
  kill_port "$primary_port"
  kill_port "$wt_port"
}

@test "config add --label validates, updates, and is kept when re-adding without it" {
  mkdir -p "$TEST_TEMP_DIR/labelled" "$TEST_TEMP_DIR/gen"
  cat > "$TEST_TEMP_DIR/gen/pitchfork.toml" <<'EOT'
[daemons.web]
run = "sleep 60"
EOT
  local add=(pitchfork config add "$TEST_TEMP_DIR/gen/pitchfork.toml" --dir "$TEST_TEMP_DIR/labelled" --namespace labelled-1a2b3c4d)

  run "${add[@]}" --label Not_A_Label
  assert_failure
  assert_output --partial "not a valid hostname label"
  run "${add[@]}" --label "$(printf 'a%.0s' $(seq 1 64))"
  assert_failure
  assert_output --partial "limited to 63"
  # A rejected label registers nothing.
  run pitchfork config list --json
  assert_output "[]"

  run "${add[@]}" --label first
  assert_success
  run pitchfork config list --json
  assert_equal "$(jq -r '.[0].label' <<< "$output")" first
  assert_output --partial '"namespace": "labelled-1a2b3c4d"'

  run "${add[@]}" --label second
  assert_success
  run pitchfork config list --json
  assert_equal "$(jq -r '.[0].label' <<< "$output")" second
  assert_equal "$(jq -r 'length' <<< "$output")" 1
  assert_equal "$(jq -r '.[0].config | length' <<< "$output")" 1
  run grep -c '^label = "second"$' "$PITCHFORK_CONFIG_DIR/registry.toml"
  assert_output 1

  run "${add[@]}"
  assert_success
  run pitchfork config list --json
  assert_equal "$(jq -r '.[0].label' <<< "$output")" second

  # The text listing keeps its four columns.
  run pitchfork config list
  assert_success
  assert_equal "$(awk -F'\t' '{print NF}' <<< "$output")" 4
}

@test "config remove drops the label with the last attachment" {
  mkdir -p "$TEST_TEMP_DIR/labelled" "$TEST_TEMP_DIR/gen"
  local first="$TEST_TEMP_DIR/gen/pitchfork.toml" second="$TEST_TEMP_DIR/gen/second.toml"
  printf '[daemons.web]\nrun = "sleep 60"\n' > "$first"
  printf '[daemons.api]\nrun = "sleep 60"\n' > "$second"
  local ns=(--dir "$TEST_TEMP_DIR/labelled" --namespace labelled-1a2b3c4d)

  run pitchfork config add "$first" "${ns[@]}" --label shop
  assert_success
  run pitchfork config add "$second" "${ns[@]}"
  assert_success

  # The label outlives one attachment while another remains.
  run pitchfork config remove "$first"
  assert_success
  run pitchfork config list --json
  assert_equal "$(jq -r '.[0].label' <<< "$output")" shop
  run grep -c '^label = "shop"$' "$PITCHFORK_CONFIG_DIR/registry.toml"
  assert_output 1

  # The last removal leaves no registration, and no stale label behind it.
  run pitchfork config remove "$second"
  assert_success
  run pitchfork config list --json
  assert_output "[]"
  run grep -c '^label' "$PITCHFORK_CONFIG_DIR/registry.toml"
  assert_output 0

  # Registering again without --label does not revive the old one.
  run pitchfork config add "$first" "${ns[@]}"
  assert_success
  run pitchfork config list --json
  assert_success
  json=$output
  run jq -e '.[0] | has("label") and (.label == null)' <<< "$json"
  assert_success
}

# A project nested in another project's repository is not part of the
# repository's hostnames: the proxy routes `api.monorepo` to the root's `api`,
# so the nested `api` must not be shown that URL as its own.
@test "a nested project's daemon is not shown the URL of the repository's daemon of the same name" {
  # The root's `api` keeps its hostname. The nested project's `web` takes the
  # label the root leaves free; its `api` gets none.
  local repo="$TEST_TEMP_DIR/monorepo"
  local root_port api_port web_port
  root_port=$(free_port)
  api_port=$(free_port)
  web_port=$(free_port)

  mkdir -p "$repo/frontend"
  cd "$repo"
  git init -q .
  create_pitchfork_toml <<EOT
[daemons.api]
run = "sleep 60"
port = $root_port
EOT
  cat > frontend/pitchfork.toml <<EOT
[daemons.api]
run = "sleep 60"
port = $api_port

[daemons.web]
run = "sleep 60"
port = $web_port
EOT

  run pitchfork start api
  assert_success
  cd frontend
  run pitchfork start frontend/api frontend/web
  assert_success

  proxy_url() {
    local json
    json=$(env PITCHFORK_PROXY_ENABLE=true PITCHFORK_PROXY_HTTPS=false PITCHFORK_PROXY_TLD=localhost \
      PITCHFORK_PROXY_PORT=7777 pitchfork status --json "$1") || return 1
    jq -r '.proxy_url // empty' <<< "$json"
  }
  local root_url api_url web_url
  root_url=$(proxy_url monorepo/api)
  api_url=$(proxy_url frontend/api)
  web_url=$(proxy_url frontend/web)
  assert_equal "$root_url" "http://api.monorepo.localhost:7777"
  assert_equal "$api_url" ""
  assert_equal "$web_url" "http://web.monorepo.localhost:7777"

  pitchfork stop monorepo/api frontend/api frontend/web || true
}
