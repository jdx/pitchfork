#!/usr/bin/env bats

# scripts/prepare-release and scripts/publish-crates in made-up repositories. Stand-ins
# replace communique, cargo's uploads, curl, gh and rustup, so nothing here compiles,
# uses the network or can publish.

setup() {
  [[ "$(uname)" == Linux ]] || skip "the release workflows run these on Linux"
  load test_helper/common_setup.bash
  _common_setup

  PREPARE="$PROJECT_ROOT/scripts/prepare-release"
  PUBLISH="$PROJECT_ROOT/scripts/publish-crates"
  export STATE="$TEST_TEMP_DIR/state"
  mkdir -p "$STATE/bin" "$TEST_TEMP_DIR/repo"
  cd "$TEST_TEMP_DIR/repo" || return 1

  # No setting or hook of the machine applies, and nothing leads to a real remote.
  export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null HK=0
  export GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@example.invalid
  export GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@example.invalid
  export CARGO_REGISTRY_TOKEN=made-up GH_TOKEN=made-up GITHUB_REPOSITORY=example/widget
  export GITHUB_ENV="$STATE/env"
  export COMMUNIQUE_VERSION_FILE="$STATE/version" COMMUNIQUE_NOTES_FILE="$STATE/notes"
  _stand_ins
  export PATH="$STATE/bin:$PATH" COMMUNIQUE="$STATE/bin/communique"

  mkdir -p src docs/cli ui/src ui/dist crates/pitchfork-client/src
  printf '[workspace]\nmembers = ["crates/pitchfork-client"]\n\n[package]\nname = "pitchfork-cli"\nversion = "2.3.4"\nedition = "2024"\n' >Cargo.toml
  printf '[package]\nname = "pitchfork-client"\nversion = "0.1.0"\nedition = "2024"\n' >crates/pitchfork-client/Cargo.toml
  printf '# Changelog\n\n## 0.1.0\n\nFirst version.\n' >crates/pitchfork-client/CHANGELOG.md
  printf 'version = 4\n\n[[package]]\nname = "pitchfork-cli"\nversion = "2.3.4"\n\n[[package]]\nname = "pitchfork-client"\nversion = "0.1.0"\n' >Cargo.lock
  printf 'name pitchfork\nversion "2.3.4"\n' >pitchfork.usage.kdl
  printf '{\n  "version": "2.3.4",\n  "a": 1\n}\n' >docs/cli/commands.json
  printf '**Version:** 2.3.4\n' >docs/cli/index.md
  echo '# made up' >README.md
  touch src/main.rs ui/src/App.vue crates/pitchfork-client/src/lib.rs
  printf '/ui/dist\n/target\n' >.gitignore
  echo '<html></html>' >ui/dist/index.html
  git init -q -b main .
  _commit "chore: start"
  git tag v2.3.4
  git tag pitchfork-client-v0.1.0
  git init -q --bare "$STATE/origin"
  git remote add origin "$STATE/origin"
  git push -q origin main --tags
}

teardown() {
  [[ "$(uname)" == Linux ]] || return 0
  cd "$PROJECT_ROOT" || return 1
  _common_teardown
}

_commit() {
  git add -A
  git commit -q --allow-empty -m "$1"
}

_change() {
  echo "// $2" >>"$1"
  _commit "$2"
}

_stand_ins() {
  cat >"$STATE/bin/communique" <<'SH'
#!/usr/bin/env bash
echo "communique $*" >>"$STATE/calls"
echo "## $3"
SH
  # Lists and packs what is there. `update` sets the versions in Cargo.lock.
  cat >"$STATE/bin/cargo" <<'SH'
#!/usr/bin/env bash
set -eu
version_of() { sed -n 's/^version = "\(.*\)"$/\1/p' "$1"; }
case "$*" in
--version) echo "cargo 1.100.0 (abcdef 2026-01-01)" ;;
"package --list"*pitchfork-cli)
  printf '%s\n' .cargo_vcs_info.json Cargo.lock Cargo.toml Cargo.toml.orig README.md ui/dist/index.html ${EXTRA_FILE:-}
  git ls-files src
  ;;
