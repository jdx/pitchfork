use crate::Result;
use crate::daemon_id::DaemonId;
use crate::tui::app::{App, EditMode, PendingAction, View};
use crossterm::event::{self, Event, KeyCode, KeyModifiers, MouseButton, MouseEventKind};
use miette::IntoDiagnostic;

pub enum Action {
    Quit,
    Start(DaemonId),
    Enable(DaemonId),
    Refresh,
    RefreshResources,
    ConfirmPending,
    // Batch actions (operate on multi-select)
    BatchStart(Vec<DaemonId>),
    BatchEnable(Vec<DaemonId>),
    // Config editor actions
    OpenEditorNew,
    OpenEditorEdit(DaemonId),
    SaveConfig,
    DeleteDaemon {
        id: String,
        config_path: std::path::PathBuf,
    },
}

pub fn handle_event(app: &mut App) -> Result<Option<Action>> {
    let event = event::read().into_diagnostic()?;

    match event {
        Event::Key(key) => {
            // Ctrl+C always quits
            if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
                return Ok(Some(Action::Quit));
            }

            match app.view {
                View::Dashboard => handle_dashboard_event(app, key.code, key.modifiers),
                View::Logs => handle_logs_event(app, key.code, key.modifiers),
                View::Network => handle_network_event(app, key.code, key.modifiers),
                View::Resources => handle_resources_event(app, key.code),
                View::Help => handle_help_event(app, key.code),
                View::Confirm => handle_confirm_event(app, key.code),
                View::Details => handle_details_event(app, key.code),
                View::ConfigEditor => handle_config_editor_event(app, key.code, key.modifiers),
                View::ConfigFileSelect => handle_file_select_event(app, key.code),
            }
        }
        Event::Mouse(mouse) => {
            match app.view {
                View::Dashboard => handle_dashboard_mouse(app, mouse.kind, mouse.row),
                View::Logs => handle_logs_mouse(app, mouse.kind),
                View::Help if mouse.kind == MouseEventKind::ScrollDown => {
                    app.help_scroll = app.help_scroll.saturating_add(1);
                    Ok(None)
                }
                View::Help if mouse.kind == MouseEventKind::ScrollUp => {
                    app.help_scroll = app.help_scroll.saturating_sub(1);
                    Ok(None)
                }
                View::Help | View::Details => {
                    // Click anywhere to close overlays
                    if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left)) {
                        app.back_to_dashboard();
                    }
                    Ok(None)
                }
                View::Confirm => {
                    // Click anywhere to cancel (Esc behavior)
                    if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left)) {
                        app.cancel_confirm();
                    }
                    Ok(None)
                }
                View::Network | View::Resources | View::ConfigEditor | View::ConfigFileSelect => {
                    Ok(None)
                }
            }
        }
        _ => Ok(None),
    }
}

