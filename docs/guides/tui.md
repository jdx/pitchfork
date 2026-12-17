---
description: Manage daemon status, logs, configuration, and batch operations from the terminal dashboard.
---
# TUI Dashboard

Inspect status, follow logs, and start or stop services from one terminal dashboard. Press `?` inside the TUI for help with the current view.

## Launch the TUI

```bash
pitchfork tui
```

The TUI connects to the supervisor automatically, starting it if needed unless `supervisor.auto_start` is disabled. Quitting the TUI leaves your daemons running.

## Namespace Scoping

By default the dashboard shows daemons from every [namespace](/concepts/namespaces). To scope it:

```bash
# Only daemons in the 'frontend' namespace
pitchfork tui --namespace frontend

# Multiple namespaces (OR logic)
pitchfork tui --namespace frontend --namespace backend

# Only the current project's namespace, resolved from the current
# directory the same way short daemon IDs are (nearest config file's
# namespace, falling back to 'global')
pitchfork tui --project
```

Scoping happens when the daemon list is fetched, so search (`/`), sorting, and batch operations all work within the scoped set. When the view is scoped to a single namespace, that namespace is hoisted into the daemons panel title and rows show bare daemon names.

The same `--namespace` and `--project` flags work with `pitchfork list`.

## Compact Layout

In a short terminal pane, such as a split next to your editor, start the table on the first row:

```bash
pitchfork tui --compact
pitchfork tui --compact --resources
```

This drops the title and totals above the table and the key hints below the dashboard. The totals move into the table's border title (`Daemons — myproject · 6 running`), and `?` lists the keys. In the help view, `j` / `k` scroll.

To make it the default, set [`tui.compact`](/cli/configuration):

```toml
[settings.tui]
compact = true
```

## Views

### Dashboard View

- Live daemon status with color-coded states
- CPU and memory usage per daemon
- Fuzzy search to filter daemons
- Multi-select for batch operations
- Sortable columns

### Config Editor

- Create new daemons with a form-based interface
- Edit existing daemon configurations
- Delete daemons from config files
- Validation for required fields and formats

### Resources View

Press `b` on the dashboard, or start with `pitchfork tui --resources`. The view covers every project sharing the supervisor, including other namespaces. It shows reserved vs free CPU and memory, who holds a reservation, who is waiting and for how long, and why the head of the queue is waiting.

`pitchfork exec --name` labels a foreground command in this view and in `pitchfork resources`. Combine with `--compact` to keep the view in a short terminal pane.

The table scrolls so the selected holder or waiter stays on screen. Hold times start when a reservation is granted; wait times start when it joined the queue. After upgrading, restart the supervisor only once any running `pitchfork exec` commands have finished.

### Log Viewer

- Real-time log streaming
- Search within logs
- Follow mode (auto-scroll)
- Expandable full-screen view

### Vim-Style Navigation

The TUI uses familiar vim keybindings for efficient navigation.

## Keybindings

### Dashboard

| Key | Action |
|-----|--------|
| `j` / `↓` | Move down |
| `k` / `↑` | Move up |
| `l` / `Enter` | View logs |
| `i` | View details |
| `s` | Start daemon |
| `x` | Stop daemon (with confirmation) |
| `r` | Restart daemon |
| `e` | Enable daemon |
| `d` | Disable daemon (with confirmation) |
| `/` | Search/filter daemons |
| `Space` | Toggle selection |
| `Ctrl+a` | Select all visible |
| `c` | Clear selection |
| `a` | Toggle showing available daemons |
| `S` | Cycle sort column |
| `o` | Toggle sort order |
| `R` | Refresh |
| `n` | Create new daemon |
| `E` | Edit selected daemon config |
| `?` | Show help |
| `p` | Show network ports view |
| `b` | Show resource reservations |
| `q` / `Esc` | Quit |

### Config Editor

| Key | Action |
|-----|--------|
| `Tab` / `j` / `↓` | Next field |
| `Shift+Tab` / `k` / `↑` | Previous field |
| `Enter` | Edit text field |
| `Space` | Toggle checkbox / cycle option |
| `Ctrl+s` | Save configuration |
| `D` | Delete daemon (edit mode only) |
| `q` / `Esc` | Cancel (confirms if unsaved changes) |

### Log Viewer

| Key | Action |
|-----|--------|
| `j` / `↓` | Scroll down |
| `k` / `↑` | Scroll up |
| `Ctrl+d` | Page down |
| `Ctrl+u` | Page up |
| `g` | Jump to top |
| `G` | Jump to bottom |
| `f` | Toggle follow mode |
| `e` | Toggle expanded view |
| `/` | Search in logs |
| `n` | Next search match |
| `N` | Previous search match |
| `q` / `Esc` | Back to dashboard |

### Resources View

| Key | Action |
|-----|--------|
| `j` / `↓` | Move down |
| `k` / `↑` | Move up |
| `g` | Jump to top |
| `G` | Jump to bottom |
| `r` | Refresh |
| `q` / `Esc` | Back to dashboard |

## Multi-Select Operations

Select multiple daemons with `Space`, then use `s`, `x`, `r`, `e`, or `d` to perform batch operations on all selected daemons.
