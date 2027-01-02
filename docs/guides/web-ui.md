---
description: Enable the browser dashboard and configure its address, path prefix, and API access.
---
# Web UI

Use the web dashboard to inspect daemon status, start and stop services, and follow logs from your browser. It connects to the same supervisor as the CLI and TUI.

<div class="webui-screenshots">
  <img loading="lazy" decoding="async" src="/img/webui-pc.png" alt="Web UI dashboard on desktop" />
  <img loading="lazy" decoding="async" src="/img/webui-phone.png" alt="Web UI on mobile" />
</div>

<style scoped>
/* Side-by-side screenshots at equal visual height.
   flex-grow ratios match each image's aspect ratio, so when both
   scale to `height: auto` they render at exactly the same height
   while always filling the content width. */
.webui-screenshots {
  display: flex;
  gap: 1rem;
  align-items: center;
  justify-content: center;
  margin: 1.5rem 0;
}
.webui-screenshots img {
  height: auto;
  min-width: 0;
  display: block;
  border-radius: 8px;
  border: 1px solid var(--vp-c-divider);
}
.webui-screenshots img:first-child {
  flex: 1.1297 1 0%;
}
.webui-screenshots img:last-child {
  flex: 0.5184 1 0%;
}
@media (max-width: 480px) {
  .webui-screenshots {
    flex-direction: column;
  }
  .webui-screenshots img:first-child,
  .webui-screenshots img:last-child {
    flex: none;
    width: 100%;
  }
}
</style>

## Enable the Web UI

The web UI is disabled by default. There are several ways to enable it:

### One-time via CLI or environment variable

```bash
# Via CLI flag (foreground)
pitchfork supervisor run --web-port 3120

# Via environment variable (works with both run and start)
PITCHFORK_WEB_PORT=3120 pitchfork supervisor start --force
```

### Persistent via settings

The web UI is owned by the supervisor process, so its settings are read once at
supervisor startup and do not hot-reload. Changing `[settings.web]` in any
config file requires restarting the supervisor with
`pitchfork supervisor start --force` for the change to take effect.

Add this to `~/.config/pitchfork/config.toml` for a consistent user-wide setup:

```toml
[settings.web]
auto_start = true    # Start web UI automatically with supervisor
bind_port = 3120     # Default port (default: 3120)
bind_address = "127.0.0.1"  # Default: localhost only
```

Or via environment variables:

```bash
export PITCHFORK_WEB_AUTO_START=true
export PITCHFORK_WEB_BIND_PORT=3120
```

Then restart the supervisor:

```bash
pitchfork supervisor start --force
```

Open http://127.0.0.1:3120 in your browser.

If the specified port is in use, pitchfork tries up to 10 consecutive ports, including the requested port, (configurable via `web.port_attempts`).

### Path prefix

You can serve the web UI under a sub-path, useful when running behind a reverse proxy:

```bash
pitchfork supervisor run --web-port 3120 --web-path ps
# Web UI available at http://127.0.0.1:3120/ps/
```

Or via settings:

```toml
[settings.web]
auto_start = true
base_path = "ps"
```

### Hostnames

While it listens on a loopback address, the web UI and API answer to
`localhost`, names under `.localhost`, IP addresses, and
`pitchfork.<tld>` through pitchfork's own [reverse proxy](/guides/port-management).
Any other name gets a `403` response. If another reverse proxy passes the original
`Host` header through, list its hostname:

```toml
[settings.web]
allowed_hosts = "pitchfork.example.com"   # separate several with commas
```