fn handle_dashboard_event(
    app: &mut App,
    key: KeyCode,
    modifiers: KeyModifiers,
) -> Result<Option<Action>> {
    // Handle search input mode first
    if app.search_active {
        return handle_search_input(app, key);
    }

    // Ctrl+A to select all visible daemons
    if modifiers.contains(KeyModifiers::CONTROL) && key == KeyCode::Char('a') {
        app.select_all_visible();
        return Ok(None);
    }

    match key {
        KeyCode::Char('q') => {
            // If search has a query, clear it first
            if !app.search_query.is_empty() {
                app.clear_search();
                Ok(None)
            } else {
                Ok(Some(Action::Quit))
            }
        }
        KeyCode::Char('/') => {
            app.start_search();
            Ok(None)
        }
        KeyCode::Esc => {
            if !app.search_query.is_empty() {
                app.clear_search();
                Ok(None)
            } else {
                Ok(Some(Action::Quit))
            }
        }
        KeyCode::Char('?') => {
            app.show_help();
            Ok(None)
        }
        KeyCode::Char('j') | KeyCode::Down => {
            app.select_next();
            Ok(None)
        }
        KeyCode::Char('k') | KeyCode::Up => {
            app.select_prev();
            Ok(None)
        }
        // Sort: 'S' cycles columns, 'o' toggles order
        KeyCode::Char('S') => {
            app.cycle_sort();
            Ok(None)
        }
        KeyCode::Char('o') => {
            app.toggle_sort_order();
            Ok(None)
        }
        // Details view
        KeyCode::Char('i') => {
            if let Some(daemon) = app.selected_daemon() {
                let id = daemon.id.clone();
                app.show_details(&id);
            }
            Ok(None)
        }
        KeyCode::Char('s') => {
            // Batch start if multi-select is active
            if app.has_selection() {
                let ids: Vec<DaemonId> = app
                    .selected_daemon_ids()
                    .into_iter()
                    .filter(|id| {
                        app.daemons
                            .iter()
                            .find(|d| d.id == *id)
                            .map(|d| {
                                d.status.is_stopped()
                                    || d.status.is_completed()
                                    || d.status.is_errored()
                                    || d.status.is_failed()
                            })
                            .unwrap_or(false)
                    })
                    .collect();
                if !ids.is_empty() {
                    return Ok(Some(Action::BatchStart(ids)));
                }
            } else if let Some(daemon) = app.selected_daemon()
                && (daemon.status.is_stopped()
                    || daemon.status.is_completed()
                    || daemon.status.is_errored()
                    || daemon.status.is_failed())
            {
                return Ok(Some(Action::Start(daemon.id.clone())));
            }
            Ok(None)
        }
        KeyCode::Char('x') => {
            // Stop requires confirmation
            if app.has_selection() {
                let ids: Vec<DaemonId> = app
                    .selected_daemon_ids()
                    .into_iter()
                    .filter(|id| {
                        app.daemons
                            .iter()
                            .find(|d| d.id == *id)
                            .map(|d| d.status.is_running() || d.status.is_waiting())
                            .unwrap_or(false)
                    })
                    .collect();
                if !ids.is_empty() {
                    app.confirm_action(PendingAction::BatchStop(ids));
                }
            } else if let Some(daemon) = app.selected_daemon()
                && (daemon.status.is_running() || daemon.status.is_waiting())
            {
                app.confirm_action(PendingAction::Stop(daemon.id.clone()));
            }
            Ok(None)
        }
        KeyCode::Delete => {
            let ids: Vec<DaemonId> = if app.has_selection() {
                app.selected_daemon_ids()
            } else {
                app.selected_daemon()
                    .map(|daemon| vec![daemon.id.clone()])
                    .unwrap_or_default()
            }
            .into_iter()
            .filter(|id| {
                app.daemons.iter().any(|entry| {
                    entry.id == *id
                        && !app.config_daemon_ids.contains(id)
                        && entry.pid.is_none()
                        && (entry.status.is_stopped()
                            || entry.status.is_completed()
                            || entry.status.is_failed()
                            || entry.status.is_errored())
                })
            })
            .collect();
            if !ids.is_empty() {
                app.confirm_action(PendingAction::Clean(ids));
            }
            Ok(None)
        }
        KeyCode::Char('r') => {
            // Restart requires confirmation (for running daemons)
            if app.has_selection() {
                let mut to_restart = Vec::new();
                let mut to_start = Vec::new();
                for id in app.selected_daemon_ids() {
                    if let Some(d) = app.daemons.iter().find(|d| d.id == id) {
                        if d.status.is_running() || d.status.is_waiting() {
                            to_restart.push(id);
                        } else {
                            to_start.push(id);
                        }
                    }
                }

                if !to_restart.is_empty() {
                    app.confirm_action(PendingAction::BatchRestart(to_restart));
                } else if !to_start.is_empty() {
                    return Ok(Some(Action::BatchStart(to_start)));
                }
            } else if let Some(daemon) = app.selected_daemon() {
                if daemon.status.is_running() || daemon.status.is_waiting() {
                    app.confirm_action(PendingAction::Restart(daemon.id.clone()));
                } else {
                    // If not running, just start it (no confirmation needed)
                    return Ok(Some(Action::Start(daemon.id.clone())));
                }
            }
            Ok(None)
        }
        KeyCode::Char('e') => {
            if app.has_selection() {
                let ids: Vec<DaemonId> = app
                    .selected_daemon_ids()
                    .into_iter()
                    .filter(|id| app.is_disabled(id))
                    .collect();
                if !ids.is_empty() {
                    return Ok(Some(Action::BatchEnable(ids)));
                }
            } else if let Some(daemon) = app.selected_daemon()
                && app.is_disabled(&daemon.id)
            {
                return Ok(Some(Action::Enable(daemon.id.clone())));
            }
            Ok(None)
        }
        KeyCode::Char('d') => {
            // Disable requires confirmation
            if app.has_selection() {
                let ids: Vec<DaemonId> = app
                    .selected_daemon_ids()
                    .into_iter()
                    .filter(|id| !app.is_disabled(id))
                    .collect();
                if !ids.is_empty() {
                    app.confirm_action(PendingAction::BatchDisable(ids));
                }
            } else if let Some(daemon) = app.selected_daemon()
                && !app.is_disabled(&daemon.id)
            {
                app.confirm_action(PendingAction::Disable(daemon.id.clone()));
            }
            Ok(None)
        }
        KeyCode::Char('l') | KeyCode::Enter => {
            if let Some(daemon) = app.selected_daemon() {
                let id = daemon.id.clone();
                app.view_daemon_details(&id);
            }
            Ok(None)
        }
        KeyCode::Char('R') => Ok(Some(Action::Refresh)),
        // Config editor
        KeyCode::Char('n') => {
            // Create new daemon
            Ok(Some(Action::OpenEditorNew))
        }
        KeyCode::Char('E') => {
            // Edit selected daemon config
            if let Some(daemon) = app.selected_daemon() {
                return Ok(Some(Action::OpenEditorEdit(daemon.id.clone())));
            }
            Ok(None)
        }
        // Toggle showing available (config-only) daemons
        KeyCode::Char('a') => {
            app.toggle_show_available();
            Ok(Some(Action::Refresh)) // Refresh to update the list
        }
        // Space to toggle selection for multi-select
        KeyCode::Char(' ') => {
            app.toggle_select();
            // Move to next item after selecting (like file managers)
            app.select_next();
            Ok(None)
        }
        // Escape clears selection if there is one
        KeyCode::Char('c') => {
            if app.has_selection() {
                app.clear_selection();
            }
            Ok(None)
        }
        // Network view - show listening ports
        KeyCode::Char('p') => {
            app.view = View::Network;
            app.prev_view = View::Dashboard;
            Ok(None)
        }
        // Resource reservations view
        KeyCode::Char('b') => {
            app.view = View::Resources;
            app.prev_view = View::Dashboard;
            Ok(Some(Action::RefreshResources))
        }
        _ => Ok(None),
    }
}

