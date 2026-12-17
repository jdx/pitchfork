---
description: Share CPU and memory between test suites, builds, and daemons across projects and worktrees by reserving capacity before work starts.
---
# Resource reservations

When several projects or worktrees run heavy work on one machine at the same
time, they slow each other down. Test suites that pass on their own start to
time out. Checking the system load before starting doesn't help much. It
reserves nothing, so two callers can both see spare capacity and then start at
once.

Resource reservations coordinate that work through the supervisor. You set a
machine-wide budget of CPU cores and memory. Daemons, and commands you run with
`pitchfork exec`, say how much of it they need. Each waits until its share is
free, runs, and gives the share back when it exits.

A reservation only decides **when** work starts. Nothing measures or limits
what the work then uses. Use [`cpu_limit`](/reference/configuration#cpu-limit)
and [`memory_limit`](/reference/configuration#memory-limit) for that.

## Set a budget

Put the budget in your user config, `~/.config/pitchfork/config.toml`. All your
projects share one supervisor, so they share one budget:

```toml
[settings.supervisor.resources]
cpu = 14         # cores
memory = "48GB"
```

Or with `pitchfork settings`:

```sh
pitchfork settings set supervisor.resources.cpu 14 --global
pitchfork settings set supervisor.resources.memory 48GB --global
```

Leaving a resource unset (the default) leaves it unbudgeted: any amount of it
fits. With neither set, nothing ever waits. `pitchfork settings set` applies a
change to the running supervisor at once. After editing the file by hand,
restart the supervisor with `pitchfork supervisor start --force`.

## Reserve capacity for a daemon or task

```toml
[daemons.app-tests]
run = "bun run test:app"
oneshot = true
resources = { cpu = 10, memory = "8GB" }
```

`pitchfork start app-tests` waits until 10 cores and 8 GB are free, then starts
the task. The reservation is held until the process exits, and each retry or
restart makes a new one. While a daemon waits, the supervisor log says what it
is waiting for. `pitchfork stop` (including `--all`), `pitchfork disable` and
`pitchfork start --force` call off a start that is still waiting.

Scheduled (`cron`) daemons with `resources` wait in the background, so one
waiting for capacity doesn't hold up other jobs. If a schedule fires again
while its earlier start is still waiting, no second start is queued.
`boot_start` daemons start one after another in dependency order, so one
waiting for capacity holds up those after it.

If the supervisor stops and daemons it started keep running, the next
supervisor restores their reservations at startup, before it admits anything
new, and holds each one until that process exits. A start of such a daemon
reports it as already running, as usual. If the supervisor was stopping it
when it went away, a start fails and names the process until the new
supervisor has adopted or stopped it (within seconds of starting), rather
than running a second copy beside it.

The time a `oneshot` task spends waiting counts toward
`supervisor.oneshot_timeout`.

## Reserve capacity for a foreground command

`pitchfork exec` fits into scripts, `package.json` and `mise` tasks without
moving the command into pitchfork:

```sh
pitchfork exec --cpu 8 -- bun run test
pitchfork exec --cpu 4 --memory 8GB -- cargo build
pitchfork exec --name octalog-next/wt2/app-tests --cpu 8 -- bun run test:app
```

`--name` is the label shown by `pitchfork resources` and the TUI resources view. Without it, those views use the command line.

If you restart the supervisor after upgrading, wait until any running `pitchfork exec` commands have finished. A replacement supervisor restores daemon reservations, and it does not take over a foreground `exec` reservation that is still running in its terminal.

The command runs in your terminal once its reservation is granted. It keeps its
own output, input and exit status. Until then, `exec` prints where it stands:

```text
pitchfork: waiting for 8 cores (1 reservation ahead)
pitchfork: reserved 8 cores, starting
```

Pass `--quiet` to hide those lines. Ctrl+C while waiting withdraws the
reservation. Once the command is running, `SIGTERM` and `SIGHUP` sent to `exec`
are passed on to it, and Ctrl+C reaches it directly from the terminal. `SIGINT`
and `SIGQUIT` are passed on only when `exec` isn't in its terminal's
foreground (no terminal, or a background job), since otherwise the command has already
received them from the terminal. The
reservation is released when the command exits. If `exec` itself is killed,
the supervisor releases it on its next check (`general.interval`, 10 seconds by
default).

## Who is waiting for what

```sh
pitchfork resources
```

```text
Budget: 14 cpu, 48.0 GB memory
In use: 10 cpu, 8.0 GB memory
CPU 10/14  Memory 8.0 GB/48.0 GB
Free: 4 cpu, 40.0 GB memory

Holding:
  app/app-tests                    10 cpu, 8.0 GB memory  01:23:45
Waiting:
  1. exec bun run test (pid 4242)  8 cpu                  01:12
Queue: #1 needs 8 cpu, 4 available.
```

Times are how long each reservation has been held or waiting. `--json` prints the snapshot as JSON.

For a live view in a short terminal pane:

```sh
pitchfork tui --compact --resources
```

Press `b` from the dashboard to open the same view.

## How reservations are admitted

- Reservations are granted in the order they were made. One that doesn't fit
  holds back those behind it, even ones small enough to fit now. A large test
  suite is never starved by a stream of small builds, at the cost of some
  capacity sitting idle while it waits.
- A reservation larger than the whole budget is cut down to the budget, so it
  runs alone rather than never.
- A reservation that asks for nothing (no `cpu` or `memory`) never waits.
- Reservations are local to one supervisor, so one user on one machine. They
  don't isolate processes and aren't enforced.
