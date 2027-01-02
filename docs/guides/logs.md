---
description: Follow daemon logs, filter messages and structured fields, and configure retention and archives.
---
# Log Management

View, filter, and manage daemon logs. Pitchfork stores all daemon logs in a SQLite database (`~/.local/state/pitchfork/logs/logs.db`) with full timestamp indexing, making filtering by time fast and reliable.

## View Logs

View logs for a daemon:

```bash
pitchfork logs api
```

In interactive terminals, logs automatically use a pager (like `less`) when output exceeds the terminal height. The pager starts at the end of the logs for easy viewing of recent entries.

## Tail Logs

Follow logs in real-time:

```bash
pitchfork logs api --tail
# or use --follow, -t, -f
```

Press `Ctrl+C` to stop following.

## Multiple Daemons

View logs from multiple daemons at once:

```bash
pitchfork logs api worker database
```

Logs are interleaved with timestamps to show the correct order.

## Search message text

```sh
pitchfork logs api --grep timeout
pitchfork logs api --grep timeout --grep refused
pitchfork logs api --regex 'HTTP [45][0-9]{2}'
```

`--grep` is case-insensitive unless you add `--case-sensitive`. Repeated `--grep`
values match with OR. Use `--regex` for a regular expression.

## Filter by Line Count

Limit the number of lines shown:

```bash
# Last 50 lines
pitchfork logs api -n 50

# Last 10 lines
pitchfork logs api -n 10
```

When combined with time filters, `-n` limits the output from the filtered results.

## Filter by Time

Show logs from a specific time range using `--since` (or `-s`) and `--until` (or `-u`):

### Relative Time

```bash
# Logs from last 5 minutes
pitchfork logs api --since 5min

# Logs from last 2 hours
pitchfork logs api --since 2h

# Logs from last day
pitchfork logs api --since 1d
```

### Time Only (Today's Date)

```bash
# Logs since 10:30 AM today
pitchfork logs api --since 10:30

# Logs since 14:30:00 today
pitchfork logs api --since 14:30:00
```

### Full Datetime

```bash
# Logs since a specific datetime
pitchfork logs api --since "2024-01-15 09:00:00"

# Logs until a specific datetime
pitchfork logs api --until "2024-01-15 17:00:00"

# Logs within a time range
pitchfork logs api --since "2024-01-15 09:00" --until "2024-01-15 12:00"
```

### Combining with Line Limit

```bash
# Last 20 lines from the past hour
pitchfork logs api --since 1h -n 20
```

## Structured Log Parsing

Pitchfork can parse structured logs when configured produced by your daemons. When a log line is written in JSON or logfmt format, pitchfork extracts fields such as `level`, `msg`, and `logger` and stores them alongside the original message. This makes it possible to filter by log level, query individual fields, and pipe output through jq expressions.

<div class="structured-logs-screenshot">
  <img loading="lazy" decoding="async" src="/img/structured-logs.png" alt="Structured log output with level badges, logger names, and highlighted fields" />
</div>

<style scoped>
.structured-logs-screenshot {
  margin: 1.5rem 0;
  text-align: center;
}
.structured-logs-screenshot img {
  height: auto;
  width: 100%;
  max-width: 880px;
  min-width: 0;
  display: block;
  margin: 0 auto;
  border-radius: 8px;
  border: 1px solid var(--vp-c-divider);
}
</style>

### Configure Log Format

Log parsing can be configured per daemon or applied globally as a default.

Per-daemon configuration:

```toml
[daemons.api]
run = "node server.js"

[daemons.api.logs]
log_format = "json"  # json | logfmt | text
```

Global default in `[settings.logs]`:

```toml
[settings.logs]
log_format = "json"  # json | logfmt | text (default: text)
```

| Format | Description |
|---|---|
| `json` | Parse as single-line JSON (NDJSON) |
| `logfmt` | Parse as `key=value` space-delimited pairs |
| `text` | No parsing, store as plain text (default) |

### Filter by Level

