//! Top-level TUI layout planner, persona header, workspace router, status bar, and overlay pass.

mod header;
mod layout;
mod status_bar;

use std::time::Instant;

use bitefoundry_tui_chrome::{render_which_key_for_leader, WHICH_KEY_TIMEOUT};
use bitefoundry_tui_mouse::render_drag_drop_overlay;
use ratatui::{
    layout::{Constraint, Direction, Layout, Rect},
    style::{Modifier, Style},
    Frame,
};

use super::{
    action::{AtlassianActionScope, ATLASSIAN_ACTIONS},
    app::{AppState, UiState, WorkspaceTab},
    board_view,
    chrome::fill_surface,
    confluence_view, directory_view, issue_view,
    my_work_view::{self, MyWorkScope},
    search_view::{self, SearchScope},
};

use self::{
    header::draw_persona_header,
    layout::{compute_pane_rects, draw_pane_dividers, PaneRects},
    status_bar::draw_status_bar,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutMode {
    Wide,
    Medium,
    Narrow,
}

pub fn layout_mode(width: u16) -> LayoutMode {
    if width >= 120 {
        LayoutMode::Wide
    } else if width >= 80 {
        LayoutMode::Medium
    } else {
        LayoutMode::Narrow
    }
}

pub fn draw(frame: &mut Frame, app: &AppState, ui: &mut UiState) -> Option<(u16, u16)> {
    let area = frame.area();
    ui.term_width = area.width;
    ui.term_height = area.height;
    ui.hitmap.clear();
    ui.pane_rects.clear();
    ui.site_group_keys.clear();
    ui.pending_pixel_graphics.clear();

    if area.width < 12 || area.height < 5 {
        return None;
    }

    if !ui.theme.no_color {
        let base_style = Style::default()
            .bg(ui.theme.bg_canvas)
            .fg(ui.theme.fg_primary);
        fill_surface(frame, area, base_style);
    }

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(1),
        ])
        .split(area);

    draw_persona_header(frame, rows[0], app, ui);

    let mode = layout_mode(area.width);
    let body = rows[1];
    let panes = compute_pane_rects(body, mode, ui);
    record_pane_geometry(&panes, ui);

    if !ui.theme.no_color {
        let sidebar_style = Style::default()
            .bg(ui.theme.sidebar_surface_bg())
            .fg(ui.theme.fg_primary);
        if let Some(nav_r) = panes.nav {
            fill_surface(frame, nav_r, sidebar_style);
        }
        if let Some(drawer_r) = panes.drawer {
            fill_surface(frame, drawer_r, sidebar_style);
        }
    }

    draw_active_tab(frame, &panes, app, ui);
    draw_pane_dividers(frame, area, &panes, ui);
    draw_status_bar(frame, rows[2], app, ui);
    draw_item_drag_overlay(frame, ui);
    draw_leader_and_overlays(frame, area, body, app, ui);

    None
}

fn draw_item_drag_overlay(frame: &mut Frame, ui: &UiState) {
    if !ui.item_drag.is_active() {
        return;
    }
    let (accent_style, ghost_style, invalid_style) = if ui.theme.no_color {
        (
            Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD),
            Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD),
            Style::default().add_modifier(Modifier::DIM | Modifier::REVERSED),
        )
    } else {
        (
            ui.theme.selection(),
            ui.theme
                .styles
                .badge_style(ui.theme.bg_canvas, ui.theme.accent),
            ui.theme
                .styles
                .badge_style(ui.theme.bg_canvas, ui.theme.error),
        )
    };
    render_drag_drop_overlay(
        frame.buffer_mut(),
        &ui.item_drag,
        accent_style,
        ghost_style,
        invalid_style,
    );
}

