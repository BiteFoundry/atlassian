//! Leaf UI chrome primitives (hairlines, surface fill, Braille spinner, scroll windowing, and
//! site display formatting).
//!
//! Intentionally free of `crate::ui::app` dependencies so views and overlays can call into it
//! without creating module cycles with `ui::render` or `ui::mod`.

use std::{ops::Range, sync::OnceLock, time::Instant};

use ratatui::{layout::Rect, style::Style, widgets::Block, Frame};

pub(crate) const SPINNER_FRAMES: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

pub(crate) fn spinner_glyph() -> &'static str {
    static START: OnceLock<Instant> = OnceLock::new();
    let elapsed_ms = START.get_or_init(Instant::now).elapsed().as_millis();
    SPINNER_FRAMES[((elapsed_ms / 120) as usize) % SPINNER_FRAMES.len()]
}

pub(crate) fn format_site_display(site_url: &str) -> String {
    let raw = site_url.trim();
    if raw.is_empty() {
        "Not configured".to_string()
    } else {
        raw.trim_start_matches("https://")
            .trim_start_matches("http://")
            .trim_end_matches('/')
            .to_string()
    }
}

pub(crate) fn draw_vertical_hairline(frame: &mut Frame, x: u16, y: u16, height: u16, style: Style) {
    let buf_area = frame.area();
    if height == 0 || x < buf_area.left() || x >= buf_area.right() {
        return;
    }
    let start_y = y.max(buf_area.top());
    let end_y = y.saturating_add(height).min(buf_area.bottom());
    let buf = frame.buffer_mut();
    for row_y in start_y..end_y {
        buf[(x, row_y)].set_symbol("│").set_style(style);
    }
}

pub(crate) fn draw_horizontal_hairline(
    frame: &mut Frame,
    x: u16,
    y: u16,
    width: u16,
    style: Style,
) {
    if width == 0 {
        return;
    }
    let buf_area = frame.area();
    if y < buf_area.top() || y >= buf_area.bottom() {
        return;
    }
    let start_x = x.max(buf_area.left());
    let end_x = x.saturating_add(width).min(buf_area.right());
    let buf = frame.buffer_mut();
    for col_x in start_x..end_x {
        buf[(col_x, y)].set_symbol("─").set_style(style);
    }
}

pub(crate) fn fill_surface(frame: &mut Frame, area: Rect, style: Style) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    frame.render_widget(Block::default().style(style), area);
}

/// Scroll offset and on-screen row range for a list of `len` rows shown `height`
/// rows at a time: moves `scroll` as little as needed to keep `selected` in view,
/// and never past the last full page when the list or the viewport shrinks.
pub fn visible_window(
    selected: usize,
    scroll: usize,
    height: usize,
    len: usize,
) -> (usize, Range<usize>) {
    if height == 0 || len == 0 {
        return (0, 0..0);
    }
    let selected = selected.min(len - 1);
    let mut scroll = scroll.min(len.saturating_sub(height));
    if selected < scroll {
        scroll = selected;
    } else if selected >= scroll + height {
        scroll = selected + 1 - height;
    }
    (scroll, scroll..(scroll + height).min(len))
}
