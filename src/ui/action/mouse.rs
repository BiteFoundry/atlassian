//! Mouse click, multi-click, drag selection, divider/scrollbar drag, hover,
//! right-click context menu, and hover-targeted wheel scrolling.

use bitefoundry_tui_mouse::{
    encode_osc52, encode_osc52_tmux, extract_selection_text, ClickKind, ScrollbarAction,
    ScrollbarGeom,
};
use ratatui::layout::{Position, Rect};

use crate::{
    models::CrossRefTarget,
    ui::{
        app::{AppState, PaneFocus, UiState, WorkspaceTab},
        hitmap::{ButtonId, DividerId, HitTarget, ScrollbarId},
        keymap::Action,
    },
};

use super::{
    navigation::{
        activate_selection, move_direction, scroll_active_pane, step_index, step_space_selection,
        switch_tab,
    },
    overlays::{open_attachments, open_context_menu_at},
};

/// Result of handling a mouse click; `ReDispatch(act)` asks `action::mod::dispatch` to run `act`
/// without creating a cyclic dependency back to `action::mod`.
pub(super) enum MouseStep {
    Done,
    Quit,
    ReDispatch(Action),
}

pub(super) fn record_click(ui: &mut UiState, row: u16, col: u16) -> ClickKind {
    ui.clicks.record(Position::new(col, row))
}

/// Applies an absolute scroll offset produced by scrollbar track click or thumb drag.
pub(super) fn apply_scrollbar_offset(id: ScrollbarId, offset: usize, ui: &mut UiState) {
    let off = u16::try_from(offset).unwrap_or(u16::MAX);
    match id {
        ScrollbarId::IssueDetail => {
            ui.issue_ui.detail_scroll = off.min(ui.issue_ui.detail_max_scroll);
        }
        ScrollbarId::BoardDetail => {
            ui.board_ui.detail_scroll = off.min(ui.board_ui.detail_max_scroll);
        }
        ScrollbarId::WikiReader => {
            ui.confluence_ui.reader_scroll = off.min(ui.confluence_ui.reader_max_scroll);
        }
        ScrollbarId::HelpModal => {
            ui.help_scroll = off.min(ui.help_max_scroll);
        }
    }
}

/// Handles `Down(Left)` on a registered scrollbar track/thumb.
pub(super) fn handle_scrollbar_down(
    id: ScrollbarId,
    geom: ScrollbarGeom,
    row: u16,
    ui: &mut UiState,
) {
    ui.drag_selection.clear();
    match geom.click_action(row) {
        ScrollbarAction::ThumbGrab { grab_offset } => {
            ui.scrollbar_drag.start(id, geom, grab_offset);
        }
        ScrollbarAction::PageUp => {
            let next = geom.scroll_offset.saturating_sub(geom.page_step());
            apply_scrollbar_offset(id, next, ui);
        }
        ScrollbarAction::PageDown => {
            let next = (geom.scroll_offset + geom.page_step()).min(geom.max_scroll());
            apply_scrollbar_offset(id, next, ui);
        }
        ScrollbarAction::JumpTo(offset) => {
            apply_scrollbar_offset(id, offset, ui);
        }
    }
}

/// Resolves the inner readable content pane rect at `(row, col)` (excluding `│` dividers and modal borders).
pub(super) fn pane_rect_for_selection(row: u16, col: u16, ui: &UiState) -> Option<Rect> {
    if ui.has_overlay() {
        if let Some(body) = ui.hitmap.region_of(HitTarget::OverlayBody) {
            let inner = Rect::new(
                body.x.saturating_add(1),
                body.y.saturating_add(1),
                body.width.saturating_sub(2),
                body.height.saturating_sub(2),
            );
            if inner.contains(Position::new(col, row)) {
                return Some(inner);
            }
        }
        return None;
    }

    if let Some(sub_pane) = ui.hitmap.hit_rect_matching(row, col, |t| {
        matches!(
            t,
            HitTarget::KanbanColumn(_)
                | HitTarget::MyWorkIssuesPane
                | HitTarget::MyWorkPagesPane
                | HitTarget::TocPane
                | HitTarget::SearchResultsPane
                | HitTarget::DirectoryProjectsPane
                | HitTarget::DirectorySpacesPane
                | HitTarget::DirectorySitesPane
        )
    }) {
        return Some(sub_pane);
    }

    let pos = Position::new(col, row);
    ui.pane_rects.iter().find(|r| r.contains(pos)).copied()
}

