use crate::daemon_id::DaemonId;
use crate::daemon_status::DaemonStatus;
use crate::pitchfork_toml::{CronRetrigger, PitchforkToml, PitchforkTomlAuto};
use crate::resources::{capacity_display, elapsed_display, unix_now};
use crate::tui::app::{
    App, EditMode, FormFieldValue, PendingAction, SortColumn, StatsHistory, View,
};
use crate::tui::theme::theme;
use crate::ui::cron::format_at;
use listeners::Listener;
use ratatui::{
    prelude::*,
    symbols,
    widgets::{
        Axis, Block, Borders, Cell, Chart, Clear, Dataset, GraphType, Paragraph, Row, Scrollbar,
        ScrollbarOrientation, ScrollbarState, Table, TableState, Wrap,
    },
};

// Unicode block characters for bar rendering
const BAR_FULL: char = '█';
const BAR_EMPTY: char = '░';

const LOG_VIEWPORT_MAX_LINES: usize = 100;

/// UTF-8 safe string truncation from the end, returning "...{suffix}" if too long.
/// Uses character count instead of byte length to avoid panics on non-ASCII.
fn truncate_path_end(s: &str, max_chars: usize) -> String {
    let char_count = s.chars().count();
    if char_count <= max_chars {
        s.to_string()
    } else {
        let suffix_len = max_chars.saturating_sub(3); // Account for "..."
        let suffix: String = s.chars().skip(char_count - suffix_len).collect();
        format!("...{suffix}")
    }
}

pub fn draw(f: &mut Frame, app: &mut App) {
    f.render_widget(Block::default().style(theme().background), f.area());
    if app.compact {
        draw_compact(f, app);
    } else {
        draw_full(f, app);
    }

    // Draw overlays
    match app.view {
        View::Help => draw_help_overlay(f, app),
        View::Confirm => draw_confirm_overlay(f, app),
        View::Details => draw_details_overlay(f, app),
        View::ConfigEditor => draw_config_editor_overlay(f, app),
        View::ConfigFileSelect => draw_file_select_overlay(f, app),
        _ => {}
    }

    // Draw loading indicator on top of everything (non-blocking)
    if app.loading_text.is_some() {
        draw_loading_overlay(f, app);
    }
}

fn draw_full(f: &mut Frame, app: &mut App) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3), // Header
            Constraint::Length(3), // Stats
            Constraint::Min(0),    // Main content
            Constraint::Length(1), // Message bar
            Constraint::Length(1), // Footer
        ])
        .split(f.area());

    draw_header(f, chunks[0]);
    draw_stats(f, chunks[1], app);
    draw_main(f, chunks[2], app);
    draw_message_bar(f, chunks[3], app);
    draw_footer(f, chunks[4], app);
}

/// Layout for short panes: the main content starts on the first row.
fn draw_compact(f: &mut Frame, app: &mut App) {
    // The dashboard lists its keys under `?`. Other views have no help key, so
    // they keep their one-line hints.
    let footer_height = match app.view {
        View::Dashboard | View::Help | View::Confirm => 0,
        _ => 1,
    };
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(0), Constraint::Length(footer_height)])
        .split(f.area());

    draw_main(f, chunks[0], app);
    draw_footer(f, chunks[1], app);

    // Draw messages over the bottom border so they never take a table row
    if let Some(msg) = &app.message {
        let area = chunks[0];
        let text = format!(" {msg} ");
        let width = u16::try_from(Line::from(text.as_str()).width())
            .unwrap_or(u16::MAX)
            .min(area.width.saturating_sub(2));
        let message_area = Rect {
            x: area.x + (area.width - width) / 2,
            y: area.bottom().saturating_sub(1),
            width,
            height: area.height.min(1),
        };
        f.render_widget(
            Paragraph::new(text).style(Style::default().fg(theme().green)),
            message_area,
        );
    }
}

/// Daemon totals for the compact layout's table title, skipping zero counts.
fn compact_totals(app: &App) -> String {
    let (_, running, stopped, errored, available) = app.stats();
    [
        (running, "running"),
        (errored, "errored"),
        (stopped, "stopped"),
        (available, "available"),
    ]
    .iter()
    .filter(|(count, _)| *count > 0)
    .map(|(count, label)| format!(" · {count} {label}"))
    .collect()
}

fn draw_header(f: &mut Frame, area: Rect) {
    let title = vec![
        Span::styled("pitch", Style::default().fg(theme().orange).bold()),
        Span::styled("fork", Style::default().fg(theme().red).bold()),
    ];
    let header = Paragraph::new(Line::from(title))
        .alignment(Alignment::Center)
        .block(
            Block::default()
                .borders(Borders::BOTTOM)
                .border_style(Style::default().fg(theme().red)),
        );
    f.render_widget(header, area);
}

fn draw_stats(f: &mut Frame, area: Rect, app: &App) {
    let (total, running, stopped, errored, available) = app.stats();

    let mut spans = vec![
        Span::styled("Total: ", Style::default().fg(theme().fg)),
        Span::styled(total.to_string(), Style::default().fg(theme().fg).bold()),
        Span::raw("  "),
        Span::styled("Running: ", Style::default().fg(theme().green)),
        Span::styled(
            running.to_string(),
            Style::default().fg(theme().green).bold(),
        ),
        Span::raw("  "),
        Span::styled("Stopped: ", Style::default().fg(theme().muted)),
        Span::styled(
            stopped.to_string(),
            Style::default().fg(theme().muted).bold(),
        ),
        Span::raw("  "),
        Span::styled("Errored: ", Style::default().fg(theme().red)),
        Span::styled(errored.to_string(), Style::default().fg(theme().red).bold()),
    ];

    // Show available count if there are config-only daemons
    if available > 0 {
        spans.push(Span::raw("  "));
        spans.push(Span::styled(
            "Available: ",
            Style::default().fg(theme().cyan),
        ));
        spans.push(Span::styled(
            available.to_string(),
            Style::default().fg(theme().cyan).bold(),
        ));
    }

    let stats = Line::from(spans);
    let stats_widget = Paragraph::new(stats).alignment(Alignment::Center);
    f.render_widget(stats_widget, area);
}

fn draw_main(f: &mut Frame, area: Rect, app: &mut App) {
    match app.view {
        View::Dashboard
        | View::Confirm
        | View::Details
        | View::ConfigEditor
        | View::ConfigFileSelect => draw_daemon_table(f, area, app),
        View::Logs => draw_logs(f, area, app),
        View::Network => draw_network(f, area, app),
        View::Resources => draw_resources(f, area, app),
        View::Help => draw_daemon_table(f, area, app), // Help is an overlay
    }
}

