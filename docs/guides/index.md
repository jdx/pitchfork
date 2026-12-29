---
description: Find a pitchfork guide for startup, health checks, logs, local URLs, automation, and integrations.
---
# Guides

Start with the [quickstart](/quickstart) for a working example or
[your first project](/first-daemon) to create a shared configuration. Then choose
the behavior your workflow needs.

## Run your project

| I want to… | Read… |
| --- | --- |
| Start services when I enter a directory | [Shell hooks and project sessions](/guides/shell-hook) |
| Wait for dependencies to be ready | [Ready checks](/guides/ready-checks) |
| Finish migrations or setup before starting a service | [Oneshot tasks](/guides/oneshot-tasks) |
| Restart after editing source files | [File watching](/guides/file-watching) |
| Recover from a crash | [Automatic retries](/guides/auto-restart) |
| Detect a service that stops responding | [Health checks](/guides/health-checks) |
| Share ports and connection details between services | [Configuration templates](/guides/configuration-templates) |
| Run several copies of a set of services | [Daemon templates](/guides/daemon-templates) |
| Keep test suites and builds from overloading the machine | [Resource reservations](/guides/resource-reservations) |
| Use stable local URLs | [Ports and reverse proxy](/guides/port-management) |

## See what is happening

| I want to… | Read… |
| --- | --- |
| Follow or filter output | [Logs](/guides/logs) |
| Manage services from the terminal | [TUI dashboard](/guides/tui) |
| Use a browser dashboard | [Web UI](/guides/web-ui) |
| Make HTTP requests to the supervisor | [HTTP API](/reference/http-api) |
| Reserve CPU and memory from a program | [Use it from your own program](/guides/resource-reservations#use-it-from-your-own-program) |
| Diagnose a failure | [Troubleshooting](/troubleshooting) |

## Automate and integrate

| I want to… | Read… |
| --- | --- |
| Use project tool versions and environment variables | [mise integration](/guides/mise-integration) |
| React to lifecycle events or output | [Lifecycle hooks](/guides/lifecycle-hooks) |
| Run a task on a schedule | [Cron scheduling](/guides/scheduling) |
| Start services at login or boot | [Boot registration](/guides/boot-start) |
| Connect an AI assistant | [MCP server](/guides/mcp) |
| Supervise processes inside a container | [Container mode (experimental)](/guides/container-mode) |

Looking up a field or flag? Use the [configuration reference](/reference/configuration),
[settings reference](/reference/settings), or [CLI reference](/cli/).

Generate configuration outside the repository with [external configuration files](/guides/external-configs).