/// Arms buffer drag text selection for a left-press inside a readable pane.
pub(super) fn arm_drag_selection(row: u16, col: u16, ui: &mut UiState) {
    if let Some(pane) = pane_rect_for_selection(row, col, ui) {
        ui.drag_selection.on_down(pane, Position::new(col, row));
    } else {
        ui.drag_selection.clear();
    }
}

/// Handles `Drag(Left)` in strict priority order: divider -> scrollbar -> text selection.
pub(super) fn handle_mouse_drag(row: u16, col: u16, ui: &mut UiState) {
    if let Some(div_id) = ui.divider_drag.active_id() {
        match div_id {
            DividerId::NavRail => {
                let max_w = (ui.term_width / 2).max(16);
                if let Some(new_w) = ui.divider_drag.update(col, 16, max_w) {
                    ui.nav_width_override = Some(new_w);
                }
            }
            DividerId::RightDrawer => {
                let max_w = (ui.term_width * 60 / 100).max(24);
                if let Some(new_w) = ui.divider_drag.update_reversed(col, 24, max_w) {
                    ui.drawer_width_override = Some(new_w);
                }
            }
        }
        return;
    }

    if let Some(sb_id) = ui.scrollbar_drag.active_id() {
        if let Some(offset) = ui.scrollbar_drag.update(row) {
            apply_scrollbar_offset(sb_id, offset, ui);
        }
        return;
    }

    let _ = ui.drag_selection.on_drag(Position::new(col, row));
}

/// Handles `Up(Left)` in strict priority order: divider -> scrollbar -> text selection copy + OSC 52.
pub(super) fn handle_mouse_up(row: u16, col: u16, ui: &mut UiState) {
    if let Some(div_id) = ui.divider_drag.active_id() {
        if let Some(final_w) = ui.divider_drag.end() {
            match div_id {
                DividerId::NavRail => ui.nav_width_override = Some(final_w),
                DividerId::RightDrawer => ui.drawer_width_override = Some(final_w),
            }
        }
        return;
    }

    if ui.scrollbar_drag.end().is_some() {
        return;
    }

    if let Some((pane, anchor, cursor)) = ui.drag_selection.on_up(Position::new(col, row)) {
        if let Some(buf) = ui.last_frame_buf.as_ref() {
            let text = extract_selection_text(buf, pane, anchor, cursor);
            if !text.is_empty() {
                if !cfg!(test) {
                    let _ = crate::ui::overlays::copy_to_clipboard(&text);
                }
                let seq = if std::env::var_os("TMUX").is_some() {
                    encode_osc52_tmux(&text)
                } else {
                    encode_osc52(&text)
                };
                ui.pending_osc52 = Some(seq);
                let chars = text.chars().count();
                ui.success(format!("Copied selection ({chars} chars)"));
            }
        }
    }
}

/// Handles coalesced `Moved` hover coordinate updates outside the Theme Picker modal.
pub(super) fn handle_mouse_move(row: u16, col: u16, ui: &mut UiState) {
    let _ = ui.hover.set_coords(col, row);
}