fn record_pane_geometry(panes: &PaneRects, ui: &mut UiState) {
    ui.last_nav_width = panes.nav.map_or(0, |r| r.width);
    ui.last_drawer_width = panes.drawer.map_or(0, |r| r.width);
    if let Some(r) = panes.nav {
        if r.width > 0 && r.height > 0 {
            ui.pane_rects.push(r);
        }
    }
    if panes.main.width > 0 && panes.main.height > 0 {
        ui.pane_rects.push(panes.main);
    }
    if let Some(r) = panes.drawer {
        if r.width > 0 && r.height > 0 {
            ui.pane_rects.push(r);
        }
    }
}

fn draw_active_tab(frame: &mut Frame, panes: &PaneRects, app: &AppState, ui: &mut UiState) {
    match ui.active_tab {
        WorkspaceTab::Board => {
            board_view::draw(frame, panes.nav, panes.main, panes.drawer, app, ui);
        }
        WorkspaceTab::Issues => {
            issue_view::draw(frame, panes.nav, panes.main, app, ui);
        }
        WorkspaceTab::MyWork => {
            let active_label = app.active_scope_label();
            let scope = MyWorkScope {
                active_site_label: active_label.as_deref(),
                issue_site_labels: &app.my_issue_site_labels,
                page_site_labels: &app.my_page_site_labels,
            };
            my_work_view::draw_with_scope(frame, panes.main, app, ui, &scope);
        }
        WorkspaceTab::Confluence => {
            confluence_view::draw(frame, panes.nav, panes.main, panes.drawer, app, ui);
        }
        WorkspaceTab::Search => {
            let active_label = app.active_scope_label();
            let scope = SearchScope {
                active_site_label: active_label.as_deref(),
                hit_site_labels: &app.search_hit_site_labels,
            };
            search_view::draw_with_scope(frame, panes.main, app, ui, &scope);
        }
        WorkspaceTab::Directory => {
            let connected_sites = app.build_connected_site_rows();
            let active_label = app.active_scope_label();
            directory_view::draw_with_sites(
                frame,
                panes.main,
                app,
                ui,
                &connected_sites,
                active_label.as_deref(),
            );
        }
    }
}

fn draw_leader_and_overlays(
    frame: &mut Frame,
    area: Rect,
    body: Rect,
    app: &AppState,
    ui: &mut UiState,
) {
    if ui.overlays.is_empty() {
        if let Some(leader) = ui.leader {
            if !leader.is_expired(Instant::now(), WHICH_KEY_TIMEOUT) {
                let title = match leader.leader {
                    'g' => "g · Go",
                    'y' => "y · Yank",
                    _ => "Leader",
                };
                let _ = render_which_key_for_leader(
                    frame.buffer_mut(),
                    body,
                    &ATLASSIAN_ACTIONS,
                    leader.leader,
                    AtlassianActionScope::from_focus(ui.focus),
                    title,
                    &ui.theme.styles,
                );
            }
        }
    }

    let mut hitmap = std::mem::take(&mut ui.hitmap);
    let mut overlays = std::mem::take(&mut ui.overlays);
    let last_idx = overlays.len().saturating_sub(1);
    for (idx, overlay) in overlays.iter_mut().enumerate() {
        hitmap.clear();
        ui.pending_pixel_graphics.clear();
        let needs_scrim = !matches!(
            overlay,
            crate::ui::overlays::Overlay::ContextMenu(_)
                | crate::ui::overlays::Overlay::ThemePicker(_)
                | crate::ui::overlays::Overlay::Confirm(_)
        );
        if needs_scrim && idx == last_idx {
            bitefoundry_tui_chrome::apply_backdrop_scrim(
                frame.buffer_mut(),
                area,
                ui.theme.tokens(),
            );
        }
        overlay.draw(frame, area, app, ui, &mut hitmap);
    }
    ui.overlays = overlays;
    ui.hitmap = hitmap;

    let sel_scroll = ui.selection_scroll();
    ui.drag_selection
        .record_and_highlight(frame.buffer_mut(), sel_scroll, Style::default());
}

#[cfg(test)]
mod tests;
