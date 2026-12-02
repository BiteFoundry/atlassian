//! Mouse click, multi-click, drag selection, divider/scrollbar drag, hover,
//! right-click context menu, and hover-targeted wheel scrolling.

mod click;
mod drag_drop;
mod scroll;

use bitefoundry_tui_mouse::{encode_osc52_auto, ClickKind, ScrollbarGeom};
use ratatui::layout::{Position, Rect};

use crate::ui::{
    app::{AppState, PaneFocus, UiState, WorkspaceTab},
    hitmap::{DividerId, HitTarget, ScrollbarId},
    keymap::Action,
};

use super::overlays::open_context_menu_at;

pub(super) use click::handle_mouse_click;
use drag_drop::arm_item_drag;
pub(super) use scroll::handle_mouse_scroll;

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

/// Handles `Down(Left)` on a registered scrollbar track/thumb via [`bitefoundry_tui_mouse::ScrollbarDrag::handle_click`].
pub(super) fn handle_scrollbar_down(
    id: ScrollbarId,
    geom: ScrollbarGeom,
    row: u16,
    ui: &mut UiState,
) {
    ui.item_drag.cancel();
    ui.drag_selection.clear();
    if let Some(next) = ui.scrollbar_drag.handle_click(id, geom, row) {
        apply_scrollbar_offset(id, next, ui);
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

/// Arms buffer drag text selection for a left-press inside a readable pane (clears any committed selection).
pub(super) fn arm_drag_selection(row: u16, col: u16, ui: &mut UiState) {
    let Some(mut pane) = pane_rect_for_selection(row, col, ui) else {
        ui.drag_selection.clear();
        return;
    };
    let mut scroll = 0;
    if let Some((_, track, offset)) = ui.pane_scroll(pane) {
        // Clamp to the scrolling body (below sticky headers) so logical rows map 1:1 to document lines.
        if (track.y..track.bottom()).contains(&row) {
            pane = Rect::new(pane.x, track.y, pane.width, track.height);
        }
        scroll = offset;
    }
    ui.drag_selection
        .on_down_at(pane, Position::new(col, row), scroll);
}

/// Copies the committed drag selection to the clipboard and OSC 52 with a toast.
pub(super) fn copy_drag_selection(ui: &mut UiState) {
    let Some(text) = ui.drag_selection.selected_text() else {
        return;
    };
    if !cfg!(test) {
        let _ = crate::ui::overlays::copy_to_clipboard(&text);
    }
    ui.pending_osc52 = Some(encode_osc52_auto(&text));
    let chars = text.chars().count();
    ui.success(format!("Copied selection ({chars} chars)"));
}

/// Handles `Drag(Left)` in strict priority order: divider -> scrollbar -> item_drag -> text selection.
pub(super) fn handle_mouse_drag(row: u16, col: u16, app: &AppState, ui: &mut UiState) {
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

    if drag_drop::handle_item_drag_move(row, col, app, ui) {
        return;
    }

    let pos = Position::new(col, row);
    let _ = ui.drag_selection.on_drag_at(pos, ui.selection_scroll());
    let delta = ui.drag_selection.edge_scroll_delta(row);
    let pane = ui.drag_selection.pane();
    if let Some((id, _, offset)) = pane.and_then(|p| ui.pane_scroll(p)).filter(|_| delta != 0) {
        apply_scrollbar_offset(id, offset.saturating_add_signed(delta), ui);
        let _ = ui.drag_selection.on_drag_at(pos, ui.selection_scroll());
    }
}

/// Handles `Up(Left)` in strict priority order: divider -> scrollbar -> item_drag -> text selection commit (no auto-copy).
pub(super) fn handle_mouse_up(row: u16, col: u16, app: &mut AppState, ui: &mut UiState) {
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

    if drag_drop::handle_item_drag_up(row, col, app, ui) {
        return;
    }

    let _ = ui
        .drag_selection
        .on_up_at(Position::new(col, row), ui.selection_scroll());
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
    if ui.item_drag.is_active() {
        ui.item_drag.cancel();
        return false;
    }
    ui.item_drag.cancel();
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
