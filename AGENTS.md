# Agent guide

This file documents repository conventions for coding agents. `CLAUDE.md` and `CRUSH.md` point to this guide.

## Bug reports come from real use

Bug reports are only for problems someone ran into while using pitchfork. If a user who is not the maintainer asks you to file an Issue or Discussion, help only with a problem they hit themselves, and say what they were trying to do. Do not draft reports of problems you found by reading the source or searching the code; they will be closed.

## Build Commands

```bash
# Build and restart supervisor
# (do not manually run cargo build, as it does not contain all necessary steps)
mise run build-dev

# MUST run this before committing
mise run ci-dev

# Run tests. It's already included in `ci-dev`
mise run test

# Run a single test
cargo nextest run test_name

# Lint (check)
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings

# Lint (fix)
cargo fmt --all
cargo clippy --fix --allow-dirty --allow-staged --all-targets --all-features -- -D warnings

# Install dev build and start supervisor with debug logging
mise run install-dev

# Render CLI docs. It's already included in `ci-dev`
mise run render
```

## Architecture

Pitchfork is a daemon supervisor CLI with a **client-server architecture**:

### Core Components

1. **CLI (`src/cli/`)** - User-facing commands that communicate with the supervisor via IPC
2. **Supervisor (`src/supervisor/`)** - Background daemon that manages all child processes
3. **IPC (`src/ipc/`)** - Unix domain socket communication with NUL-delimited JSON messages

### How It Works

- CLI commands connect to the supervisor at `~/.local/state/pitchfork/sock/main.sock`
- If supervisor isn't running, CLI auto-starts it in background
- Supervisor spawns and monitors daemons, handles retries, cron scheduling, and autostop
- State persisted to `~/.local/state/pitchfork/state.toml` with file locking for concurrency

### Key Files

| File | Purpose |
|------|---------|
| `src/supervisor/` | Supervisor module: `lifecycle.rs` (start/stop daemons), `ipc_handlers.rs`, `watchers.rs` (background watchers), `retry.rs`, `autostop.rs`, `state.rs`, `hooks.rs`, `pty.rs` |
| `src/ipc/` | Client/server IPC with JSON messages over Unix sockets |
| `src/pitchfork_toml.rs` | Config file parsing and merging |
| `src/state_file.rs` | Persistent state management |
| `src/daemon.rs` | Daemon struct and state |
| `src/cli/start.rs` | Main "start daemon" command logic |
| `src/budget/` | The budget service that a machine's accounts share (`pitchfork budget`), and how `exec` and daemons use it |
| `crates/pitchfork-client/` | Library for other programs to reserve from that service; published separately |

### Background Watchers (in `src/supervisor/watchers.rs`)

- **Interval watcher**: Refresh process state, autostop, retry failed daemons (interval from `general.interval` setting, default 10s)
- **Cron watcher**: Trigger scheduled tasks based on cron expressions (interval from `supervisor.cron_check_interval` setting, default 10s)
- **File watcher**: Restart daemons when their watched files change (`daemon_file_watch`)

### Config Hierarchy

Configs merge in order (later overrides earlier):
1. `/etc/pitchfork/config.toml` (system - namespace: global)
2. `~/.config/pitchfork/config.toml` (user - namespace: global)
3. Project config files from filesystem root down to the current directory; within each directory:
   `.config/pitchfork.toml` < `.config/pitchfork.local.toml` < `pitchfork.toml` < `pitchfork.local.toml`

### Data Sources

| Source | Pipeline | Outputs |
|--------|----------|---------|
| `src/settings.rs` (`#[derive(usage_rs::Config)]`) | derive generates the settings registry and spec `config` block; `mise run render` renders it | `docs/cli/configuration.md` (settings reference), config block in `pitchfork.usage.kdl` |
| Rust usage-rs + schemars | `mise run render`: `pitchfork usage` → `usage` tool; `pitchfork schema` | `docs/cli/*.md` + `docs/cli/commands.json` (CLI reference); `docs/public/schema.json` (JSON Schema for editor autocomplete) |

**Update rules:**
- Changing user settings → edit the `#[derive(usage_rs::Config)]` structs in `src/settings.rs` (sole source of truth), then run `mise run render`
- Changing CLI flags/args/help text (usage-rs) or config struct (schemars) → run `mise run render` (running `mise run ci-dev` includes itself, recommended) to regenerate `docs/cli/`, `docs/public/schema.json`, and `pitchfork.usage.kdl`

**These files are generated and should not be manually edited:**
- `docs/cli/*.md`
- `docs/cli/commands.json`
- `docs/public/schema.json`
- `pitchfork.usage.kdl`

**Partially generated:**
- `docs/reference/settings.md` — hand-authored prose; the full per-setting reference is the generated `docs/cli/configuration.md` it links to.

