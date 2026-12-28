---
description: Look up every daemon option, shared environment values, configuration precedence, and registries.
---
# Configuration Reference

Use `pitchfork.toml` to define daemons and their lifecycle. For a walkthrough,
see [your first project](/first-daemon). For pitchfork-wide defaults such as
logging and dashboard ports, see [settings](/reference/settings).

## Find an option

| Task | Fields |
| --- | --- |
| Run a command | [`run`](#run-required), [`dir`](#dir), [`env`](#env), [`env_file`](#env-file), [`mise`](#mise), [`user`](#user), [`pty`](#pty) |
| Order startup | [`depends`](#depends), [`oneshot`](#oneshot), [`ready_delay`](#ready-delay), [`ready_output`](#ready-output), [`ready_http`](#ready-http), [`ready_port`](#ready-port), [`ready_cmd`](#ready-cmd) |
| Recover and monitor | [`retry`](#retry), [`health_cmd`](#health-cmd), [`health_http`](#health-http), [`health_port`](#health-port), [`memory_limit`](#memory-limit), [`cpu_limit`](#cpu-limit), [`resources`](#resources) |
| Automate the lifecycle | [`auto`](#auto), [`watch`](#watch), [`watch_mode`](#watch-mode), [`boot_start`](#boot-start), [`cron`](#cron), [`hooks`](#hooks), [`stop_signal`](#stop-signal), [`proxy_idle_timeout`](#proxy-idle-timeout), [`proxy_auto_start`](#proxy-auto-start) |
| Configure ports and logs | [`port`](#port), [`logs`](#logs) |
| Share project configuration | [Environment defaults](#shared-environment), [groups](#daemon-groups), [namespace registry](#namespace-registry), [proxy slugs](#global-config-slug-registry) |

## Configuration Hierarchy

Pitchfork loads configuration files in order, with later files overriding earlier ones:

1. **System-level:** `/etc/pitchfork/config.toml` (namespace: `global`)
2. **User-level:** `~/.config/pitchfork/config.toml` (namespace: `global`)
3. **Project-level:** `.config/pitchfork.toml`, `.config/pitchfork.local.toml`, `pitchfork.toml`, `pitchfork.local.toml` from filesystem root to current directory

Within each directory, files are processed in this order:
- `.config/pitchfork.toml` (lowest precedence in directory)
- `.config/pitchfork.local.toml` (overrides `.config/pitchfork.toml`)
- `pitchfork.toml` (overrides everything in `.config/`)
- `pitchfork.local.toml` (highest precedence in directory; add it to `.gitignore` for personal overrides)

This mirrors [mise](https://mise.jdx.dev/configuration.html) behavior, allowing you to store project config in a centralized `.config/` directory if preferred.

## JSON Schema

A JSON Schema is available for editor autocompletion and validation:

**URL:** [`https://pitchfork.jdx.dev/schema.json`](/schema.json)

### Editor Setup

**VS Code** with [Even Better TOML](https://marketplace.visualstudio.com/items?itemName=tamasfe.even-better-toml):

```toml
#:schema https://pitchfork.jdx.dev/schema.json

[daemons.api]
run = "npm run server"
```

Use the schema URL with a TOML editor or language server that supports JSON Schema validation.

## File Format

All configuration uses TOML format:

```toml
namespace = "my-project" # optional, project-directory namespace override

[daemons.api]
run = "node server.js"
# ... other options
```

### Daemon Naming Rules

Daemon names must follow these rules:

| Rule | Valid | Invalid |
|------|-------|---------| 
| No double dashes | `my-app` | `my--app` |
| No slashes | `api` | `api/v2` |
| No spaces | `my_app` | `my app` |
| No parent references | `myapp` | `..` or `foo..bar` |
| No leading/trailing dashes | `my-app` | `-app` or `app-` |
| ASCII alphanumeric, `_`, `-`, `.` only | `myapp123` | `myäpp` or `app@v1` |

The `--` sequence is reserved for internal use (namespace encoding). See [Namespaces](/concepts/namespaces) for details.

### Namespace Derivation Rules

- Global config files (`/etc/pitchfork/config.toml`, `~/.config/pitchfork/config.toml`) use namespace `global`
- Project config files (`.config/pitchfork.toml`, `.config/pitchfork.local.toml`, `pitchfork.toml`, `pitchfork.local.toml`) use:
  - Top-level `namespace = "..."` if set in any of the four config files in that project directory
  - Otherwise, the parent directory name as namespace
- For `.config/pitchfork.toml` and `.config/pitchfork.local.toml`, the namespace is derived from the project directory (the `.config` directory's parent), not from `.config` itself
- If the derived directory name is invalid (`--`, spaces, non-ASCII, etc.), parsing fails and you should set top-level `namespace`

### Top-level `namespace` (optional)

Overrides the namespace used for all daemons in the four project config files
in that directory.

```toml
namespace = "frontend"

[daemons.api]
run = "npm run dev"
```

Notes:

- One declaration applies to `.config/pitchfork.toml`,
  `.config/pitchfork.local.toml`, `pitchfork.toml`, and `pitchfork.local.toml`
- If multiple files declare `namespace`, every value must match
- Global config files must use `global`

### Top-level `worktree_label` (optional)

Sets this checkout's label in proxy hostnames when it is a linked git worktree,
replacing the worktree directory's name.

```toml
worktree_label = "fix-login"
```

With the proxy enabled, the daemon `api` uses
`api.fix-login.<project>.<tld>`. Set this in `pitchfork.local.toml` or an external
config registered for the checkout so other worktrees do not inherit the same
label. It has no effect in the primary checkout; use
[`primary_label`](#top-level-primary-label-optional) there.

The value is a Tera template rendered for each worktree with `worktree.name`,
`worktree.parent`, and `worktree.path`, so a committed rule can give every
worktree its own label:

```toml
worktree_label = "{{ worktree.parent }}"
```

See [hostnames](/guides/port-management#hostnames).

### Top-level `primary_label` (optional)

Gives the primary git checkout a label in proxy hostnames, so its URLs have the
same shape as a linked worktree's.

```toml
primary_label = "main"
```

With the proxy enabled, the daemon `api` uses `api.main.<project>.<tld>`. It has
no effect in a linked worktree, so it can be committed. The value is a template
with the same variables as `worktree_label`.

### Top-level `worktree_namespace` (optional)

Names the [namespace](/concepts/namespaces#git-worktrees) of this project's
daemons in linked git worktrees. Use it when worktrees share a directory name,
such as `~/.codex/worktrees/abc1/my-app` and `~/.codex/worktrees/def2/my-app`.

```toml
worktree_namespace = "{{ worktree.name }}-{{ worktree.parent }}"
```

The daemon `api` is then `my-app-abc1/api` in the first worktree and
`my-app-def2/api` in the second. The primary checkout keeps its namespace.

The value is a Tera template with the same variables as `worktree_label`:
`worktree.name`, `worktree.parent`, and `worktree.path`, all describing the
worktree's root. The result takes the place of the worktree directory's name,
so a project in the subdirectory `web` gets `my-app-abc1-web`. A rule at the
repository root applies to subdirectory projects unless one of them, or a
directory in between, sets its own.

Spaces and punctuation in the result become `-`, as in directory-derived
namespaces. A template that fails to render, or that leaves no usable namespace,
is a configuration error.

An explicit `namespace` takes precedence, as does the name of a registered
[external config](/concepts/namespaces). The key has no effect in global config
files.

## Shared environment

Top-level `[env]` values supply defaults for daemons in the project. A daemon's own `env`
overrides matching keys. Values support [templates](/guides/configuration-templates).

```toml
[env]
APP_ENV = "development"
LOG_LEVEL = "info"

[daemons.api]
run = "node server.js"
env = { LOG_LEVEL = "debug" }
```

Dependencies from other registered projects use their own project's top-level
`[env]` for both templates and process environment. For example, a dependency
named `shared/db` uses the `shared` project's defaults even when started by an
app in `web`. Values defined only in `web`'s `[env]` are not passed to `shared/db`.
This applies to CLI startup and proxy auto-start.

Daemons in the requesting checkout's configuration chain use its merged
`[env]`. A nested configuration can therefore override defaults for a daemon
defined in a parent directory.

## Settings

Use `[settings.<group>]` for pitchfork-wide behavior, such as
`[settings.general]` or `[settings.web]`. These are separate from the daemon
fields below. See [settings](/reference/settings) for precedence and commands
to inspect or update them.

## Daemon options

### `run` (required)

The shell command to execute. Keep it in the foreground so pitchfork can supervise it. Avoid shell backgrounding (`&`) or daemonization flags.

```toml
[daemons.api]
run = "npm run server"
```

::: tip
Pitchfork wraps the `run` string in a shell (`sh -c "<run>"` by default), so the tracked PID is the shell process, not the daemon itself. To make the tracked PID match the actual daemon binary, prefix the command with `exec`:

```toml
[daemons.api]
run = "exec node server.js"
```

For compound commands, place `exec` before the final command so the shell replaces itself at the right point:

```toml
[daemons.api]
run = "cd /app && exec node server.js"
```
:::

`run` can also be an array: the program to start, followed by its arguments. Pitchfork starts the program directly, with no shell, so each argument reaches it exactly as written. Quotes, spaces, `$`, `%`, and `&` are not interpreted, and this works the same way on every platform, whichever shell is configured.

```toml
[daemons.api]
run = ["node", "my server.js", "--title", "API \"v2\""]
```

With no shell in between, the tracked PID is the program itself, so no `exec` is needed. An array that starts with `"exec"` is rejected, because there is no shell for `exec` to replace. Templates are rendered in each argument separately, and a rendered value stays a single argument. With `mise = true`, the program runs under `mise x --`.

Shell features such as `&&`, pipes, redirection, and `$VAR` expansion are not available in the array form. Use the string form when you need them.

On Windows, a program named without an extension is found only as an `.exe`. Batch scripts (`.cmd`, `.bat`) are the exception to starting without a shell: Windows can only run them through `cmd.exe`. Name one with its extension, such as `["npm.cmd", "run", "server"]`, and the tracked PID is that `cmd.exe`, and the arguments reach the script quoted for cmd (for example, `"a b"` arrives with its quotes) rather than exactly as written.

### `dir`

Working directory for the daemon. Relative paths are resolved from the config's project directory, which is also the default working directory. Configs in `.config/` use its parent as the project directory. A value of `~` or a path beginning with `~/` is resolved from the user's home directory; other shell-style expansions are left unchanged.

```toml
# Relative path (resolved from pitchfork.toml location)
[daemons.frontend]
run = "npm run dev"
dir = "frontend"

# Absolute path
[daemons.api]
run = "npm run server"
dir = "/opt/myapp/api"
```

### `env`

Environment variables to set for the daemon process. Variables are passed as key-value string pairs.

```toml
[daemons.api]
run = "npm run server"
env = { NODE_ENV = "development", PORT = "3000" }

# Multi-line format for many variables
[daemons.worker]
run = "python worker.py"

[daemons.worker.env]
DATABASE_URL = "postgres://localhost/mydb"
REDIS_URL = "redis://localhost:6379"
LOG_LEVEL = "debug"
```

### `env_file`

Dotenv files to load into the daemon's environment, so secrets can stay out of the committed
`pitchfork.toml`. Relative paths resolve from the project directory, the same base as [`dir`](#dir).
A file that does not exist is skipped, so a git-ignored `.env.local` is optional.

```toml
[daemons.api]
run = "npm run server"
env_file = [".env", ".env.local"]
env = { NODE_ENV = "development" }
```

Later files override earlier ones, and the daemon's own `env` overrides every file. Files are parsed
with the same dotenv parser as mise (quoting, `export` prefixes and `${VAR}` references work, and a
later file can reference variables from earlier ones).

Values support the same [templates](/guides/configuration-templates) as `env`. As with `env`, a
daemon can reference the ports of daemons it `depends` on, which start first:

```toml
[daemons.api]
run = "npm run server"
depends = ["db"]
env_file = [".env.local"]
```

```bash
# .env.local
DATABASE_URL=postgres://localhost:{{ daemons.db.port }}/app
```

Files are read when pitchfork starts the daemon. Restarts triggered by [`watch`](#watch) and automatic
retries reuse the environment recorded for that daemon, so run `pitchfork restart` to pick up edits.

### `user`

Unix user to run the daemon process as. This overrides `[settings.supervisor] user` for this daemon. Values may be usernames or numeric UIDs.

On Windows, a nonempty daemon `user` or `settings.supervisor.user` prevents the daemon from starting with an error. Earlier versions accepted these settings without switching users. Remove both settings or set them to empty strings to inherit the supervisor's Windows account.

```toml
[settings.supervisor]
user = "app"

[daemons.api]
run = "npm run server"

[daemons.postgres]
run = "postgres -D /var/lib/postgres"
user = "postgres"

[daemons.low-port-web]
run = "python -m http.server 80"
user = "root"

[daemons.worker]
run = "./worker"
user = "501"
```

Pitchfork chooses the daemon's user in this order:

1. The daemon's `user`.
2. `[settings.supervisor] user`.
3. The sudo-calling user, when the supervisor runs as root with `SUDO_UID` and
   `SUDO_GID`.
4. The supervisor's current user.

Switching to another user requires root privileges. Selecting the current UID
and GID keeps the inherited identity and environment.

When switching users, Pitchfork sets `HOME`, `USER`, and `LOGNAME` from the target
account. Programs such as mise, npm, and git can then find that user's home and
configuration. A daemon's explicit [`env`](#env) values override these defaults:

```toml
[daemons.worker]
run = "./worker"
user = "app"
env = { HOME = "/srv/app" }
```

Here the process runs as `app` with `HOME=/srv/app`; `USER` and `LOGNAME` still
name the `app` account. If a sudo UID has no matching account entry, Pitchfork
unsets the three variables instead of retaining the supervisor's values.

The daemon's `user` applies to its main process. Lifecycle hooks and command
readiness probes run as the supervisor's user.

For a root supervisor, `[settings.supervisor] user` also selects the default
state, log, and IPC socket directory and owns those state files.
`PITCHFORK_STATE_DIR` can override the state directory. Setting `user` on an
individual daemon does not change where the supervisor stores its state.

### `retry`

Number of retry attempts on failure, or `true` for infinite retries. Default: `0`

- A number (e.g., `3`) means retry that many times
- `true` means retry indefinitely
- `false` or `0` means no retries

```toml
[daemons.api]
run = "npm run server"
retry = 3  # Retry up to 3 times

[daemons.critical]
run = "npm run worker"
retry = true  # Retry forever
```

### `auto`

Auto-start and auto-stop behavior with the [shell hook or project sessions](/guides/shell-hook). Options: `"start"`, `"stop"`. Autostop waits until the last tracked session leaves, plus `general.autostop_delay` (default `1m`). A project's daemons start automatically only after you [trust the project](/guides/shell-hook#trust) with `pitchfork trust`.

```toml
[daemons.api]
run = "npm run server"
auto = ["start", "stop"]  # Both auto-start and auto-stop
```

### `oneshot`

**Default:** `false`.

Set to `true` for a task that runs to completion. An exit code of `0` marks it
`completed` and allows dependent daemons to start. A nonzero exit is a failure
and follows the configured [`retry`](#retry) policy.

```toml
[daemons.seed]
run = "npm run seed"
oneshot = true

[daemons.api]
run = "node server.js"
depends = ["seed"]
```

- Cannot be combined with any `ready_*` or `health_*` field.
- Runs again on subsequent starts, including when started as a dependency.
  The command must be safe to repeat.
- Not re-run by [`auto`](#auto) on directory entry once it has completed, since
  entering a directory is not a request to run the task again. One that failed
  or was interrupted is still started there.
- Reports `stopped` if interrupted by `pitchfork stop`.
- Uses `settings.supervisor.oneshot_timeout` to limit how long startup waits
  (default `"1h"`; `"0"` disables the deadline). A timeout does not stop the task.

See [Oneshot tasks](/guides/oneshot-tasks) for startup ordering, reruns, and
failure handling.

### `ready_delay`

Seconds to wait before considering the daemon ready. When started via `pitchfork start` or `pitchfork run`, defaults to `3` seconds if no other ready check is configured. The default can be changed globally via `[settings.general] ready_delay` (or the `PITCHFORK_READY_DELAY` environment variable); a daemon-level `ready_delay` always takes precedence. The global setting is a duration string and must be a whole number of seconds; subsecond values (e.g. `"500ms"`) are rejected with an error rather than silently truncated.

```toml
[daemons.api]
run = "npm run server"
ready_delay = 5
```

### `ready_output`

Regex pattern to match in output for readiness. Supports
[templates](/guides/configuration-templates).

```toml
[daemons.postgres]
run = "postgres -D /var/lib/pgsql/data"
ready_output = "ready to accept connections"
```

### `ready_http`

HTTP endpoint URL to poll for readiness. By default, any 2xx response is ready.
Use the object form when specific non-2xx statuses also mean the service is up
(for example an authenticated endpoint returning 401). The URL supports
[templates](/guides/configuration-templates).

```toml
[daemons.api]
run = "npm run server"
ready_http = "http://localhost:3000/health"

[daemons.private_api]
run = "npm run server"
ready_http = { url = "http://localhost:3000/health", status = [200, 401] }
```

### `ready_port`

TCP port to check for readiness. Daemon is ready when port is listening.
Accepts a port number or a [template](/guides/configuration-templates) string
that renders to one.

```toml
[daemons.api]
run = "npm run server"
port = 3000
ready_port = 3000

[daemons.worker]
run = "npm run worker"
ready_port = "{{ daemons.api.port }}"
depends = ["api"]
```

### `ready_cmd`

Command to poll for readiness. Daemon is ready when command exits with code 0.
Supports [templates](/guides/configuration-templates). It receives the same configured
environment and pitchfork metadata as the daemon, including `$PORT`, `$PORT0`,
`$PORT1`, and so on after port auto-bumping.

Like [`run`](#run-required), it can be a command line for the shell or an array: the
program to run, followed by its arguments. The array form runs the program
directly, with no shell, so each argument reaches it exactly as written. It is
also available in the object form, as `run`. Templates are rendered in each
argument separately. An empty array, or one that starts with `"exec"`, is
rejected.

```toml
[daemons.api]
run = ["node", "server.js"]
ready_cmd = ["node", "scripts/check health.js", "--url", "http://localhost:3000"]

[daemons.postgres]
run = "postgres -D /var/lib/pgsql/data"
ready_cmd = { run = ["pg_isready", "-h", "localhost"], timeout = "30s" }
```

Since there is no shell, `$PORT` in an array argument is passed as the
literal text `$PORT`. The program still receives `PORT` in its environment;
use the string form when the port has to appear in an argument.

```toml
[daemons.postgres]
run = "postgres -D /var/lib/pgsql/data"
ready_cmd = "pg_isready -h localhost"

[daemons.redis]
run = "redis-server"
ready_cmd = "redis-cli ping"

[daemons.api]
run = "./server --port $PORT"
port = { expect = [3000], bump = 10 }
ready_cmd = "curl -f http://localhost:$PORT/health"
```

### Readiness timeouts

`ready_output`, `ready_http`, `ready_port`, and `ready_cmd` also accept object
forms with an overall polling deadline:

```toml
# Alternative checks: choose the one that represents readiness for your service.
ready_output = { pattern = "Server ready", timeout = "30s" }
ready_http = { url = "http://127.0.0.1:3000/health", timeout = "30s" }
ready_port = { port = 3000, timeout = "30s" }
ready_cmd = { run = "./check-ready.sh", timeout = "30s" }
```

With multiple checks, the first success marks the daemon ready. If every check
expires, startup fails with code `124`; any unbounded check keeps startup open.
`ready_delay` is only a fallback when no other check exists.
See [ready checks](/guides/ready-checks).

### `health_cmd`

Command to probe periodically. Exit code `0` is healthy.

```toml
[daemons.redis]
run = "redis-server --port $PORT"
port = 6379
health_cmd = { run = "redis-cli -p $PORT ping", interval = "10s", timeout = "5s", retries = 3 }
retry = 3
```

The shorthand is `health_cmd = "redis-cli ping"`. The command receives the
daemon's working directory and environment, including resolved ports.

As with [`ready_cmd`](#ready-cmd), the command can also be an array, the program
followed by its arguments, which runs directly with no shell. It works both as
the shorthand and as `run` in the object form, and templates are rendered in
each argument separately. An array with no program, or one that starts with
`"exec"`, is rejected.

```toml
[daemons.postgres]
run = "postgres -D /var/lib/pgsql/data"
health_cmd = ["pg_isready", "-h", "localhost"]

[daemons.replica]
run = "postgres -D /var/lib/pgsql/replica"
health_cmd = { run = ["pg_isready", "-h", "localhost", "-p", "5433"], interval = "10s", retries = 3 }
```

### `health_http`

HTTP endpoint to probe periodically. Accepts any `2xx` response unless `status`
lists exact accepted codes.

```toml
health_http = { url = "http://127.0.0.1:3000/health", status = [200], interval = "10s", timeout = "5s", retries = 3 }
```

The shorthand is `health_http = "http://127.0.0.1:3000/health"`.

### `health_port`

TCP port to probe on `127.0.0.1`. A successful connection is healthy.

```toml
health_port = { port = 6379, interval = "10s", timeout = "5s", retries = 3 }
```

The shorthand is `health_port = 6379`. Health checks default to a `10s` interval
and three consecutive failures. Default per-probe timeouts are `10s` for
commands and `5s` for HTTP/TCP. Probes start while the daemon is starting.
The health-check `retries` counts failed probes; daemon `retry` determines
whether to restart after termination. See [health checks](/guides/health-checks).

### `depends`

List of daemon IDs that must be started before this daemon. Dependencies can be:

- short IDs in the same namespace (e.g. `postgres`)
- fully qualified cross-namespace IDs (e.g. `global/postgres`)

Running `pitchfork start` starts the requested daemon's dependencies first.
Opening a stopped daemon's proxy URL does the same when
[proxy auto-start](/guides/port-management#auto-start) is enabled (the default).

```toml
[daemons.api]
run = "npm run server"
depends = ["postgres", "redis"]
```

An entry can also be a table that gives the dependency a local name for
[templates](/guides/configuration-templates#naming-a-dependency):

```toml
[daemons.api]
run = "npm run server"
depends = [{ id = "search-bd9126f3bbca47d/app", as = "search" }]
```

**Behavior:**

- **Readiness**: Dependencies must become ready before their dependents start
- **Transitive dependencies**: If `postgres` depends on `storage`, that will be started too
- **Parallel starting**: Dependencies at the same level start in parallel for faster startup
- **Skip running**: Already-running services are skipped (not restarted)
- **Oneshot dependencies**: A [`oneshot`](#oneshot) dependency must complete successfully before its dependents start. Startup waits for an already-running task; a completed task runs again
- **Circular detection**: Circular dependencies are detected and reported as errors
- **Strict validation**: Invalid dependency IDs fail config parsing (they are not skipped)
- **Force flag**: Using `-f` only restarts the explicitly requested daemon, not its dependencies

**Example with chained dependencies:**

```toml
[daemons.database]
run = "postgres -D /var/lib/pgsql/data"
ready_port = 5432

[daemons.cache]
run = "redis-server"
ready_port = 6379

[daemons.api]
run = "npm run server"
depends = ["database", "cache"]

[daemons.worker]
run = "npm run worker"
depends = ["database"]
```

Running `pitchfork start api worker` starts daemons in this order:
1. `database` and `cache` (in parallel, no dependencies)
2. `api` and `worker` (in parallel, after their dependencies are ready)

### `watch`

Glob patterns for files to watch. When a matched file changes, the daemon is automatically restarted.

```toml
[daemons.api]
run = "npm run dev"
watch = ["src/**/*.ts", "package.json"]
```

**Pattern syntax:**
- `*.js` - All `.js` files in the daemon's directory
- `src/**/*.ts` - All `.ts` files in `src/` and subdirectories
- `package.json` - Specific file

**Behavior:**
- Patterns are resolved relative to the config's project directory, independently of `dir`
- Only running daemons are restarted (stopped daemons ignore changes)
- Changes are debounced for 1 second by default (`supervisor.file_watch_debounce`)

See [File Watching guide](/guides/file-watching) for more details.

### `watch_mode`

Select which file watcher backend to use for this daemon. Default: `"native"`

```toml
[daemons.api]
run = "npm run dev"
watch = ["src/**/*.ts", "package.json"]
watch_mode = "auto"
```

**Allowed values:**
- `"native"` - OS-native filesystem notifications (default)
- `"poll"` - Polling-based watcher (better compatibility on some NFS/remote mounts)
- `"auto"` - Prefer native, automatically fall back to polling if native watcher setup fails

**Related settings:**
- `settings.supervisor.watch_poll_interval` controls polling scan cadence
- `settings.supervisor.watch_interval` controls how often supervisor refreshes watch config state

### `port`

Port configuration for the daemon. Accepts three forms:

```toml
# Single port (shorthand)
[daemons.api]
run = "node server.js"
port = 3000

# Multiple ports (array)
[daemons.multi]
run = "./start.sh"
port = [8080, 8443]

```

```toml
# Full form with auto-bump
[daemons.api]
run = "node server.js"
port = { expect = [3000], bump = 10 }
```

**Fields (object form):**
- `expect` - List of TCP ports the daemon is expected to bind to
- `bump` - Auto port-bump configuration: `true` = unlimited attempts, a number = max attempts, `false`/`0` = disabled (default)

**Behavior:**
- Pitchfork checks if the port is available before starting
- The first resolved port is injected as `$PORT` and `$PORT0`; additional ports use `$PORT1`, `$PORT2`, and so on. Your command must use these values, directly or through arguments
- When `bump` is enabled and the port is occupied, all ports are incremented by the same offset to maintain relative spacing
- Resolved ports are available via `pitchfork status` and in the start output

### `proxy`

Controls the daemon label in an automatic proxy hostname. With the proxy
enabled, project daemons with a `port` get a hostname by default. Use this field
to rename the label or disable the automatic hostname.

```toml
[daemons.admin]
run = "node admin.js"
port = 3001
proxy = false        # disable the automatic hostname

[daemons.web-frontend]
run = "npm run dev"
port = 5173
proxy = "web"        # https://web.<project>.<tld>
```

Accepts `true` (the default), `false`, or a string label. Automatic hostnames
require a `port`. Existing slug mappings are independent of this setting. See
[hostnames](/guides/port-management#hostnames).

### `proxy_path` {#proxy-path}

A path prefix this daemon serves on its proxy hostname, so that several daemons
can share one `proxy` label. Unset, the daemon takes every path that no other
daemon on the label does.

```toml
[daemons.frontend]
run = "npm run dev"
port = 5173
proxy = "web"            # https://web.<project>.<tld>

[daemons.api]
run = "npm run api"
port = 4000
proxy = "web"
proxy_path = "/api"      # https://web.<project>.<tld>/api
```

The value must start with `/` and is taken literally; templates are not
rendered. It cannot be combined with `proxy_tls = "passthrough"`, and a
[slug](/guides/port-management#slugs-legacy) ignores it. See
[sharing a hostname by path](/guides/port-management#proxy-path) for the matching
rules.

### `proxy_strip_prefix`

With `true`, the proxy removes `proxy_path` from a request's path before
forwarding it, and sends the removed prefix in `X-Forwarded-Prefix`: with
`proxy_path = "/api"`, a request for `/api/users` reaches the daemon as `/users`.
Defaults to `false`, which forwards the path unchanged. The proxy does not
rewrite responses, so redirects and links from the daemon must include the prefix
themselves.

### `proxy_host_header` {#proxy-host-header}

The `Host` header the proxy sends to this daemon. Defaults to `"local"`.

| Value | Behavior |
|-------|----------|
| `"local"` | `Host` is `localhost:<port>`. The requested hostname is in `X-Forwarded-Host`. |
| `"routed"` | `Host` is the hostname the proxy routed the request on, with the request's port if it has one. |

```toml
[daemons.web]
run = "bin/rails server -p 3000"
port = 3000
proxy_host_header = "routed"
```

Use `"routed"` for an app that reads only `Host`, for example to pick a tenant
from the first label or to set a cookie domain. A request to
`https://web.myapp.localhost:8443` then reaches the daemon with
`Host: web.myapp.localhost:8443`, and a [wildcard](/guides/port-management#wildcard-subdomain-matching)
or worktree subdomain keeps its own name. A dev server that checks allowed hosts
needs these names in its list. A slug's
[`public_url`](/guides/port-management#slug-public-url) takes precedence for the
slug's own hostname. The setting has no effect with `proxy_protocol = "h2c"` or
`proxy_tls = "passthrough"`.

### `proxy_protocol`

The HTTP version the proxy speaks to this daemon. Defaults to `"http1"`.

| Value | Behavior |
|-------|----------|
| `"http1"` | Requests are forwarded as HTTP/1.1. |
| `"h2c"` | Requests are forwarded as cleartext HTTP/2 with prior knowledge, which gRPC servers require. |

```toml
[daemons.api]
run = "./my-grpc-server --port 50051"
port = 50051
proxy_protocol = "h2c"
```

With `settings.proxy.https = true` the proxy terminates TLS with its own
certificate and forwards to the daemon over `h2c`, so the daemon needs no
certificate of its own. Streaming bodies and trailers pass through unchanged.
HTTP/2 has no `Upgrade`, so WebSocket upgrades do not work on an `h2c` daemon.
The setting is opt-in because plain TCP has no ALPN to detect an HTTP/2 daemon.
It has no effect with `proxy_tls = "passthrough"`.

### `proxy_tls`

How the reverse proxy handles TLS for this daemon. Defaults to `"terminate"`.

| Value | Behavior |
|-------|----------|
| `"terminate"` | The proxy presents its own certificate and forwards plain HTTP to the daemon. |
| `"passthrough"` | The proxy routes by the TLS SNI hostname and forwards the encrypted stream. The daemon handles TLS, including its certificate, mTLS, and ALPN negotiation. |

```toml
[daemons.api]
run = "./serve --port 8443 --tls-cert server.pem --tls-key server-key.pem"
port = 8443
proxy_tls = "passthrough"
```

Passthrough requires a nonzero `port`, `settings.proxy.https = true`, and the
`proxy-tls` build feature (enabled by default). The daemon must serve TLS on
the selected port with a certificate the client trusts for the hostname.

When auto-start is enabled, the proxy holds the connection while the daemon
starts, up to `settings.proxy.auto_start_timeout` (default: `"30s"`). Clients
see a delayed handshake rather than a startup page.

The proxy cannot add HTTP headers or inspect requests in passthrough mode.
The daemon sees all clients as `127.0.0.1`, including LAN clients; do not use
loopback as proof of a trusted client. See the
[TLS passthrough guide](/guides/port-management#tls-passthrough) for setup,
certificate requirements, and connection errors.

### `proxy_tls_port`

The declared daemon port that receives proxy traffic. `proxy_port` is an
alternative spelling; use one spelling per daemon. Applies to both TLS modes.

```toml
[daemons.api]
run = "./serve --http 8080 --grpc 9443"
port = [8080, 9443]
proxy_tls = "passthrough"
proxy_tls_port = 9443
```

The value must be nonzero and appear in `port`; invalid selections are
rejected when the configuration is read. Selection follows the port's position
in the list after auto-bump, so selecting 9443 above still reaches the second
port if it moves to 9444.

Without an explicit selection, passthrough uses the first declared port.
Termination uses the detected active port, falling back to the first port.
Every hostname for the daemon uses the same selection. See
[choosing a port](/guides/port-management#choosing-a-port-on-a-multi-port-daemon).

### `proxy_idle_timeout`

Idle timeout for this daemon when the proxy auto-starts it. Accepts a duration
string such as `"15m"`, or `false` to disable idle shutdown. `"0"` also disables
it; `true` is not accepted.

For a daemon started through its URL, an omitted value uses
[`proxy.idle_timeout`](/cli/configuration#proxy-idle-timeout). A dependency
without its own value inherits the requested daemon's timeout. An explicit
`false` exempts the daemon even when it is started as a dependency.

```toml
[daemons.web]
run = "npm run dev"
port = 5173
proxy_idle_timeout = "15m"

[daemons.admin]
run = "npm run admin"
port = 5174
proxy_idle_timeout = false
```

The timeout is recorded when the proxy starts the daemon. It does not make
an already-running or explicitly started daemon eligible for idle shutdown.
Live dependents, active proxy connections, and tracked shell sessions prevent
shutdown. See [idle shutdown](/guides/port-management#idle-shutdown) for the
complete lifecycle and activity rules.

### `proxy_auto_start`

Whether opening this daemon's proxy URL starts it when it is stopped.
Overrides [`proxy.auto_start`](/cli/configuration#proxy-auto-start) for this
daemon only; when omitted, the global setting applies.

```toml
[settings.proxy]
auto_start = false

[daemons.docs]
run = "npm run docs"
port = 4000
proxy_auto_start = true   # started on demand even though auto-start is off

[daemons.db-admin]
run = "./admin"
port = 4001
proxy_auto_start = false  # not started by requests to its own URL, whatever the global setting
```

The value applies to the daemon behind the hostname. Its `depends`
dependencies are started with it regardless of their own `proxy_auto_start`,
as `pitchfork start` would.

### `expected_port` (deprecated)

Use `port` instead. TCP ports the daemon is expected to bind to.

```toml
[daemons.api]
run = "node server.js"
expected_port = [3000]  # deprecated: use port = 3000
```

### `auto_bump_port` (deprecated)

Use `port.bump` instead. When `true`, pitchfork automatically finds an available port if the expected port is already in use.

```toml
[daemons.api]
run = "node server.js"
expected_port = [3000]   # deprecated
auto_bump_port = true    # deprecated: use port = { expect = [3000], bump = true }
```

### `port_bump_attempts` (deprecated)

Use `port.bump` instead. Maximum number of port increment attempts when `auto_bump_port` is enabled. Default: `10`

```toml
[daemons.api]
run = "node server.js"
expected_port = [3000]     # deprecated
auto_bump_port = true      # deprecated
port_bump_attempts = 20    # deprecated: use port = { expect = [3000], bump = 20 }
```

### `boot_start`

Start this daemon when the supervisor launches in boot mode (`supervisor run --boot`). Default: `false`. Register the supervisor with [`pitchfork boot enable`](/guides/boot-start) for login or system startup.

```toml
[daemons.postgres]
run = "postgres -D /var/lib/pgsql/data"
boot_start = true
```

### `hooks`

Lifecycle hooks that run shell commands in response to daemon events. Hooks are fire-and-forget — they run in the background and never block the daemon.

```toml
[daemons.api]
run = "npm run server"
retry = 3

[daemons.api.hooks]
on_ready = "curl -X POST https://alerts.example.com/ready"
on_fail = "./scripts/cleanup.sh"
on_retry = "echo 'retrying...'"
```

**Fields:**
- `on_ready` - Runs when the daemon becomes ready (passes readiness check)
- `on_fail` - Runs when the daemon fails and all retries are exhausted
- `on_retry` - Runs before each retry attempt
- `on_stop` - Runs when the daemon is explicitly stopped by pitchfork
- `on_exit` - Runs on terminal exit (stop, clean exit, or exhausted failure); also fires during supervisor shutdown. With retries, it waits until attempts are exhausted
- `on_output` - Fires when the daemon produces matching output. Accepts a command string (shorthand) or an inline table `{ run, filter?, regex?, debounce? }`

Hook commands receive environment variables: `PITCHFORK_DAEMON_ID` (fully-qualified `namespace/name`), `PITCHFORK_DAEMON_NAMESPACE`, `PITCHFORK_RETRY_COUNT`, `PITCHFORK_EXIT_CODE`, and (for `on_stop`/`on_exit`) `PITCHFORK_EXIT_REASON` (`"stop"`, `"exit"`, or `"fail"`). See [Lifecycle Hooks guide](/guides/lifecycle-hooks) for details.

### `cron`

Cron scheduling configuration. Accepts a cron expression string (shorthand) or an inline table (full form).

```toml
# Shorthand (retrigger defaults to "finish")
[daemons.backup]
run = "./backup.sh"
cron = "0 0 2 * * *"

```

```toml
# Full form
[daemons.backup]
run = "./backup.sh"
cron = { schedule = "0 0 2 * * *", retrigger = "always" }
```

**Fields:**
- `schedule` - Cron expression (second, minute, hour, day, month, weekday; optional year). Evaluated in local time. Use weekday names such as `MON-FRI`
- `retrigger` - Behavior when schedule fires: `"finish"` (default), `"always"`, `"success"`, `"fail"`
- `immediate` - Also fire if a scheduled time occurred within the 10 seconds before the daemon started. Default: `false`

### `mise`

Enable [mise](https://mise.jdx.dev) integration for this daemon. When `true`, the daemon's command is wrapped with `mise x --` to activate mise-managed tools and environment variables.

```toml
[daemons.api]
run = "node server.js"
mise = true
```

This is especially useful for daemons running via `pitchfork boot` (login daemon mode) where interactive shell hooks haven't set up tool paths. When not set, falls back to the global `general.mise` setting. See [mise Integration guide](/guides/mise-integration) for details.

On Windows with the default `cmd /C` shell, pitchfork starts ordinary scripts through a helper inside mise's environment. Deferred templates keep cmd visible to mise so its `quote` filter uses cmd syntax; these require mise 2026.10.10 or later. Quoted paths, shell expansion, compound commands, and exit codes retain their normal behavior.

### `memory_limit`

Maximum physical memory (RSS) for the daemon process. Accepts human-readable byte sizes. The supervisor periodically monitors the daemon's RSS and kills it if it exceeds the limit.

```toml
[daemons.worker]
run = "python worker.py"
memory_limit = "512MB"

[daemons.api]
run = "node server.js"
memory_limit = "2GiB"
```

**Supported formats:** `"50MB"`, `"512MB"`, `"1GiB"`, `"256KiB"`, etc. Both SI (MB, GB) and binary (MiB, GiB) units are accepted.

**Behavior:**
- The supervisor checks RSS at each interval tick (configured by `general.interval`, default `10s`)
- When a daemon's RSS exceeds the limit, the process group is killed via `SIGTERM` (then `SIGKILL` if unresponsive)
- The daemon is marked as `Errored`, so if `retry` is configured, it will be restarted (consuming a retry attempt)
- Works reliably with all runtimes (JVM, Node.js, Go, Python, etc.) since it measures actual physical memory, not virtual address space
- For multi-process daemons (e.g. gunicorn workers, nginx workers), RSS is aggregated across the root process and all its descendants, consistent with the process-group kill used for enforcement
- Only affects the daemon's process group, not the pitchfork supervisor itself
- Default: no limit

### `cpu_limit`

Maximum CPU usage as a percentage for the daemon process. The supervisor periodically monitors the daemon's CPU usage and kills it if it exceeds the limit.

```toml
[daemons.worker]
run = "python compute.py"
cpu_limit = 80     # 80% of one CPU core

[daemons.batch]
run = "./run-batch.sh"
cpu_limit = 200    # Up to 2 CPU cores
```

**Supported values:** Any positive number. `100` = 100% of one CPU core. Values above 100 are valid on multi-core systems (e.g. `200` allows up to 2 full cores).

**Behavior:**
- The supervisor checks CPU usage at each interval tick (configured by `general.interval`, default `10s`)
- To avoid killing daemons during transient spikes (e.g. JIT warm-up, burst responses), the process is only killed after **3 consecutive** samples exceed the limit. A single sample below the limit resets the counter. This threshold is configurable via `settings.supervisor.cpu_violation_threshold` (default: `3`).
- When the consecutive threshold is reached, the process group is killed via `SIGTERM` (then `SIGKILL` if unresponsive)
- The daemon is marked as `Errored`, so if `retry` is configured, it will be restarted (consuming a retry attempt)
- CPU usage is measured as a percentage of one core (not system-wide)
- For multi-process daemons (e.g. gunicorn workers, nginx workers), CPU usage is aggregated across the root process and all its descendants, consistent with the process-group kill used for enforcement
- Only affects the daemon's process group, not the pitchfork supervisor itself
- Default: no limit

### `resources`

Capacity to reserve from the machine-wide budget in
[`settings.supervisor.resources`](/cli/configuration) before the daemon starts.
The start waits until the reservation fits in what other daemons and
`pitchfork exec` commands have left, and holds it until the process exits.

```toml
[daemons.app-tests]
run = "bun run test:app"
oneshot = true
resources = { cpu = 10, memory = "8GB" }
```

- `cpu`: cores to reserve, a non-negative number (e.g. `4`, `0.5`)
- `memory`: bytes to reserve, in the same formats as `memory_limit`

A reservation only decides when the daemon starts. Unlike `memory_limit` and
`cpu_limit`, nothing is stopped for using more than it reserved. With no budget
set, it never waits. See [Resource reservations](/guides/resource-reservations).

### `stop_signal`

Unix signal to send for graceful shutdown. Accepts a signal name string or a `{ signal, timeout }` object. Default: `SIGTERM`

```toml
# Signal name only (shorthand)
[daemons.api]
run = "node server.js"
stop_signal = "SIGINT"

# Signal with custom timeout
[daemons.postgres]
run = "postgres -D /var/lib/postgres"
stop_signal = { signal = "SIGINT", timeout = "5s" }
```

**Allowed signals:** `SIGTERM`, `SIGINT`, `SIGQUIT`, `SIGHUP`, `SIGUSR1`, `SIGUSR2`

**Fields (object form):**
- `signal` - Signal name to send (with or without `SIG` prefix)
- `timeout` - Maximum time to wait for the process to exit before sending `SIGKILL` (humantime format, e.g. `"500ms"`, `"3s"`). Overrides the global `settings.supervisor.stop_timeout` for this daemon.

**Behavior:**
- When stopping a daemon, pitchfork sends the configured signal to the entire process group
- If the process does not exit within the timeout, `SIGKILL` is sent as a last resort
- Useful for daemons that handle `SIGINT` (Ctrl+C) for graceful termination but ignore `SIGTERM`
- On Windows, which has no signals, `SIGINT` is sent as Ctrl+C to the daemon's console. Any other signal terminates the daemon and its process tree immediately, as before. For `SIGINT`:
  - A daemon still running after the timeout is terminated with its process tree. A program that does not handle Ctrl+C, such as a script run by Git Bash, waits out the timeout and is then terminated
  - The timeout bounds only the wait for Ctrl+C to take effect. The forced termination that follows it takes extra time
  - When the daemon exits on Ctrl+C, the processes it started that are still running are terminated
  - When the supervisor runs in the foreground (`pitchfork supervisor run`) and shares its console with the daemon, no Ctrl+C is sent, because it would also reach the supervisor and its other daemons. The daemon is terminated with its process tree immediately instead
- On Windows, a daemon's process tree is its [job object](https://learn.microsoft.com/windows/win32/procthread/job-objects): every process the daemon starts joins it, even one whose parent has exited, and stopping the daemon terminates them all. The daemon is put in its job right after it starts. A process outside the job, such as one started with `CREATE_BREAKAWAY_FROM_JOB`, by an MSYS or Cygwin shell (such as Git Bash's `sh`), or by the daemon in the instant before it was put in its job, is still stopped when the daemon is terminated, through its process tree, but not once the daemon has exited on Ctrl+C. A daemon started by a pitchfork version without job objects, or one that could not be put in a job (pitchfork logs a warning when it starts), only has its tree walked, which misses processes whose parent has exited

### `pty`

Allocate a pseudo-terminal on Unix. Default: `false`.

On Windows, `pty = true` prevents daemon startup with an error. Earlier versions accepted it but captured output through ordinary pipes. Remove the setting or set it to `false` to use pipes.

```toml
[daemons.worker]
run = "./worker"
pty = true
```

Use this for commands that change buffering or color output when attached to a
terminal. It does not turn the daemon into an interactive terminal session.

### `logs`

Configure structured parsing and retention for one daemon:

```toml
[daemons.api]
run = "node server.js"

[daemons.api.logs]
log_format = "json"
time_retention = "7d"
line_retention = 10000
archive_hook = "gzip -c >> /path/to/api-archive.jsonl.gz"
```

| Field | Meaning |
| --- | --- |
| `log_format` | `text` (default), `json`, or `logfmt` |
| `time_retention` | Maximum age, such as `7d`; no age pruning by default |
| `line_retention` | Maximum entries per daemon; `0` disables count pruning |
| `archive_hook` | Command receiving JSONL on stdin before pruning; a failure preserves the batch |

These fields override `[settings.logs]` defaults. The daemon-level fields
`time_retention`, `line_retention`, and `archive_hook` are also accepted for
compatibility; values in `[daemons.<name>.logs]` take precedence over them.
See [logs](/guides/logs) for filtering and archive behavior.

## Daemon Groups

Named groups of daemons for batch operations. Use the `--group` flag with `start`, `stop`, or `restart`.

```toml
[groups.backend]
daemons = ["api", "worker"]

[groups.all]
daemons = ["postgres", "redis", "api", "worker"]
```

- `daemons` is a list of short names or fully qualified IDs (`"global/postgres"`)
- `groups` lists other groups to include, so a group can be built from smaller ones (see [Composing groups](#composing-groups))
- Malformed daemon name strings (e.g. an unparseable qualified ID) fail config parsing; references to non-existent daemons are reported when the group is used (e.g. `pitchfork start --group backend`)
- Groups merge like other config values: later definitions override earlier ones
- `pitchfork start --group backend` resolves dependencies and starts daemons in parallel as usual

### Composing groups

A group can include other groups with `groups`, so shared daemons are listed once:

```toml
[groups.core]
daemons = ["postgres", "redis"]

[groups.all]
groups = ["core"]
daemons = ["api", "worker"]
```

`pitchfork start --group all` starts `postgres`, `redis`, `api`, and `worker`. `stop`, `restart`, and `wait` accept `--group all` the same way.

- A group's members are the daemons of its included groups, in the order the groups are listed, followed by its own `daemons`. A daemon that appears more than once is kept at its first position
- Includes can be nested. A group that includes itself, directly or through other groups, is an error, as is including a group that is not defined. Both are reported when the group is used
- Included groups are looked up after configs are merged, so a group can include one defined in another config file, and a later definition of the included group replaces an earlier one
- `daemons` is optional, so a group can consist only of includes

The [web UI stack page](/guides/web-ui#run-a-stack) provides start, stop, and
restart controls for groups in a worktree's project configuration. A group
named `default` appears first and supplies the **Start stack**, **Stop stack**,
and **Restart stack** actions. Groups from user and system configs are excluded
from the stack page.

## Daemon Templates

A daemon template defines a set of daemons once and adds a copy of the set for
each instance. See [daemon templates](/guides/daemon-templates) for a full
guide.

```toml
[daemon_templates.workers]
instances = 2                 # or a list of names: ["acme", "globex"]

[daemon_templates.workers.daemons.api]
run = "./api --port $PORT"
port = { expect = [3000], bump = 10 }

[daemon_templates.workers.daemons.worker]
run = "./worker --api http://127.0.0.1:{{ daemons.api.port }}"
depends = ["api"]
```

- `instances` is a count (instances `0` to `N-1`) or a list of instance names, at most 1000
- `daemons` takes the same fields as `[daemons.<name>]`
- Instance `<i>` adds the daemon `<template>.<i>.<daemon>` for each template daemon and the group `<template>.<i>`. The group `<template>` has the daemons of every instance
- In a copy, `depends` and templates such as <code v-pre>{{ daemons.api.port }}</code> resolve another daemon of the template to its copy in the same instance
- <code v-pre>{{ instance }}</code> and <code v-pre>{{ instance_index }}</code> are the copy's instance name and position
- A later file of the same project can change `instances` and add or replace template daemons. A copy or group whose name is already defined is a config error

## TUI Themes

The TUI colors come from `settings.tui.theme`. The default, `auto`, only uses
the terminal's own palette, so it follows your terminal theme (light or dark).
Built-in alternatives are `catppuccin_latte`, `catppuccin_frappe`,
`catppuccin_macchiato` and `catppuccin_mocha`.

To tweak or create a theme, declare it under `[themes.<name>]` in any config
file and select it:

```toml
[settings.tui]
theme = "mine"

[themes.mine]
base = "catppuccin_latte"  # optional, defaults to "auto"
red = "#c00000"
selection_bg = "bright_black"
```

To pick a theme from the terminal's background instead, keep `theme = "auto"`
and set `light_theme` and/or `dark_theme`. The background is queried (OSC 11)
when the TUI starts; if the terminal does not answer, `auto` is used:

```toml
[settings.tui]
light_theme = "catppuccin_latte"
dark_theme = "catppuccin_mocha"
```

A theme only lists the roles it changes from its `base`. Colors are `#rrggbb`,
ANSI names (`red`, `bright_black`, …), `reset` (the terminal's own color) or a
0–255 palette index. Roles: `fg`, `muted`, `faint`, `red`, `orange`, `green`,
`yellow`, `cyan`, `dim_green`, and the backgrounds `bg` (whole screen, unset in `auto`), `selection_bg`, `marked_bg`,
`match_current_bg`, `match_other_bg`, `overlay_bg`, `danger_bg`.

## Complete example

Adapt commands, initialized database paths, and application endpoints to your project. The API in this example must read `PORT` from its environment.

```toml
# Database - starts on boot, no auto-stop
[daemons.postgres]
run = "postgres -D /var/lib/pgsql/data"
ready_output = "ready to accept connections"
boot_start = true
retry = 3

# Cache - starts with API
[daemons.redis]
run = "redis-server"
ready_output = "Ready to accept connections"

# API server - depends on database and cache, hot reloads on changes
[daemons.api]
run = "npm run server"
dir = "api"
depends = ["postgres", "redis"]
watch = ["api/src/**/*.ts", "api/package.json"]
ready_cmd = "curl -fsS http://127.0.0.1:$PORT/health"
auto = ["start", "stop"]
retry = 5
port = { expect = [3000], bump = true }
env = { NODE_ENV = "development" }
memory_limit = "2GiB"
cpu_limit = 200

[daemons.api.hooks]
on_ready = "curl -X POST https://alerts.example.com/ready"
on_fail = "./scripts/alert-failure.sh"

# Frontend dev server in a subdirectory
[daemons.frontend]
run = "npm run dev"
dir = "frontend"
env = { PORT = "5173" }

# Scheduled backup
[daemons.backup]
run = "./scripts/backup.sh"
cron = { schedule = "0 0 2 * * *", retrigger = "finish" }
```

## Global Config: Slug Registry

Slugs for the reverse proxy are defined **only** in the global config (`~/.config/pitchfork/config.toml`), not in per-project `pitchfork.toml` files. The global config is the single source of truth for slug→project mappings.

```toml
# ~/.config/pitchfork/config.toml

[slugs]
api = { dir = "/home/user/my-api", daemon = "server" }
frontend = { dir = "/home/user/my-app", daemon = "dev" }
# If daemon name matches slug, it can be omitted:
docs = { dir = "/home/user/docs-site" }  # defaults daemon = "docs"
```

Each slug entry maps to:
- `dir` — the project directory containing the `pitchfork.toml`
- `daemon` (optional) — the daemon name within that project. Defaults to the slug name if omitted.

Slug and namespace `dir` values use the same `~` and `~/...` expansion.

Slugs are matched case-insensitively, because host names are. Two slugs that
differ only by case (`api` and `API`) are therefore ambiguous, and the proxy
refuses to route either one rather than guess; the supervisor log names the
colliding spellings. The same applies to worktree prefixes whose branch names
sanitize to the same subdomain.

A request for a colliding worktree prefix is refused with an explanation rather
than served by the slug's main checkout, which would otherwise answer
successfully with the wrong content.

`pitchfork proxy status` still lists a colliding slug, with status `collision`
and no URL, so the misconfiguration is visible. No `/etc/hosts` entry is written
for it, and `pitchfork status`, `pitchfork list` and the daemon API omit its
proxy URL.

Use `pitchfork proxy add` to manage slugs:

```bash
pitchfork proxy add api                                    # current dir, daemon = "api"
pitchfork proxy add api --daemon server                    # current dir, daemon = "server"
pitchfork proxy add api --dir /home/user/api --daemon srv  # explicit dir and daemon
pitchfork proxy remove api                                 # remove a slug
pitchfork proxy status                                     # show all slugs and their state
```

## Namespace registry

The registry maps a namespace to a project directory. It lives in
`registry.toml` beside the user config, and `pitchfork config add`,
`pitchfork proxy add` and the web UI write it:

```toml
# ~/.config/pitchfork/registry.toml
[namespaces.my-app]
dir = "/home/user/projects/my-app"
```

`[namespaces]` entries in `config.toml`, recorded by earlier versions or written
by hand, are read for names that `registry.toml` does not have. A name in both
files means what `registry.toml` says.

The next time any registration changes, pitchfork moves the entries into
`registry.toml` and deletes the tables from `config.toml`. Comments written on
those tables are dropped. The other comments in `config.toml` are kept, except
that a command which also changes `[slugs]` (`proxy add`, `proxy remove`, or
`clean --prune` removing a slug) rewrites the whole file without comments.

If `config.toml` cannot be written, its entries stay there and pitchfork warns.
A change to one of them is recorded in `registry.toml`, which then wins. Removing
one fails until the file is writable.

A slug can reference a registered namespace instead of repeating `dir`:

```toml
# ~/.config/pitchfork/config.toml
[slugs]
api = { namespace = "my-app", daemon = "server" }
```

`pitchfork proxy add` manages slug registrations, which stay in `config.toml`. See
[namespaces](/concepts/namespaces) for daemon ID resolution and worktree isolation.

## Attached configuration

Generators can attach files outside a project through the namespace registry.
See [external configuration files](/guides/external-configs) for registration, precedence, and project-relative paths.
