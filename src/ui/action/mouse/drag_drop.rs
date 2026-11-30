//! Native item drag-and-drop for Jira Kanban cards (card -> column) and
//! Confluence sidebar pages (page -> parent page).

use std::collections::{HashSet, VecDeque};

use bitefoundry_tui_mouse::{DragDropOutcome, DragStep, DropFeedback, DropPosition};
use ratatui::layout::Position;

use crate::ui::{
    app::{AppState, AtlassianDragPayload, AtlassianDropTarget, SiteKey, TreeRow, UiState},
    hitmap::HitTarget,
};

/// Arms a pending item drag when `Down(Left)` hits a draggable Kanban card or Confluence tree row.
pub(super) fn arm_item_drag(
    target: HitTarget,
    row: u16,
    col: u16,
    app: &AppState,
    ui: &mut UiState,
) -> bool {
    let anchor = Position::new(col, row);
    match target {
        HitTarget::KanbanCard {
            col: card_col,
            row: card_row,
        } => {
            let columns = app.build_kanban_columns(ui);
            let Some(issue) = columns.get(card_col).and_then(|c| c.issues.get(card_row)) else {
                return false;
            };
            let site_id = app.active_board_site_id(ui).map(str::to_string);
            let label = format!("{} {}", issue.key, issue.summary);
            ui.item_drag.begin_pending(
                AtlassianDragPayload::KanbanCard {
                    col: card_col,
                    row: card_row,
                    issue_key: issue.key.clone(),
                    summary: issue.summary.clone(),
                    site_id,
                },
                label,
                anchor,
            );
            true
        }
        HitTarget::TreeRow(idx) => {
            let tree = app.current_confluence_tree(ui);
            let Some(row_item) = tree.get(idx) else {
                return false;
            };
            let site_id = app.active_space_site_id(ui).map(str::to_string);
            let version =
                (row_item.page.version_number > 0).then_some(row_item.page.version_number);
            let label = row_item.page.title.clone();
            ui.item_drag.begin_pending(
                AtlassianDragPayload::ConfluencePage {
                    page_id: row_item.page.id.clone(),
                    title: row_item.page.title.clone(),
                    space_key: row_item.page.space_key.clone(),
                    current_parent_id: row_item.page.parent_id.clone(),
                    version,
                    site_id,
                },
                label,
                anchor,
            );
            true
        }
        _ => false,
    }
}

/// Processes `Drag(Left)` when an item drag is pending or active.
/// Returns `true` when consumed by `item_drag`.
pub(super) fn handle_item_drag_move(row: u16, col: u16, app: &AppState, ui: &mut UiState) -> bool {
    if !ui.item_drag.is_engaged() {
        return false;
    }
    let step = ui.item_drag.on_drag(Position::new(col, row));
    if matches!(step, DragStep::Activated | DragStep::Moved) {
        let feedback = resolve_drop_feedback(row, col, app, ui);
        ui.item_drag.set_feedback(feedback);
    }
    true
}

/// Processes `Up(Left)` when an item drag is pending or active.
/// Returns `true` when consumed by `item_drag`.
pub(super) fn handle_item_drag_up(
    row: u16,
    col: u16,
    app: &mut AppState,
    ui: &mut UiState,
) -> bool {
    if !ui.item_drag.is_engaged() {
        return false;
    }
    if ui.item_drag.is_active() {
        let feedback = resolve_drop_feedback(row, col, app, ui);
        ui.item_drag.set_feedback(feedback);
    }
    match ui.item_drag.on_up(Position::new(col, row)) {
        DragDropOutcome::Dropped { payload, target } => {
            execute_item_drop(payload, target, app, ui);
        }
        DragDropOutcome::ClickedWithoutDrag(AtlassianDragPayload::KanbanCard { .. }) => {
            ui.board_ui.drawer_open = true;
        }
        DragDropOutcome::ClickedWithoutDrag(_)
        | DragDropOutcome::Cancelled
        | DragDropOutcome::Ignored => {}
    }
    true
}

