//! Hover-targeted mouse wheel scrolling across nav rails, kanban columns, TOC, and detail panes.

use crate::ui::{
    app::{AppState, PaneFocus, UiState, WorkspaceTab},
    hitmap::HitTarget,
};

use super::super::navigation::{
    move_direction, scroll_active_pane, step_index, step_space_selection,
};

pub(in crate::ui::action) fn handle_mouse_scroll(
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
