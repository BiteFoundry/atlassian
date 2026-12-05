//! Responsive pane-layout planner and hairline divider rendering for top-level TUI frames.

use ratatui::{
    layout::{Constraint, Direction, Layout, Rect},
    Frame,
};

use crate::ui::{
    app::{PaneFocus, UiState, WorkspaceTab},
    chrome::draw_vertical_hairline,
    hitmap::{DividerId, HitTarget},
};

use super::LayoutMode;

pub(super) struct PaneRects {
    pub nav: Option<Rect>,
    pub main: Rect,
    pub drawer: Option<Rect>,
}

pub(super) fn compute_pane_rects(body: Rect, mode: LayoutMode, ui: &UiState) -> PaneRects {
    let tab_supports_nav = matches!(
        ui.active_tab,
        WorkspaceTab::Board | WorkspaceTab::Issues | WorkspaceTab::Confluence
    );
    let show_nav = tab_supports_nav && (ui.show_nav_rail || mode == LayoutMode::Narrow);
    let has_drawer = match ui.active_tab {
        WorkspaceTab::Board => ui.board_ui.drawer_open,
        WorkspaceTab::Confluence => ui.confluence_ui.toc_open && mode == LayoutMode::Wide,
        _ => false,
    };

    if let Some(zoomed) = ui.zoomed_pane {
        return if zoomed == PaneFocus::Detail && ui.active_tab == WorkspaceTab::Board {
            PaneRects {
                nav: None,
                main: Rect::default(),
                drawer: Some(body),
            }
        } else {
            PaneRects {
                nav: None,
                main: body,
                drawer: None,
            }
        };
    }

    if !show_nav {
        return compute_no_nav_rects(body, mode, has_drawer, ui);
    }

    match mode {
        LayoutMode::Wide => compute_wide_nav_rects(body, has_drawer, ui),
        LayoutMode::Medium => compute_medium_nav_rects(body, has_drawer, ui),
        LayoutMode::Narrow => compute_narrow_nav_rects(body, has_drawer, ui),
    }
}

fn compute_no_nav_rects(body: Rect, mode: LayoutMode, has_drawer: bool, ui: &UiState) -> PaneRects {
    if !has_drawer {
        return PaneRects {
            nav: None,
            main: body,
            drawer: None,
        };
    }
    match mode {
        LayoutMode::Wide => {
            let default_drawer_w = (body.width * 34 / 100).clamp(34, 54);
            let max_drawer_w = body
                .width
                .saturating_sub(31)
                .min((body.width * 60 / 100).max(24))
                .max(24);
            let drawer_w = ui
                .drawer_width_override
                .map_or(default_drawer_w, |w| w.clamp(24, max_drawer_w));
            let cols = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([
                    Constraint::Min(30),
                    Constraint::Length(1),
                    Constraint::Length(drawer_w),
                ])
                .split(body);
            PaneRects {
                nav: None,
                main: cols[0],
                drawer: Some(cols[2]),
            }
        }
        LayoutMode::Medium => {
            let default_drawer_w = (body.width * 45 / 100)
                .clamp(28, 52)
                .min(body.width.saturating_sub(28));
            let max_drawer_w = body.width.saturating_sub(27).max(24);
            let drawer_w = ui
                .drawer_width_override
                .map_or(default_drawer_w, |w| w.clamp(24, max_drawer_w));
            if drawer_w >= 24 {
                let cols = Layout::default()
                    .direction(Direction::Horizontal)
                    .constraints([
                        Constraint::Min(26),
                        Constraint::Length(1),
                        Constraint::Length(drawer_w),
                    ])
                    .split(body);
                PaneRects {
                    nav: None,
                    main: cols[0],
                    drawer: Some(cols[2]),
                }
            } else {
                PaneRects {
                    nav: None,
                    main: Rect::default(),
                    drawer: Some(body),
                }
            }
        }
        LayoutMode::Narrow => PaneRects {
            nav: None,
            main: Rect::default(),
            drawer: Some(body),
        },
    }
}

fn compute_wide_nav_rects(body: Rect, has_drawer: bool, ui: &UiState) -> PaneRects {
    let max_nav_w = (body.width / 2).max(16);
    let nav_w = ui
        .nav_width_override
        .map_or(28u16, |w| w.clamp(16, max_nav_w));
    let nav_sep = 1u16;
    let drawer_w = if has_drawer {
        let default_drawer_w = (body.width * 34 / 100).clamp(34, 54);
        let max_drawer_w = body
            .width
            .saturating_sub(nav_w.saturating_add(32))
            .min((body.width * 60 / 100).max(24))
            .max(24);
        ui.drawer_width_override
            .map_or(default_drawer_w, |w| w.clamp(24, max_drawer_w))
    } else {
        0
    };
    let drawer_sep = if drawer_w > 0 { 1u16 } else { 0 };
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Length(nav_w),
            Constraint::Length(nav_sep),
            Constraint::Min(30),
            Constraint::Length(drawer_sep),
            Constraint::Length(drawer_w),
        ])
        .split(body);
    PaneRects {
        nav: Some(cols[0]),
        main: cols[2],
        drawer: (drawer_w > 0).then_some(cols[4]),
    }
}