fn draw_daemon_table(f: &mut Frame, area: Rect, app: &mut App) {
    // Split area for search bar (if active or has query) and table
    let (search_area, table_area) = if app.search_active || !app.search_query.is_empty() {
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Length(3), Constraint::Min(0)])
            .split(area);
        (Some(chunks[0]), chunks[1])
    } else {
        (None, area)
    };

    // Draw search bar if present
    if let Some(search_area) = search_area {
        draw_search_bar(f, search_area, app);
    }

    app.table_rows_area = Rect::default();
    let filtered = app.filtered_daemons();

    if filtered.is_empty() {
        // Keep the hoisted single-namespace title even with no rows: when the
        // list is scoped to exactly one namespace, the scope is still known.
        let mut title = match app.namespace_filter.single() {
            Some(ns) => format!(" Daemons — {ns} "),
            None => " Daemons ".to_string(),
        };
        // A search can hide every row, but the totals still apply
        if app.compact {
            title = format!("{}{} ", title.trim_end(), compact_totals(app));
        }
        let msg = if !app.daemons.is_empty() {
            "No daemons match the search query".to_string()
        } else if let Some(ns) = app.namespace_filter.single() {
            format!("No daemons in namespace {ns}")
        } else if !app.namespace_filter.is_empty() {
            "No daemons in the selected namespaces".to_string()
        } else {
            "No daemons running. Start one with: pitchfork start <name>".to_string()
        };
        let paragraph = Paragraph::new(msg)
            .alignment(Alignment::Center)
            .style(Style::default().fg(theme().muted))
            .block(
                Block::default()
                    .title(title)
                    .title_style(Style::default().fg(theme().red).bold())
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(theme().red)),
            );
        f.render_widget(paragraph, table_area);
        return;
    }

    // Build header with sort indicator (include checkbox column if multi-select is active)
    let show_checkbox = app.has_selection();
    let header_columns = [
        ("Name", Some(SortColumn::Name)),
        ("PID", None),
        ("Status", Some(SortColumn::Status)),
        ("CPU", Some(SortColumn::Cpu)),
        ("Mem", Some(SortColumn::Memory)),
        ("Uptime", Some(SortColumn::Uptime)),
        ("Details", None),
    ];
    let mut header_cells: Vec<Cell> = if show_checkbox {
        vec![Cell::from("☐").style(Style::default().fg(theme().orange).bold())]
    } else {
        vec![]
    };
    header_cells.extend(header_columns.iter().map(|(name, sort_col)| {
        let text = if *sort_col == Some(app.sort_column) {
            format!("{} {}", name, app.sort_order.indicator())
        } else {
            (*name).to_string()
        };
        Cell::from(text).style(Style::default().fg(theme().orange).bold())
    }));
    let header = Row::new(header_cells).height(1);

    // If every visible daemon shares one namespace, hoist it into the panel
    // title and render bare daemon names in each row. The namespace is then
    // identical on every row (e.g. all daemons in a single project/worktree),
    // so repeating it per row only wastes the Name column's width and, on
    // narrow terminals, pushes the distinguishing daemon name out of view.
    let shared_namespace: Option<&str> = {
        let mut namespaces = filtered.iter().map(|d| d.id.namespace());
        match namespaces.next() {
            Some(first) if namespaces.all(|ns| ns == first) => Some(first),
            _ => None,
        }
    };

    let rows = filtered.iter().enumerate().map(|(i, daemon)| {
        let cursor_here = i == app.selected;
        let is_multi_selected = app.is_selected(&daemon.id);
        let disabled = app.is_disabled(&daemon.id);
        let is_config_only = app.is_config_only(&daemon.id);

        let name_style = if is_config_only {
            Style::default().fg(theme().cyan).italic() // Cyan for available/config-only
        } else if disabled {
            Style::default().fg(theme().muted).italic()
        } else if cursor_here {
            Style::default().fg(theme().fg).bold()
        } else {
            Style::default().fg(theme().fg)
        };

        // Styled name: dim `namespace/` prefix, then the daemon name. When the
        // namespace is shared across all rows it's shown in the panel title
        // instead, so drop the per-row prefix and lead with the daemon name.
        let ns_style = name_style.add_modifier(Modifier::DIM);
        let mut name_spans = Vec::new();
        if shared_namespace.is_none() {
            name_spans.push(Span::styled(daemon.id.namespace(), ns_style));
            name_spans.push(Span::styled("/", ns_style));
        }
        name_spans.push(Span::styled(daemon.id.name(), name_style));
        if disabled {
            name_spans.push(Span::styled(" (disabled)", name_style));
        }
        let name_line = Line::from(name_spans);

        let pid = daemon
            .pid
            .map(|p| p.to_string())
            .unwrap_or_else(|| "-".to_string());

        // Show "available" for config-only daemons instead of "stopped"
        let (status_text, status_color) = if is_config_only {
            ("available".to_string(), theme().cyan)
        } else {
            status_display(&daemon.status)
        };

        let stats = daemon.pid.and_then(|pid| app.get_stats(pid));

        // CPU bar (5 chars wide)
        let cpu_cell = stats
            .map(|s| Cell::from(render_bar(s.cpu_percent, 5)))
            .unwrap_or_else(|| Cell::from("-").style(Style::default().fg(theme().muted)));

        // Memory bar (5 chars wide)
        let mem_cell = stats
            .map(|s| Cell::from(render_memory_bar(s.memory_bytes, 5)))
            .unwrap_or_else(|| Cell::from("-").style(Style::default().fg(theme().muted)));

        let uptime = stats
            .map(|s| s.uptime_display())
            .unwrap_or_else(|| "-".to_string());

        let error = daemon.status.error_message().unwrap_or_default();
        // An error wins the column; otherwise show what the daemon reports.
        let (error, error_color) = match (&error.is_empty(), &daemon.program_status) {
            (true, Some(ps)) => (ps.summary(), theme().cyan),
            _ => (error, theme().red),
        };

        let row_style = if is_multi_selected {
            theme().marked
        } else if cursor_here {
            theme().selection
        } else {
            Style::default()
        };

        // Build row cells
        let mut cells = vec![];
        if show_checkbox {
            let checkbox = if is_multi_selected { "☑" } else { "☐" };
            let checkbox_style = if is_multi_selected {
                Style::default().fg(theme().green)
            } else {
                Style::default().fg(theme().muted)
            };
            cells.push(Cell::from(checkbox).style(checkbox_style));
        }
        cells.extend(vec![
            Cell::from(name_line),
            Cell::from(pid),
            Cell::from(status_text).style(Style::default().fg(status_color)),
            cpu_cell,
            mem_cell,
            Cell::from(uptime).style(Style::default().fg(theme().muted)),
            Cell::from(error).style(Style::default().fg(error_color)),
        ]);

        Row::new(cells).style(row_style).height(1)
    });

    let widths: Vec<Constraint> = if show_checkbox {
        vec![
            Constraint::Length(2),      // Checkbox
            Constraint::Percentage(18), // Name
            Constraint::Length(8),      // PID
            Constraint::Length(10),     // Status
            Constraint::Length(11),     // CPU bar
            Constraint::Length(12),     // Mem bar
            Constraint::Length(10),     // Uptime
            Constraint::Percentage(18), // Error (slightly smaller to fit checkbox)
        ]
    } else {
        vec![
            Constraint::Percentage(18), // Name
            Constraint::Length(8),      // PID
            Constraint::Length(10),     // Status
            Constraint::Length(11),     // CPU bar
            Constraint::Length(12),     // Mem bar
            Constraint::Length(10),     // Uptime
            Constraint::Percentage(20), // Error
        ]
    };

    let selection_count = app.multi_select.len();
    let mut title = if selection_count > 0 {
        format!(" Daemons ({selection_count} selected) ")
    } else if !app.search_query.is_empty() {
        format!(" Daemons ({} of {}) ", filtered.len(), app.daemons.len())
    } else {
        " Daemons ".to_string()
    };
    // Rows drop their namespace prefix when it's shared; surface it once here.
    if let Some(ns) = shared_namespace {
        title = format!("{} — {ns} ", title.trim_end());
    }
    if app.compact {
        title = format!("{}{} ", title.trim_end(), compact_totals(app));
    }

    let table = Table::new(rows, widths).header(header).block(
        Block::default()
            .title(title)
            .title_style(Style::default().fg(theme().red).bold())
            .borders(Borders::ALL)
            .border_style(Style::default().fg(theme().red)),
    );

    // Use a stateful render so ratatui scrolls the viewport to keep the
    // selected row visible (a stateless render always starts at row 0).
    // The cursor row is highlighted via each row's own `row_style`, so no
    // `row_highlight_style` is set here — it would otherwise override the
    // multi-select background on a row that is both selected and the cursor.
    let mut table_state = TableState::default().with_selected(Some(app.selected));
    f.render_stateful_widget(table, table_area, &mut table_state);

    // Render scrollbar if there are more items than visible
    let visible_rows = table_area.height.saturating_sub(3) as usize; // -3 for borders and header
    if filtered.len() > visible_rows {
        let mut scrollbar_state = ScrollbarState::new(filtered.len()).position(app.selected);
        let scrollbar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
            .begin_symbol(Some("▲"))
            .end_symbol(Some("▼"))
            .track_symbol(Some("│"))
            .thumb_symbol("█")
            .style(Style::default().fg(theme().muted));
        f.render_stateful_widget(
            scrollbar,
            table_area.inner(Margin {
                vertical: 1,
                horizontal: 0,
            }),
            &mut scrollbar_state,
        );
    }

    // Rows sit inside the borders, below the column header
    app.table_rows_area = Rect {
        x: table_area.x,
        y: table_area.y.saturating_add(2),
        width: table_area.width,
        height: table_area.height.saturating_sub(3),
    };
    app.table_offset = table_state.offset();
}

fn draw_search_bar(f: &mut Frame, area: Rect, app: &App) {
    let search_text = if app.search_active {
        format!("/{}_", app.search_query)
    } else {
        format!("/{}", app.search_query)
    };

    let search_bar = Paragraph::new(search_text)
        .style(if app.search_active {
            Style::default().fg(theme().fg)
        } else {
            Style::default().fg(theme().muted)
        })
        .block(
            Block::default()
                .title(" Search ")
                .title_style(Style::default().fg(theme().orange).bold())
                .borders(Borders::ALL)
                .border_style(if app.search_active {
                    Style::default().fg(theme().orange)
                } else {
                    Style::default().fg(theme().muted)
                }),
        );
    f.render_widget(search_bar, area);
}

fn status_display(status: &DaemonStatus) -> (String, Color) {
    match status {
        DaemonStatus::Running => ("running".to_string(), theme().green),
        DaemonStatus::Stopped => ("stopped".to_string(), theme().muted),
        DaemonStatus::Completed => ("completed".to_string(), theme().dim_green),
        DaemonStatus::Waiting => ("waiting".to_string(), theme().yellow),
        DaemonStatus::Stopping => ("stopping".to_string(), theme().yellow),
        DaemonStatus::Restarting => ("restarting".to_string(), theme().yellow),
        DaemonStatus::Failed(_) => ("failed".to_string(), theme().red),
        DaemonStatus::Errored(code) if *code != -1 => (format!("errored ({code})"), theme().red),
        DaemonStatus::Errored(_) => ("errored".to_string(), theme().red),
    }
}

/// Render a usage bar with percentage and visual indicator
fn render_bar(percent: f32, width: usize) -> Line<'static> {
    let clamped = percent.clamp(0.0, 100.0);
    let filled = ((clamped / 100.0) * width as f32).round() as usize;
    let empty = width.saturating_sub(filled);

    // Color based on usage level
    let bar_color = if clamped >= 90.0 {
        theme().red
    } else if clamped >= 70.0 {
        theme().orange
    } else if clamped >= 50.0 {
        theme().yellow
    } else {
        theme().green
    };

    let filled_str: String = std::iter::repeat_n(BAR_FULL, filled).collect();
    let empty_str: String = std::iter::repeat_n(BAR_EMPTY, empty).collect();
    let pct_str = format!("{clamped:>3.0}%");

    Line::from(vec![
        Span::styled(filled_str, Style::default().fg(bar_color)),
        Span::styled(empty_str, Style::default().fg(theme().faint)),
        Span::raw(" "),
        Span::styled(pct_str, Style::default().fg(theme().muted)),
    ])
}

/// Render memory bar with size display
fn render_memory_bar(bytes: u64, width: usize) -> Line<'static> {
    // Estimate percentage - assume 8GB max for coloring purposes
    let max_bytes: u64 = 8 * 1024 * 1024 * 1024; // 8GB
    let percent = ((bytes as f64 / max_bytes as f64) * 100.0) as f32;
    let clamped = percent.clamp(0.0, 100.0);
    let filled = ((clamped / 100.0) * width as f32).round() as usize;
    let empty = width.saturating_sub(filled);

    // Color based on usage level
    let bar_color = if bytes > 2 * 1024 * 1024 * 1024 {
        theme().red // > 2GB
    } else if bytes > 1024 * 1024 * 1024 {
        theme().orange // > 1GB
    } else if bytes > 512 * 1024 * 1024 {
        theme().yellow // > 512MB
    } else {
        theme().green
    };

    let filled_str: String = std::iter::repeat_n(BAR_FULL, filled).collect();
    let empty_str: String = std::iter::repeat_n(BAR_EMPTY, empty).collect();

    // Format memory size
    let precision = if bytes >= humanbyte::GIB { 1 } else { 0 };
    let size_str =
        humanbyte::to_string_with_precision(bytes, humanbyte::Format::IECShort, precision);

    Line::from(vec![
        Span::styled(filled_str, Style::default().fg(bar_color)),
        Span::styled(empty_str, Style::default().fg(theme().faint)),
        Span::raw(" "),
        Span::styled(format!("{size_str:>5}"), Style::default().fg(theme().muted)),
    ])
}

/// Draw the daemon details view (charts + logs)
fn draw_logs(f: &mut Frame, area: Rect, app: &App) {
    let daemon_id = app
        .log_daemon_id
        .as_ref()
        .map(|d: &DaemonId| d.qualified())
        .unwrap_or_else(|| "unknown".to_string());
    let daemon_id = daemon_id.as_str();

    let search_height = if app.log_search_active || !app.log_search_query.is_empty() {
        3
    } else {
        0
    };

    if app.logs_expanded {
        // Expanded mode: just header + search + logs
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(3),             // Daemon header
                Constraint::Length(search_height), // Search bar (if active)
                Constraint::Min(5),                // Logs (fills remaining space)
            ])
            .split(area);

        draw_daemon_header_compact(f, chunks[0], app, daemon_id);

        let logs_area = if search_height > 0 {
            draw_log_search_bar(f, chunks[1], app);
            chunks[2]
        } else {
            chunks[2]
        };

        draw_log_panel(f, logs_area, app, daemon_id);
    } else {
        // Normal mode: stats panel on left, charts on right, logs below
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(10),            // Stats + Charts row
                Constraint::Length(search_height), // Search bar (if active)
                Constraint::Min(5),                // Logs
            ])
            .split(area);

        // Split top row: stats panel (left) | charts (right)
        let top_chunks = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([
                Constraint::Length(24), // Stats panel (fixed width)
                Constraint::Min(30),    // Charts (fills remaining)
            ])
            .split(chunks[0]);

        draw_stats_panel(f, top_chunks[0], app, daemon_id);
        draw_charts(f, top_chunks[1], app, daemon_id);

        let logs_area = if search_height > 0 {
            draw_log_search_bar(f, chunks[1], app);
            chunks[2]
        } else {
            chunks[2]
        };

        draw_log_panel(f, logs_area, app, daemon_id);
    }
}

