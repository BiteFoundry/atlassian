//! Confluence Table of Contents right drawer.

use ratatui::{
    layout::Rect,
    text::{Line, Span},
    widgets::Paragraph,
    Frame,
};
use unicode_width::UnicodeWidthStr;

use crate::ui::{
    app::{AppState, PaneFocus, UiState},
    chrome::{draw_horizontal_hairline, fill_surface, visible_window},
    doc_view::truncate_width,
    hitmap::{ButtonId, HitTarget},
};

pub(super) fn draw_toc_drawer(frame: &mut Frame, area: Rect, app: &AppState, ui: &mut UiState) {
    let theme = &ui.theme;
    let focused = ui.focus == PaneFocus::Detail;
    let sidebar_style = theme.surface_style(theme.bg_sidebar);
    fill_surface(frame, area, sidebar_style);
    // Register TOC pane container BEFORE close pill & TOC items.
    ui.hitmap.add(area, HitTarget::TocPane);
    if area.width < 4 || area.height < 3 {
        return;
    }

    let hdr_rect = Rect::new(area.x, area.y, area.width, 1);
    let focus_mark = if focused { ui.icons.chevron_right } else { " " };
    let close_pill = "[✕]";
    let close_w = close_pill.width() as u16;
    if area.width > close_w + 3 {
        let title_budget = (area.width as usize).saturating_sub(close_w as usize + 1);
        let title_text = truncate_width(&format!("{focus_mark} Table of Contents"), title_budget);
        let pad = (area.width as usize).saturating_sub(title_text.width() + close_w as usize);
        let close_x = hdr_rect.right().saturating_sub(close_w);
        ui.hitmap.add_line(
            close_x,
            hdr_rect.y,
            close_w,
            HitTarget::Button(ButtonId::ToggleToc),
        );
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(title_text, theme.title(focused)),
                Span::raw(" ".repeat(pad)),
                Span::styled(close_pill, theme.muted_style()),
            ]))
            .style(sidebar_style),
            hdr_rect,
        );
    } else {
        let hdr_text = truncate_width(&format!("{focus_mark} TOC"), area.width as usize);
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(hdr_text, theme.title(focused))))
                .style(sidebar_style),
            hdr_rect,
        );
    }
    draw_horizontal_hairline(
        frame,
        area.x,
        area.y + 1,
        area.width,
        if focused {
            theme.accent_style()
        } else {
            theme.subtle_style()
        },
    );

    let inner = Rect::new(
        area.x,
        area.y + 2,
        area.width,
        area.height.saturating_sub(2),
    );
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let Some(page) = &app.active_page else {
        ui.confluence_ui.toc_scroll = 0;
        return;
    };
    let toc: Vec<_> = page.toc.iter().filter(|t| t.level <= 4).collect();
    if toc.is_empty() {
        ui.confluence_ui.toc_scroll = 0;
        frame.render_widget(
            Paragraph::new(Span::styled(" (no headings)", theme.muted_style()))
                .style(sidebar_style),
            inner,
        );
        return;
    }

    let (scroll, window) = visible_window(
        ui.confluence_ui.selected_toc,
        ui.confluence_ui.toc_scroll,
        inner.height as usize,
        toc.len(),
    );
    ui.confluence_ui.toc_scroll = scroll;

    let mut lines = Vec::new();
    for (offset, idx) in window.enumerate() {
        let entry = toc[idx];
        let is_sel = ui.confluence_ui.selected_toc == idx;
        let style = if focused && is_sel {
            theme.nav_selection()
        } else if is_sel {
            theme.accent_style()
        } else {
            sidebar_style
        };
        let indent = "  ".repeat(entry.level.saturating_sub(1) as usize);
        lines.push(Line::from(Span::styled(
            truncate_width(&format!(" {indent}• {}", entry.text), inner.width as usize),
            style,
        )));
        ui.hitmap.add_line(
            inner.x,
            inner.y + offset as u16,
            inner.width,
            HitTarget::TocItem(idx),
        );
    }
    frame.render_widget(Paragraph::new(lines).style(sidebar_style), inner);
}
