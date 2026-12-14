---
description: Restart running daemons on source changes using glob patterns, debouncing, and native or polling watchers.
---
# File watching

Add `watch` patterns to restart a running daemon when its source changes.

```toml
[daemons.api]
run = "node server.js"
watch = ["server.js", "src/**/*.js", "package.json"]
ready_http = { url = "http://127.0.0.1:3000/health", timeout = "30s" }
retry = 3
```

Start it with `pitchfork start api`, edit a matching file, and inspect the restart
with `pitchfork logs api --tail`. Stopped daemons ignore changes.

While a restart is in progress the daemon's status is `restarting`, until the
new process starts. `pitchfork wait api` follows the daemon through restarts
and keeps waiting; pass `--exit-on-restart` to return when the daemon is
stopped for a restart instead.

::: tip Choose one reloader
If your command already watches files (such as `vite`, `flask run --reload`, or
`node --watch`), let it handle source reloads. Use pitchfork's watcher when the
command needs a full restart, or watch additional configuration files separately.
:::

## Choose patterns

| Pattern | Matches |
| --- | --- |
| `*.js` | JavaScript files in the config's project directory |
| `src/**/*.ts` | TypeScript files in `src` and its subdirectories |
| `package.json` | One file |
| `config/*.toml` | TOML files directly inside `config` |

Patterns are case-sensitive and relative to the config's project directory,
not the daemon's `dir`. Configs in `.config/` use that directory's parent as
the project base.

A pattern can also leave the project. A leading `~/` is the home directory of
the daemon's user, and `..` goes up a directory:

```toml
[daemons.api]
run = "api-server"
watch = ["~/.config/api/config.toml", "../shared/*.json"]
```

`..` is resolved only ahead of the first `*`, `?`, `[`, or `{` group.

```toml
[daemons.api]
run = "node server.js"
dir = "api"
watch = ["api/server.js", "api/src/**/*.js"]
```

Keep patterns narrow enough to avoid build output, log files, `node_modules`,
and `target`. A daemon that writes to its own watched files can restart repeatedly.

Only `**` needs a recursive watch, which covers every directory below the part
of the pattern before it. `src/**/*.js` watches the `src` tree, while `**/*.js`
watches the whole project, including `.git` and `node_modules`. Other patterns
watch only the directories they can match, so `package.json` watches the project
directory alone.

## Native notifications or polling

```toml
[daemons.api]
run = "node server.js"
watch = ["src/**/*.js"]
watch_mode = "auto"
```

| Mode | Behavior |
| --- | --- |
| `native` | Use operating-system notifications (default) |
| `poll` | Scan files periodically; useful on network or remote mounts |
| `auto` | Try native notifications and fall back to polling if setup fails |

## Tune restart timing

Changes are debounced for one second by default. A batch of saves produces one
restart after the changes settle.

```toml
[settings.supervisor]
file_watch_debounce = "1s"
watch_poll_interval = "500ms"
watch_interval = "10s"
```

`watch_poll_interval` controls file scans in polling mode. `watch_interval`
controls refreshes of watched daemon configuration; it is not the debounce.
Restart the supervisor after changing its settings.

## If a file change does nothing

1. Check that the daemon is running with `pitchfork status api`.
2. Check the path relative to the config's project directory, especially with `dir`.
3. On a remote mount, try `watch_mode = "poll"` and restart the daemon.
4. Inspect [supervisor logs](/troubleshooting#enable-debug-logging) for watch registration errors.
   A directory that cannot be watched, for example after hitting the Linux
   `fs.inotify.max_user_watches` limit, is logged once and retried with a
   growing delay of up to 5 minutes, so raising the limit takes effect without
   restarting the daemon.

Combine watching with [ready checks](/guides/ready-checks) to verify each restart,
and [retries](/guides/auto-restart) to recover from a failed attempt.