fn draw_resources(f: &mut Frame, area: Rect, app: &mut App) {
    if let Some(err) = &app.resource_error {
        let block = Paragraph::new(err.as_str())
            .style(Style::default().fg(theme().red))
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(" Resources ")
                    .border_style(Style::default().fg(theme().red)),
            );
        f.render_widget(block, area);
        return;
    }

    let Some(snapshot) = app.resource_snapshot.clone() else {
        let loading = Paragraph::new("Loading resource reservations...").block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Resources ")
                .border_style(Style::default().fg(theme().muted)),
        );
        f.render_widget(loading, area);
        return;
    };
    let snapshot = &snapshot;

    let now = unix_now();
    let header = resources_header(snapshot);

    let reason_height = if snapshot.queued.is_empty() { 0 } else { 2 };
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(3),
            Constraint::Length(reason_height),
        ])
        .split(area);

    let title = Paragraph::new(header)
        .style(Style::default().fg(theme().orange).bold())
        .wrap(Wrap { trim: true })
        .block(
            Block::default()
                .borders(Borders::BOTTOM)
                .border_style(Style::default().fg(theme().muted)),
        );
    f.render_widget(title, chunks[0]);

    let granted_rows = snapshot.granted.len();
    let mut rows = Vec::new();
    rows.push(Row::new(vec![
        Cell::from("Running").style(Style::default().fg(theme().green).bold()),
        Cell::from("CPU"),
        Cell::from("MEM"),
        Cell::from("Duration"),
    ]));
    for (i, r) in snapshot.granted.iter().enumerate() {
        rows.push(resource_row(
            r.holder.to_string(),
            r,
            now,
            app.resource_selected == i,
        ));
    }
    if snapshot.granted.is_empty() {
        rows.push(Row::new(vec![Cell::from("(none)")]));
    }
    rows.push(Row::new(vec![
        Cell::from("Waiting").style(Style::default().fg(theme().yellow).bold()),
        Cell::from("CPU"),
        Cell::from("MEM"),
        Cell::from("Waiting"),
    ]));
    for (i, r) in snapshot.queued.iter().enumerate() {
        rows.push(resource_row(
            format!("{}. {}", i + 1, r.holder),
            r,
            now,
            app.resource_selected == granted_rows + i,
        ));
    }
    if snapshot.queued.is_empty() {
        rows.push(Row::new(vec![Cell::from("(none)")]));
    }

    let table = Table::new(
        rows,
        [
            Constraint::Min(16),
            Constraint::Length(8),
            Constraint::Length(10),
            Constraint::Length(10),
        ],
    )
    .block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(theme().muted)),
    )
    .row_highlight_style(theme().selection);
    let selected_row = resource_table_row(snapshot, app.resource_selected);
    app.resource_table_state.select(Some(selected_row));
    f.render_stateful_widget(table, chunks[1], &mut app.resource_table_state);

    if let Some(reason) = snapshot.queue_reason() {
        let line = Paragraph::new(reason)
            .style(Style::default().fg(theme().yellow))
            .wrap(Wrap { trim: true });
        f.render_widget(line, chunks[2]);
    }
}

fn resources_header(snapshot: &crate::resources::ResourceSnapshot) -> String {
    let mut header = if snapshot.budget.is_unlimited() {
        format!("{} — reservations do not wait", capacity_display(snapshot))
    } else {
        capacity_display(snapshot)
    };
    let mut free = Vec::new();
    if let Some(cpu) = snapshot.remaining_cpu() {
        free.push(format!("{} cpu", crate::resources::format_cores(cpu)));
    }
    if let Some(memory) = snapshot.remaining_memory() {
        free.push(format!("{} memory", crate::resources::format_bytes(memory)));
    }
    if !free.is_empty() {
        header.push_str("  Free ");
        header.push_str(&free.join(", "));
    }
    header
}

/// Table row for the selected reservation, skipping section headings and
/// empty `(none)` rows so `j`/`G` keep the highlight on screen.
fn resource_table_row(snapshot: &crate::resources::ResourceSnapshot, selected: usize) -> usize {
    let mut row = 1; // Running heading
    if snapshot.granted.is_empty() {
        row += 1;
    } else if selected < snapshot.granted.len() {
        return row + selected;
    } else {
        row += snapshot.granted.len();
    }
    row += 1; // Waiting heading
    if snapshot.queued.is_empty() {
        return row;
    }
    row + selected.saturating_sub(snapshot.granted.len())
}

fn resource_row(
    name: String,
    reservation: &crate::resources::ReservationInfo,
    now: u64,
    selected: bool,
) -> Row<'static> {
    let cpu = if reservation.request.cpu > 0.0 {
        crate::resources::format_cores(reservation.request.cpu)
    } else {
        "-".to_string()
    };
    let memory = if reservation.request.memory > 0 {
        crate::resources::format_bytes(reservation.request.memory)
    } else {
        "-".to_string()
    };
    let row = Row::new(vec![
        Cell::from(name),
        Cell::from(cpu),
        Cell::from(memory),
        Cell::from(elapsed_display(reservation.duration_since(), now)),
    ]);
    if selected {
        row.style(theme().selection)
    } else {
        row
    }
}

/// Draw network view showing listening ports
fn draw_network(f: &mut Frame, area: Rect, app: &mut App) {
    let search_height = if app.network_search_active || !app.network_search_query.is_empty() {
        3
    } else {
        0
    };

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),             // Header
            Constraint::Length(search_height), // Search bar (if active)
            Constraint::Min(5),                // Table
        ])
        .split(area);

    // Header
    let header_text = if app.network_search_active {
        format!(
            "Network Listeners ({} matches)",
            app.filtered_network_listeners().len()
        )
    } else {
        format!("Network Listeners ({} total)", app.network_listeners.len())
    };
    let header = Paragraph::new(header_text)
        .style(Style::default().fg(theme().orange).bold())
        .block(
            Block::default()
                .borders(Borders::BOTTOM)
                .border_style(Style::default().fg(theme().muted)),
        );
    f.render_widget(header, chunks[0]);

    // Search bar (if active)
    let table_area = if search_height > 0 {
        draw_network_search_bar(f, chunks[1], app);
        chunks[2]
    } else {
        chunks[2]
    };

    // Table
    draw_network_table(f, table_area, app);
}

fn draw_network_search_bar(f: &mut Frame, area: Rect, app: &App) {
    let search_text = if app.network_search_active {
        format!("/{}", app.network_search_query)
    } else {
        app.network_search_query.clone()
    };

    let search_paragraph = Paragraph::new(search_text)
        .style(Style::default().fg(theme().yellow))
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(if app.network_search_active {
                    theme().yellow
                } else {
                    theme().muted
                }))
                .title("Search"),
        );
    f.render_widget(search_paragraph, area);
}

fn draw_network_table(f: &mut Frame, area: Rect, app: &mut App) {
    // Calculate visible rows first (before borrowing app for listeners)
    let header_height = 3; // Header + border
    let visible_rows = (area.height as usize).saturating_sub(header_height);

    // Update the cached visible rows for event handler scroll calculations
    app.network_visible_rows = visible_rows;

    // Now get the listeners (this borrows app)
    let mut listeners: Vec<&Listener> = app.filtered_network_listeners();

    // Sort by PID to prevent visual jitter
    listeners.sort_by_key(|l| l.process.pid);

    // Build a set of daemon ports for overlap detection
    let daemon_ports: std::collections::HashSet<u16> = app
        .daemons
        .iter()
        .flat_map(|d| d.resolved_port.iter().copied())
        .collect();

    // Apply scroll offset - only show visible rows
    let start_idx = app.network_scroll_offset;
    let end_idx = (start_idx + visible_rows).min(listeners.len());
    let visible_listeners = &listeners[start_idx..end_idx];

    // Create table rows
    let rows: Vec<Row> = visible_listeners
        .iter()
        .enumerate()
        .map(|(visible_idx, listener)| {
            let actual_idx = start_idx + visible_idx;
            let socket = &listener.socket;
            let process = &listener.process;
            let port = socket.port();

            // Check if this port overlaps with any daemon's expected port
            let is_overlapping = daemon_ports.contains(&port);

            let cells = vec![
                Cell::from(process.pid.to_string()),
                Cell::from(process.name.clone()),
                Cell::from(format!("{:?}", listener.protocol)),
                Cell::from(socket.ip().to_string()),
                Cell::from(port.to_string()),
            ];

            let style = if actual_idx == app.network_selected {
                theme().selection
            } else if is_overlapping {
                // Highlight overlapping ports with a warning color
                Style::default().fg(theme().red)
            } else {
                Style::default()
            };

            Row::new(cells).style(style)
        })
        .collect();

    let table = Table::new(
        rows,
        [
            Constraint::Length(8),  // PID
            Constraint::Length(20), // Process Name
            Constraint::Length(6),  // Protocol
            Constraint::Length(16), // IP Address
            Constraint::Length(7),  // Port
        ],
    )
    .header(
        Row::new(vec!["PID", "Process", "Proto", "Address", "Port"])
            .style(Style::default().fg(theme().orange).bold())
            .bottom_margin(1),
    )
    .block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(theme().muted)),
    );

    f.render_widget(table, area);
}

