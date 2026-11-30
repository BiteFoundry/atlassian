//! Tab 5 (`Ctrl+6`): Minimal-chrome Connected Sites & Accounts, Projects & Spaces Directory, Cache Stats, Sync & Settings.

mod lists;
mod sites;
mod stats;

use ratatui::{
    layout::{Constraint, Direction, Layout, Rect},
    Frame,
};

use crate::ui::{
    app::{AppState, UiState},
    chrome::{draw_horizontal_hairline, draw_vertical_hairline},
};

pub use self::sites::{default_connected_sites, ConnectedSiteRow};
use self::{
    lists::{draw_projects, draw_spaces},
    sites::draw_connected_sites,
    stats::draw_stats_and_controls,
};

pub fn draw(frame: &mut Frame, main_area: Rect, app: &AppState, ui: &mut UiState) {
    let default_sites = default_connected_sites(app);
    draw_with_sites(frame, main_area, app, ui, &default_sites, None);
}

/// Draws the Workspace / Directory view with explicit multi-site rows and optional active scope label.
pub fn draw_with_sites(
    frame: &mut Frame,
    main_area: Rect,
    app: &AppState,
    ui: &mut UiState,
    sites: &[ConnectedSiteRow],
    active_scope_label: Option<&str>,
) {
    if main_area.width < 10 || main_area.height < 6 {
        return;
    }

    let (stats_h, sites_h) = if main_area.height >= 18 {
        let wanted_sites = (sites.len().clamp(1, 4) as u16 + 4)
            .min(main_area.height.saturating_sub(11))
            .max(5);
        (6u16, wanted_sites)
    } else if main_area.height >= 12 {
        (5u16, 4u16)
    } else {
        (5u16, 0u16)
    };

    let rows = if sites_h > 0 {
        Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(stats_h),
                Constraint::Length(sites_h),
                Constraint::Min(3),
            ])
            .split(main_area)
    } else {
        Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Length(stats_h), Constraint::Min(3)])
            .split(main_area)
    };

    draw_stats_and_controls(frame, rows[0], app, ui, sites);

    let list_area = if sites_h > 0 {
        draw_connected_sites(frame, rows[1], ui, sites, active_scope_label);
        rows[2]
    } else {
        rows[1]
    };

    if list_area.width >= 80 {
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([
                Constraint::Percentage(50),
                Constraint::Length(1),
                Constraint::Min(20),
            ])
            .split(list_area);
        draw_projects(frame, cols[0], app, ui);
        draw_vertical_hairline(
            frame,
            cols[1].x,
            cols[1].y,
            cols[1].height,
            ui.theme.subtle_style(),
        );
        draw_spaces(frame, cols[2], app, ui);
    } else {
        let split = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Percentage(50),
                Constraint::Length(1),
                Constraint::Min(3),
            ])
            .split(list_area);
        draw_projects(frame, split[0], app, ui);
        draw_horizontal_hairline(
            frame,
            split[1].x,
            split[1].y,
            split[1].width,
            ui.theme.subtle_style(),
        );
        draw_spaces(frame, split[2], app, ui);
    }
}

#[cfg(test)]
mod tests;
