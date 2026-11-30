//! Tab 1 (`Ctrl+2`): Minimal-chrome Jira Issue Explorer, JQL Navigator, and Native Issue Inspector.

mod inspector;
mod inspector_doc;
mod jql_bar;
mod nav;

use ratatui::{
    layout::{Constraint, Direction, Layout, Rect},
    Frame,
};

use crate::ui::app::{AppState, PaneFocus, UiState};

pub use self::{inspector::draw_issue_inspector_pane, inspector_doc::build_issue_inspector_lines};
use self::{jql_bar::draw_jql_bar, nav::draw_issue_nav};

pub fn draw(
    frame: &mut Frame,
    nav_area: Option<Rect>,
    main_area: Rect,
    app: &AppState,
    ui: &mut UiState,
) {
    if let Some(nav_rect) = nav_area {
        draw_issue_nav(frame, nav_rect, app, ui);
    }

    if main_area.width == 0 || main_area.height < 4 {
        return;
    }

    let main_rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(2), Constraint::Min(3)])
        .split(main_area);

    draw_jql_bar(frame, main_rows[0], app, ui);

    draw_issue_inspector_pane(
        frame,
        main_rows[1],
        app,
        ui,
        ui.focus == PaneFocus::Main || ui.focus == PaneFocus::Detail,
        ui.issue_ui.detail_scroll,
        false,
    );
}

#[cfg(test)]
mod tests;