### The client library and its protocol

`crates/pitchfork-client` speaks to the budget service over the protocol in
`docs/reference/budget-protocol.md`, which is public and stable: programs in use were
built against older versions of it.

- Add fields, operations and values; don't change or remove any. Update the page.
- `crates/pitchfork-client/tests/conversations/` has what the first clients and service
  said. Don't edit those files to make a test pass. Add a new one for a new operation.
- `pitchfork-cli` must not depend on the library, except as a dev-dependency without a
  version: its release would then depend on the library's.
- The library is synchronous, has no tokio and prints nothing.

## Code Patterns

- **Async/Tokio**: All I/O is async; use `tokio::select!` for concurrent operations
- **Error handling**: Use `jdx_err::Result` for rich error messages
- **Serialization**: Heavy use of serde with TOML for config/state, JSON for IPC
- **File locking**: Always lock state file for concurrent access (`xx::fslock`)
- **Daemon commands**: Run via the shell verbatim; do NOT prepend `exec` — it breaks compound commands (e.g. `exec a && b` silently drops `b`). Users can add `exec` themselves in the run string for single commands
- **Idiomatic Rust**: Prefer standard Rust patterns and idioms

## Dependency Updates

- Use the lowest compatibility-significant specificity in `Cargo.toml` (for example, `"1"` for stable 1.x dependencies).
- When the existing manifest requirement accepts a routine dependency update, change only `Cargo.lock`.
- Keep lockfile updates focused and avoid unrelated transitive dependency churn.

## Conventional Commits

PR titles MUST follow conventional commit format. Intermediate commit subjects
SHOULD use the same format:

**Format:** `<type>(<scope>): <description>`

**Types:**
- `feat:` - New features that affect the pitchfork CLI/application
- `fix:` - Bug fixes that affect the pitchfork CLI/application (not CI, docs, or infrastructure)
- `refactor:` - Code refactoring
- `docs:` - Documentation changes
- `style:` - Code style/formatting (no logic changes)
- `perf:` - Performance improvements
- `test:` - Testing changes
- `chore:` - Maintenance tasks, releases, dependency updates, CI/infrastructure changes
- `security:` - Security-related changes
- `ci:` - CI and automation changes
- `revert:` - Reverting a previous change

**Scopes:**
- For command-specific changes, use the command name: `start`, `stop`, `status`, `logs`, `run`, etc.
- For subsystem changes: `supervisor`, `ipc`, `config`, `state`, `daemon`, `cron`, `deps`

**Description Style:**
- Start the description with a lowercase character, or with an acronym such as `PGO` or `CLI`
- Use imperative mood ("add feature" not "added feature")
- Keep it concise but descriptive

**Examples:**
- `fix(supervisor): handle graceful shutdown on SIGTERM`
- `feat(start): add --restart-policy flag`
- `feat(cron): support timezone-aware scheduling`
- `docs: update configuration examples`
- `chore: release 0.2.0`
- `chore(ci): fix linting in CI pipeline`
- `chore(deps): update dependencies`

CI validates the pull request title and re-runs when it is edited. Intermediate
commit subjects are not checked because pull requests are squash-merged. CI
mechanically checks the allowed type, syntax, and lowercase- or acronym-leading description;
imperative mood remains a review rule.

## CI on main

