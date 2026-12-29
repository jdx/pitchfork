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
- Reservations are local to one supervisor, so one user on one machine, unless
  the machine has [a budget shared by all accounts](#share-one-budget-between-accounts).
  They don't isolate processes and aren't enforced.
- Don't run `pitchfork exec` inside a command or daemon that holds a
  reservation. The inner one can wait for capacity the outer one won't free
  until it ends.

## Share one budget between accounts

On a build machine used by several people, CI and other programs, each account
has a supervisor and a budget of its own. Two accounts can then both start work
that together is too much. A shared budget covers the whole machine:

```sh
sudo pitchfork budget enable --cpu 48 --memory 200GB
```

This installs a small service that keeps the reservations of every account. From
then on, `pitchfork exec` and daemons with `resources`, in any account with a
pitchfork version that knows of it, reserve from their own account's budget first,
if it has one, and then from the machine's:

```text
pitchfork: waiting for 8 cores of this machine's shared budget (1 reservation ahead)
pitchfork: reserved 8 cores, starting
```

`pitchfork resources` shows both. Other accounts' reservations appear with the
account and the amounts only, because a command line can contain secrets. Root
sees everything.

```text
Machine budget, shared by all accounts: 48 cpu, 200.0 GB memory
In use: 40 cpu, 96.0 GB memory
Measured, reserved or not: 31.4 cpu, 88.2 GB memory
One account may hold: 36 cpu, 150.0 GB memory
Holding:
  alice: cargo build (pid 4242)  32 cpu, 64.0 GB memory  04:10
  ci                             8 cpu, 32.0 GB memory   01:02
```

Work that reserves nothing isn't counted, so choose a budget below what the
machine has. Compare "In use" with "Measured" to see how much that is.

### How accounts share it

- Accounts take turns, and each account's requests keep their order. A request
  whose turn it is and that doesn't fit holds back those behind it.
- One account can hold at most 75% of each resource. A larger request is reduced
  to that, and `exec` says so. An account that is at its limit doesn't hold
  back others.
- An account can have 64 requests waiting. More commands wait until there is
  room for theirs.
- An account can't release or take over another's reservations, or reserve in
  the name of another account's process.

Change the limit with `--account-share`, or for single accounts in
`/etc/pitchfork/budget.toml`:

```toml
cpu = 48.0
memory = "200GB"
account_share = 60    # percent of each resource

[accounts.ci]
share = 90
```

Run `sudo pitchfork budget enable` after editing the file. It takes the settings
you leave out from there, and reservations are kept. To let only some accounts
take part, use `--group <name>`. Commands of other accounts then run with their own
budget only.

### When things stop

- A reservation belongs to the command or daemon it was made for and ends with
  it, even if `exec` or the supervisor is killed first.
- If the service stops, systemd or launchd starts it again and it still knows who
  holds what. Waiting commands keep their place.
- If it stays away, commands wait five seconds for it, say so, and run with their
  own account's budget only.

### Use it from your own program

A program that starts heavy work itself, such as a build tool or a CI runner, can
reserve a share without `pitchfork exec`. In Rust, add the
[`pitchfork-client`](https://docs.rs/pitchfork-client) library:

```rust
use pitchfork_client::{Amount, Client, Request, State};
use std::time::Duration;

let client = Client::connect()?;
let request = Request::new("nightly build", Amount::new(8.0, 16 << 30));
let mut lease = client.reserve(&request)?;
while let State::Waiting(waiting) = lease.wait(Duration::from_secs(60))? {
    println!("{} ahead", waiting.ahead);
}
// Work, then give the share back.
lease.release()?;
```

It needs no async runtime, prints nothing and never starts pitchfork. On a machine
without a shared budget, `connect` returns `Error::NotRunning`, so that the program can
go its own way. A share ends when it is released or when the process that holds it
ends, and a program and pitchfork can be updated in any order.

The library uses the shared budget only, not the one of an account's own supervisor.
For other languages, see the [protocol](/reference/budget-protocol).

### Install, update and remove

`budget enable` needs root, and either systemd on Linux or macOS. It creates the
account `_pitchfork`, which the service runs as and which can do nothing else, and
installs a copy of pitchfork that only root can replace. Run
`sudo pitchfork budget enable` again after upgrading pitchfork to update that copy.
Different versions work together in the meantime.

`sudo pitchfork budget disable` removes the service and its settings.

Windows isn't supported yet, nor are containers with process IDs of their own.