/// Draw stats panel on the left side of details view
fn draw_stats_panel(f: &mut Frame, area: Rect, app: &App, daemon_id: &str) {
    let daemon = app.daemons.iter().find(|d| d.id.qualified() == daemon_id);
    let stats = daemon
        .and_then(|d| d.pid)
        .and_then(|pid| app.get_stats(pid));

    let mut lines = vec![
        Line::from(vec![Span::styled(
            daemon_id,
            Style::default().fg(theme().orange).bold(),
        )]),
        Line::from(""),
    ];

    // Status
    if let Some(d) = daemon {
        let (status_text, status_color) = status_display(&d.status);
        lines.push(Line::from(vec![
            Span::styled("Status: ", Style::default().fg(theme().muted)),
            Span::styled(status_text, Style::default().fg(status_color)),
        ]));

        if let Some(pid) = d.pid {
            lines.push(Line::from(vec![
                Span::styled("PID:    ", Style::default().fg(theme().muted)),
                Span::styled(pid.to_string(), Style::default().fg(theme().fg)),
            ]));
        }
    }

    // Stats from process
    if let Some(stats) = stats {
        lines.push(Line::from(vec![
            Span::styled("Uptime: ", Style::default().fg(theme().muted)),
            Span::styled(stats.uptime_display(), Style::default().fg(theme().fg)),
        ]));
        lines.push(Line::from(vec![
            Span::styled("CPU:    ", Style::default().fg(theme().muted)),
            Span::styled(
                format!("{:.1}%", stats.cpu_percent),
                Style::default().fg(cpu_color(stats.cpu_percent)),
            ),
        ]));
        lines.push(Line::from(vec![
            Span::styled("Memory: ", Style::default().fg(theme().muted)),
            Span::styled(
                stats.memory_display(),
                Style::default().fg(memory_color(stats.memory_bytes)),
            ),
        ]));
        lines.push(Line::from(vec![
            Span::styled("Disk R: ", Style::default().fg(theme().muted)),
            Span::styled(
                stats.disk_read_display(),
                Style::default().fg(theme().green),
            ),
        ]));
        lines.push(Line::from(vec![
            Span::styled("Disk W: ", Style::default().fg(theme().muted)),
            Span::styled(
                stats.disk_write_display(),
                Style::default().fg(theme().yellow),
            ),
        ]));
    }

    // Disabled indicator
    if let Ok(daemon_id_parsed) = DaemonId::parse(daemon_id)
        && app.is_disabled(&daemon_id_parsed)
    {
        lines.push(Line::from(""));
        lines.push(Line::from(vec![Span::styled(
            "DISABLED",
            Style::default().fg(theme().red).bold(),
        )]));
    }

    let panel = Paragraph::new(lines).block(
        Block::default()
            .title(" Info ")
            .title_style(Style::default().fg(theme().orange).bold())
            .borders(Borders::ALL)
            .border_style(Style::default().fg(theme().faint)),
    );
    f.render_widget(panel, area);
}

/// Draw compact daemon header (for expanded logs mode)
fn draw_daemon_header_compact(f: &mut Frame, area: Rect, app: &App, daemon_id: &str) {
    let daemon = app.daemons.iter().find(|d| d.id.qualified() == daemon_id);

    let mut spans = vec![Span::styled(
        daemon_id,
        Style::default().fg(theme().orange).bold(),
    )];

    if let Some(d) = daemon {
        let (status_text, status_color) = status_display(&d.status);
        spans.push(Span::raw("  "));
        spans.push(Span::styled(status_text, Style::default().fg(status_color)));

        if let Some(pid) = d.pid
            && let Some(stats) = app.get_stats(pid)
        {
            spans.push(Span::raw("  "));
            spans.push(Span::styled(
                format!(
                    "CPU: {:.1}%  Mem: {}",
                    stats.cpu_percent,
                    stats.memory_display()
                ),
                Style::default().fg(theme().muted),
            ));
        }
    }

    spans.push(Span::raw("  "));
    spans.push(Span::styled(
        "[expanded]",
        Style::default().fg(theme().faint).italic(),
    ));

    let header = Paragraph::new(Line::from(spans))
        .alignment(Alignment::Center)
        .block(
            Block::default()
                .borders(Borders::BOTTOM)
                .border_style(Style::default().fg(theme().faint)),
        );
    f.render_widget(header, area);
}

/// Draw resource usage charts (CPU, Memory, Disk I/O)
fn draw_charts(f: &mut Frame, area: Rect, app: &App, daemon_id: &str) {
    let chunks = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Ratio(1, 3),
            Constraint::Ratio(1, 3),
            Constraint::Ratio(1, 3),
        ])
        .split(area);

    let history = if let Ok(daemon_id_parsed) = DaemonId::parse(daemon_id) {
        app.get_stats_history(&daemon_id_parsed)
    } else {
        None
    };

    draw_cpu_chart(f, chunks[0], history);
    draw_memory_chart(f, chunks[1], history);
    draw_disk_chart(f, chunks[2], history);
}

/// Draw CPU usage chart
fn draw_cpu_chart(f: &mut Frame, area: Rect, history: Option<&StatsHistory>) {
    let values = history.map(|h| h.cpu_values()).unwrap_or_default();
    let current = values.last().copied().unwrap_or(0.0);
    let color = cpu_color(current);

    // Convert to (x, y) data points for the chart
    let data: Vec<(f64, f64)> = values
        .iter()
        .enumerate()
        .map(|(i, &v)| (i as f64, v as f64))
        .collect();

    let datasets = vec![
        Dataset::default()
            .marker(symbols::Marker::Braille)
            .graph_type(GraphType::Line)
            .style(Style::default().fg(color))
            .data(&data),
    ];

    let x_max = data.len().max(1) as f64;

    let chart = Chart::new(datasets)
        .block(
            Block::default()
                .title(format!(" CPU {current:.1}% "))
                .title_style(Style::default().fg(theme().orange).bold())
                .borders(Borders::ALL)
                .border_style(Style::default().fg(theme().faint)),
        )
        .x_axis(
            Axis::default()
                .bounds([0.0, x_max])
                .style(Style::default().fg(theme().faint)),
        )
        .y_axis(
            Axis::default()
                .bounds([0.0, 100.0])
                .labels(vec![Line::from("0"), Line::from("50"), Line::from("100")])
                .style(Style::default().fg(theme().faint)),
        );

    f.render_widget(chart, area);
}

/// Draw memory usage chart
fn draw_memory_chart(f: &mut Frame, area: Rect, history: Option<&StatsHistory>) {
    let values = history.map(|h| h.memory_values()).unwrap_or_default();
    let current = values.last().copied().unwrap_or(0);
    let max_val = values.iter().copied().max().unwrap_or(1).max(1) as f64;
    let color = memory_color(current);

    // Convert to (x, y) data points for the chart (in MB for readability)
    let data: Vec<(f64, f64)> = values
        .iter()
        .enumerate()
        .map(|(i, &v)| (i as f64, v as f64 / (1024.0 * 1024.0)))
        .collect();

    let datasets = vec![
        Dataset::default()
            .marker(symbols::Marker::Braille)
            .graph_type(GraphType::Line)
            .style(Style::default().fg(color))
            .data(&data),
    ];

    let x_max = data.len().max(1) as f64;
    let y_max = (max_val / (1024.0 * 1024.0)).max(1.0);

    let chart = Chart::new(datasets)
        .block(
            Block::default()
                .title(format!(" Mem {} ", format_memory(current)))
                .title_style(Style::default().fg(theme().orange).bold())
                .borders(Borders::ALL)
                .border_style(Style::default().fg(theme().faint)),
        )
        .x_axis(
            Axis::default()
                .bounds([0.0, x_max])
                .style(Style::default().fg(theme().faint)),
        )
        .y_axis(
            Axis::default()
                .bounds([0.0, y_max])
                .labels(vec![
                    Line::from("0"),
                    Line::from(format!("{}M", (y_max / 2.0) as u64)),
                    Line::from(format!("{}M", y_max as u64)),
                ])
                .style(Style::default().fg(theme().faint)),
        );

    f.render_widget(chart, area);
}

/// Draw disk I/O chart (read and write as separate lines)
fn draw_disk_chart(f: &mut Frame, area: Rect, history: Option<&StatsHistory>) {
    let read_values = history.map(|h| h.disk_read_values()).unwrap_or_default();
    let write_values = history.map(|h| h.disk_write_values()).unwrap_or_default();

    let current_read = read_values.last().copied().unwrap_or(0);
    let current_write = write_values.last().copied().unwrap_or(0);

    // Convert to (x, y) data points for the chart (in KB/s)
    let read_data: Vec<(f64, f64)> = read_values
        .iter()
        .enumerate()
        .map(|(i, &v)| (i as f64, v as f64 / 1024.0))
        .collect();

    let write_data: Vec<(f64, f64)> = write_values
        .iter()
        .enumerate()
        .map(|(i, &v)| (i as f64, v as f64 / 1024.0))
        .collect();

    let max_read = read_values.iter().copied().max().unwrap_or(1) as f64 / 1024.0;
    let max_write = write_values.iter().copied().max().unwrap_or(1) as f64 / 1024.0;
    let y_max = max_read.max(max_write).max(1.0);

    let datasets = vec![
        Dataset::default()
            .name("R")
            .marker(symbols::Marker::Braille)
            .graph_type(GraphType::Line)
            .style(Style::default().fg(theme().green))
            .data(&read_data),
        Dataset::default()
            .name("W")
            .marker(symbols::Marker::Braille)
            .graph_type(GraphType::Line)
            .style(Style::default().fg(theme().yellow))
            .data(&write_data),
    ];

    let x_max = read_data.len().max(write_data.len()).max(1) as f64;

    // Build title with current rates
    let title = format!(
        " Disk R:{} W:{} ",
        format_rate(current_read),
        format_rate(current_write)
    );

    let chart = Chart::new(datasets)
        .block(
            Block::default()
                .title(title)
                .title_style(Style::default().fg(theme().orange).bold())
                .borders(Borders::ALL)
                .border_style(Style::default().fg(theme().faint)),
        )
        .x_axis(
            Axis::default()
                .bounds([0.0, x_max])
                .style(Style::default().fg(theme().faint)),
        )
        .y_axis(
            Axis::default()
                .bounds([0.0, y_max])
                .labels(vec![
                    Line::from("0"),
                    Line::from(format!("{}K", (y_max / 2.0) as u64)),
                    Line::from(format!("{}K", y_max as u64)),
                ])
                .style(Style::default().fg(theme().faint)),
        );

    f.render_widget(chart, area);
}

/// Draw current stats summary
/// Draw the logs panel
fn draw_log_panel(f: &mut Frame, area: Rect, app: &App, daemon_id: &str) {
    let follow_indicator = if app.log_follow { " [follow]" } else { "" };
    let search_indicator = if !app.log_search_matches.is_empty() {
        format!(
            " [{}/{}]",
            app.log_search_current + 1,
            app.log_search_matches.len()
        )
    } else {
        String::new()
    };
    let title = format!(" Logs: {daemon_id}{follow_indicator}{search_indicator} ");

    let log_skip = app.log_scroll.saturating_sub(LOG_VIEWPORT_MAX_LINES);
    let log_take = app.log_scroll.clamp(1, LOG_VIEWPORT_MAX_LINES);

    let visible_height = area.height.saturating_sub(2) as usize;
    let mut visible_lines: Vec<Line> = app
        .log_content
        .iter()
        .enumerate()
        .skip(log_skip)
        .take(log_take)
        .map(|(line_idx, line)| (line_idx, clean_log_line(line)))
        .map(|(line_idx, line)| highlight_log_line(line, line_idx, app))
        .collect();
    if visible_lines.len() < LOG_VIEWPORT_MAX_LINES {
        let padding = LOG_VIEWPORT_MAX_LINES - visible_lines.len();
        let mut padding_vec = std::iter::repeat_n(Line::from(""), padding).collect::<Vec<Line>>();
        padding_vec.extend(visible_lines);
        visible_lines = padding_vec;
    }

    let block = Block::default()
        .title(title)
        .title_style(Style::default().fg(theme().red).bold())
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme().red));
    let inner_width = block.inner(area).width;
    let logs = Paragraph::new(visible_lines)
        .block(block)
        .wrap(Wrap { trim: false });
    let line_count = logs.line_count(inner_width);
    let logs = logs.scroll(((line_count as u16).saturating_sub(area.height), 0));

    f.render_widget(logs, area);

    // Render scrollbar if there are more lines than visible
    let total_lines = app.log_content.len();
    if total_lines > visible_height {
        let mut scrollbar_state = ScrollbarState::new(total_lines).position(app.log_scroll);
        let scrollbar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
            .begin_symbol(Some("▲"))
            .end_symbol(Some("▼"))
            .track_symbol(Some("│"))
            .thumb_symbol("█")
            .style(Style::default().fg(theme().muted));
        f.render_stateful_widget(
            scrollbar,
            area.inner(Margin {
                vertical: 1,
                horizontal: 0,
            }),
            &mut scrollbar_state,
        );
    }
}