fn resolve_drop_feedback(
    row: u16,
    col: u16,
    app: &AppState,
    ui: &UiState,
) -> Option<DropFeedback<AtlassianDropTarget>> {
    let payload = ui.item_drag.active_payload()?;
    match payload {
        AtlassianDragPayload::KanbanCard { col: src_col, .. } => {
            let dst_col = match ui.hitmap.hit(row, col)? {
                HitTarget::KanbanColumn(c) | HitTarget::KanbanCard { col: c, .. } => c,
                _ => return None,
            };
            let col_rect = ui.hitmap.region_of(HitTarget::KanbanColumn(dst_col))?;
            let columns = app.build_kanban_columns(ui);
            let dst = columns.get(dst_col)?;
            let target = AtlassianDropTarget::KanbanColumn {
                col: dst_col,
                title: dst.title.clone(),
                category: dst.category,
            };
            if dst_col == *src_col {
                Some(DropFeedback::invalid(
                    DropPosition::Into(target),
                    col_rect,
                    "Same column",
                ))
            } else {
                Some(DropFeedback::valid(
                    DropPosition::Into(target),
                    col_rect,
                    dst.title.clone(),
                ))
            }
        }
        AtlassianDragPayload::ConfluencePage {
            page_id,
            space_key,
            current_parent_id,
            site_id,
            ..
        } => {
            let target_idx = match ui.hitmap.hit(row, col)? {
                HitTarget::TreeRow(idx) | HitTarget::TreeChevron(idx) => idx,
                _ => return None,
            };
            let row_rect = ui.hitmap.region_of(HitTarget::TreeRow(target_idx))?;
            let tree = app.current_confluence_tree(ui);
            let target_row = tree.get(target_idx)?;
            let target = AtlassianDropTarget::ConfluenceParent {
                page_id: target_row.page.id.clone(),
                title: target_row.page.title.clone(),
                space_key: target_row.page.space_key.clone(),
            };
            if target_row.page.id == *page_id {
                return Some(DropFeedback::invalid(
                    DropPosition::Into(target),
                    row_rect,
                    "Cannot drop onto self",
                ));
            }
            if current_parent_id.as_deref() == Some(target_row.page.id.as_str()) {
                return Some(DropFeedback::invalid(
                    DropPosition::Into(target),
                    row_rect,
                    "Already under parent",
                ));
            }
            if !space_key.eq_ignore_ascii_case(&target_row.page.space_key) {
                return Some(DropFeedback::invalid(
                    DropPosition::Into(target),
                    row_rect,
                    "Different space",
                ));
            }
            if is_confluence_descendant(
                app,
                ui,
                site_id.as_deref(),
                page_id,
                &target_row.page.id,
                &tree,
            ) {
                return Some(DropFeedback::invalid(
                    DropPosition::Into(target),
                    row_rect,
                    "Cannot move into child",
                ));
            }
            Some(DropFeedback::valid(
                DropPosition::Into(target),
                row_rect,
                target_row.page.title.clone(),
            ))
        }
    }
}

fn is_confluence_descendant(
    app: &AppState,
    ui: &UiState,
    site_id: Option<&str>,
    ancestor_id: &str,
    candidate_id: &str,
    tree: &[TreeRow],
) -> bool {
    // 1. Check the flattened visible tree by depth nesting.
    if let Some(src_pos) = tree.iter().position(|r| r.page.id == ancestor_id) {
        let src_depth = tree[src_pos].depth;
        for row in tree.iter().skip(src_pos + 1) {
            if row.depth <= src_depth {
                break;
            }
            if row.page.id == candidate_id {
                return true;
            }
        }
    }

    // 2. Also walk `page_children_map` (handles collapsed subtrees).
    let site = site_id
        .map(str::to_string)
        .unwrap_or_else(|| app.tree_site(ui));
    let mut visited = HashSet::new();
    let mut queue = VecDeque::new();
    visited.insert(ancestor_id.to_string());
    queue.push_back(ancestor_id.to_string());
    while let Some(cur) = queue.pop_front() {
        let key = SiteKey::new(&site, &cur);
        if let Some(children) = app.page_children_map.get(&key) {
            for child in children {
                if child.id == candidate_id {
                    return true;
                }
                if visited.insert(child.id.clone()) {
                    queue.push_back(child.id.clone());
                }
            }
        }
    }

    false
}

fn execute_item_drop(
    payload: AtlassianDragPayload,
    target: DropPosition<AtlassianDropTarget>,
    app: &mut AppState,
    ui: &mut UiState,
) {
    match (payload, target) {
        (
            AtlassianDragPayload::KanbanCard {
                col: src_col,
                issue_key,
                site_id,
                ..
            },
            DropPosition::Into(AtlassianDropTarget::KanbanColumn {
                col: dst_col,
                title,
                category,
            }),
        ) if dst_col != src_col => {
            app.request_drop_kanban_card_for_site(
                ui,
                site_id.as_deref(),
                &issue_key,
                dst_col,
                &title,
                category,
            );
        }
        (
            AtlassianDragPayload::ConfluencePage {
                page_id,
                title,
                space_key,
                current_parent_id,
                version,
                site_id,
            },
            DropPosition::Into(AtlassianDropTarget::ConfluenceParent {
                page_id: target_page_id,
                title: target_title,
                space_key: target_space_key,
            }),
        ) if page_id != target_page_id
            && current_parent_id.as_deref() != Some(target_page_id.as_str())
            && space_key.eq_ignore_ascii_case(&target_space_key) =>
        {
            app.request_move_page_for_site(
                ui,
                site_id.as_deref(),
                &space_key,
                &page_id,
                &title,
                current_parent_id.as_deref(),
                version,
                &target_page_id,
                &target_title,
            );
        }
        _ => {}
    }
}