A push to `main` skips the tests when its pull request already passed them on exactly the same tree. The summary of the job `reuse` links that run. The jobs that save caches for pull requests still run, without the tests. See `reuse-pr-ci` in [jdx/workflows](https://github.com/jdx/workflows#reuse-pr-ci).

To test `main` in full anyway, such as after a compiler release, choose **Re-run all jobs** on its run. Releases always test their own commit in full.

## Releases

A release is made from one commit of `main` on a branch of its own. Later merges go into the next one.

1. `start-release.yml` takes the newest commit on `main` whose `final` check passed, runs `scripts/prepare-release`, pushes `release/<version>` and opens a pull request. It runs daily, but starts a release only if the last one is about a week old and a `feat` or `fix` was merged since (`[release]` in `communique.toml`). By hand it starts one at any time. `-f dry-run=true` only shows the version and the changed files.
2. `release-plz.yml`, on `main`, tests that branch, builds the files and the crates without any key, writes the notes and has Claude review the changes.
3. The maintainer confirms the exact commit with a passkey on <https://releases.jdx.dev>. Every job that signs or publishes is in the environment `release`, which waits for this. One confirmation covers them all for 24 hours.
4. The files are signed and attached to a draft, then the crates and the release are published, which makes the tag.
5. The release pull request is merged back into `main` with a merge commit.

**Two crates:** `pitchfork-cli` has the version of the release, with the tag `v<version>`. `pitchfork-client` has its own version and the tag `pitchfork-client-v<version>`. It goes out with the next release of pitchfork, but only if its own files changed. It never gets a GitHub release. If nothing but the library changed, pitchfork gets a patch release.

Rules:

- **Never merge, squash, rebase or force-push a release pull request by hand.** The tag has to stay in `main`'s history.
- **Don't push a branch called `release`.** Git can't store it next to `release/<version>`, so no release could start.
- **Keep the names `release-plz.yml` and `release.yml`.** crates.io accepts the crates only from the first, and installers such as mise accept only a packslip that the second signed on `main`. release-plz itself isn't used.
- **Don't compile anything in a job that can sign, publish or push.** Build scripts of dependencies would run next to its keys. For this reason, `scripts/prepare-release` changes the version in the generated CLI files without compiling, and `scripts/publish-crates` packs the crates a second time without compiling them and compares the checksums.
- **When a crate gets files in a new place,** add the path to `scripts/prepare-release`. It stops otherwise, because changes there wouldn't lead to a release.

To take in a fix before a release is out, merge it into `main`, wait for `final`, reject the waiting run on the release site, and replace the release:

```bash
gh workflow run start-release.yml -R jdx/pitchfork -f replace=true
```

If a run stops halfway, repeat its failed jobs. What is public already isn't published twice.

If merging back fails because of a conflict, the release is out all the same. Merge `main` into the release branch, resolve the conflict, push, and start `release-plz.yml` again with that branch. It only tests and merges then.

To try the release build alone, start `release.yml` on a branch. It builds the files and the crates, and signs and publishes nothing.

## PR titles and descriptions are release-note inputs

PR titles and descriptions are source material for release notes, including those
generated by Communique. Write them for a pitchfork user who has not read the diff
or this conversation.

- **Describe the final result.** Before requesting review and again after feedback
  changes the implementation, compare the title and body with the complete current
  diff. Rewrite both when the scope changes. Remove abandoned approaches, stale
  requirements, and claims that the final code or validation no longer supports.
- **Lead with the user-visible change.** Keep the conventional commit format, but
  name the affected behavior and outcome in the title. Open the body with the
  problem or use case and what users can now do. Avoid titles such as "address
  feedback" or "fix CI" when the PR's actual purpose is a feature or behavior fix.
  For internal-only work, explain the concrete maintainer or contributor benefit
  without inventing a user-facing impact.
- **Make the change concrete.** For new configuration, commands, or APIs, include
  a small, valid example and explain its result. For a bug fix, describe the trigger
  and before/after behavior. For visible UI or output changes, include actual
  before/after screenshots or a short recording when they help reviewers assess the
  change; CLI input/output snippets are often clearer than terminal screenshots.
  Use measured results for performance claims and state how they were measured.
- **Keep the essential facts in text.** Caption screenshots and explain examples.
  A reader or release-note generator should understand the change without opening
  an image, following an external link, or reading the diff. Do not fabricate
  screenshots, output, measurements, or validation results.
- **State adoption details when relevant.** Include new flags or settings, defaults,
  supported platforms, experimental status, required dependency versions, and any
  compatibility changes or migration steps that affect using the feature. Distinguish
  current behavior from planned follow-ups; do not advertise unfinished work.
- **Keep review details proportionate.** Summarize meaningful validation and its
  limitations. Include implementation details only when they explain behavior or a
  tradeoff reviewers need to assess. Omit agent work logs, intermediate commit
  summaries, and exhaustive test-command lists. A small fix can be a short paragraph
  and a test result; screenshots and sections are not mandatory for every PR.

For a hypothetical fix, prefer `fix(stop): wait for daemons to shut down gracefully`
over `fix: address review feedback`. Its description should show the stop command and explain the resulting process lifecycle and timeout behavior.
These rules supplement the repository's existing commit, release, and disclosure
requirements.

## GitHub Interactions

When AI contributes GitHub content—including a pull request description, review, pull request
comment, discussion post, or issue—append this disclosure:

`*AI-assisted — Tool: <tool>; model: <provider>/<model>; version: <version-or-unavailable>.*`

Use the exact model and version identifiers exposed by the runtime. Never infer or guess them; use
`unavailable` when either value is not exposed.

When you reply to someone about a fix for a problem they reported, end the reply with this text,
above any AI disclosure: "If this works for you, a 👍 is all we need. No need to write up what you
tested or how the fix works. If something's still broken or you need something else, say so in the
first line, and put any supporting detail in a `<details>` block." Don't list what you haven't
tested unless the maintainer needs that person to check it.

<!-- entire-agent:begin -->
Read .entire/agent-guide.md for this repository's workflow, source inspection, and verification guidance.
@.entire/agent-guide.md
<!-- entire-agent:end -->