/// Get color for CPU usage
fn cpu_color(percent: f32) -> Color {
    if percent >= 90.0 {
        theme().red
    } else if percent >= 70.0 {
        theme().orange
    } else if percent >= 50.0 {
        theme().yellow
    } else {
        theme().green
    }
}

/// Get color for memory usage
fn memory_color(bytes: u64) -> Color {
    if bytes > 2 * 1024 * 1024 * 1024 {
        theme().red // > 2GB
    } else if bytes > 1024 * 1024 * 1024 {
        theme().orange // > 1GB
    } else if bytes > 512 * 1024 * 1024 {
        theme().yellow // > 512MB
    } else {
        theme().green
    }
}

/// Format memory in human-readable form
fn format_memory(bytes: u64) -> String {
    let precision = if bytes >= humanbyte::GIB { 2 } else { 1 };
    humanbyte::to_string_with_precision(bytes, humanbyte::Format::IECShort, precision)
}

/// Format bytes per second rate
fn format_rate(bytes: u64) -> String {
    format!(
        "{}/s",
        humanbyte::to_string(bytes, humanbyte::Format::IECShort)
    )
}

fn draw_log_search_bar(f: &mut Frame, area: Rect, app: &App) {
    let search_text = if app.log_search_active {
        format!("/{}_", app.log_search_query)
    } else {
        format!("/{}", app.log_search_query)
    };

    let match_info = if !app.log_search_matches.is_empty() {
        format!(" ({} matches)", app.log_search_matches.len())
    } else if !app.log_search_query.is_empty() {
        " (no matches)".to_string()
    } else {
        String::new()
    };

    let search_bar = Paragraph::new(format!("{search_text}{match_info}"))
        .style(if app.log_search_active {
            Style::default().fg(theme().fg)
        } else {
            Style::default().fg(theme().muted)
        })
        .block(
            Block::default()
                .title(" Search Logs ")
                .title_style(Style::default().fg(theme().orange).bold())
                .borders(Borders::ALL)
                .border_style(if app.log_search_active {
                    Style::default().fg(theme().orange)
                } else {
                    Style::default().fg(theme().muted)
                }),
        );
    f.render_widget(search_bar, area);
}

fn clean_log_line(line: &str) -> std::borrow::Cow<'_, str> {
    let replacements = [
        ("\x1b[2J", ""), // Clear screen
        ("\t", "    "),  // Replace tabs with spaces
    ];

    // using COW can avoid one allocation for the first replacement
    // if there are no replacements, it will not allocate at all
    let mut cow_line = std::borrow::Cow::Borrowed(line);
    for (target, replacement) in &replacements {
        if cow_line.contains(target) {
            cow_line = std::borrow::Cow::Owned(cow_line.replace(target, replacement));
        }
    }
    cow_line
}

/// Highlight a log line with syntax coloring and search match highlighting
fn highlight_log_line(line: std::borrow::Cow<str>, line_idx: usize, app: &App) -> Line<'static> {
    let is_match = app.log_search_matches.contains(&line_idx);
    let is_current_match = app
        .log_search_matches
        .get(app.log_search_current)
        .map(|&idx| idx == line_idx)
        .unwrap_or(false);

    // Determine base style based on log level
    let line_lower = line.to_lowercase();
    let base_style = if line_lower.contains("error")
        || line_lower.contains("fatal")
        || line_lower.contains("panic")
    {
        Style::default().fg(theme().red)
    } else if line_lower.contains("warn") {
        Style::default().fg(theme().yellow)
    } else if line_lower.contains("debug") || line_lower.contains("trace") {
        Style::default().fg(theme().faint)
    } else {
        Style::default().fg(theme().fg)
    };

    // Apply search highlight
    let style = if is_current_match {
        base_style.patch(theme().match_current)
    } else if is_match {
        base_style.patch(theme().match_other)
    } else {
        base_style
    };

    // Highlight timestamps (common patterns like 2024-01-15 or HH:MM:SS)
    let mut spans = Vec::new();

    // Simple timestamp detection at start of line (use char-based iteration for UTF-8 safety)
    let chars: Vec<char> = line.chars().collect();
    if chars.len() >= 10 {
        let potential_date: String = chars[..10].iter().collect();
        if potential_date.chars().filter(|c| *c == '-').count() == 2
            && potential_date
                .chars()
                .filter(|c| c.is_ascii_digit())
                .count()
                == 8
        {
            spans.push(Span::styled(
                potential_date,
                Style::default().fg(theme().muted),
            ));
            let remaining: String = chars[10..].iter().collect();
            if !remaining.is_empty() {
                spans.push(Span::styled(remaining, style));
            }
        } else {
            spans.push(Span::styled(line.to_string(), style));
        }
    } else {
        spans.push(Span::styled(line.to_string(), style));
    }

    Line::from(spans)
}

fn draw_message_bar(f: &mut Frame, area: Rect, app: &App) {
    if let Some(msg) = &app.message {
        let message = Paragraph::new(msg.as_str())
            .style(Style::default().fg(theme().green))
            .alignment(Alignment::Center);
        f.render_widget(message, area);
    }
}

fn draw_footer(f: &mut Frame, area: Rect, app: &App) {
    let help_text = match app.view {
        View::Dashboard if app.search_active => "Type to search  Enter:finish  Esc:clear",
        View::Dashboard if app.has_selection() => {
            "Space:toggle  Ctrl+A:all  c:clear  s:start  x:stop  Del:remove  r:restart  d:disable  e:enable"
        }
        View::Dashboard if !app.search_query.is_empty() => {
            "/:search  q/Esc:clear  j/k:nav  Space:select  s:start  a:toggle-avail  p:ports  b:resources  ?:help"
        }
        View::Dashboard => {
            "/:search  q/Esc:quit  j/k:nav  Space:select  s:start  a:toggle-avail  p:ports  b:resources  ?:help"
        }
        View::Logs if app.log_search_active => "Type to search  Enter:finish  Esc:clear",
        View::Logs if !app.log_search_query.is_empty() => {
            "/:search  n/N:next/prev  q/Esc:back  Ctrl+D/U:page  f:follow  e:expand"
        }
        View::Logs if app.logs_expanded => {
            "/:search  q/Esc:back  j/k:scroll  Ctrl+D/U:page  f:follow  e:collapse  g/G:top/btm"
        }
        View::Logs => {
            "/:search  q/Esc:back  j/k:scroll  Ctrl+D/U:page  f:follow  e:expand  g/G:top/btm"
        }
        View::Network if app.network_search_active => "Type to search  Enter:finish  Esc:clear",
        View::Network if !app.network_search_query.is_empty() => {
            "/:search  q/Esc:back  j/k:nav  g/G:top/btm  r:refresh"
        }
        View::Network => "/:search  q/Esc:back  j/k:nav  g/G:top/btm  r:refresh",
        View::Resources => "q/Esc:back  j/k:nav  g/G:top/btm  r:refresh",
        View::Help => "q/Esc/?:close",
        View::Confirm => "y/Enter:confirm  n/Esc:cancel",
        View::Details => "q/Esc/i:close",
        View::ConfigEditor => "Tab/j/k:nav  Enter:edit  Ctrl+S:save  Esc:cancel  D:delete",
        View::ConfigFileSelect => "j/k:nav  Enter:select  Esc:cancel",
    };

    let footer = Paragraph::new(help_text)
        .style(Style::default().fg(theme().muted))
        .alignment(Alignment::Center);
    f.render_widget(footer, area);
}

fn draw_help_overlay(f: &mut Frame, app: &mut App) {
    // A short pane has no room for margins around the help
    let area = if app.compact {
        f.area()
    } else {
        centered_rect(60, 70, f.area())
    };

    // Clear the background
    f.render_widget(Clear, area);

    let help_text = vec![
        Line::from(vec![Span::styled(
            "Keyboard Shortcuts",
            Style::default().fg(theme().orange).bold(),
        )]),
        Line::from(""),
        Line::from(vec![Span::styled(
            "Navigation",
            Style::default().fg(theme().red).bold(),
        )]),
        Line::from("  j / Down    Move selection down"),
        Line::from("  k / Up      Move selection up"),
        Line::from("  l / Enter   View daemon details (charts + logs)"),
        Line::from("  i           Quick daemon info popup"),
        Line::from("  /           Search/filter daemons"),
        Line::from("  S           Cycle sort column"),
        Line::from("  o           Toggle sort order"),
        Line::from("  a           Toggle available daemons"),
        Line::from(""),
        Line::from(vec![Span::styled(
            "Multi-select",
            Style::default().fg(theme().red).bold(),
        )]),
        Line::from("  Space       Toggle selection"),
        Line::from("  Ctrl+A      Select all visible"),
        Line::from("  c           Clear selection"),
        Line::from(""),
        Line::from(vec![Span::styled(
            "Actions",
            Style::default().fg(theme().red).bold(),
        )]),
        Line::from("  s           Start stopped daemon(s)"),
        Line::from("  x           Stop running daemon(s)"),
        Line::from("  Delete      Remove stopped/failed registration(s)"),
        Line::from("  r           Restart daemon(s)"),
        Line::from("  e           Enable disabled daemon(s)"),
        Line::from("  d           Disable daemon(s)"),
        Line::from("  R           Force refresh"),
        Line::from(""),
        Line::from(vec![Span::styled(
            "Config Editor",
            Style::default().fg(theme().red).bold(),
        )]),
        Line::from("  n           New daemon"),
        Line::from("  E           Edit selected daemon config"),
        Line::from(""),
        Line::from(vec![Span::styled(
            "General",
            Style::default().fg(theme().red).bold(),
        )]),
        Line::from("  p           Show network ports view"),
        Line::from("  b           Show resource reservations"),
        Line::from("  ?           Toggle this help"),
        Line::from("  q           Quit / Go back"),
        Line::from("  Ctrl+C      Force quit"),
        Line::from(""),
        Line::from(vec![Span::styled(
            "Details View",
            Style::default().fg(theme().red).bold(),
        )]),
        Line::from("  j / k       Scroll logs up/down"),
        Line::from("  Ctrl+D/U    Page down/up"),
        Line::from("  /           Search in logs"),
        Line::from("  n / N       Next/prev match"),
        Line::from("  f           Toggle follow mode"),
        Line::from("  e           Expand/collapse logs"),
        Line::from("  g / G       Go to top/bottom"),
        Line::from("  q / Esc     Return to dashboard"),
        Line::from(""),
        Line::from(vec![Span::styled(
            "Network View",
            Style::default().fg(theme().red).bold(),
        )]),
        Line::from("  j / k       Navigate up/down"),
        Line::from("  g / G       Go to top/bottom"),
        Line::from("  /           Search/filter processes"),
        Line::from("  r           Refresh list"),
        Line::from("  q / Esc     Return to dashboard"),
        Line::from(""),
        Line::from(vec![Span::styled(
            "Resources View",
            Style::default().fg(theme().red).bold(),
        )]),
        Line::from("  j / k       Navigate up/down"),
        Line::from("  g / G       Go to top/bottom"),
        Line::from("  r           Refresh list"),
        Line::from("  q / Esc     Return to dashboard"),
    ];

    let max_scroll = u16::try_from(help_text.len())
        .unwrap_or(u16::MAX)
        .saturating_sub(area.height.saturating_sub(2));
    app.help_scroll = app.help_scroll.min(max_scroll);
    let title = if max_scroll > 0 {
        " Help — j/k:scroll  q:close "
    } else {
        " Help "
    };

    let help = Paragraph::new(help_text)
        .scroll((app.help_scroll, 0))
        .block(
            Block::default()
                .title(title)
                .title_style(Style::default().fg(theme().orange).bold())
                .borders(Borders::ALL)
                .border_style(Style::default().fg(theme().red)),
        )
        .style(theme().overlay);

    f.render_widget(help, area);
}

