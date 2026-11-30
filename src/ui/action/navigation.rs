//! Tab switching, pane focus cycling, inline text/filter bars, list/board/tree navigation,
//! scrolling, and selection activation.

use std::time::Instant;

use bitefoundry_tui_chrome::{LeaderState, WHICH_KEY_TIMEOUT};

use crate::{
    models::{CrossRefTarget, SearchHitKind},
    ui::{
        action::registry::{AtlassianActionScope, ATLASSIAN_ACTIONS},
        app::{AppState, PaneFocus, SiteKey, UiState, WorkspaceTab},
        keymap::Action,
        overlays,
    },
};

pub(super) fn try_dispatch(
    action: Action,
    app: &mut AppState,
    ui: &mut UiState,
) -> Result<bool, Action> {
    match action {
        Action::SwitchTab(idx) => {
            switch_tab(WorkspaceTab::from_index(idx), app, ui);
        }
        Action::PopNavHistory => {
            if !app.pop_nav_history(ui) {
                ui.info("No previous navigation history");
            }
        }
        Action::FocusNextPane => cycle_focus(ui, true),
        Action::FocusPrevPane => cycle_focus(ui, false),
        Action::ToggleZoom => toggle_zoom(ui),
        Action::Unzoom => {
            ui.zoomed_pane = None;
        }
        Action::BeginLeader(ch) => {
            let scope = AtlassianActionScope::from_focus(ui.focus);
            if ATLASSIAN_ACTIONS.is_leader(ch, scope) {
                ui.leader = Some(LeaderState::new(ch, Instant::now()));
            }
        }
        Action::CancelLeader => {
            ui.leader = None;
        }
        Action::LeaderChord(chord) => {
            if let Some(leader) = ui.leader.take() {
                if !leader.is_expired(Instant::now(), WHICH_KEY_TIMEOUT) {
                    let scope = AtlassianActionScope::from_focus(ui.focus);
                    if let Some(action_id) =
                        ATLASSIAN_ACTIONS.resolve_leader_chord(leader.leader, chord, scope)
                    {
                        let quit = super::dispatch(action_id.to_action(), app, ui);
                        return Ok(quit);
                    }
                }
            }
        }
        Action::GoSidebar => {
            ui.zoomed_pane = None;
            ui.show_nav_rail = true;
            if matches!(
                ui.active_tab,
                WorkspaceTab::Board | WorkspaceTab::Issues | WorkspaceTab::Confluence
            ) {
                ui.focus = PaneFocus::Nav;
            }
        }
        Action::GoDetail => match ui.active_tab {
            WorkspaceTab::Board => {
                ui.board_ui.drawer_open = true;
                ui.focus = PaneFocus::Detail;
            }
            WorkspaceTab::Issues | WorkspaceTab::Confluence => {
                ui.focus = PaneFocus::Main;
            }
            _ => {
                ui.focus = PaneFocus::Main;
            }
        },
        Action::PreviewScrollDown => scroll_preview_pane(ui, 3),
        Action::PreviewScrollUp => scroll_preview_pane(ui, -3),
        Action::PreviewScrollHalfPageDown => {
            let step = i32::from((ui.term_height.saturating_sub(4) / 2).max(4));
            scroll_preview_pane(ui, step);
        }
        Action::PreviewScrollHalfPageUp => {
            let step = i32::from((ui.term_height.saturating_sub(4) / 2).max(4));
            scroll_preview_pane(ui, -step);
        }
        Action::FocusJql => {
            if ui.active_tab != WorkspaceTab::Issues {
                ui.active_tab = WorkspaceTab::Issues;
            }
            ui.focus = PaneFocus::JqlBar;
            ui.issue_ui.local_filter_active = false;
        }
        Action::FocusFilter => match ui.active_tab {
            WorkspaceTab::Issues => {
                ui.issue_ui.local_filter_active = true;
            }
            WorkspaceTab::Confluence
                if ui.focus == PaneFocus::Nav && ui.confluence_ui.nav_section == 0 =>
            {
                ui.confluence_ui.space_filter_active = true;
            }
            WorkspaceTab::Search => {
                ui.focus = PaneFocus::SearchBar;
            }
            _ => {
                switch_tab(WorkspaceTab::Search, app, ui);
            }
        },
        Action::ToggleDrawerOrToc => match ui.active_tab {
            WorkspaceTab::Board => {
                ui.board_ui.drawer_open = !ui.board_ui.drawer_open;
            }
            WorkspaceTab::Confluence => {
                ui.confluence_ui.toc_open = !ui.confluence_ui.toc_open;
            }
            _ => {
                ui.auto_detail_drawer = !ui.auto_detail_drawer;
            }
        },
        Action::MoveUp => move_direction(app, ui, -1, 0),
        Action::MoveDown => move_direction(app, ui, 1, 0),
        Action::MoveLeft => move_direction(app, ui, 0, -1),
        Action::MoveRight => move_direction(app, ui, 0, 1),
        Action::ScrollUp | Action::PageUp => scroll_active_pane(app, ui, -6),
        Action::ScrollDown | Action::PageDown => scroll_active_pane(app, ui, 6),
        Action::MouseScrollHoriz { delta, .. } => {
            if ui.active_tab == WorkspaceTab::Board {
                let dx = if delta < 0 { -1 } else { 1 };
                let prev_focus = ui.focus;
                ui.focus = PaneFocus::Main;
                move_direction(app, ui, 0, dx);
                ui.focus = prev_focus;
            }
        }
        Action::GoTop => scroll_active_pane(app, ui, -10000),
        Action::GoBottom => scroll_active_pane(app, ui, 10000),
        Action::Activate => activate_selection(app, ui),
        Action::ExpandOrToggle => {
            if ui.active_tab == WorkspaceTab::Confluence {
                let tree = app.current_confluence_tree(ui);
                if let Some(row) = tree.get(ui.confluence_ui.selected_tree_row) {
                    let page = row.page.clone();
                    app.toggle_expand_page(ui, &page);
                }
            }
        }
        Action::CollapseNode => {
            if ui.active_tab == WorkspaceTab::Confluence {
                let tree = app.current_confluence_tree(ui);
                if let Some(row) = tree.get(ui.confluence_ui.selected_tree_row) {
                    if row.expanded {
                        let node = SiteKey::new(&app.tree_site(ui), &row.page.id);
                        app.expanded_pages.remove(&node);
                        app.user_collapsed_pages.insert(node);
                    } else if let Some(pid) = &row.page.parent_id {
                        if let Some(parent_idx) = tree.iter().position(|r| &r.page.id == pid) {
                            ui.confluence_ui.selected_tree_row = parent_idx;
                        }
                    }
                }
            } else {
                move_direction(app, ui, 0, -1);
            }
        }
        other => return Err(other),
    }
    Ok(false)
}

