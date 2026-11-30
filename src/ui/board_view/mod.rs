//! Tab 0 (`Ctrl+1`): Minimal-chrome multi-column Native Jira Kanban / Sprint Board.

mod canvas;
mod nav;

use ratatui::{layout::Rect, Frame};

use crate::ui::{
    app::{AppState, PaneFocus, UiState},
    issue_view::draw_issue_inspector_pane,
};

use self::{canvas::draw_kanban_canvas, nav::draw_board_nav};

pub fn draw(
    frame: &mut Frame,
    nav_area: Option<Rect>,
    main_area: Rect,
    drawer_area: Option<Rect>,
    app: &AppState,
    ui: &mut UiState,
) {
    if let Some(nav_rect) = nav_area {
        draw_board_nav(frame, nav_rect, app, ui);
    }

    if main_area.width > 0 && main_area.height > 0 {
        draw_kanban_canvas(frame, main_area, app, ui);
    }

    if let Some(drawer_rect) = drawer_area {
        draw_issue_inspector_pane(
            frame,
            drawer_rect,
            app,
            ui,
            ui.focus == PaneFocus::Detail,
            ui.board_ui.detail_scroll,
            true,
        );
    }
}

#[cfg(test)]
mod tests;