fn handle_search_input(app: &mut App, key: KeyCode) -> Result<Option<Action>> {
    match key {
        KeyCode::Esc => {
            app.clear_search();
            Ok(None)
        }
        KeyCode::Enter => {
            app.end_search();
            Ok(None)
        }
        KeyCode::Backspace => {
            if app.search_query.is_empty() {
                app.end_search();
            } else {
                app.search_pop();
            }
            Ok(None)
        }
        KeyCode::Char(c) => {
            app.search_push(c);
            Ok(None)
        }
        _ => Ok(None),
    }
}

fn handle_logs_event(
    app: &mut App,
    key: KeyCode,
    modifiers: KeyModifiers,
) -> Result<Option<Action>> {
    // Handle log search input mode first
    if app.log_search_active {
        return handle_log_search_input(app, key);
    }

    // Handle Ctrl+D/U for page scrolling
    if modifiers.contains(KeyModifiers::CONTROL) {
        match key {
            KeyCode::Char('d') => {
                app.log_follow = false;
                app.scroll_logs_page_down(20);
                return Ok(None);
            }
            KeyCode::Char('u') => {
                app.log_follow = false;
                app.scroll_logs_page_up(20);
                return Ok(None);
            }
            _ => {}
        }
    }

    match key {
        KeyCode::Char('q') => {
            if !app.log_search_query.is_empty() {
                app.clear_log_search();
            } else {
                app.back_to_dashboard();
            }
            Ok(None)
        }
        KeyCode::Esc => {
            if !app.log_search_query.is_empty() {
                app.clear_log_search();
            } else {
                app.back_to_dashboard();
            }
            Ok(None)
        }
        KeyCode::Char('/') => {
            app.start_log_search();
            Ok(None)
        }
        KeyCode::Char('n') => {
            app.log_search_next();
            Ok(None)
        }
        KeyCode::Char('N') => {
            app.log_search_prev();
            Ok(None)
        }
        KeyCode::Char('f') => {
            app.toggle_log_follow();
            Ok(None)
        }
        KeyCode::Char('e') => {
            app.toggle_logs_expanded();
            Ok(None)
        }
        KeyCode::Char('j') | KeyCode::Down => {
            app.log_follow = false;
            app.scroll_logs_down();
            Ok(None)
        }
        KeyCode::Char('k') | KeyCode::Up => {
            app.log_follow = false;
            app.scroll_logs_up();
            Ok(None)
        }
        KeyCode::PageDown => {
            app.log_follow = false;
            app.scroll_logs_page_down(20);
            Ok(None)
        }
        KeyCode::PageUp => {
            app.log_follow = false;
            app.scroll_logs_page_up(20);
            Ok(None)
        }
        KeyCode::Char('g') => {
            app.log_follow = false;
            app.log_scroll = 1;
            Ok(None)
        }
        KeyCode::Char('G') => {
            app.log_follow = true;
            app.log_scroll = app.log_content.len().max(1);
            Ok(None)
        }
        _ => Ok(None),
    }
}