If a proxy on plain HTTP replaces `Host`, or drops the port from it, without setting
`X-Forwarded-Host`, write the entry as the browser shows it, with any port:
`pitchfork.example.com:8080`. Such a proxy in front of a web UI that serves
[HTTPS](#https) has to set `X-Forwarded-Host` instead.

If the proxy replaces `Host` with a name that is not local, such as a container name,
list that name as well and have the proxy set `X-Forwarded-Host`. List only addresses that serve this web UI, since pages there may
make changes through it.

Requests that carry a valid `X-Pitchfork-Token` are accepted under any name. On a
non-loopback address, every name is accepted unless `allowed_hosts` is set.

Pages from other origins cannot start, stop, or change anything through the API,
unless they send a valid token.

### HTTPS

The web UI serves plain HTTP by default. To serve it over HTTPS, point
`web.tls_cert` and `web.tls_key` at a PEM certificate and its private key:

```toml
[settings.web]
auto_start = true
bind_address = "0.0.0.0"
tls_cert = "/etc/pitchfork/web.crt"   # may include the chain, leaf first
tls_key = "/etc/pitchfork/web.key"    # PKCS#8, PKCS#1 or SEC1
```

Or via environment variables `PITCHFORK_WEB_TLS_CERT` and `PITCHFORK_WEB_TLS_KEY`.

With both set, the listener speaks HTTPS (HTTP/2 and HTTP/1.1 are negotiated via
ALPN), and `pitchfork supervisor status` reports an `https://` URL. Setting only
one of the pair, or a key that does not belong to the certificate, is reported
when the supervisor starts and the web UI does not come up. The certificate must
cover the hostname you open in the browser, and the browser must trust its
issuer. Plain HTTP requests on the HTTPS port are rejected at the TLS handshake,
not redirected. When the [reverse proxy](/guides/port-management) is enabled,
requests for `pitchfork.<tld>` redirect to the HTTPS URL instead of being
forwarded, because the proxy only speaks plain HTTP to its backends.

The standalone API server (`[settings.api]`) is not affected by these settings
and still serves plain HTTP.

## Standalone API Server

By default, the REST API is bundled with the web UI on the same port. You can run the API on a dedicated port separate from the web UI:

```toml
[settings.api]
auto_start = true
bind_port = 8080          # Dedicated API port
bind_address = "127.0.0.1"
port_attempts = 10
```

When `api.auto_start = true` and a valid `api.bind_port` are set, the API endpoints are available on that port without the static file serving. This is useful when you only need programmatic access and not the browser UI.

## Authentication

The API uses token-based authentication when binding to non-loopback addresses.
The token does not encrypt the connection: sending `X-Pitchfork-Token` over plain
HTTP across a network lets anyone who can observe the traffic capture and reuse
the token. For remote access, either serve the web UI [over HTTPS](#https) with
`web.tls_cert` / `web.tls_key`, or keep the listener on loopback behind an HTTPS
reverse proxy on the same host. The standalone API server always serves plain
HTTP, so it needs the reverse proxy approach.

- **Loopback only** (`127.0.0.1`, `::1`): No token is required by default. If you configure a token, it is enforced for local requests too.
- **Non-loopback** (e.g., `0.0.0.0`, LAN IP): If no token is configured, a random 64-character hex token is auto-generated at startup. The generated token is printed to stderr and logged.

To require a token on a loopback backend behind your HTTPS reverse proxy,
configure one explicitly:

```toml
[settings.api]
token = "replace-with-a-long-random-token"
```

The proxy must forward `X-Pitchfork-Token` unchanged to the loopback API, which
validates it. HTTPS protects the client-to-proxy connection; the HTTP hop to
`127.0.0.1` stays on the same host. If the proxy runs on another host, use an
authenticated encrypted tunnel to the API host instead of forwarding the
token over a plain HTTP network connection. Pitchfork's standalone API listener
does not support TLS directly; only the web UI listener does.

Include the token in every request when one is configured. This example assumes
you have configured an HTTPS reverse proxy at `pitchfork.example.com`:

```bash
curl -H "X-Pitchfork-Token: <token>" https://pitchfork.example.com/api/daemons
```

::: warning
Never expose the API to a public network without authentication. The bundled web page receives the API token so it can make requests. The token is not a login barrier for the web dashboard; restrict network access to trusted clients or enforce access control at the reverse proxy.
:::

## API reference

See the [HTTP API reference](/reference/http-api) for daemon control, log streaming,
namespace management, and [project and stack data](/reference/http-api#get-api-projects).

## Features

### Dashboard

Overview of all daemons showing:
- Name and status (running, stopped, failed)
- Process ID (PID)
- Error messages for failed daemons

### Daemon Management

Control daemons directly from the browser:
- **Start** — Launch a stopped daemon
- **Stop** — Gracefully stop a running daemon
- **Restart** — Stop and start a daemon
- **Enable/Disable** — Control whether a daemon can be started
- **Open** — Open a running daemon in a new tab

#### Open a daemon

**Open** uses the daemon's [proxy URL](/guides/port-management). Without one, it uses
the [`url`](/guides/configuration-templates#declared-url) that the daemon declares, so
it also works with the proxy disabled:

```toml
[daemons.web]
run = "exec python3 -m http.server $PORT --bind 127.0.0.1"
port = 8787
url = "http://127.0.0.1:{{ port }}/"
```

<code v-pre>{{ port }}</code> is the port that the daemon got, also after a bump.
The button is there only while the daemon runs, and only for `http` and `https`
addresses. A username and password in `url` are left out, but everyone who can open
the dashboard sees the rest of the address, such as a token in its query.

Your browser opens the address, so `127.0.0.1` and `localhost` mean the machine that
the browser runs on. If you use the dashboard from another machine, declare an
address that it can reach, such as <code v-pre>http://devbox.example.com:{{ port }}/</code>.

The supervisor reads `url` from the daemon's project. It doesn't see a file that is only
named in `PITCHFORK_CONFIG` for one command; attach it with
[`pitchfork config add`](/guides/external-configs) instead.

### Projects and stacks

Open **Projects** to browse registered projects and their Git worktrees or jj
workspaces. Each worktree has a **stack**: the daemon groups defined by its
project configuration.

Opening a project or stack page never starts a daemon. Use the start or restart
buttons to run services. Visiting a daemon's proxy hostname can still start
that daemon on demand.

#### Find a project

Projects come from the [namespace registry](/reference/configuration#namespace-registry).
To add a project, register its directory in the registry:

```toml
# ~/.config/pitchfork/registry.toml
[namespaces.shop]
dir = "/path/to/shop"
```

The project page lists each worktree's namespace and daemon counts, including
configured daemons that have never run. Select a worktree to open its stack;
the primary checkout's stack also appears on the project page.
**Last activity** shows the start time of the most recently started daemon
still running; it is empty when no daemons are running.

A registered linked worktree appears under its main checkout when that checkout
is also registered. Otherwise, it appears as a separate project containing only
that worktree. Deleted project directories remain listed as **missing** until
you remove their registry entries.

#### Run a stack

Define groups in your project's `pitchfork.toml` to control daemons together:

```toml
# shop/pitchfork.toml
[daemons.api]
run = "npm run api"

[daemons.worker]
run = "npm run worker"

[groups.default]
daemons = ["api", "worker"]
```

The `default` group appears first, with **Start stack**, **Stop stack**, and
**Restart stack** buttons. In this example, they control `shop/api` and
`shop/worker`. Stop runs in reverse declaration order: worker, then API.
Other groups have their own start, stop, and restart buttons. Daemons outside
any group appear under **ungrouped**, and each daemon has individual controls
and a link to its logs.

The stack uses groups from the worktree's project configuration chain,
excluding user and system config files. See
[daemon groups](/reference/configuration#daemon-groups) for group syntax and
merge rules.

#### Resolve unavailable actions

Start and Restart are disabled for daemons whose configuration the supervisor
cannot find, and for groups containing those daemons. Stop remains available.
To make a worktree's daemons startable, register its directory under
`[namespaces]` in `registry.toml`, or run `pitchfork proxy add` from that
worktree, then reload the page. If a group references a daemon in another
namespace, restore or register that namespace's directory instead.

The page also reports unreadable configuration files and group members that do
not match a known daemon. Correct the configuration to restore the missing
groups or members. Daemons belonging to a missing directory cannot be started
or restarted; restore the directory or remove its stale registry entry.

#### Open a project by hostname

With the proxy enabled, `<project>.<tld>` opens the project page and
`<worktree>.<project>.<tld>` opens the worktree's stack. For example, with
`proxy.tld = "test"`, use `shop.test` or `feature-a.shop.test`.
These addresses redirect to `/projects/...` on the web UI's address; use the
resulting URL for bookmarks.

If the web UI is off, the hostname explains how to enable it. If the checkout
has no registered project page, it explains how to register the directory.
See [reserved addresses](/guides/port-management#reserved-addresses-and-conflicts)
for hostname rules and conflicts.

### Live Logs

Real-time log streaming for each daemon via Server-Sent Events (SSE):
- Select a daemon to view its logs
- Logs update automatically in real-time
- Scroll through historical logs
- Clear logs per daemon

### Config Editing

Edit `pitchfork.toml` files with:
- TOML syntax validation
- Save changes directly from the UI
