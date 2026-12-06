//! Inline text editors: JQL bar, local issue filter, search bar, and Confluence space filter.

use crate::ui::{
    app::{AppState, PaneFocus, UiState, WorkspaceTab},
    keymap::Action,
    overlays,
};

use super::{activate_selection, step_index};

pub(in crate::ui::action) fn handle_inline_text_action(
    action: Action,
    app: &mut AppState,
    ui: &mut UiState,
) -> bool {
    if action == Action::PasteClipboard {
        if let Some(text) = overlays::read_clipboard_text() {
            let cleaned = overlays::sanitize_single_line(&text);
            if !cleaned.is_empty() {
                return handle_inline_text_action(Action::Paste(cleaned), app, ui);
            }
        }
        return false;
    }

    if ui.active_tab == WorkspaceTab::Confluence && ui.confluence_ui.space_filter_active {
        handle_space_filter_action(action, app, ui);
        return false;
    }

    if action == Action::CloseOverlay {
        ui.issue_ui.local_filter_active = false;
        ui.focus = PaneFocus::Main;
        return false;
    }

    if ui.issue_ui.local_filter_active {
        let buf = &mut ui.issue_ui.local_filter;
        match action {
            Action::Input(ch) => buf.insert_char(ch),
            Action::Backspace => buf.backspace(),
            Action::Delete => buf.delete(),
            Action::CursorLeft => buf.move_left(),
            Action::CursorRight => buf.move_right(),
            Action::CursorHome => buf.move_home(),
            Action::CursorEnd => buf.move_end(),
            Action::Paste(s) => buf.insert_str(&overlays::sanitize_single_line(&s)),
            Action::Submit => {
                ui.issue_ui.local_filter_active = false;
                ui.focus = PaneFocus::Nav;
            }
            _ => {}
        }
        ui.issue_ui.selected_issue = 0;
        return false;
    }

    match ui.focus {
        PaneFocus::JqlBar => {
            let buf = &mut ui.issue_ui.jql;
            match action {
                Action::Input(ch) => buf.insert_char(ch),
                Action::Backspace => buf.backspace(),
                Action::Delete => buf.delete(),
                Action::CursorLeft => buf.move_left(),
                Action::CursorRight => buf.move_right(),
                Action::CursorHome => buf.move_home(),
                Action::CursorEnd => buf.move_end(),
                Action::Paste(s) => buf.insert_str(&overlays::sanitize_single_line(&s)),
                Action::Submit => {
                    let jql = buf.text.trim().to_string();
                    if !jql.is_empty() {
                        app.request_jql_search(ui, jql, "Custom JQL".to_string());
                    }
                    ui.focus = PaneFocus::Main;
                }
                _ => {}
            }
        }
        PaneFocus::SearchBar => {
            let buf = &mut ui.search_ui.query;
            match action {
                Action::Input(ch) => {
                    buf.insert_char(ch);
                    ui.search_ui.is_remote = false;
                    let q = buf.text.clone();
                    app.refresh_local_search(&q);
                    ui.search_ui.selected_hit = 0;
                }
                Action::Backspace => {
                    buf.backspace();
                    ui.search_ui.is_remote = false;
                    let q = buf.text.clone();
                    app.refresh_local_search(&q);
                    ui.search_ui.selected_hit = 0;
                }
                Action::Delete => {
                    buf.delete();
                    ui.search_ui.is_remote = false;
                    let q = buf.text.clone();
                    app.refresh_local_search(&q);
                    ui.search_ui.selected_hit = 0;
                }
                Action::CursorLeft => buf.move_left(),
                Action::CursorRight => buf.move_right(),
                Action::CursorHome => buf.move_home(),
                Action::CursorEnd => buf.move_end(),
                Action::Paste(s) => {
                    buf.insert_str(&overlays::sanitize_single_line(&s));
                    ui.search_ui.is_remote = false;
                    let q = buf.text.clone();
                    app.refresh_local_search(&q);
                    ui.search_ui.selected_hit = 0;
                }
                Action::RemoteSearch => {
                    let q = buf.text.clone();
                    app.request_remote_search(ui, &q);
                }
                Action::Submit => {
                    ui.focus = PaneFocus::Main;
                    activate_selection(app, ui);
                }
                Action::CursorDown => {
                    ui.focus = PaneFocus::Main;
                }
                _ => {}
            }
        }
        _ => {}
    }
    false
}

/// Keys while the SPACES filter is active: text edits narrow the list, `Up`/`Down`
/// move within it, `Enter` opens the selected space and keeps the query, `Esc`
/// clears the query first and closes the filter when it is already empty.
fn handle_space_filter_action(action: Action, app: &mut AppState, ui: &mut UiState) {
    let buf = &mut ui.confluence_ui.space_filter;
    let before = buf.text.clone();
    match action {
        Action::CloseOverlay => {
            if buf.text.is_empty() {
                ui.confluence_ui.space_filter_active = false;
            } else {
                buf.clear();
            }
        }
        Action::Input(ch) => buf.insert_char(ch),
        Action::Backspace => buf.backspace(),
        Action::Delete => buf.delete(),
        Action::CursorLeft => buf.move_left(),
        Action::CursorRight => buf.move_right(),
        Action::CursorHome => buf.move_home(),
        Action::CursorEnd => buf.move_end(),
        Action::Paste(s) => buf.insert_str(&overlays::sanitize_single_line(&s)),
        Action::CursorUp => step_space_selection(app, ui, -1),
        Action::CursorDown => step_space_selection(app, ui, 1),
        Action::Submit => {
            ui.confluence_ui.space_filter_active = false;
            ui.focus = PaneFocus::Nav;
            ui.confluence_ui.nav_section = 0;
            let selected = ui.confluence_ui.selected_space;
            if app.visible_space_indices(ui).contains(&selected) {
                open_selected_space(app, ui);
            }
        }
        _ => {}
    }
    if ui.confluence_ui.space_filter.text != before {
        let prev = ui.confluence_ui.selected_space;
        app.keep_space_selection_visible(ui);
        if ui.confluence_ui.selected_space != prev {
            ui.confluence_ui.user_moved_space = true;
        }
    }
}

/// Moves the SPACES selection `dy` rows within the listed (filtered) spaces.
pub(in crate::ui::action) fn step_space_selection(app: &AppState, ui: &mut UiState, dy: i32) {
    let visible = app.visible_space_indices(ui);
    if visible.is_empty() {
        return;
    }
    let next = match visible
        .iter()
        .position(|&i| i == ui.confluence_ui.selected_space)
    {
        Some(pos) => step_index(pos, dy, visible.len()),
        None => 0,
    };
    ui.confluence_ui.selected_space = visible[next];
    ui.confluence_ui.user_moved_space = true;
}

/// Loads the page tree of the selected space (filter `Enter` keeps SPACES focused).
pub(super) fn open_selected_space(app: &mut AppState, ui: &mut UiState) {
    let site_id = app
        .space_site_ids
        .get(ui.confluence_ui.selected_space)
        .cloned();
    if let Some(sp) = app.spaces.get(ui.confluence_ui.selected_space).cloned() {
        ui.confluence_ui.selected_tree_row = 0;
        app.request_space_root_pages_for_site(ui, site_id.as_deref(), &sp.key);
    }
}

/// `Enter`/`l` in SPACES: loads the selected space and moves into its page tree.
pub(super) fn enter_selected_space(app: &mut AppState, ui: &mut UiState) {
    if app.spaces.get(ui.confluence_ui.selected_space).is_some() {
        open_selected_space(app, ui);
        ui.confluence_ui.nav_section = 1;
    }
}