fn handle_log_search_input(app: &mut App, key: KeyCode) -> Result<Option<Action>> {
    match key {
        KeyCode::Esc => {
            app.clear_log_search();
            Ok(None)
        }
        KeyCode::Enter => {
            app.end_log_search();
            Ok(None)
        }
        KeyCode::Backspace => {
            if app.log_search_query.is_empty() {
                app.end_log_search();
            } else {
                app.log_search_pop();
            }
            Ok(None)
        }
        KeyCode::Char(c) => {
            app.log_search_push(c);
            Ok(None)
        }
        _ => Ok(None),
    }
}

fn handle_resources_event(app: &mut App, key: KeyCode) -> Result<Option<Action>> {
    let total = app.resource_row_count();
    match key {
        KeyCode::Char('q') | KeyCode::Esc => {
            app.back_to_dashboard();
            Ok(None)
        }
        KeyCode::Char('j') | KeyCode::Down => {
            if total > 0 && app.resource_selected < total - 1 {
                app.resource_selected += 1;
            }
            Ok(None)
        }
        KeyCode::Char('k') | KeyCode::Up => {
            if app.resource_selected > 0 {
                app.resource_selected -= 1;
            }
            Ok(None)
        }
        KeyCode::Char('g') => {
            app.resource_selected = 0;
            Ok(None)
        }
        KeyCode::Char('G') => {
            if total > 0 {
                app.resource_selected = total - 1;
            }
            Ok(None)
        }
        KeyCode::Char('r') => Ok(Some(Action::RefreshResources)),
        _ => Ok(None),
    }
}

