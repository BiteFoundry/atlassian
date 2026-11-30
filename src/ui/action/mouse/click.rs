//! Workspace left-click dispatch across tabs, nav rails, cards, links, and toolbar buttons.

use crate::{
    models::CrossRefTarget,
    ui::{
        app::{AppState, PaneFocus, UiState, WorkspaceTab},
        hitmap::{ButtonId, DividerId, HitTarget},
    },
};

use super::super::{
    navigation::{activate_selection, move_direction, switch_tab},
    overlays::open_attachments,
};
use super::{arm_drag_selection, arm_item_drag, handle_scrollbar_down, record_click, MouseStep};

pub(in crate::ui::action) fn handle_mouse_click(
    row: u16,
    col: u16,
    alt_held: bool,
    app: &mut AppState,
    ui: &mut UiState,
) -> MouseStep {
    let Some(target) = ui.hitmap.hit(row, col) else {
        ui.item_drag.cancel();
        ui.issue_ui.local_filter_active = false;
        ui.confluence_ui.space_filter_active = false;
        arm_drag_selection(row, col, ui);
        return MouseStep::Done;
    };

    // Drag-exclusive chrome targets capture the press immediately without multi-click or text selection.
    match target {
        HitTarget::PaneDivider(div_id) => {
            ui.item_drag.cancel();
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
    prepare_click_selection_state(target, row, col, alt_held, is_double_click, app, ui);

    match target {
        HitTarget::Tab(idx) => switch_tab(WorkspaceTab::from_index(idx), app, ui),
        HitTarget::BoardNavBoards
        | HitTarget::BoardNavSprints
        | HitTarget::BoardItem(_)
        | HitTarget::SprintItem(_)
        | HitTarget::KanbanColumn(_)
        | HitTarget::KanbanCard { .. } => handle_board_click(target, is_double_click, app, ui),
        HitTarget::IssueNavFilters
        | HitTarget::IssueNavIssues
        | HitTarget::FilterItem(_)
        | HitTarget::IssueRow(_)
        | HitTarget::MyWorkIssuesPane
        | HitTarget::MyWorkPagesPane
        | HitTarget::MyWorkIssue(_)
        | HitTarget::MyWorkPage(_) => handle_issue_and_my_work_click(target, app, ui),
        HitTarget::WikiNavSpaces
        | HitTarget::WikiNavTree
        | HitTarget::SpaceItem(_)
        | HitTarget::TreeChevron(_)
        | HitTarget::TreeRow(_)
        | HitTarget::TocPane
        | HitTarget::TocItem(_) => handle_confluence_click(target, is_double_click, app, ui),
        HitTarget::SearchResultsPane
        | HitTarget::SearchHit(_)
        | HitTarget::DirectoryProjectsPane
        | HitTarget::DirectorySpacesPane
        | HitTarget::DirectorySitesPane
        | HitTarget::DirectorySiteRow(_)
        | HitTarget::DirectoryProject(_)
        | HitTarget::DirectorySpace(_) => {
            handle_search_and_directory_click(target, is_double_click, app, ui);
        }
        HitTarget::DetailSubtask(_)
        | HitTarget::DetailIssueLink(_)
        | HitTarget::DetailConfluenceLink(_)
        | HitTarget::WikiBreadcrumb(_)
        | HitTarget::JqlBar
        | HitTarget::SearchBar
        | HitTarget::DetailPane
        | HitTarget::NavPane
        | HitTarget::Attachment(_)
        | HitTarget::SiteGroupHeader(_) => handle_detail_and_chrome_click(target, app, ui),
        HitTarget::Button(btn) => return handle_button_click(btn, app, ui),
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

fn prepare_click_selection_state(
    target: HitTarget,
    row: u16,
    col: u16,
    alt_held: bool,
    is_double_click: bool,
    app: &AppState,
    ui: &mut UiState,
) {
    let is_draggable_item = matches!(target, HitTarget::KanbanCard { .. } | HitTarget::TreeRow(_));
    if !alt_held && is_draggable_item {
        ui.drag_selection.clear();
        if is_double_click || !arm_item_drag(target, row, col, app, ui) {
            ui.item_drag.cancel();
        }
    } else {
        ui.item_drag.cancel();
        if matches!(target, HitTarget::Tab(_) | HitTarget::Button(_)) {
            ui.drag_selection.clear();
        } else {
            arm_drag_selection(row, col, ui);
        }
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
}

fn handle_board_click(
    target: HitTarget,
    is_double_click: bool,
    app: &mut AppState,
    ui: &mut UiState,
) {
    match target {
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
            // Defer opening a closed detail drawer until click release (`ClickedWithoutDrag`)
            // so starting a Kanban card drag never collapses visible destination columns.
            if !ui.item_drag.is_engaged() {
                ui.board_ui.drawer_open = true;
            }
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
        _ => {}
    }
}

fn handle_issue_and_my_work_click(target: HitTarget, app: &mut AppState, ui: &mut UiState) {
    match target {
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
        _ => {}
    }
}

fn handle_confluence_click(
    target: HitTarget,
    is_double_click: bool,
    app: &mut AppState,
    ui: &mut UiState,
) {
    match target {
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
        _ => {}
    }
}

fn handle_search_and_directory_click(
    target: HitTarget,
    is_double_click: bool,
    app: &mut AppState,
    ui: &mut UiState,
) {
    match target {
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
        _ => {}
    }
}

fn handle_detail_and_chrome_click(target: HitTarget, app: &mut AppState, ui: &mut UiState) {
    match target {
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
        _ => {}
    }
}

fn handle_button_click(btn: ButtonId, app: &mut AppState, ui: &mut UiState) -> MouseStep {
    match btn {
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
    }
    MouseStep::Done
}