pub(super) fn switch_tab(tab: WorkspaceTab, app: &mut AppState, ui: &mut UiState) {
    ui.active_tab = tab;
    ui.zoomed_pane = None;
    ui.leader = None;
    ui.issue_ui.local_filter_active = false;
    ui.confluence_ui.space_filter_active = false;
    match tab {
        WorkspaceTab::MyWork => {
            ui.focus = PaneFocus::Main;
            app.maybe_refresh_my_work_on_tab_switch(ui);
        }
        WorkspaceTab::Search => {
            ui.focus = PaneFocus::SearchBar;
            ui.search_ui.is_remote = false;
            app.refresh_local_search(&ui.search_ui.query.text);
        }
        WorkspaceTab::Confluence => {
            ui.focus = PaneFocus::Nav;
            if let Some(sp) = app.active_space(ui).cloned() {
                if !app
                    .root_pages_by_space
                    .contains_key(&SiteKey::new(&app.tree_site(ui), &sp.key))
                {
                    app.request_space_root_pages(ui, &sp.key);
                }
            }
        }
        _ => {
            ui.focus = PaneFocus::Main;
        }
    }
}

fn toggle_zoom(ui: &mut UiState) {
    if ui.zoomed_pane.is_some() {
        ui.zoomed_pane = None;
        return;
    }
    let target = match ui.active_tab {
        WorkspaceTab::Board => {
            if ui.focus == PaneFocus::Detail || ui.board_ui.drawer_open {
                ui.board_ui.drawer_open = true;
                ui.focus = PaneFocus::Detail;
                PaneFocus::Detail
            } else {
                ui.focus = PaneFocus::Main;
                PaneFocus::Main
            }
        }
        WorkspaceTab::Issues | WorkspaceTab::Confluence => {
            ui.focus = PaneFocus::Main;
            PaneFocus::Main
        }
        _ => {
            ui.focus = PaneFocus::Main;
            PaneFocus::Main
        }
    };
    ui.zoomed_pane = Some(target);
}