```bash
pitchfork logs api --level error
pitchfork logs api --level warn
```

`--level warn` includes both warnings and errors; the flag selects a minimum severity. Level values are normalized automatically. For example, `fatal`, `critical`, `panic`, and `err` all match `error`, while `warning` matches `warn`.

### Filter by Field

```bash
pitchfork logs api --field request_id=abc123
pitchfork logs api --field status=500 --field method=GET
```

Multiple `--field` flags must all match. Field names refer to the structured data in the original log line.

### jq Filtering

```bash
pitchfork logs api --jq '.level == "error" and .fields.status >= 500'
pitchfork logs api --jq '.fields.request_id | startswith("req_00")'
```

Each log entry is serialized into a JSON object with `timestamp`, `daemon_id`, `message`, `level`, `msg`, `logger`, and `fields`. The jq expression is evaluated against each object; entries that return a truthy value are kept.

Pitchfork ships with [jaq](https://github.com/01mf02/jaq), a pure-Rust jq implementation, so no external jq binary is required.

### JSON Output

```bash
pitchfork logs api --json
```

This outputs a JSON array with structured fields:

```json
[
  {
    "timestamp": "2025-07-08 12:00:00",
    "daemon_id": "global/api",
    "message": "{\"level\":\"info\",\"msg\":\"started\"}",
    "level": "info",
    "msg": "started",
    "logger": "main",
    "fields": { "port": 8080 }
  }
]
```

The `level`, `msg`, `logger`, and `fields` fields are only present when the log line was successfully parsed.

### Composing Filters

`--level`, `--field`, `--grep`, and `--regex` are applied at the SQL layer to narrow the candidate set first. `--jq` then filters the remaining entries in the application layer:

```bash
# SQL layer filters level=error, then jq filters status>=500
pitchfork logs api --level error --jq '.fields.status >= 500'

# --grep and --field can be combined
pitchfork logs api --grep "timeout" --field service=api
```

## Raw Output

Output raw log lines without color or formatting:

```bash
pitchfork logs api --raw
```

Useful for:
- Piping to other tools: `pitchfork logs api --raw | grep ERROR`
- Saving to files: `pitchfork logs api --raw > api.log`
- Processing with scripts

## Disable Pager

Disable the automatic pager in interactive terminals:

```bash
pitchfork logs api --no-pager
```

This forces direct output to stdout, even when output would normally trigger the pager.

## Clear Logs

Delete all logs for a daemon:

```bash
pitchfork logs api --clear
```

This deletes what is in the log when the deletion begins. Lines that a running daemon writes after that are kept.

Clearing and [log rotation](#log-rotation) delete large logs in batches, so they don't need free disk space of about the size of the log, and daemons can keep logging. If another process reads the log store for a long time, such as a query over a large log, they stop early rather than fill the disk. Run the command again to delete the rest. This also deletes lines written since the first attempt. Log rotation continues with its next pass.

There is one exception. To shrink a log store that was created by an old version of pitchfork, log rotation rewrites it once. This needs free disk space for the logs that are kept, and daemons have to wait with logging until it is done.

## Log Rotation

Pitchfork supports automatic log rotation via `time_retention` and `line_retention` settings. Old entries are pruned periodically by the supervisor so the database does not grow unbounded.

### Automatic Rotation

Configure in any `pitchfork.toml` under `[settings.logs]`:

```toml
[settings.logs]
# Keep only the last 7 days of logs
time_retention = "7d"

# Or keep only the most recent 10,000 entries
line_retention = 10000

# You can also combine both (entries older than 7d OR exceeding 10,000 lines are pruned)
# time_retention = "7d"
# line_retention = 10000
```

Supported formats:
- **Time-based (`time_retention`):** `"7d"`, `"30d"`, `"1h"` — delete entries older than this duration
- **Count-based (`line_retention`):** `10000`, `5000` — keep only the most recent N entries per daemon
- **Unset (default):** no automatic pruning

The supervisor evaluates retention during its interval watcher cycle, no more than once per hour.

### Limit the size of the log store

Retention doesn't look at size, and a daemon that prints without a pause can fill the disk within an hour. To prevent this, limit the log store, which has the logs of all daemons. Put the setting into the user config, `~/.config/pitchfork/config.toml`, and restart the supervisor with `pitchfork supervisor start --force`:

```toml
[settings.logs]
max_size = "1GB"
```

There is no limit by default. Sizes need a unit, and the smallest limit is `"1MB"`. An invalid size is reported and means no limit.

The supervisor checks the size at every [`general.interval`](/cli/configuration#general-interval), 10 seconds by default. Above the limit, it deletes entries until the store is about 10% below it:

- **The largest logs are cut first.** They are cut down to a common size, oldest entries first. Smaller logs aren't touched, so a noisy daemon doesn't push out the logs of the others. Sizes are estimates, based on the number of entries and a sample of them.
- **Space goes back to the filesystem** as far as the file is larger than the limit. Free space below the limit stays in the file for new entries. Giving back several gigabytes can take minutes. New entries use the free space meanwhile. To shrink a store created by an old version of pitchfork, the supervisor [rewrites it once](#clear-logs).

::: warning This is not a hard limit
A daemon can write more than the limit allows between two checks. For example, one that logs 40 MB per second can add 400 MB in 10 seconds. SQLite's write-ahead log, `logs.db-wal`, comes on top. It usually takes a few MB, but can get as large as what was written since the last check when several daemons log heavily. Leave enough disk space free for both, or set a shorter `general.interval`.
:::

An [archive hook](#archive-before-pruning) also gets the entries that this limit deletes.

## Migrate Legacy Logs

If you were using pitchfork before the SQLite log store was introduced, legacy text log files may still exist under the logs directory. They are automatically imported into the SQLite database on the first access to the log store, so no manual action is required.

## Supervisor Logs

View pitchfork's own logs:

```bash
pitchfork logs pitchfork
```

## TUI and Web UI

You can also view logs in real-time through the [TUI](/guides/tui) (`pitchfork tui`) or [Web UI](/guides/web-ui) (if enabled).

## Log Storage Location

Logs are stored in a single SQLite database at `~/.local/state/pitchfork/logs/logs.db`. Entries are keyed by the daemon's qualified ID (`namespace/name`). See [File Locations](/reference/file-locations#logs) for details on the state directory resolution.

## Archive before pruning

Send entries to an archive command before retention deletes them:

```toml
[settings.logs.archive_hook]
command = "gzip -c >> /path/to/archive.jsonl.gz"
batch_size = 1000
```

The command receives JSON Lines on stdin. If it fails, pruning is skipped for
that batch. Create the destination directory and make sure the supervisor can
write to it. See the [archive settings](/cli/configuration#logs-archive-hook-command).

`PITCHFORK_ARCHIVE_REASON` tells the command why the entries are deleted: `age`,
`count`, or `size` for [`max_size`](#limit-the-size-of-the-log-store).

The supervisor runs the command that the config of the daemon's project has at that
time. This doesn't need [`pitchfork trust`](/guides/shell-hook#trust), which only
covers starting daemons when you enter a directory.

::: warning A broken hook disables `max_size`
Entries that couldn't be archived are never deleted. If the command fails or
hangs, or is slower than the daemons log, the store grows past `max_size` and can
fill the disk. The supervisor then logs a warning at most every 10 minutes and
tries again at every interval.

If a command fails, the logs of other daemons are still pruned. If it hangs, all
pruning stops, including retention, because pitchfork doesn't stop the command.
Stop its process yourself, and the next check tries again.
:::

For one daemon, use `[daemons.api.logs]` with `time_retention`, `line_retention`,
and `archive_hook` fields. These override global defaults.

If the config of a daemon's project can't be read, for example because of a syntax
error, its limits and its archive hook are unknown. Retention then keeps its logs
and tries again at the next pass. It logs a warning if global retention is set.