fn handle_network_event(
    app: &mut App,
    key: KeyCode,
    _modifiers: KeyModifiers,
) -> Result<Option<Action>> {
    // Handle network search input mode first
    if app.network_search_active {
        return handle_network_search_input(app, key);
    }

    // Use the cached visible rows from the last draw (updated in draw_network)
    let visible_rows = app.network_visible_rows.max(1); // Ensure at least 1 row
    let total_count = app.filtered_network_listeners().len();

    match key {
        KeyCode::Char('q') | KeyCode::Esc => {
            app.back_to_dashboard();
            Ok(None)
        }
        KeyCode::Char('j') | KeyCode::Down => {
            if total_count > 0 && app.network_selected < total_count - 1 {
                app.network_selected += 1;
                // Scroll down if selection goes below visible area
                if app.network_selected >= app.network_scroll_offset + visible_rows {
                    app.network_scroll_offset =
                        app.network_selected.saturating_sub(visible_rows - 1);
                }
                // Update the stored PID
                let listeners = app.filtered_network_listeners();
                app.network_selected_pid =
                    listeners.get(app.network_selected).map(|l| l.process.pid);
            }
            Ok(None)
        }
        KeyCode::Char('k') | KeyCode::Up => {
            if app.network_selected > 0 {
                app.network_selected -= 1;
                // Scroll up if selection goes above visible area
                if app.network_selected < app.network_scroll_offset {
                    app.network_scroll_offset = app.network_selected;
                }
                // Update the stored PID
                let listeners = app.filtered_network_listeners();
                app.network_selected_pid =
                    listeners.get(app.network_selected).map(|l| l.process.pid);
            }
            Ok(None)
        }
        KeyCode::Char('g') => {
            // Go to top
            app.network_selected = 0;
            app.network_scroll_offset = 0;
            // Update the stored PID
            let listeners = app.filtered_network_listeners();
            app.network_selected_pid = listeners.first().map(|l| l.process.pid);
            Ok(None)
        }
        KeyCode::Char('G') => {
            // Go to bottom
            if total_count > 0 {
                app.network_selected = total_count - 1;
                app.network_scroll_offset = total_count.saturating_sub(visible_rows);
                // Update the stored PID
                let listeners = app.filtered_network_listeners();
                app.network_selected_pid =
                    listeners.get(app.network_selected).map(|l| l.process.pid);
            }
            Ok(None)
        }
        KeyCode::Char('/') => {
            app.toggle_network_search();
            Ok(None)
        }
        KeyCode::Char('r') => {
            // Refresh will be triggered by the caller
            Ok(Some(Action::Refresh))
        }
        _ => Ok(None),
    }
}

fn handle_network_search_input(app: &mut App, key: KeyCode) -> Result<Option<Action>> {
    match key {
        KeyCode::Esc => {
            app.clear_network_search();
            Ok(None)
        }
        KeyCode::Enter => {
            app.network_search_active = false;
            Ok(None)
        }
        KeyCode::Backspace => {
            if app.network_search_query.is_empty() {
                app.clear_network_search();
            } else {
                app.network_search_query.pop();
            }
            Ok(None)
        }
        KeyCode::Char(c) => {
            app.network_search_query.push(c);
            Ok(None)
        }
        _ => Ok(None),
    }
}

fn handle_details_event(app: &mut App, key: KeyCode) -> Result<Option<Action>> {
    match key {
        KeyCode::Char('q') | KeyCode::Esc | KeyCode::Char('i') => {
            app.hide_details();
            Ok(None)
        }
        _ => Ok(None),
    }
}

fn handle_help_event(app: &mut App, key: KeyCode) -> Result<Option<Action>> {
    match key {
        KeyCode::Char('q') | KeyCode::Esc | KeyCode::Char('?') => {
            app.back_to_dashboard();
            Ok(None)
        }
        KeyCode::Char('j') | KeyCode::Down => {
            app.help_scroll = app.help_scroll.saturating_add(1);
            Ok(None)
        }
        KeyCode::Char('k') | KeyCode::Up => {
            app.help_scroll = app.help_scroll.saturating_sub(1);
            Ok(None)
        }
        _ => Ok(None),
    }
}

fn handle_confirm_event(app: &mut App, key: KeyCode) -> Result<Option<Action>> {
    match key {
        KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
            // User confirmed - execute the pending action
            Ok(Some(Action::ConfirmPending))
        }
        KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
            // User cancelled
            app.cancel_confirm();
            Ok(None)
        }
        _ => Ok(None),
    }
}

fn handle_dashboard_mouse(app: &mut App, kind: MouseEventKind, row: u16) -> Result<Option<Action>> {
    // Skip if search is active (don't interfere with typing)
    if app.search_active {
        return Ok(None);
    }

    match kind {
        MouseEventKind::Down(MouseButton::Left) => {
            // Calculate which daemon was clicked
            let rows = app.table_rows_area;
            if row >= rows.top() && row < rows.bottom() {
                let clicked_index = app.table_offset + (row - rows.top()) as usize;
                let filtered_count = app.filtered_daemons().len();
                if clicked_index < filtered_count {
                    app.selected = clicked_index;
                }
            }
            Ok(None)
        }
        MouseEventKind::ScrollDown => {
            app.select_next();
            Ok(None)
        }
        MouseEventKind::ScrollUp => {
            app.select_prev();
            Ok(None)
        }
        _ => Ok(None),
    }
}

