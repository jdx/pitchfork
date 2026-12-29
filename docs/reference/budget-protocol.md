---
description: "How programs talk to the service that shares one CPU and memory budget between the accounts of a machine."
---

# Shared budget protocol

Programs can reserve CPU and memory from the
[budget that a machine's accounts share](/guides/resource-reservations#share-one-budget-between-accounts).
From Rust, use the [`pitchfork-client`](https://docs.rs/pitchfork-client) library.
This page is for programs that speak to the service themselves.

The protocol is stable. See [Compatibility](#compatibility) for what can change.
Pitchfork's other socket, between its commands and the supervisor, is internal and
changes without notice.

## Connect

The service listens on a Unix socket:

| Platform | Socket |
| --- | --- |
| Linux | `/run/pitchfork/budget.sock` |
| macOS | `/var/run/pitchfork/budget.sock` |

If nothing listens there, the machine has no shared budget or its service is
stopped. If connecting is not permitted, the budget is limited to a group that the
account is not in.

Each message is one line of JSON, 64 KiB at most from a client. A request has an
`id` of your choice and an `op`. It gets one reply with the same `id`, which has
either `ok` or `error`:

```json
{"id": 1, "op": "hello", "protocol": 1, "pid": 4242}
```

```json
{"id": 1, "ok": {"protocol": 1, "version": "2.42.0", "features": ["reserve", "claim", "release", "snapshot"]}}
```

```json
{"id": 2, "error": {"code": "lease_lost", "message": "there is no such reservation any more"}}
```

An error about the connection as a whole has `null` as its `id`, and the service
then hangs up. It also hangs up on a line that is not a request.

## Requests

### `hello`

Has to come first. `protocol` is `1`, and `pid` is the process ID of the client
itself. The reply has the version of pitchfork and, in `features`, the operations it
supports. Check there before you use one.

`scope` in the reply says whose budget it is. If it is missing, or `"machine"`, it is
the one that all accounts share.

It can be sent again at any time to find out whether the service still answers.

### `reserve`

Asks for a share. The service has written it down when it replies.

| Field | |
| --- | --- |
| `lease` | An ID for the lease: 32 random digits, `0` to `9` and `a` to `f`. Chosen by the service if missing. |
| `label` | What it is for. Shown to the same account and root only. The first 256 bytes are kept. |
| `cpu` | Cores, such as `2` or `0.5`. |
| `memory` | Bytes. This or `cpu` has to be more than 0. |
| `pid` | The process that holds the lease. It has to run, and belong to the account. |
| `start` | When that process started, so that another one with a reused ID isn't taken for it. Optional. In clock ticks since boot on Linux, as in field 22 of `/proc/<pid>/stat`, and in microseconds since the Unix epoch on macOS. |

```json
{"id": 2, "op": "reserve", "lease": "5936328018ce4b209a9ec1e6a2090a94", "label": "nightly build", "cpu": 8, "memory": 16000000000, "pid": 4242}
```

The reply is where the lease stands:

```json
{"id": 2, "ok": {"lease": "5936328018ce4b209a9ec1e6a2090a94", "state": "waiting", "cpu": 8.0, "memory": 16000000000, "ahead": 1, "reason": "turn"}}
```

| Field | |
| --- | --- |
| `state` | `granted`, `waiting`, or `gone` if it was released or its holder ended. |
| `cpu`, `memory` | What it holds or will hold. Less than was asked for if that is more than the budget, or than one account may hold. |
| `ahead` | How many are ahead of it, while it waits. |
| `reason` | `turn`: others are ahead. `capacity`: it is next and doesn't fit. `account_limit`: its account holds as much as it may. |

Choose the `lease` ID yourself. If the connection is lost before the reply, send the
same request again: it finds the first one instead of reserving twice.

### `claim`

Follows an existing lease on this connection, for example after the service was
restarted, and replies like `reserve`. With `pid`, and optionally `start`, it also
passes the lease to another process.

```json
{"id": 3, "op": "claim", "lease": "5936328018ce4b209a9ec1e6a2090a94"}
```

### `release`

Ends a lease, waiting or granted. `released` says whether there was one. Releasing one
that is gone is no error.

```json
{"id": 4, "op": "release", "lease": "5936328018ce4b209a9ec1e6a2090a94"}
```

```json
{"id": 4, "ok": {"released": true}}
```

### `snapshot`

The budget and who uses it. `cpu` or `memory` is missing from `budget` and
`account_limit` if it isn't limited. `measured` is what the whole machine uses,
reserved or not. Entries of other accounts have no `lease`, `label` or `pid`. Times are
in seconds since the Unix epoch.

```json
{
  "id": 5,
  "ok": {
    "budget": {"cpu": 48.0, "memory": 200000000000},
    "account_limit": {"cpu": 36.0, "memory": 150000000000},
    "used": {"cpu": 8.0, "memory": 32000000000},
    "measured": {"cpu": 7.4, "memory": 28500000000},
    "granted": [
      {"account": "ci", "cpu": 8.0, "memory": 32000000000, "since": 1798513331, "granted_at": 1798513331}
    ],
    "waiting": []
  }
}
```

## News while waiting

The connection that reserved or claimed a waiting lease gets a message without an `id`
whenever something about it changes. It has the fields of a reply to `reserve`:

```json
{"event": "lease", "lease": "5936328018ce4b209a9ec1e6a2090a94", "state": "granted", "cpu": 8.0, "memory": 16000000000}
```

News from before a reply arrives before it, except that a reply to `hello` can overtake it.

A granted lease needs no connection. A waiting one does: it isn't granted while nobody
is connected for it, and it leaves the line after 30 seconds. Connect again and `claim`
it within that time to keep its place.

## How a lease ends

- It is released.
- The process that holds it ends, for whatever reason.

It doesn't end when a connection closes or the service restarts.

## Errors

| Code | |
| --- | --- |
| `invalid_request` | A field is missing or makes no sense. |
| `unsupported` | The service doesn't know this operation, or the client has process IDs of its own, as in a container. |
| `incompatible` | The service doesn't speak this version of the protocol. |
| `lease_lost` | There is no such lease. |
| `invalid_holder` | The process doesn't run, or belongs to another account. |
| `too_many` | The account has 64 requests waiting, 1024 leases or 256 connections. |

`message` is for people and can change.

An account that makes more than 200 requests in a second gets its answers more slowly.

## Compatibility

Programs and pitchfork are updated at different times, so both sides have to put up with
what they don't know. Without a new protocol version, pitchfork can add:

- fields to requests, replies and events
- operations, listed in `features`
- values of `event`, `state`, `reason`, `scope` and `code`

So ignore fields and events that you don't know. Take an unknown `state` for one that
isn't granted. What is on this page keeps working. A change that breaks it would raise
`protocol`, and a service that no longer speaks yours answers `incompatible`.