fn draw_loading_overlay(f: &mut Frame, app: &App) {
    let mut area = centered_rect(40, 20, f.area());
    if app.compact {
        area.height = f.area().height.min(3);
        area.y = f.area().y + (f.area().height - area.height) / 2;
    }

    // Clear the background
    f.render_widget(Clear, area);

    let text = app.loading_text.as_deref().unwrap_or("Loading...");

    let mut content = vec![
        Line::from(""),
        Line::from(vec![Span::styled(
            text,
            Style::default().fg(theme().orange).bold(),
        )]),
        Line::from(""),
    ];

    if app.compact {
        content.remove(0);
    }

    let loading = Paragraph::new(content)
        .alignment(Alignment::Center)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(theme().red)),
        )
        .style(theme().danger);

    f.render_widget(loading, area);
}

fn draw_confirm_overlay(f: &mut Frame, app: &App) {
    let mut area = centered_rect(50, 30, f.area());
    if app.compact {
        // A percentage of a short pane would cut off the y/n hint
        area.height = f.area().height.min(5);
        area.y = f.area().y + (f.area().height - area.height) / 2;
    }

    // Clear the background
    f.render_widget(Clear, area);

    let (action_text, target_text) = match &app.pending_action {
        Some(PendingAction::Stop(id)) => ("Stop", format!("daemon '{id}'")),
        Some(PendingAction::Restart(id)) => ("Restart", format!("daemon '{id}'")),
        Some(PendingAction::Disable(id)) => ("Disable", format!("daemon '{id}'")),
        Some(PendingAction::BatchStop(ids)) => ("Stop", format!("{} daemons", ids.len())),
        Some(PendingAction::BatchRestart(ids)) => ("Restart", format!("{} daemons", ids.len())),
        Some(PendingAction::BatchDisable(ids)) => ("Disable", format!("{} daemons", ids.len())),
        Some(PendingAction::Clean(ids)) => (
            "Remove",
            format!("{} stopped/failed daemon registration(s)", ids.len()),
        ),
        Some(PendingAction::DeleteDaemon { id, .. }) => {
            ("Delete", format!("daemon '{id}' from config"))
        }
        Some(PendingAction::DiscardEditorChanges) => ("Discard", "unsaved changes".to_string()),
        None => ("Unknown", "unknown".to_string()),
    };

    let mut text = vec![
        Line::from(""),
        Line::from(vec![
            Span::styled(action_text, Style::default().fg(theme().orange).bold()),
            Span::raw(" "),
            Span::styled(target_text, Style::default().fg(theme().fg).bold()),
            Span::raw("?"),
        ]),
        Line::from(""),
        Line::from(""),
        Line::from(vec![
            Span::styled("y", Style::default().fg(theme().green).bold()),
            Span::raw(" / "),
            Span::styled("Enter", Style::default().fg(theme().green).bold()),
            Span::raw(" to confirm, "),
            Span::styled("n", Style::default().fg(theme().red).bold()),
            Span::raw(" / "),
            Span::styled("Esc", Style::default().fg(theme().red).bold()),
            Span::raw(" to cancel"),
        ]),
    ];

    if app.compact {
        // Keep just the question, a spacer and the keys
        text.remove(3);
        text.remove(0);
        // Four rows leave two inside the borders: drop the spacer too
        if area.height < 5 {
            text.remove(1);
        }
    }

    let confirm = Paragraph::new(text)
        .alignment(Alignment::Center)
        .block(
            Block::default()
                .title(" Confirm ")
                .title_style(Style::default().fg(theme().orange).bold())
                .borders(Borders::ALL)
                .border_style(Style::default().fg(theme().red)),
        )
        .style(theme().danger);

    f.render_widget(confirm, area);
}

fn draw_details_overlay(f: &mut Frame, app: &App) {
    let area = centered_rect(70, 80, f.area());

    // Clear the background
    f.render_widget(Clear, area);

    let daemon_id = app
        .details_daemon_id
        .as_ref()
        .map(|d: &DaemonId| d.qualified())
        .unwrap_or_else(|| "unknown".to_string());
    let daemon_id = daemon_id.as_str();

    // Get daemon info
    let daemon = app.daemons.iter().find(|d| d.id.qualified() == daemon_id);
    let daemon_id_parsed = DaemonId::parse(daemon_id).ok();
    let (daemon_config, config_error) = match PitchforkToml::all_merged() {
        Ok(config) => (
            daemon_id_parsed
                .as_ref()
                .and_then(|id| config.daemons.get(id))
                .cloned(),
            None,
        ),
        Err(e) => (None, Some(e.to_string())),
    };

    let mut lines = vec![
        Line::from(vec![Span::styled(
            daemon_id,
            Style::default().fg(theme().orange).bold(),
        )]),
        Line::from(""),
    ];

    if let Some(err) = config_error {
        lines.push(Line::from(vec![
            Span::styled("Config error: ", Style::default().fg(theme().red).bold()),
            Span::raw(err),
        ]));
        lines.push(Line::from(""));
    }

    // Status info
    if let Some(d) = daemon {
        lines.push(Line::from(vec![
            Span::styled("Status: ", Style::default().fg(theme().muted)),
            Span::styled(
                format!("{:?}", d.status),
                Style::default().fg(match &d.status {
                    crate::daemon_status::DaemonStatus::Running => theme().green,
                    crate::daemon_status::DaemonStatus::Stopped => theme().muted,
                    crate::daemon_status::DaemonStatus::Completed => theme().dim_green,
                    crate::daemon_status::DaemonStatus::Waiting => theme().yellow,
                    crate::daemon_status::DaemonStatus::Stopping => theme().yellow,
                    crate::daemon_status::DaemonStatus::Restarting => theme().yellow,
                    _ => theme().red,
                }),
            ),
        ]));

        if let Some(ps) = &d.program_status {
            lines.push(Line::from(vec![
                Span::styled("Activity: ", Style::default().fg(theme().muted)),
                Span::styled(ps.summary(), Style::default().fg(theme().cyan)),
            ]));
        }

        if let Some(pid) = d.pid {
            lines.push(Line::from(vec![
                Span::styled("PID: ", Style::default().fg(theme().muted)),
                Span::styled(pid.to_string(), Style::default().fg(theme().fg)),
            ]));

            if let Some(stats) = app.get_stats(pid) {
                lines.push(Line::from(vec![
                    Span::styled("CPU: ", Style::default().fg(theme().muted)),
                    Span::styled(stats.cpu_display(), Style::default().fg(theme().fg)),
                    Span::raw("  "),
                    Span::styled("Memory: ", Style::default().fg(theme().muted)),
                    Span::styled(stats.memory_display(), Style::default().fg(theme().fg)),
                    Span::raw("  "),
                    Span::styled("Uptime: ", Style::default().fg(theme().muted)),
                    Span::styled(stats.uptime_display(), Style::default().fg(theme().fg)),
                ]));
            }
        }

        if let Some(err) = d.status.error_message() {
            lines.push(Line::from(""));
            lines.push(Line::from(vec![
                Span::styled("Error: ", Style::default().fg(theme().red)),
                Span::styled(err, Style::default().fg(theme().red)),
            ]));
        }
    }

    // Config info
    if let Some(cfg) = daemon_config {
        lines.push(Line::from(""));
        lines.push(Line::from(vec![Span::styled(
            "Configuration",
            Style::default().fg(theme().red).bold(),
        )]));

        lines.push(Line::from(vec![
            Span::styled("Command: ", Style::default().fg(theme().muted)),
            Span::styled(cfg.run.to_string(), Style::default().fg(theme().fg)),
        ]));

        // Show ports - use daemon's resolved ports if running, otherwise config ports
        let ports_to_show = daemon
            .filter(|d| !d.resolved_port.is_empty())
            .map(|d| d.resolved_port.clone())
            .unwrap_or_else(|| {
                cfg.port
                    .as_ref()
                    .map(|p| p.expect.clone())
                    .unwrap_or_default()
            });

        if !ports_to_show.is_empty() {
            let port_str = ports_to_show
                .iter()
                .map(|p| p.to_string())
                .collect::<Vec<_>>()
                .join(", ");
            let port_label = if ports_to_show.len() == 1 {
                "Port: "
            } else {
                "Ports: "
            };
            lines.push(Line::from(vec![
                Span::styled(port_label, Style::default().fg(theme().muted)),
                Span::styled(port_str, Style::default().fg(theme().fg)),
            ]));
        }

        if let Some(cron) = &cfg.cron {
            lines.push(Line::from(vec![
                Span::styled("Cron: ", Style::default().fg(theme().muted)),
                Span::styled(cron.schedule.clone(), Style::default().fg(theme().fg)),
                Span::raw(" (retrigger: "),
                Span::styled(
                    format!("{:?}", cron.retrigger),
                    Style::default().fg(theme().fg),
                ),
                Span::raw(")"),
            ]));
            // A scheduled daemon sits at `stopped` between runs, so the
            // schedule alone does not say whether it is still live. The
            // timing comes from state, which a config-only daemon the
            // supervisor has not seen yet does not have.
            if let Some(d) = daemon {
                let now = chrono::Local::now();
                // Timestamp only: the status line above already carries how
                // the daemon last exited, attributed to the run it describes.
                let (last, last_color) = match d.last_cron_run {
                    Some(t) => (format_at(t, now, false), theme().fg),
                    None => ("never".to_string(), theme().muted),
                };
                lines.push(Line::from(vec![
                    Span::styled("Last run: ", Style::default().fg(theme().muted)),
                    Span::styled(last, Style::default().fg(last_color)),
                ]));
                if let Some(t) = d.next_cron_run(now) {
                    lines.push(Line::from(vec![
                        Span::styled("Next run: ", Style::default().fg(theme().muted)),
                        Span::styled(format_at(t, now, true), Style::default().fg(theme().fg)),
                    ]));
                }
            }
        }

        if cfg.retry.count() > 0 {
            lines.push(Line::from(vec![
                Span::styled("Retry: ", Style::default().fg(theme().muted)),
                Span::styled(cfg.retry.to_string(), Style::default().fg(theme().fg)),
                if cfg.retry.is_infinite() {
                    Span::raw("")
                } else {
                    Span::raw(" attempts")
                },
            ]));
        }

        if let Some(delay) = cfg.ready_delay {
            lines.push(Line::from(vec![
                Span::styled("Ready delay: ", Style::default().fg(theme().muted)),
                Span::styled(format!("{delay}s"), Style::default().fg(theme().fg)),
            ]));
        }

        if let Some(output) = &cfg.ready_output {
            lines.push(Line::from(vec![
                Span::styled("Ready output: ", Style::default().fg(theme().muted)),
                Span::styled(output.pattern.clone(), Style::default().fg(theme().fg)),
            ]));
        }

        if let Some(http) = &cfg.ready_http {
            lines.push(Line::from(vec![
                Span::styled("Ready HTTP: ", Style::default().fg(theme().muted)),
                Span::styled(http.to_string(), Style::default().fg(theme().fg)),
            ]));
        }

        if let Some(cmd) = &cfg.health_cmd {
            lines.push(Line::from(vec![
                Span::styled("Health cmd: ", Style::default().fg(theme().muted)),
                Span::styled(cmd.to_string(), Style::default().fg(theme().fg)),
            ]));
        }

        if let Some(http) = &cfg.health_http {
            lines.push(Line::from(vec![
                Span::styled("Health HTTP: ", Style::default().fg(theme().muted)),
                Span::styled(http.to_string(), Style::default().fg(theme().fg)),
            ]));
        }

        if let Some(port) = &cfg.health_port {
            lines.push(Line::from(vec![
                Span::styled("Health port: ", Style::default().fg(theme().muted)),
                Span::styled(port.to_string(), Style::default().fg(theme().fg)),
            ]));
        }

        if cfg.boot_start.unwrap_or(false) {
            lines.push(Line::from(vec![
                Span::styled("Boot start: ", Style::default().fg(theme().muted)),
                Span::styled("enabled", Style::default().fg(theme().green)),
            ]));
        }
    } else {
        lines.push(Line::from(""));
        lines.push(Line::from(vec![Span::styled(
            "No configuration found in pitchfork.toml",
            Style::default().fg(theme().muted).italic(),
        )]));
    }

    // Disabled status
    if let Some(ref id) = daemon_id_parsed
        && app.is_disabled(id)
    {
        lines.push(Line::from(""));
        lines.push(Line::from(vec![Span::styled(
            "This daemon is DISABLED",
            Style::default().fg(theme().red).bold(),
        )]));
    }

    let details = Paragraph::new(lines)
        .block(
            Block::default()
                .title(" Daemon Details ")
                .title_style(Style::default().fg(theme().orange).bold())
                .borders(Borders::ALL)
                .border_style(Style::default().fg(theme().red)),
        )
        .style(theme().overlay);

    f.render_widget(details, area);
}