fn handle_logs_mouse(app: &mut App, kind: MouseEventKind) -> Result<Option<Action>> {
    // Skip if search is active
    if app.log_search_active {
        return Ok(None);
    }

    match kind {
        MouseEventKind::ScrollDown => {
            app.log_follow = false;
            app.scroll_logs_down();
            app.scroll_logs_down();
            app.scroll_logs_down();
            Ok(None)
        }
        MouseEventKind::ScrollUp => {
            app.log_follow = false;
            app.scroll_logs_up();
            app.scroll_logs_up();
            app.scroll_logs_up();
            Ok(None)
        }
        _ => Ok(None),
    }
}

fn handle_config_editor_event(
    app: &mut App,
    key: KeyCode,
    modifiers: KeyModifiers,
) -> Result<Option<Action>> {
    let editor = match &mut app.editor_state {
        Some(e) => e,
        None => return Ok(None),
    };

    // Ctrl+S to save (check before editing mode so it works while typing)
    if modifiers.contains(KeyModifiers::CONTROL) && key == KeyCode::Char('s') {
        return Ok(Some(Action::SaveConfig));
    }

    // Handle text input mode
    if editor.is_editing() {
        return handle_editor_text_input(app, key);
    }

    match key {
        // Navigation
        KeyCode::Tab | KeyCode::Down | KeyCode::Char('j') => {
            editor.next_field();
            Ok(None)
        }
        KeyCode::BackTab | KeyCode::Up | KeyCode::Char('k') => {
            editor.prev_field();
            Ok(None)
        }

        // Edit field
        KeyCode::Enter => {
            if editor.daemon_id_editing {
                // Move to first field
                editor.daemon_id_editing = false;
            } else {
                editor.start_editing();
            }
            Ok(None)
        }
        KeyCode::Char(' ') => {
            editor.toggle_current_field();
            Ok(None)
        }

        // Edit daemon ID (when focused at top)
        KeyCode::Char('i') => {
            editor.daemon_id_editing = true;
            editor.daemon_id_cursor = editor.daemon_id.chars().count();
            Ok(None)
        }

        // Delete daemon (edit mode only)
        KeyCode::Char('D') if matches!(editor.mode, EditMode::Edit { .. }) => {
            if let EditMode::Edit { original_id } = &editor.mode {
                let id = original_id.clone();
                let path = editor.config_path.clone();
                return Ok(Some(Action::DeleteDaemon {
                    id,
                    config_path: path,
                }));
            }
            Ok(None)
        }

        // Cancel/Exit
        KeyCode::Esc | KeyCode::Char('q') => {
            if editor.unsaved_changes {
                app.confirm_action(PendingAction::DiscardEditorChanges);
            } else {
                app.close_editor();
            }
            Ok(None)
        }

        _ => Ok(None),
    }
}

fn handle_editor_text_input(app: &mut App, key: KeyCode) -> Result<Option<Action>> {
    let editor = app.editor_state.as_mut().unwrap();

    match key {
        KeyCode::Esc | KeyCode::Enter => {
            editor.stop_editing();
            Ok(None)
        }
        KeyCode::Backspace => {
            editor.text_pop();
            Ok(None)
        }
        KeyCode::Char(c) => {
            editor.text_push(c);
            Ok(None)
        }
        _ => Ok(None),
    }
}