pub(super) fn handle_mouse_right_click(
    row: u16,
    col: u16,
    app: &mut AppState,
    ui: &mut UiState,
) -> bool {
    if let Some(target) = ui.hitmap.hit(row, col) {
        match target {
            HitTarget::KanbanCard { col: c, row: r } => {
                ui.focus = PaneFocus::Main;
                ui.board_ui.selected_col = c;
                ui.board_ui.selected_row = r;
                let site_id = app.active_board_site_id(ui).map(str::to_string);
                if let Some(issue) = app.selected_board_issue(ui) {
                    app.request_issue_detail_for_site(ui, site_id.as_deref(), &issue.key);
                }
            }
            HitTarget::BoardItem(idx) => {
                ui.focus = PaneFocus::Nav;
                ui.board_ui.nav_section = 0;
                ui.board_ui.selected_board = idx;
            }
            HitTarget::SprintItem(idx) => {
                ui.focus = PaneFocus::Nav;
                ui.board_ui.nav_section = 1;
                ui.board_ui.selected_sprint = idx;
            }
            HitTarget::FilterItem(idx) => {
                ui.focus = PaneFocus::Nav;
                ui.issue_ui.nav_section = 0;
                ui.issue_ui.selected_filter = idx;
            }
            HitTarget::IssueRow(idx) => {
                ui.focus = PaneFocus::Nav;
                ui.issue_ui.nav_section = 1;
                ui.issue_ui.selected_issue = idx;
                let list = app.filtered_issues_with_sites(ui);
                if let Some((sid, it)) = list.get(idx) {
                    app.request_issue_detail_for_site(ui, Some(sid.as_str()), &it.key);
                }
            }
            HitTarget::MyWorkIssue(idx) => {
                ui.my_work_ui.active_column = 0;
                ui.my_work_ui.selected_issue = idx;
            }
            HitTarget::MyWorkPage(idx) => {
                ui.my_work_ui.active_column = 1;
                ui.my_work_ui.selected_page = idx;
            }
            HitTarget::SpaceItem(idx) => {
                ui.focus = PaneFocus::Nav;
                ui.confluence_ui.nav_section = 0;
                ui.confluence_ui.selected_space = idx;
            }
            HitTarget::TreeRow(idx) | HitTarget::TreeChevron(idx) => {
                ui.focus = PaneFocus::Nav;
                ui.confluence_ui.nav_section = 1;
                ui.confluence_ui.selected_tree_row = idx;
                let site_id = app.active_space_site_id(ui).map(str::to_string);
                let tree = app.current_confluence_tree(ui);
                if let Some(row_item) = tree.get(idx) {
                    let page_id = row_item.page.id.clone();
                    app.request_page_detail_for_site(ui, site_id.as_deref(), &page_id);
                }
            }
            HitTarget::SearchHit(idx) => {
                ui.focus = PaneFocus::Main;
                ui.search_ui.selected_hit = idx;
            }
            HitTarget::DirectoryProject(idx) => {
                ui.directory_ui.section = 0;
                ui.directory_ui.selected_project = idx;
            }
            HitTarget::DirectorySpace(idx) => {
                ui.directory_ui.section = 1;
                ui.directory_ui.selected_space = idx;
            }
            HitTarget::DetailPane => {
                ui.focus = if ui.active_tab == WorkspaceTab::Board {
                    PaneFocus::Detail
                } else {
                    PaneFocus::Main
                };
            }
            _ => {}
        }
    }
    open_context_menu_at((col, row), app, ui);
    false
}