fn scroll_preview_pane(ui: &mut UiState, delta: i32) {
    match ui.active_tab {
        WorkspaceTab::Issues => {
            ui.issue_ui.detail_scroll = apply_scroll_clamped(
                ui.issue_ui.detail_scroll,
                delta,
                ui.issue_ui.detail_max_scroll,
            );
        }
        WorkspaceTab::Confluence => {
            ui.confluence_ui.reader_scroll = apply_scroll_clamped(
                ui.confluence_ui.reader_scroll,
                delta,
                ui.confluence_ui.reader_max_scroll,
            );
        }
        WorkspaceTab::Board => {
            ui.board_ui.detail_scroll = apply_scroll_clamped(
                ui.board_ui.detail_scroll,
                delta,
                ui.board_ui.detail_max_scroll,
            );
        }
        _ => {}
    }
}

fn cycle_focus(ui: &mut UiState, forward: bool) {
    let order = match ui.active_tab {
        WorkspaceTab::Board => vec![PaneFocus::Nav, PaneFocus::Main, PaneFocus::Detail],
        WorkspaceTab::Issues => vec![PaneFocus::JqlBar, PaneFocus::Nav, PaneFocus::Main],
        WorkspaceTab::Confluence => {
            if ui.confluence_ui.toc_open {
                vec![PaneFocus::Nav, PaneFocus::Main, PaneFocus::Detail]
            } else {
                vec![PaneFocus::Nav, PaneFocus::Main]
            }
        }
        WorkspaceTab::Search => vec![PaneFocus::SearchBar, PaneFocus::Main],
        _ => vec![PaneFocus::Main],
    };
    let pos = order.iter().position(|f| *f == ui.focus).unwrap_or(0);
    let next = if forward {
        (pos + 1) % order.len()
    } else {
        (pos + order.len() - 1) % order.len()
    };
    ui.focus = order[next];
}

