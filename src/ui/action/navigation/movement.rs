//! Directional movement, active-pane scrolling, and selection activation across workspace tabs.

use crate::{
    models::{CrossRefTarget, SearchHitKind},
    ui::app::{AppState, PaneFocus, UiState, WorkspaceTab},
};

use super::{
    apply_scroll_clamped,
    inline_text::{enter_selected_space, step_space_selection},
    step_index,
};

pub(in crate::ui::action) fn move_direction(
    app: &mut AppState,
    ui: &mut UiState,
    dy: i32,
    dx: i32,
) {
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

pub(in crate::ui::action) fn scroll_active_pane(app: &mut AppState, ui: &mut UiState, delta: i32) {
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

pub(in crate::ui::action) fn activate_selection(app: &mut AppState, ui: &mut UiState) {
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
                    enter_selected_space(app, ui);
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