fn centered_rect(percent_x: u16, percent_y: u16, area: Rect) -> Rect {
    let popup_layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - percent_y) / 2),
            Constraint::Percentage(percent_y),
            Constraint::Percentage((100 - percent_y) / 2),
        ])
        .split(area);

    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(popup_layout[1])[1]
}

fn draw_config_editor_overlay(f: &mut Frame, app: &App) {
    let editor = match &app.editor_state {
        Some(e) => e,
        None => return,
    };

    let area = centered_rect(70, 85, f.area());
    f.render_widget(Clear, area);

    let title = match &editor.mode {
        EditMode::Create => " New Daemon ",
        EditMode::Edit { .. } => " Edit Daemon ",
    };

    // Split into header and body
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3), // Daemon ID
            Constraint::Length(1), // Config path
            Constraint::Min(0),    // Form fields
            Constraint::Length(2), // Footer
        ])
        .split(area);

    // Daemon ID header
    let id_style = if editor.daemon_id_editing {
        Style::default().fg(theme().orange).bold()
    } else {
        Style::default().fg(theme().fg)
    };

    let id_display = if editor.daemon_id_editing {
        format!("Name: {}█", editor.daemon_id)
    } else if editor.daemon_id.is_empty() {
        "Name: (press 'i' to edit name)".to_string()
    } else {
        format!("Name: {}", editor.daemon_id)
    };

    // Append error if present
    let id_display = if let Some(err) = &editor.daemon_id_error {
        format!("{id_display} [{err}]")
    } else {
        id_display
    };

    let id_style = if editor.daemon_id_error.is_some() {
        Style::default().fg(theme().red).bold()
    } else {
        id_style
    };

    let header = Paragraph::new(id_display)
        .style(id_style)
        .block(
            Block::default()
                .title(title)
                .title_style(Style::default().fg(theme().orange).bold())
                .borders(Borders::ALL)
                .border_style(Style::default().fg(theme().red)),
        )
        .style(theme().overlay);
    f.render_widget(header, chunks[0]);

    // Config path
    let path_str = editor.config_path.display().to_string();
    let path_display = truncate_path_end(&path_str, 60);
    let path_line = Paragraph::new(format!("  Config: {path_display}"))
        .style(theme().overlay.fg(theme().muted));
    f.render_widget(path_line, chunks[1]);

    // Form fields
    let mut lines: Vec<Line> = Vec::new();

    for (i, field) in editor.fields.iter().enumerate() {
        let is_focused = i == editor.focused_field && !editor.daemon_id_editing;

        // Field label
        let focus_indicator = if is_focused { "▶ " } else { "  " };
        let required_marker = if field.required { "*" } else { "" };
        let label_style = if is_focused {
            Style::default().fg(theme().orange).bold()
        } else {
            Style::default().fg(theme().muted)
        };

        lines.push(Line::from(vec![
            Span::styled(focus_indicator, Style::default().fg(theme().orange)),
            Span::styled(field.label, label_style),
            Span::styled(required_marker, Style::default().fg(theme().red)),
        ]));

        // Field value
        let value_line = render_field_value(field, is_focused && field.editing);
        lines.push(value_line);

        // Error message if any
        if let Some(error) = &field.error {
            lines.push(Line::from(vec![
                Span::raw("    "),
                Span::styled(format!("⚠ {error}"), Style::default().fg(theme().red)),
            ]));
        }

        // Add spacing between fields
        lines.push(Line::from(""));
    }

    let form = Paragraph::new(lines)
        .block(
            Block::default()
                .title(" Configuration ")
                .title_style(Style::default().fg(theme().orange).bold())
                .borders(Borders::ALL)
                .border_style(Style::default().fg(theme().faint)),
        )
        .style(theme().overlay);
    f.render_widget(form, chunks[2]);

    // Footer with keybindings
    let footer_text = if editor.is_editing() {
        "Enter: Confirm | Esc: Cancel editing"
    } else {
        match &editor.mode {
            EditMode::Create => {
                "Tab/j/k: Navigate | Enter: Edit | Space: Toggle | Ctrl+S: Save | q: Cancel"
            }
            EditMode::Edit { .. } => {
                "Tab/j/k: Navigate | Enter: Edit | Space: Toggle | Ctrl+S: Save | D: Delete | q: Cancel"
            }
        }
    };

    let footer = Paragraph::new(footer_text)
        .alignment(Alignment::Center)
        .style(theme().overlay.fg(theme().muted));
    f.render_widget(footer, chunks[3]);
}

fn render_field_value(field: &crate::tui::app::FormField, is_editing: bool) -> Line<'static> {
    let cursor = if is_editing { "█" } else { "" };

    match &field.value {
        FormFieldValue::Text(s) => {
            let display = if s.is_empty() && !is_editing {
                Span::styled("(empty)", Style::default().fg(theme().faint).italic())
            } else {
                Span::styled(format!("{s}{cursor}"), Style::default().fg(theme().fg))
            };
            Line::from(vec![Span::raw("    "), display])
        }
        FormFieldValue::OptionalText(opt) => {
            let display = match opt {
                Some(s) => Span::styled(format!("{s}{cursor}"), Style::default().fg(theme().fg)),
                None if is_editing => {
                    Span::styled(cursor.to_string(), Style::default().fg(theme().fg))
                }
                None => Span::styled("(not set)", Style::default().fg(theme().faint).italic()),
            };
            Line::from(vec![Span::raw("    "), display])
        }
        FormFieldValue::Number(n) => {
            let display = if is_editing {
                Span::styled(format!("{n}{cursor}"), Style::default().fg(theme().fg))
            } else {
                Span::styled(n.to_string(), Style::default().fg(theme().fg))
            };
            Line::from(vec![Span::raw("    "), display])
        }
        FormFieldValue::OptionalNumber(opt) => {
            let display = match opt {
                Some(n) => Span::styled(format!("{n}{cursor}"), Style::default().fg(theme().fg)),
                None if is_editing => {
                    Span::styled(cursor.to_string(), Style::default().fg(theme().fg))
                }
                None => Span::styled("(not set)", Style::default().fg(theme().faint).italic()),
            };
            Line::from(vec![Span::raw("    "), display])
        }
        FormFieldValue::OptionalPort(opt) => {
            let display = match opt {
                Some(p) => Span::styled(format!("{p}{cursor}"), Style::default().fg(theme().fg)),
                None if is_editing => {
                    Span::styled(cursor.to_string(), Style::default().fg(theme().fg))
                }
                None => Span::styled("(not set)", Style::default().fg(theme().faint).italic()),
            };
            Line::from(vec![Span::raw("    "), display])
        }
        FormFieldValue::Boolean(b) => {
            let checkbox = if *b { "[x]" } else { "[ ]" };
            let color = if *b { theme().green } else { theme().muted };
            Line::from(vec![
                Span::raw("    "),
                Span::styled(checkbox, Style::default().fg(color)),
            ])
        }
        FormFieldValue::OptionalBoolean(opt) => {
            let (checkbox, color) = match opt {
                Some(true) => ("[x] Yes", theme().green),
                Some(false) => ("[ ] No", theme().muted),
                None => ("[-] (not set)", theme().faint),
            };
            Line::from(vec![
                Span::raw("    "),
                Span::styled(checkbox, Style::default().fg(color)),
            ])
        }
        FormFieldValue::AutoBehavior(v) => {
            let has_start = v.contains(&PitchforkTomlAuto::Start);
            let has_stop = v.contains(&PitchforkTomlAuto::Stop);

            let start_box = if has_start { "[x]" } else { "[ ]" };
            let stop_box = if has_stop { "[x]" } else { "[ ]" };

            Line::from(vec![
                Span::raw("    "),
                Span::styled(
                    start_box,
                    Style::default().fg(if has_start {
                        theme().green
                    } else {
                        theme().muted
                    }),
                ),
                Span::raw(" Start  "),
                Span::styled(
                    stop_box,
                    Style::default().fg(if has_stop {
                        theme().green
                    } else {
                        theme().muted
                    }),
                ),
                Span::raw(" Stop"),
            ])
        }
        FormFieldValue::Retrigger(r) => {
            let options = [
                ("Finish", CronRetrigger::Finish),
                ("Always", CronRetrigger::Always),
                ("Success", CronRetrigger::Success),
                ("Fail", CronRetrigger::Fail),
            ];

            let mut spans = vec![Span::raw("    ")];
            for (name, val) in &options {
                let style = if r == val {
                    Style::default().fg(theme().green).bold()
                } else {
                    Style::default().fg(theme().muted)
                };
                spans.push(Span::styled(format!("{name} "), style));
            }
            Line::from(spans)
        }
        FormFieldValue::StringList(v) => {
            let display = if v.is_empty() && !is_editing {
                Span::styled("(none)", Style::default().fg(theme().faint).italic())
            } else {
                let text = v.join(", ");
                Span::styled(format!("{text}{cursor}"), Style::default().fg(theme().fg))
            };
            Line::from(vec![Span::raw("    "), display])
        }
    }
}