pub(super) fn handle_inline_text_action(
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
            Action::Paste(s) => buf.insert_str(&s),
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
                Action::Paste(s) => buf.insert_str(&s),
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
                    buf.insert_str(&s);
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
pub(super) fn step_space_selection(app: &AppState, ui: &mut UiState, dy: i32) {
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

/// Loads the page tree of the selected space (`Enter` in the SPACES section).
fn open_selected_space(app: &mut AppState, ui: &mut UiState) {
    let site_id = app
        .space_site_ids
        .get(ui.confluence_ui.selected_space)
        .cloned();
    if let Some(sp) = app.spaces.get(ui.confluence_ui.selected_space).cloned() {
        ui.confluence_ui.selected_tree_row = 0;
        app.request_space_root_pages_for_site(ui, site_id.as_deref(), &sp.key);
    }
}

pub(super) fn move_direction(app: &mut AppState, ui: &mut UiState, dy: i32, dx: i32) {
    match ui.active_tab {
        WorkspaceTab::Board => match ui.focus {
            PaneFocus::Nav => {
                if dy != 0 {
                    if ui.board_ui.nav_section == 0 {
                        let len = app.boards.len();
                        ui.board_ui.selected_board =
                            step_index(ui.board_ui.selected_board, dy, len);
                        ui.board_ui.user_moved_board = true;
                    } else {
                        let len = app.sprints.len();
                        ui.board_ui.selected_sprint =
                            step_index(ui.board_ui.selected_sprint, dy, len);
                    }
                } else if dx != 0 {
                    ui.board_ui.nav_section = if ui.board_ui.nav_section == 0 { 1 } else { 0 };
                }
            }
            PaneFocus::Detail => {
                if dy != 0 {
                    ui.board_ui.detail_scroll = apply_scroll_clamped(
                        ui.board_ui.detail_scroll,
                        dy * 2,
                        ui.board_ui.detail_max_scroll,
                    );
                }
            }
            _ => {
                let cols = app.build_kanban_columns(ui);
                if cols.is_empty() {
                    return;
                }
                if dx != 0 {
                    ui.board_ui.selected_col = step_index(ui.board_ui.selected_col, dx, cols.len());
                    let col_len = cols[ui.board_ui.selected_col].issues.len();
                    ui.board_ui.selected_row =
                        ui.board_ui.selected_row.min(col_len.saturating_sub(1));
                }
                if dy != 0 {
                    let col_len = cols[ui.board_ui.selected_col].issues.len();
                    ui.board_ui.selected_row = step_index(ui.board_ui.selected_row, dy, col_len);
                }
            }
        },
        WorkspaceTab::Issues => match ui.focus {
            PaneFocus::Nav => {
                if dy != 0 {
                    if ui.issue_ui.nav_section == 0 {
                        let len = app.saved_filters.len();
                        ui.issue_ui.selected_filter =
                            step_index(ui.issue_ui.selected_filter, dy, len);
                    } else {
                        let len = app.filtered_issues(ui).len();
                        ui.issue_ui.selected_issue =
                            step_index(ui.issue_ui.selected_issue, dy, len);
                    }
                } else if dx != 0 {
                    ui.issue_ui.nav_section = if ui.issue_ui.nav_section == 0 { 1 } else { 0 };
                }
            }
            _ => {
                if dy != 0 {
                    ui.issue_ui.detail_scroll = apply_scroll_clamped(
                        ui.issue_ui.detail_scroll,
                        dy * 2,
                        ui.issue_ui.detail_max_scroll,
                    );
                }
            }
        },
        WorkspaceTab::MyWork => {
            if dx != 0 {
                ui.my_work_ui.active_column = if ui.my_work_ui.active_column == 0 {
                    1
                } else {
                    0
                };
            }
            if dy != 0 {
                if ui.my_work_ui.active_column == 0 {
                    let len = app.my_issues.len();
                    ui.my_work_ui.selected_issue =
                        step_index(ui.my_work_ui.selected_issue, dy, len);
                } else {
                    let len = app.my_pages.len();
                    ui.my_work_ui.selected_page = step_index(ui.my_work_ui.selected_page, dy, len);
                }
            }
        }
        WorkspaceTab::Confluence => match ui.focus {
            PaneFocus::Nav => {
                if dy != 0 {
                    if ui.confluence_ui.nav_section == 0 {
                        step_space_selection(app, ui, dy);
                    } else {
                        let len = app.current_confluence_tree(ui).len();
                        ui.confluence_ui.selected_tree_row =
                            step_index(ui.confluence_ui.selected_tree_row, dy, len);
                    }
                } else if dx != 0 {
                    ui.confluence_ui.nav_section = if ui.confluence_ui.nav_section == 0 {
                        1
                    } else {
                        0
                    };
                }
            }
            PaneFocus::Detail => {
                if let Some(page) = &app.active_page {
                    let len = page.toc.iter().filter(|t| t.level <= 4).count();
                    ui.confluence_ui.selected_toc =
                        step_index(ui.confluence_ui.selected_toc, dy, len);
                }
            }
            _ => {
                if dy != 0 {
                    ui.confluence_ui.reader_scroll = apply_scroll_clamped(
                        ui.confluence_ui.reader_scroll,
                        dy * 2,
                        ui.confluence_ui.reader_max_scroll,
                    );
                }
            }
        },
        WorkspaceTab::Search => {
            if dy != 0 {
                let len = app.search_hits.len();
                ui.search_ui.selected_hit = step_index(ui.search_ui.selected_hit, dy, len);
            }
        }
        WorkspaceTab::Directory => {
            if dx != 0 {
                ui.directory_ui.section = if ui.directory_ui.section == 0 { 1 } else { 0 };
            }
            if dy != 0 {
                if ui.directory_ui.section == 0 {
                    let len = app.projects.len();
                    ui.directory_ui.selected_project =
                        step_index(ui.directory_ui.selected_project, dy, len);
                } else {
                    let len = app.spaces.len();
                    ui.directory_ui.selected_space =
                        step_index(ui.directory_ui.selected_space, dy, len);
                }
            }
        }
    }
}

pub(super) fn scroll_active_pane(app: &mut AppState, ui: &mut UiState, delta: i32) {
    match ui.active_tab {
        WorkspaceTab::Board => {
            ui.board_ui.detail_scroll = apply_scroll_clamped(
                ui.board_ui.detail_scroll,
                delta,
                ui.board_ui.detail_max_scroll,
            );
        }
        WorkspaceTab::Issues => {
            ui.issue_ui.detail_scroll = apply_scroll_clamped(
                ui.issue_ui.detail_scroll,
                delta,
                ui.issue_ui.detail_max_scroll,
            );
        }
        WorkspaceTab::Confluence => {
            ui.confluence_ui.reader_scroll = apply_scroll_clamped(
                ui.confluence_ui.reader_scroll,
                delta,
                ui.confluence_ui.reader_max_scroll,
            );
        }
        WorkspaceTab::MyWork | WorkspaceTab::Search | WorkspaceTab::Directory => {
            let step = if delta < 0 { -1 } else { 1 };
            move_direction(app, ui, step, 0);
        }
    }
}

pub(super) fn activate_selection(app: &mut AppState, ui: &mut UiState) {
    match ui.active_tab {
        WorkspaceTab::Board => match ui.focus {
            PaneFocus::Nav => {
                if ui.board_ui.nav_section == 0 {
                    app.request_board_load(ui, ui.board_ui.selected_board, None);
                } else if let Some(sp) = app.sprints.get(ui.board_ui.selected_sprint) {
                    app.request_board_load(ui, ui.board_ui.selected_board, Some(sp.id));
                }
            }
            _ => {
                ui.board_ui.drawer_open = true;
                let site_id = app.active_board_site_id(ui).map(str::to_string);
                if let Some(issue) = app.selected_board_issue(ui) {
                    app.request_issue_detail_for_site(ui, site_id.as_deref(), &issue.key);
                }
            }
        },
        WorkspaceTab::Issues => {
            if ui.issue_ui.nav_section == 0 {
                if let Some(f) = app.saved_filters.get(ui.issue_ui.selected_filter).cloned() {
                    ui.issue_ui.jql.set_text(f.jql.clone());
                    app.request_jql_search(ui, f.jql, f.name);
                }
            } else {
                let list = app.filtered_issues_with_sites(ui);
                if let Some((sid, it)) = list.get(ui.issue_ui.selected_issue) {
                    app.request_issue_detail_for_site(ui, Some(sid.as_str()), &it.key);
                    ui.focus = PaneFocus::Main;
                }
            }
        }
        WorkspaceTab::MyWork => {
            if ui.my_work_ui.active_column == 0 {
                let site_id = app
                    .my_issue_site_ids
                    .get(ui.my_work_ui.selected_issue)
                    .cloned();
                if let Some(it) = app.my_issues.get(ui.my_work_ui.selected_issue).cloned() {
                    app.jump_to_cross_ref_for_site(
                        ui,
                        site_id.as_deref(),
                        CrossRefTarget::JiraIssue {
                            key: it.key,
                            label: Some(it.summary),
                        },
                    );
                }
            } else {
                let site_id = app
                    .my_page_site_ids
                    .get(ui.my_work_ui.selected_page)
                    .cloned();
                if let Some(pg) = app.my_pages.get(ui.my_work_ui.selected_page).cloned() {
                    app.jump_to_cross_ref_for_site(
                        ui,
                        site_id.as_deref(),
                        CrossRefTarget::ConfluencePage {
                            page_id: pg.id,
                            title: Some(pg.title),
                        },
                    );
                }
            }
        }
        WorkspaceTab::Confluence => match ui.focus {
            PaneFocus::Nav => {
                if ui.confluence_ui.nav_section == 0 {
                    open_selected_space(app, ui);
                } else {
                    let site_id = app.active_space_site_id(ui).map(str::to_string);
                    let tree = app.current_confluence_tree(ui);
                    if let Some(row) = tree.get(ui.confluence_ui.selected_tree_row) {
                        let page = row.page.clone();
                        app.request_page_detail_for_site(ui, site_id.as_deref(), &page.id);
                        if row.expandable {
                            app.toggle_expand_page(ui, &page);
                        }
                    }
                }
            }
            PaneFocus::Detail => {
                if let Some(page) = &app.active_page {
                    if let Some(entry) = page
                        .toc
                        .iter()
                        .filter(|t| t.level <= 4)
                        .nth(ui.confluence_ui.selected_toc)
                    {
                        ui.confluence_ui.reader_scroll = entry.line_hint as u16;
                        ui.focus = PaneFocus::Main;
                    }
                }
            }
            _ => {}
        },
        WorkspaceTab::Search => {
            let site_id = app
                .search_hit_site_ids
                .get(ui.search_ui.selected_hit)
                .cloned();
            if let Some(hit) = app.search_hits.get(ui.search_ui.selected_hit).cloned() {
                let target = match hit.kind {
                    SearchHitKind::JiraIssue => CrossRefTarget::JiraIssue {
                        key: hit.id_or_key,
                        label: Some(hit.title),
                    },
                    SearchHitKind::ConfluencePage => CrossRefTarget::ConfluencePage {
                        page_id: hit.id_or_key,
                        title: Some(hit.title),
                    },
                };
                app.jump_to_cross_ref_for_site(ui, site_id.as_deref(), target);
            }
        }
        WorkspaceTab::Directory => {
            if ui.directory_ui.section == 0 {
                let row = ui.directory_ui.selected_project;
                if let Some(proj) = app.projects.get(row).cloned() {
                    let site_id = app.project_row_site(row);
                    ui.active_tab = WorkspaceTab::Issues;
                    let jql = format!("project = {} ORDER BY updated DESC", proj.key);
                    ui.issue_ui.jql.set_text(jql.clone());
                    app.request_jql_search_for_site(ui, Some(&site_id), jql, proj.key);
                }
            } else {
                // Directory and SPACES list the same `spaces` rows, so the row index (not the
                // key, which two sites can share) carries the selection over.
                let row = ui.directory_ui.selected_space;
                if let Some(sp) = app.spaces.get(row).cloned() {
                    let site_id = app.space_row_site(row);
                    ui.confluence_ui.selected_space = row;
                    ui.confluence_ui.user_moved_space = true;
                    ui.active_tab = WorkspaceTab::Confluence;
                    app.request_space_root_pages_for_site(ui, Some(&site_id), &sp.key);
                }
            }
        }
    }
}

pub(super) fn step_index(cur: usize, delta: i32, len: usize) -> usize {
    if len == 0 {
        return 0;
    }
    if delta < 0 {
        cur.saturating_sub((-delta) as usize)
    } else {
        (cur + delta as usize).min(len - 1)
    }
}

pub(super) fn apply_scroll(cur: u16, delta: i32) -> u16 {
    if delta < 0 {
        cur.saturating_sub((-delta) as u16)
    } else {
        cur.saturating_add(delta as u16)
    }
}

pub(super) fn apply_scroll_clamped(cur: u16, delta: i32, max_scroll: u16) -> u16 {
    let next = apply_scroll(cur, delta);
    if max_scroll > 0 {
        next.min(max_scroll)
    } else {
        next
    }
}