pub(super) fn handle_mouse_click(
    row: u16,
    col: u16,
    app: &mut AppState,
    ui: &mut UiState,
) -> MouseStep {
    let Some(target) = ui.hitmap.hit(row, col) else {
        ui.issue_ui.local_filter_active = false;
        ui.confluence_ui.space_filter_active = false;
        arm_drag_selection(row, col, ui);
        return MouseStep::Done;
    };

    // Drag-exclusive chrome targets capture the press immediately without multi-click or text selection.
    match target {
        HitTarget::PaneDivider(div_id) => {
            ui.drag_selection.clear();
            let initial_w = match div_id {
                DividerId::NavRail => ui.last_nav_width.max(16),
                DividerId::RightDrawer => ui.last_drawer_width.max(24),
            };
            ui.divider_drag.start(div_id, col, initial_w);
            return MouseStep::Done;
        }
        HitTarget::Scrollbar { id, geom } => {
            handle_scrollbar_down(id, geom, row, ui);
            return MouseStep::Done;
        }
        _ => {}
    }

    let is_double_click = record_click(ui, row, col).is_double();

    if matches!(target, HitTarget::Tab(_) | HitTarget::Button(_)) {
        ui.drag_selection.clear();
    } else {
        arm_drag_selection(row, col, ui);
    }
    if !matches!(
        target,
        HitTarget::SpaceItem(_)
            | HitTarget::SiteGroupHeader(_)
            | HitTarget::Button(ButtonId::FocusLocalFilter)
    ) {
        ui.confluence_ui.space_filter_active = false;
    }
    if !matches!(target, HitTarget::Button(ButtonId::FocusLocalFilter)) {
        ui.issue_ui.local_filter_active = false;
    }
    match target {
        HitTarget::Tab(idx) => switch_tab(WorkspaceTab::from_index(idx), app, ui),
        HitTarget::BoardNavBoards => {
            ui.focus = PaneFocus::Nav;
            ui.board_ui.nav_section = 0;
        }
        HitTarget::BoardNavSprints => {
            ui.focus = PaneFocus::Nav;
            ui.board_ui.nav_section = 1;
        }
        HitTarget::BoardItem(idx) => {
            ui.focus = PaneFocus::Nav;
            ui.board_ui.nav_section = 0;
            ui.board_ui.selected_board = idx;
            ui.board_ui.selected_sprint = 0;
            ui.board_ui.col_scroll = 0;
            ui.board_ui.user_moved_board = true;
            app.request_board_load(ui, idx, None);
        }
        HitTarget::SprintItem(idx) => {
            ui.focus = PaneFocus::Nav;
            ui.board_ui.nav_section = 1;
            ui.board_ui.selected_sprint = idx;
            if let Some(sp) = app.sprints.get(idx) {
                app.request_board_load(ui, ui.board_ui.selected_board, Some(sp.id));
            }
        }
        HitTarget::KanbanColumn(c) => {
            ui.focus = PaneFocus::Main;
            ui.board_ui.selected_col = c;
            app.clamp_selections(ui);
        }
        HitTarget::KanbanCard { col: c, row: r } => {
            ui.focus = PaneFocus::Main;
            ui.board_ui.selected_col = c;
            ui.board_ui.selected_row = r;
            ui.board_ui.drawer_open = true;
            let site_id = app.active_board_site_id(ui).map(str::to_string);
            if let Some(issue) = app.selected_board_issue(ui) {
                if is_double_click {
                    let key = issue.key.clone();
                    let label = Some(issue.summary.clone());
                    app.jump_to_cross_ref_for_site(
                        ui,
                        site_id.as_deref(),
                        CrossRefTarget::JiraIssue { key, label },
                    );
                } else {
                    app.request_issue_detail_for_site(ui, site_id.as_deref(), &issue.key);
                }
            }
        }
        HitTarget::IssueNavFilters => {
            ui.focus = PaneFocus::Nav;
            ui.issue_ui.nav_section = 0;
        }
        HitTarget::IssueNavIssues => {
            ui.focus = PaneFocus::Nav;
            ui.issue_ui.nav_section = 1;
        }
        HitTarget::FilterItem(idx) => {
            ui.focus = PaneFocus::Nav;
            ui.issue_ui.nav_section = 0;
            ui.issue_ui.selected_filter = idx;
            if let Some(f) = app.saved_filters.get(idx).cloned() {
                ui.issue_ui.jql.set_text(f.jql.clone());
                app.request_jql_search(ui, f.jql, f.name);
            }
        }
        HitTarget::IssueRow(idx) => {
            ui.focus = PaneFocus::Nav;
            ui.issue_ui.nav_section = 1;
            ui.issue_ui.selected_issue = idx;
            let list = app.filtered_issues_with_sites(ui);
            if let Some((sid, it)) = list.get(idx) {
                app.request_issue_detail_for_site(ui, Some(sid.as_str()), &it.key);
            }
        }
        HitTarget::MyWorkIssuesPane => {
            ui.focus = PaneFocus::Main;
            ui.my_work_ui.active_column = 0;
        }
        HitTarget::MyWorkPagesPane => {
            ui.focus = PaneFocus::Main;
            ui.my_work_ui.active_column = 1;
        }
        HitTarget::MyWorkIssue(idx) => {
            ui.my_work_ui.active_column = 0;
            ui.my_work_ui.selected_issue = idx;
            let site_id = app.my_issue_site_ids.get(idx).cloned();
            if let Some(it) = app.my_issues.get(idx).cloned() {
                app.jump_to_cross_ref_for_site(
                    ui,
                    site_id.as_deref(),
                    CrossRefTarget::JiraIssue {
                        key: it.key,
                        label: Some(it.summary),
                    },
                );
            }
        }
        HitTarget::MyWorkPage(idx) => {
            ui.my_work_ui.active_column = 1;
            ui.my_work_ui.selected_page = idx;
            let site_id = app.my_page_site_ids.get(idx).cloned();
            if let Some(pg) = app.my_pages.get(idx).cloned() {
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
        HitTarget::WikiNavSpaces => {
            ui.focus = PaneFocus::Nav;
            ui.confluence_ui.nav_section = 0;
        }
        HitTarget::WikiNavTree => {
            ui.focus = PaneFocus::Nav;
            ui.confluence_ui.nav_section = 1;
        }
        HitTarget::SpaceItem(idx) => {
            ui.focus = PaneFocus::Nav;
            ui.confluence_ui.nav_section = 0;
            ui.confluence_ui.selected_space = idx;
            ui.confluence_ui.user_moved_space = true;
            ui.confluence_ui.selected_tree_row = 0;
            let site_id = app.space_site_ids.get(idx).cloned();
            if let Some(sp) = app.spaces.get(idx).cloned() {
                app.request_space_root_pages_for_site(ui, site_id.as_deref(), &sp.key);
            }
        }
        HitTarget::TreeChevron(idx) => {
            ui.focus = PaneFocus::Nav;
            ui.confluence_ui.nav_section = 1;
            ui.confluence_ui.selected_tree_row = idx;
            app.toggle_page_expand_only(ui, idx);
        }
        HitTarget::TreeRow(idx) => {
            ui.focus = PaneFocus::Nav;
            ui.confluence_ui.nav_section = 1;
            ui.confluence_ui.selected_tree_row = idx;
            let site_id = app.active_space_site_id(ui).map(str::to_string);
            let tree = app.current_confluence_tree(ui);
            if let Some(row) = tree.get(idx) {
                let page = row.page.clone();
                let expandable = row.expandable;
                app.request_page_detail_for_site(ui, site_id.as_deref(), &page.id);
                if is_double_click && expandable {
                    app.toggle_expand_page(ui, &page);
                }
            }
        }
        HitTarget::TocPane => {
            ui.focus = PaneFocus::Detail;
        }
        HitTarget::TocItem(idx) => {
            ui.focus = PaneFocus::Detail;
            ui.confluence_ui.selected_toc = idx;
            if let Some(page) = &app.active_page {
                if let Some(entry) = page.toc.iter().filter(|t| t.level <= 4).nth(idx) {
                    let max = ui.confluence_ui.reader_max_scroll;
                    let target_line = entry.line_hint as u16;
                    ui.confluence_ui.reader_scroll = if max > 0 {
                        target_line.min(max)
                    } else {
                        target_line
                    };
                }
            }
        }
        HitTarget::SearchResultsPane => {
            ui.focus = PaneFocus::Main;
        }
        HitTarget::SearchHit(idx) => {
            ui.focus = PaneFocus::Main;
            ui.search_ui.selected_hit = idx;
            activate_selection(app, ui);
        }
        HitTarget::DirectoryProjectsPane => {
            ui.focus = PaneFocus::Main;
            ui.directory_ui.section = 0;
        }
        HitTarget::DirectorySpacesPane => {
            ui.focus = PaneFocus::Main;
            ui.directory_ui.section = 1;
        }
        HitTarget::DirectorySitesPane => {
            ui.focus = PaneFocus::Main;
        }
        HitTarget::DirectorySiteRow(idx) => {
            ui.focus = PaneFocus::Main;
            ui.directory_ui.selected_site = idx;
            if is_double_click {
                let rows = app.build_connected_site_rows();
                if let Some(site_row) = rows.get(idx) {
                    app.apply_site_switcher_command(
                        crate::ui::overlays::site_switcher::SiteSwitcherCommand::SelectSite(
                            site_row.site_id.clone(),
                        ),
                        ui,
                    );
                }
            }
        }
        HitTarget::DirectoryProject(idx) => {
            ui.focus = PaneFocus::Main;
            ui.directory_ui.section = 0;
            ui.directory_ui.selected_project = idx;
            if is_double_click {
                activate_selection(app, ui);
            }
        }
        HitTarget::DirectorySpace(idx) => {
            ui.focus = PaneFocus::Main;
            ui.directory_ui.section = 1;
            ui.directory_ui.selected_space = idx;
            if is_double_click {
                activate_selection(app, ui);
            }
        }
        HitTarget::DetailSubtask(idx) => {
            let site_id = app.active_issue_site_id.clone();
            if let Some(sub) = app
                .active_issue
                .as_ref()
                .and_then(|d| d.subtasks.get(idx))
                .cloned()
            {
                app.jump_to_cross_ref_for_site(
                    ui,
                    site_id.as_deref(),
                    CrossRefTarget::JiraIssue {
                        key: sub.key,
                        label: Some(sub.summary),
                    },
                );
            }
        }
        HitTarget::DetailIssueLink(idx) => {
            let site_id = app.active_issue_site_id.clone();
            if let Some(link) = app
                .active_issue
                .as_ref()
                .and_then(|d| d.linked_issues.get(idx))
                .cloned()
            {
                app.jump_to_cross_ref_for_site(
                    ui,
                    site_id.as_deref(),
                    CrossRefTarget::JiraIssue {
                        key: link.key,
                        label: Some(link.summary),
                    },
                );
            }
        }
        HitTarget::DetailConfluenceLink(idx) => {
            let site_id = app.active_issue_site_id.clone();
            if let Some(link) = app
                .active_issue
                .as_ref()
                .and_then(|d| d.linked_pages.get(idx))
                .cloned()
            {
                if !link.page_id.trim().is_empty() {
                    app.jump_to_cross_ref_for_site(
                        ui,
                        site_id.as_deref(),
                        CrossRefTarget::ConfluencePage {
                            page_id: link.page_id,
                            title: Some(link.title),
                        },
                    );
                } else if !link.web_url.trim().is_empty() {
                    if let Err(err) = open::that(&link.web_url) {
                        ui.error(format!("Failed to open browser: {err}"));
                    }
                }
            }
        }
        HitTarget::WikiBreadcrumb(idx) => {
            let site_id = app.active_page_site_id.clone();
            if let Some(anc) = app
                .active_page
                .as_ref()
                .and_then(|p| p.ancestors.get(idx))
                .cloned()
            {
                app.jump_to_cross_ref_for_site(
                    ui,
                    site_id.as_deref(),
                    CrossRefTarget::ConfluencePage {
                        page_id: anc.id,
                        title: Some(anc.title),
                    },
                );
            }
        }
        HitTarget::JqlBar => {
            ui.focus = PaneFocus::JqlBar;
            ui.issue_ui.local_filter_active = false;
        }
        HitTarget::SearchBar => {
            ui.focus = PaneFocus::SearchBar;
        }
        HitTarget::DetailPane => {
            ui.focus = if ui.active_tab == WorkspaceTab::Board {
                PaneFocus::Detail
            } else {
                PaneFocus::Main
            };
        }
        HitTarget::NavPane => {
            ui.focus = PaneFocus::Nav;
        }
        HitTarget::Attachment(idx) => open_attachments(app, ui, Some(idx)),
        HitTarget::SiteGroupHeader(idx) => {
            if let Some(key) = ui.site_group_keys.get(idx).cloned() {
                if !ui.collapsed_site_groups.remove(&key) {
                    ui.collapsed_site_groups.insert(key);
                }
                app.clamp_selections(ui);
            }
        }
        HitTarget::Button(btn) => match btn {
            ButtonId::Quit => return MouseStep::Quit,
            ButtonId::RunJql => {
                ui.issue_ui.local_filter_active = false;
                let jql = ui.issue_ui.jql.text.trim().to_string();
                if !jql.is_empty() {
                    app.request_jql_search(ui, jql, "Custom JQL".to_string());
                }
                ui.focus = PaneFocus::Main;
            }
            ButtonId::FocusLocalFilter => match ui.active_tab {
                WorkspaceTab::Issues => {
                    ui.focus = PaneFocus::Nav;
                    ui.issue_ui.local_filter_active = true;
                }
                WorkspaceTab::Confluence => {
                    ui.focus = PaneFocus::Nav;
                    ui.confluence_ui.nav_section = 0;
                    ui.confluence_ui.space_filter_active = true;
                }
                _ => {
                    switch_tab(WorkspaceTab::Search, app, ui);
                }
            },
            ButtonId::CloseLocalFilter => {
                if ui.active_tab == WorkspaceTab::Issues {
                    ui.issue_ui.local_filter_active = false;
                    ui.issue_ui.local_filter.clear();
                    ui.focus = PaneFocus::Nav;
                    app.clamp_selections(ui);
                } else if ui.active_tab == WorkspaceTab::Confluence {
                    ui.confluence_ui.space_filter_active = false;
                    ui.confluence_ui.space_filter.clear();
                    app.keep_space_selection_visible(ui);
                }
            }
            ButtonId::BoardColPrev => {
                let prev_focus = ui.focus;
                ui.focus = PaneFocus::Main;
                move_direction(app, ui, 0, -1);
                ui.focus = prev_focus;
            }
            ButtonId::BoardColNext => {
                let prev_focus = ui.focus;
                ui.focus = PaneFocus::Main;
                move_direction(app, ui, 0, 1);
                ui.focus = prev_focus;
            }
            other => {
                if other != ButtonId::FocusJql {
                    ui.issue_ui.local_filter_active = false;
                    ui.confluence_ui.space_filter_active = false;
                    if matches!(ui.focus, PaneFocus::JqlBar | PaneFocus::SearchBar) {
                        ui.focus = PaneFocus::Main;
                    }
                }
                return MouseStep::ReDispatch(crate::ui::event::button_to_action(other));
            }
        },
        HitTarget::OverlayItem(_)
        | HitTarget::OverlayItemToggle(_)
        | HitTarget::OverlayField(_)
        | HitTarget::OverlayScrollArea
        | HitTarget::OverlayBody
        | HitTarget::OverlayClose
        | HitTarget::PaneDivider(_)
        | HitTarget::Scrollbar { .. } => {}
    }
    MouseStep::Done
}

pub(super) fn handle_mouse_scroll(
    delta: i32,
    row: u16,
    col: u16,
    app: &mut AppState,
    ui: &mut UiState,
) {
    let step = if delta < 0 { -1 } else { 1 };
    match ui.hitmap.hit(row, col) {
        // Hover-targeted left-nav scrolling for all 2-section navs.
        Some(HitTarget::BoardNavBoards | HitTarget::BoardItem(_)) => {
            let len = app.boards.len();
            ui.board_ui.selected_board = step_index(ui.board_ui.selected_board, step, len);
            ui.board_ui.user_moved_board = true;
        }
        Some(HitTarget::BoardNavSprints | HitTarget::SprintItem(_)) => {
            let len = app.sprints.len();
            ui.board_ui.selected_sprint = step_index(ui.board_ui.selected_sprint, step, len);
        }
        Some(HitTarget::IssueNavFilters | HitTarget::FilterItem(_)) => {
            let len = app.saved_filters.len();
            ui.issue_ui.selected_filter = step_index(ui.issue_ui.selected_filter, step, len);
        }
        Some(HitTarget::IssueNavIssues | HitTarget::IssueRow(_)) => {
            let len = app.filtered_issues(ui).len();
            ui.issue_ui.selected_issue = step_index(ui.issue_ui.selected_issue, step, len);
        }
        Some(HitTarget::WikiNavSpaces | HitTarget::SpaceItem(_)) => {
            step_space_selection(app, ui, step);
        }
        Some(HitTarget::WikiNavTree | HitTarget::TreeRow(_) | HitTarget::TreeChevron(_)) => {
            let len = app.current_confluence_tree(ui).len();
            ui.confluence_ui.selected_tree_row =
                step_index(ui.confluence_ui.selected_tree_row, step, len);
        }
        Some(HitTarget::SiteGroupHeader(_)) => match ui.active_tab {
            WorkspaceTab::Confluence => step_space_selection(app, ui, step),
            WorkspaceTab::Board => {
                let len = app.boards.len();
                ui.board_ui.selected_board = step_index(ui.board_ui.selected_board, step, len);
                ui.board_ui.user_moved_board = true;
            }
            WorkspaceTab::Issues => {
                let len = app.filtered_issues(ui).len();
                ui.issue_ui.selected_issue = step_index(ui.issue_ui.selected_issue, step, len);
            }
            _ => {}
        },
        Some(HitTarget::NavPane) => {
            let prev_focus = ui.focus;
            ui.focus = PaneFocus::Nav;
            move_direction(app, ui, step, 0);
            ui.focus = prev_focus;
        }
        // Hover-targeted Kanban column scrolling (scrolls the hovered column, never the drawer).
        Some(HitTarget::KanbanColumn(c) | HitTarget::KanbanCard { col: c, .. }) => {
            let cols = app.build_kanban_columns(ui);
            if let Some(col_data) = cols.get(c) {
                ui.board_ui.selected_col = c;
                ui.board_ui.selected_row = step_index(
                    ui.board_ui
                        .selected_row
                        .min(col_data.issues.len().saturating_sub(1)),
                    step,
                    col_data.issues.len(),
                );
            }
        }
        // Hover-targeted TOC drawer scrolling.
        Some(HitTarget::TocPane | HitTarget::TocItem(_)) => {
            if let Some(page) = &app.active_page {
                let len = page.toc.iter().filter(|t| t.level <= 4).count();
                ui.confluence_ui.selected_toc =
                    step_index(ui.confluence_ui.selected_toc, step, len);
            }
        }
        // Hover-targeted My Work column scrolling.
        Some(HitTarget::MyWorkIssuesPane | HitTarget::MyWorkIssue(_)) => {
            let len = app.my_issues.len();
            ui.my_work_ui.selected_issue = step_index(ui.my_work_ui.selected_issue, step, len);
        }
        Some(HitTarget::MyWorkPagesPane | HitTarget::MyWorkPage(_)) => {
            let len = app.my_pages.len();
            ui.my_work_ui.selected_page = step_index(ui.my_work_ui.selected_page, step, len);
        }
        // Hover-targeted Search results scrolling.
        Some(HitTarget::SearchResultsPane | HitTarget::SearchHit(_)) => {
            let len = app.search_hits.len();
            ui.search_ui.selected_hit = step_index(ui.search_ui.selected_hit, step, len);
        }
        // Hover-targeted Directory section scrolling.
        Some(HitTarget::DirectoryProjectsPane | HitTarget::DirectoryProject(_)) => {
            let len = app.projects.len();
            ui.directory_ui.selected_project =
                step_index(ui.directory_ui.selected_project, step, len);
        }
        Some(HitTarget::DirectorySpacesPane | HitTarget::DirectorySpace(_)) => {
            let len = app.spaces.len();
            ui.directory_ui.selected_space = step_index(ui.directory_ui.selected_space, step, len);
        }
        Some(HitTarget::DirectorySitesPane | HitTarget::DirectorySiteRow(_)) => {
            let len = app.build_connected_site_rows().len();
            ui.directory_ui.selected_site = step_index(ui.directory_ui.selected_site, step, len);
        }
        // Detail / reader pane and clickable content inside it.
        Some(
            HitTarget::DetailPane
            | HitTarget::Attachment(_)
            | HitTarget::DetailSubtask(_)
            | HitTarget::DetailIssueLink(_)
            | HitTarget::DetailConfluenceLink(_)
            | HitTarget::WikiBreadcrumb(_),
        ) => {
            scroll_active_pane(app, ui, delta);
        }
        _ => {
            if ui.active_tab == WorkspaceTab::Board && !ui.board_ui.drawer_open {
                let prev_focus = ui.focus;
                ui.focus = PaneFocus::Main;
                move_direction(app, ui, step, 0);
                ui.focus = prev_focus;
            } else {
                scroll_active_pane(app, ui, delta);
            }
        }
    }
}