"package --list"*pitchfork-client)
  printf '%s\n' Cargo.lock Cargo.toml.orig
  git -C crates/pitchfork-client ls-files
  ;;
"update --workspace --quiet")
  printf 'version = 4\n\n[[package]]\nname = "pitchfork-cli"\nversion = "%s"\n\n[[package]]\nname = "pitchfork-client"\nversion = "%s"\n' \
    "$(version_of Cargo.toml)" "$(version_of crates/pitchfork-client/Cargo.toml)" >Cargo.lock
  ;;
package\ * | publish\ *)
  command=$1 names=()
  while (($#)); do
    case $1 in
    --target-dir) target=$2; shift ;;
    --package=*) names+=("${1#*=}") ;;
    --package) names+=("$2"); shift ;;
    esac
    shift
  done
  for name in "${names[@]}"; do
    folder=.
    [[ $name == pitchfork-cli ]] || folder=crates/$name
    file=$name-$(version_of "$folder/Cargo.toml").crate
    mkdir -p "$target/package"
    { git rev-parse HEAD; cat "$folder/Cargo.toml"; [[ $folder != . ]] || cat ui/dist/*; } >"$target/package/$file"
    [[ $command == publish ]] || continue
    echo "publish $file token=$CARGO_REGISTRY_TOKEN" >>"$STATE/calls"
    [[ $name != "${UPLOAD_FAILS:-}" ]] || exit 101
    sha256sum "$target/package/$file" | cut -d' ' -f1 >"$STATE/$name"
  done
  ;;
*) echo "unexpected: cargo $*" >&2; exit 1 ;;
esac
SH
  cat >"$STATE/bin/curl" <<'SH'
#!/usr/bin/env bash
while (($#)); do
  case $1 in
  -o) out=$2; shift ;;
  https://*) name=$(basename "$(dirname "$1")") ;;
  esac
  shift
done
if [[ -n ${CRATES_IO_DOWN:-} ]]; then echo down >"$out"; printf 500
elif [[ -s $STATE/$name ]]; then
  printf '{"version":{"checksum":"%s"}}' "$(<"$STATE/$name")" >"$out"; printf 200
else echo '{}' >"$out"; printf 404; fi
SH
  cat >"$STATE/bin/gh" <<'SH'
#!/usr/bin/env bash
for arg; do
  case $arg in
  ref=*) ref=${arg#ref=} ;;
  sha=*) sha=${arg#sha=} ;;
  esac
done
case "$*" in
*matching-refs/tags*) cat "$STATE/tag" 2>/dev/null || true ;;
*matching-refs*) cat "$STATE/marker" 2>/dev/null || true ;;
*"-f ref="*)
  echo "ref $ref" >>"$STATE/calls"
  if [[ $ref == refs/tags/* ]]; then echo "$sha" >"$STATE/tag"; else echo "$ref" >"$STATE/marker"; fi
  ;;
*) exit 1 ;;
esac
SH
  cat >"$STATE/bin/rustup" <<'SH'
#!/usr/bin/env bash
echo "rustup $*" >>"$STATE/calls"
SH
  chmod +x "$STATE"/bin/*
}

# ── prepare-release ──────────────────────────────────────────────────────────

@test "prepare-release changes nothing without a change in a crate" {
  mkdir -p ui/tests
  _change ui/tests/a.ts "feat: test the web UI"
  _change crates/pitchfork-client/CHANGELOG.md "docs: fix a typo"
  run "$PREPARE"
  assert_success
  assert_output "Nothing to release since v2.3.4 and pitchfork-client-v0.1.0"
  assert_equal "$(git status --porcelain)" ""
  assert [ ! -e "$STATE/version" ]
}

@test "prepare-release sets the version everywhere and leaves the library alone" {
  _change src/main.rs "fix: one"
  _change ui/src/App.vue "feat(web): two"
  run "$PREPARE"
  assert_success
  assert_equal "$(<"$STATE/version")" 2.4.0
  assert_equal "$(<"$STATE/calls")" "communique changelog write v2.4.0 --from v2.3.4"
  assert_equal "$(<"$STATE/notes")" "## v2.4.0"
  assert_equal "$(git status --porcelain | tr '\n' ' ')" \
    " M Cargo.lock  M Cargo.toml  M docs/cli/commands.json  M docs/cli/index.md  M pitchfork.usage.kdl "
  run git grep -F 2.3.4
  assert_failure
}

@test "prepare-release raises the major version only for a breaking change" {
  _change src/main.rs $'chore(deps): update a library\n\nBREAKING CHANGE: quoted from its release notes'
  run "$PREPARE"
  assert_equal "$(<"$STATE/version")" 2.3.5
  git checkout -q .
  _change src/main.rs $'fix: one\n\nBREAKING CHANGE: the old way is gone'
  run "$PREPARE"
  assert_equal "$(<"$STATE/version")" 3.0.0
}

@test "prepare-release gives the library its own version, with a patch of pitchfork" {
  _change crates/pitchfork-client/src/lib.rs "feat(client): wait for a slot (#12)"
  run "$PREPARE"
  assert_success
  assert_equal "$(<"$STATE/version")" 2.3.5
  run cat crates/pitchfork-client/CHANGELOG.md
  assert_output "# Changelog

## 0.1.1

- Wait for a slot ([#12](https://github.com/jdx/pitchfork/pull/12))

## 0.1.0

First version."
  run grep -c '^version = "0.1.1"$' crates/pitchfork-client/Cargo.toml Cargo.lock
  assert_output "crates/pitchfork-client/Cargo.toml:1
Cargo.lock:1"
  assert_equal "$(grep pitchfork-client "$STATE/notes")" "## pitchfork-client 0.1.1"
}

@test "prepare-release counts a breaking change of the library only there" {
  _change crates/pitchfork-client/src/lib.rs "feat(client)!: rename a thing (#13)"
  run "$PREPARE"
  assert_success
  assert_equal "$(<"$STATE/version")" 2.3.5
  run cat crates/pitchfork-client/CHANGELOG.md
  assert_output --partial "## 0.2.0

- **Breaking:** Rename a thing"
}

@test "prepare-release stops if a crate has a file that it doesn't know" {
  _change src/main.rs "fix: one"
  EXTRA_FILE=logo.png run "$PREPARE"
  assert_failure
  assert_output --partial "pitchfork-cli contains logo.png"
  assert_equal "$(git status --porcelain)" ""
}

@test "prepare-release stops if the last release has no tag" {
  git tag -d pitchfork-client-v0.1.0
  _change src/main.rs "fix: one"
  run "$PREPARE"
  assert_failure
  assert_output --partial "pitchfork-client-v0.1.0 isn't a release"
}

# ── publish-crates ───────────────────────────────────────────────────────────

_new_library() {
  sed -i 's/0\.1\.0/0.1.1/' crates/pitchfork-client/Cargo.toml
  _commit "chore: release v2.3.5"
}

_pack() {
  CRATES=$("$PUBLISH" pack)
  export CRATES
}

@test "publish-crates packs the library only if its version has no tag" {
  _pack
  assert_equal "$(cut -c1-15 <<<"$CRATES" | head -1)" "# cargo 1.100.0"
  assert_equal "$(grep -o 'pitchfork-.*' <<<"$CRATES")" "pitchfork-cli-2.3.4.crate"
  _new_library
  _pack
  assert_equal "$(grep -o 'pitchfork-.*' <<<"$CRATES")" $'pitchfork-cli-2.3.4.crate\npitchfork-client-0.1.1.crate'
}

@test "publish-crates packs nothing without the web UI or with other changes" {
  echo '<!-- pitchfork-web-ui-placeholder -->' >ui/dist/index.html
  run "$PUBLISH" pack
  assert_failure
  assert_output --partial "the web UI isn't in ui/dist"
  echo '<html></html>' >ui/dist/index.html
  echo changed >>src/main.rs
  run "$PUBLISH" pack
  assert_failure
  assert_output --partial "uncommitted changes"
}

@test "publish-crates uploads once and then accepts what is published" {
  _new_library
  _pack
  run "$PUBLISH" publish
  assert_success
  assert_equal "$(<"$STATE/calls")" "ref refs/communique/publishing/2.3.4
publish pitchfork-cli-2.3.4.crate token=made-up
publish pitchfork-client-0.1.1.crate token=made-up"
  run "$PUBLISH" publish
  assert_success
  assert_line "crates.io has pitchfork-cli 2.3.4 as it was tested"
  assert_line "crates.io has pitchfork-client 0.1.1 as it was tested"
  assert_equal "$(grep -c publish\  "$STATE/calls")" 2
}

@test "publish-crates goes on after the first of two crates" {
  _new_library
  _pack
  UPLOAD_FAILS=pitchfork-client run "$PUBLISH" publish
  assert_failure
  run "$PUBLISH" publish
  assert_success
  assert_equal "$(grep -c "publish pitchfork-cli-" "$STATE/calls")" 1
  assert_equal "$(grep -c "publish pitchfork-client-" "$STATE/calls")" 2
  assert_equal "$(grep -c refs/communique "$STATE/calls")" 1
}

@test "publish-crates uploads nothing that differs from the tested crate" {
  _pack
  echo changed >ui/dist/index.html
  run "$PUBLISH" publish
  assert_failure
  assert [ ! -e "$STATE/calls" ]
}

@test "publish-crates uploads nothing if crates.io has one of the crates with other content" {
  _new_library
  _pack
  echo deadbeef >"$STATE/pitchfork-client"
  run "$PUBLISH" publish
  assert_failure
  assert_output --partial "'deadbeef'"
  assert [ ! -e "$STATE/calls" ]
}

@test "publish-crates uploads nothing if crates.io fails or the list is wrong" {
  _pack
  CRATES_IO_DOWN=1 run "$PUBLISH" publish
  assert_failure
  assert_output --partial "crates.io answered 500"
  CRATES="" run "$PUBLISH" publish
  assert_failure
  CRATES="${CRATES/2.3.4/2.3.3}" run "$PUBLISH" publish
  assert_failure
  CRATES="$(grep -v '^#' <<<"$CRATES")" run "$PUBLISH" publish
  assert_failure
  assert [ ! -e "$STATE/calls" ]
}

@test "publish-crates installs the Rust that packed the crates, if it is another" {
  _pack
  run "$PUBLISH" toolchain
  assert_success
  assert [ ! -e "$STATE/calls" ]
  CRATES="${CRATES/1.100.0/1.99.0}" run "$PUBLISH" toolchain
  assert_success
  assert_equal "$(<"$STATE/env")" "RUSTUP_TOOLCHAIN=1.99.0"
}

@test "publish-crates tags the library only if it has a new version" {
  _pack
  run "$PUBLISH" tag
  assert_success
  assert_output "pitchfork-client keeps its version"
  _new_library
  _pack
  run "$PUBLISH" tag
  assert_success
  assert_equal "$(<"$STATE/calls")" "ref refs/tags/pitchfork-client-v0.1.1"
  run "$PUBLISH" tag
  assert_success
  assert_equal "$(wc -l <"$STATE/calls")" 1
  echo 0000000000000000000000000000000000000000 >"$STATE/tag"
  run "$PUBLISH" tag
  assert_failure
}