fn handle_file_select_event(app: &mut App, key: KeyCode) -> Result<Option<Action>> {
    let selector = match &mut app.file_selector {
        Some(s) => s,
        None => return Ok(None),
    };

    match key {
        KeyCode::Down | KeyCode::Char('j') => {
            if selector.selected < selector.files.len().saturating_sub(1) {
                selector.selected += 1;
            }
            Ok(None)
        }
        KeyCode::Up | KeyCode::Char('k') => {
            if selector.selected > 0 {
                selector.selected -= 1;
            }
            Ok(None)
        }
        KeyCode::Enter => {
            if let Some(path) = selector.files.get(selector.selected).cloned() {
                app.open_editor_create(path);
            }
            Ok(None)
        }
        KeyCode::Esc | KeyCode::Char('q') => {
            app.file_selector = None;
            app.view = View::Dashboard;
            Ok(None)
        }
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::Daemon;
    use crate::daemon_list::NamespaceFilter;
    use crate::daemon_status::DaemonStatus;
    use crate::tui::ui;
    use ratatui::{Terminal, backend::TestBackend};

    fn daemon(id: DaemonId, status: DaemonStatus, pid: Option<u32>) -> Daemon {
        Daemon {
            id,
            status,
            pid,
            ..Daemon::default()
        }
    }

    /// Draw the TUI into a pane and return its lines.
    fn render(app: &mut App) -> Vec<String> {
        let mut terminal = Terminal::new(TestBackend::new(100, 18)).unwrap();
        terminal.draw(|f| ui::draw(f, app)).unwrap();
        let buffer = terminal.backend().buffer();
        buffer
            .content()
            .chunks(usize::from(buffer.area.width))
            .map(|line| line.iter().map(|cell| cell.symbol()).collect())
            .collect()
    }

    #[test]
    fn click_selects_the_daemon_under_the_pointer() {
        let theme = crate::tui::theme::resolve("auto", &Default::default()).unwrap();
        crate::tui::theme::init(theme);

        for (compact, search) in [(false, ""), (false, "d"), (true, ""), (true, "d")] {
            let mut app = App::new(NamespaceFilter::default());
            app.compact = compact;
            app.search_query = search.to_string();
            app.daemons = (0..30)
                .map(|i| {
                    let id = DaemonId::new("proj", format!("d{i:02}"));
                    daemon(id, DaemonStatus::Stopped, None)
                })
                .collect();
            app.selected = 29;
            render(&mut app);
            assert!(app.table_offset > 0, "the table should be scrolled");

            let rows = app.table_rows_area;
            for row in [rows.top(), rows.bottom() - 1] {
                // A draw can move the offset, so read the screen right before clicking
                let line = render(&mut app)[usize::from(row)].clone();
                handle_dashboard_mouse(&mut app, MouseEventKind::Down(MouseButton::Left), row)
                    .unwrap();
                let name = app.selected_daemon().unwrap().id.name().to_string();
                assert!(
                    line.contains(&name),
                    "compact={compact} search={search:?} clicked {line:?}, selected {name}"
                );
            }
        }
    }

    #[test]
    fn delete_selects_only_stopped_state_backed_daemons() {
        let stopped = DaemonId::new("worktree", "stopped");
        let running = DaemonId::new("worktree", "running");
        let available = DaemonId::new("worktree", "available");
        let mut app = App::new(NamespaceFilter::default());
        app.daemons = vec![
            daemon(stopped.clone(), DaemonStatus::Stopped, None),
            daemon(running.clone(), DaemonStatus::Running, Some(42)),
            daemon(available.clone(), DaemonStatus::Stopped, None),
        ];
        app.config_daemon_ids.insert(available.clone());
        app.multi_select = [stopped.clone(), running, available].into_iter().collect();

        handle_dashboard_event(&mut app, KeyCode::Delete, KeyModifiers::NONE).unwrap();
        match app.pending_action.take() {
            Some(PendingAction::Clean(ids)) => assert_eq!(ids, [stopped]),
            other => panic!("unexpected pending action: {other:?}"),
        }
    }

    #[test]
    fn delete_ignores_config_only_daemon() {
        let available = DaemonId::new("worktree", "available");
        let mut app = App::new(NamespaceFilter::default());
        app.daemons = vec![daemon(available.clone(), DaemonStatus::Stopped, None)];
        app.config_daemon_ids.insert(available);

        handle_dashboard_event(&mut app, KeyCode::Delete, KeyModifiers::NONE).unwrap();
        assert!(app.pending_action.is_none());
    }
}