fn compute_medium_nav_rects(body: Rect, has_drawer: bool, ui: &UiState) -> PaneRects {
    let max_nav_w = (body.width / 2).max(16);
    if has_drawer {
        let nav_w = ui
            .nav_width_override
            .map_or(20u16, |w| w.clamp(16, max_nav_w));
        let avail = body.width.saturating_sub(nav_w + 2);
        let default_drawer_w = (avail * 45 / 100)
            .clamp(26, 48)
            .min(avail.saturating_sub(26));
        let max_drawer_w = avail.saturating_sub(26).max(24);
        let drawer_w = ui
            .drawer_width_override
            .map_or(default_drawer_w, |w| w.clamp(24, max_drawer_w));
        if drawer_w >= 24 {
            let cols = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([
                    Constraint::Length(nav_w),
                    Constraint::Length(1),
                    Constraint::Min(26),
                    Constraint::Length(1),
                    Constraint::Length(drawer_w),
                ])
                .split(body);
            PaneRects {
                nav: Some(cols[0]),
                main: cols[2],
                drawer: Some(cols[4]),
            }
        } else {
            let cols = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([
                    Constraint::Length(24),
                    Constraint::Length(1),
                    Constraint::Min(28),
                ])
                .split(body);
            PaneRects {
                nav: Some(cols[0]),
                main: Rect::default(),
                drawer: Some(cols[2]),
            }
        }
    } else {
        let nav_w = ui
            .nav_width_override
            .map_or(24u16, |w| w.clamp(16, max_nav_w));
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([
                Constraint::Length(nav_w),
                Constraint::Length(1),
                Constraint::Min(28),
            ])
            .split(body);
        PaneRects {
            nav: Some(cols[0]),
            main: cols[2],
            drawer: None,
        }
    }
}

fn compute_narrow_nav_rects(body: Rect, has_drawer: bool, ui: &UiState) -> PaneRects {
    match ui.focus {
        PaneFocus::Nav => PaneRects {
            nav: Some(body),
            main: Rect::default(),
            drawer: None,
        },
        _ if has_drawer && ui.active_tab == WorkspaceTab::Board => PaneRects {
            nav: None,
            main: Rect::default(),
            drawer: Some(body),
        },
        PaneFocus::Detail if has_drawer => PaneRects {
            nav: None,
            main: Rect::default(),
            drawer: Some(body),
        },
        _ => PaneRects {
            nav: None,
            main: body,
            drawer: None,
        },
    }
}

pub(super) fn draw_pane_dividers(
    frame: &mut Frame,
    area: Rect,
    panes: &PaneRects,
    ui: &mut UiState,
) {
    // 1px vertical hairline dividers between adjacent panes.
    // On tonal surfaces, hide static unfocused hairlines and reveal on hover/drag.
    let tonal = ui.theme.supports_tonal_surfaces() && !ui.icons.is_ascii();
    if let Some(nav_r) = panes.nav {
        if panes.main.width > 0 {
            let sep_x = nav_r.right();
            if sep_x < panes.main.x && sep_x < area.right() {
                let hit = bitefoundry_tui_mouse::divider_hit_rect(sep_x, nav_r.y, nav_r.height, 1);
                ui.hitmap
                    .add(hit, HitTarget::PaneDivider(DividerId::NavRail));
                let sep_active = ui.divider_drag.active_id() == Some(DividerId::NavRail)
                    || ui.hover.is_hovered(hit);
                if !tonal || sep_active {
                    let sep_focused = matches!(ui.focus, PaneFocus::Nav | PaneFocus::Main);
                    let sep_style = if sep_focused || sep_active {
                        ui.theme.accent_style()
                    } else {
                        ui.theme.subtle_style()
                    };
                    draw_vertical_hairline(frame, sep_x, nav_r.y, nav_r.height, sep_style);
                }
            }
        }
    }

    if let Some(drawer_r) = panes.drawer {
        if panes.main.width > 0 {
            let sep_x = panes.main.right();
            if sep_x < drawer_r.x && sep_x < area.right() {
                let hit =
                    bitefoundry_tui_mouse::divider_hit_rect(sep_x, drawer_r.y, drawer_r.height, 1);
                ui.hitmap
                    .add(hit, HitTarget::PaneDivider(DividerId::RightDrawer));
                let sep_active = ui.divider_drag.active_id() == Some(DividerId::RightDrawer)
                    || ui.hover.is_hovered(hit);
                if !tonal || sep_active {
                    let sep_focused = matches!(ui.focus, PaneFocus::Main | PaneFocus::Detail);
                    let sep_style = if sep_focused || sep_active {
                        ui.theme.accent_style()
                    } else {
                        ui.theme.subtle_style()
                    };
                    draw_vertical_hairline(frame, sep_x, drawer_r.y, drawer_r.height, sep_style);
                }
            }
        }
    }
}
