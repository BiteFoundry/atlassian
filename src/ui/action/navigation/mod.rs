//! Tab switching, pane focus cycling, inline text/filter bars, list/board/tree navigation,
//! scrolling, and selection activation.

mod inline_text;
mod movement;

use std::time::Instant;

use bitefoundry_tui_chrome::{LeaderState, WHICH_KEY_TIMEOUT};

use crate::ui::{
    action::registry::{AtlassianActionScope, ATLASSIAN_ACTIONS},
    app::{AppState, PaneFocus, SiteKey, UiState, WorkspaceTab},
    keymap::Action,
};

pub(super) use inline_text::{handle_inline_text_action, step_space_selection};
pub(super) use movement::{activate_selection, move_direction, scroll_active_pane};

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
        Action::NextField | Action::FocusNextPane => cycle_focus(ui, true),
        Action::PrevField | Action::FocusPrevPane => cycle_focus(ui, false),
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
                if ui.confluence_ui.nav_section == 0 {
                    inline_text::enter_selected_space(app, ui);
                } else {
                    let tree = app.current_confluence_tree(ui);
                    if let Some(row) = tree.get(ui.confluence_ui.selected_tree_row) {
                        let page = row.page.clone();
                        app.toggle_expand_page(ui, &page);
                    }
                }
            }
        }
        Action::CollapseNode => {
            if ui.active_tab == WorkspaceTab::Confluence {
                let tree = app.current_confluence_tree(ui);
                match tree.get(ui.confluence_ui.selected_tree_row) {
                    Some(row) if row.expanded => {
                        let node = SiteKey::new(&app.tree_site(ui), &row.page.id);
                        app.expanded_pages.remove(&node);
                        app.user_collapsed_pages.insert(node);
                    }
                    row => {
                        let parent = row
                            .and_then(|r| r.page.parent_id.as_ref())
                            .and_then(|pid| tree.iter().position(|r| &r.page.id == pid));
                        match parent {
                            Some(parent_idx) => ui.confluence_ui.selected_tree_row = parent_idx,
                            // Collapsed root or empty tree: back to SPACES.
                            None => ui.confluence_ui.nav_section = 0,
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
    ui.drag_selection.clear();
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
    ui.issue_ui.local_filter_active = false;
    ui.confluence_ui.space_filter_active = false;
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