fn draw_file_select_overlay(f: &mut Frame, app: &App) {
    let selector = match &app.file_selector {
        Some(s) => s,
        None => return,
    };

    let area = centered_rect(60, 50, f.area());
    f.render_widget(Clear, area);

    let mut lines: Vec<Line> = vec![
        Line::from(vec![Span::styled(
            "Select a config file for the new daemon:",
            Style::default().fg(theme().orange),
        )]),
        Line::from(""),
    ];

    for (i, path) in selector.files.iter().enumerate() {
        let is_selected = i == selector.selected;
        let indicator = if is_selected { "▶ " } else { "  " };

        let path_str = path.display().to_string();
        let display_path = truncate_path_end(&path_str, 50);

        let exists_marker = if path.exists() { "" } else { " (new)" };

        let style = if is_selected {
            Style::default().fg(theme().orange).bold()
        } else {
            Style::default().fg(theme().fg)
        };

        lines.push(Line::from(vec![
            Span::styled(indicator, Style::default().fg(theme().orange)),
            Span::styled(display_path, style),
            Span::styled(exists_marker, Style::default().fg(theme().cyan)),
        ]));
    }

    lines.push(Line::from(""));
    lines.push(Line::from(vec![Span::styled(
        "j/k: Navigate | Enter: Select | q: Cancel",
        Style::default().fg(theme().muted),
    )]));

    let popup = Paragraph::new(lines)
        .block(
            Block::default()
                .title(" Select Config File ")
                .title_style(Style::default().fg(theme().orange).bold())
                .borders(Borders::ALL)
                .border_style(Style::default().fg(theme().red)),
        )
        .style(theme().overlay);

    f.render_widget(popup, area);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::Daemon;
    use crate::daemon_list::NamespaceFilter;
    use ratatui::backend::TestBackend;

    /// A compact app with `count` running daemons in one namespace.
    fn compact_app(count: usize) -> App {
        theme_init();
        let mut app = App::new(NamespaceFilter::default());
        app.compact = true;
        app.daemons = (0..count)
            .map(|i| Daemon {
                id: DaemonId::parse(&format!("proj/d{i:02}")).unwrap(),
                status: DaemonStatus::Running,
                ..Default::default()
            })
            .collect();
        app
    }

    fn theme_init() {
        let theme = crate::tui::theme::resolve("auto", &Default::default()).unwrap();
        crate::tui::theme::init(theme);
    }

    /// Draw into a pane of the given height and return its lines.
    fn render(app: &mut App, height: u16) -> Vec<String> {
        let mut terminal = Terminal::new(TestBackend::new(100, height)).unwrap();
        terminal.draw(|f| draw(f, app)).unwrap();
        let buffer = terminal.backend().buffer();
        buffer
            .content()
            .chunks(usize::from(buffer.area.width))
            .map(|line| line.iter().map(|cell| cell.symbol()).collect())
            .collect()
    }

    #[test]
    fn compact_fits_eight_daemons_in_a_fifteen_row_pane() {
        let mut app = compact_app(8);
        let lines = render(&mut app, 15);
        assert!(
            lines[0].contains("Daemons — proj · 8 running"),
            "{lines:#?}"
        );
        assert!(lines[2].contains("d00"), "{lines:#?}");
        assert!(lines[9].contains("d07"), "{lines:#?}");
        let screen = lines.join("\n");
        assert!(!screen.contains("pitchfork"), "{screen}");
        assert!(!screen.contains("?:help"), "{screen}");
        assert_eq!(app.table_rows_area.y, 2);
    }

    #[test]
    fn compact_message_does_not_take_a_row() {
        let mut app = compact_app(1);
        app.message = Some("Stopped proj/d00".to_string());
        let lines = render(&mut app, 8);
        assert!(lines[7].contains("└"), "{lines:#?}");
        assert!(lines[7].contains(" Stopped proj/d00 "), "{lines:#?}");
    }

    #[test]
    fn compact_confirm_overlay_keeps_its_keys_in_a_short_pane() {
        let mut app = compact_app(1);
        let id = app.daemons[0].id.clone();
        app.confirm_action(PendingAction::Stop(id));
        for height in [4, 8] {
            let screen = render(&mut app, height).join("\n");
            assert!(screen.contains("Stop daemon 'proj/d00'?"), "{screen}");
            assert!(screen.contains("to confirm"), "{screen}");
        }
    }

    #[test]
    fn compact_totals_stay_when_a_search_matches_nothing() {
        let mut app = compact_app(1);
        app.search_query = "zzz".to_string();
        let screen = render(&mut app, 10).join("\n");
        assert!(screen.contains("No daemons match"), "{screen}");
        assert!(screen.contains("1 running"), "{screen}");
    }

    #[test]
    fn compact_help_scrolls_to_the_end() {
        let mut app = compact_app(1);
        app.show_help();
        let top = render(&mut app, 15).join("\n");
        assert!(top.contains("Keyboard Shortcuts"), "{top}");
        app.help_scroll = u16::MAX;
        let bottom = render(&mut app, 15).join("\n");
        assert!(bottom.contains("Return to dashboard"), "{bottom}");
        assert!(app.help_scroll < u16::MAX);
    }

    #[test]
    fn clicked_rows_follow_the_scroll_offset() {
        let mut app = compact_app(20);
        app.selected = 19;

        let lines = render(&mut app, 10);
        let first = format!("d{:02}", app.table_offset);
        assert!(app.table_offset > 0);
        let row = usize::from(app.table_rows_area.y);
        assert!(lines[row].contains(&first), "{lines:#?}");
    }

    #[test]
    fn resources_view_shows_holders_waiters_and_queue_reason() {
        theme_init();
        let mut app = App::new(NamespaceFilter::default());
        app.compact = true;
        app.view = View::Resources;
        app.resource_snapshot = Some(crate::resources::ResourceSnapshot {
            budget: crate::resources::Budget {
                cpu: Some(14.0),
                memory: None,
            },
            used: crate::resources::ResourceRequest {
                cpu: 12.0,
                memory: 0,
            },
            granted: vec![crate::resources::ReservationInfo {
                lease: 1,
                holder: crate::resources::Holder::Exec {
                    pid: 11,
                    label: "bun run test:app".to_string(),
                    name: Some("wt2/app-tests".to_string()),
                },
                request: crate::resources::ResourceRequest {
                    cpu: 12.0,
                    memory: 0,
                },
                since: crate::resources::unix_now(),
                granted_at: Some(crate::resources::unix_now()),
            }],
            queued: vec![crate::resources::ReservationInfo {
                lease: 2,
                holder: crate::resources::Holder::Daemon(
                    crate::daemon_id::DaemonId::try_new("app", "tests").unwrap(),
                ),
                request: crate::resources::ResourceRequest {
                    cpu: 8.0,
                    memory: 0,
                },
                since: crate::resources::unix_now(),
                granted_at: None,
            }],
        });
        let screen = render(&mut app, 16).join("\n");
        assert!(screen.contains("CPU 12/14"), "{screen}");
        assert!(screen.contains("Free 2 cpu"), "{screen}");
        assert!(screen.contains("wt2/app-tests (pid 11)"), "{screen}");
        assert!(screen.contains("1. app/tests"), "{screen}");
        assert!(
            screen.contains("Queue: #1 needs 8 cpu, 2 available."),
            "{screen}"
        );
        assert!(screen.contains("q/Esc:back"), "{screen}");
    }

    #[test]
    fn resources_view_scrolls_the_selected_reservation_into_a_short_pane() {
        theme_init();
        let mut app = App::new(NamespaceFilter::default());
        app.compact = true;
        app.view = View::Resources;
        let now = crate::resources::unix_now();
        app.resource_snapshot = Some(crate::resources::ResourceSnapshot {
            budget: crate::resources::Budget {
                cpu: Some(40.0),
                memory: None,
            },
            used: crate::resources::ResourceRequest {
                cpu: 20.0,
                memory: 0,
            },
            granted: (0..20)
                .map(|i| crate::resources::ReservationInfo {
                    lease: i + 1,
                    holder: crate::resources::Holder::Daemon(
                        crate::daemon_id::DaemonId::try_new("proj", format!("h{i:02}")).unwrap(),
                    ),
                    request: crate::resources::ResourceRequest {
                        cpu: 1.0,
                        memory: 0,
                    },
                    since: now,
                    granted_at: Some(now),
                })
                .collect(),
            queued: vec![crate::resources::ReservationInfo {
                lease: 21,
                holder: crate::resources::Holder::Daemon(
                    crate::daemon_id::DaemonId::try_new("proj", "waiter").unwrap(),
                ),
                request: crate::resources::ResourceRequest {
                    cpu: 8.0,
                    memory: 0,
                },
                since: now,
                granted_at: None,
            }],
        });
        app.resource_selected = app.resource_row_count() - 1;
        let screen = render(&mut app, 15).join("\n");
        assert!(screen.contains("1. proj/waiter"), "{screen}");
        assert!(!screen.contains("proj/h00"), "{screen}");
    }
}
