//! Shared modal chrome, button bars, geometry clamping, Theme Picker key bridge,
//! and system clipboard helpers.

use std::{
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use ratatui::{
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Paragraph},
    Frame,
};
use unicode_width::UnicodeWidthStr;

use crate::ui::{
    doc_view::{truncate_width, wrap_plain_text},
    hitmap::{ButtonId, HitMap, HitTarget},
    keymap::Action,
    theme::Theme,
};

/// Shared elevated rounded modal chrome aligned with `teams` and `outlook`.
pub fn modal_block<'a>(title: impl Into<String>, theme: &Theme, focused: bool) -> Block<'a> {
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .style(
            Style::default()
                .bg(theme.elevated_surface_bg())
                .fg(theme.fg),
        )
        .title(Line::from(Span::styled(title.into(), theme.title(focused))))
        .border_style(theme.border_style(focused))
}

/// Renders a borderless tonal elevated modal card (falling back to rounded/ASCII border
/// on terminal-inherit, ANSI16, NO_COLOR, or `--no-nerd-fonts`).
pub fn render_modal_card(
    frame: &mut Frame,
    rect: Rect,
    title: &str,
    theme: &Theme,
    ascii: bool,
) -> Rect {
    let mut fs = bitefoundry_tui_chrome::FrameStyles::from_semantic(&theme.styles);
    fs.ascii = ascii;
    bitefoundry_tui_chrome::draw_elevated_card(frame.buffer_mut(), rect, title, None, &fs)
}

/// Registers `HitTarget::OverlayBody` on `popup` and optionally renders a clickable
/// `[✕ Esc]` close pill on the top-right border row (`HitTarget::OverlayClose`).
///
/// Call AFTER rendering the modal's outer `Block` and BEFORE registering any inner
/// interactive controls (items, fields, buttons) so inner controls win hit-testing.
pub fn register_modal_chrome(
    popup: Rect,
    frame: &mut Frame,
    theme: &Theme,
    hitmap: &mut HitMap,
    show_close_pill: bool,
) {
    hitmap.add(popup, HitTarget::OverlayBody);
    if !show_close_pill || popup.width < 16 || popup.height == 0 {
        return;
    }
    let tonal = theme.supports_tonal_surfaces();
    let close_label = if tonal { " ✕ Esc " } else { "[✕ Esc]" };
    let close_w = close_label.width() as u16;
    if popup.width <= close_w + 2 {
        return;
    }
    let close_x = popup.right().saturating_sub(close_w + 1);
    let close_style = if theme.no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else if tonal {
        theme.surface_pill_label_style(false)
    } else {
        Style::default()
            .bg(theme.elevated_surface_bg())
            .fg(theme.fg)
    };
    frame.render_widget(
        Paragraph::new(Span::styled(close_label, close_style)),
        Rect::new(close_x, popup.y, close_w, 1),
    );
    hitmap.add_line(close_x, popup.y, close_w, HitTarget::OverlayClose);
}

/// Primary action pill style for modal footer buttons (e.g. `[Ctrl+S] Submit`, `[Enter] Confirm`).
pub fn modal_pill_primary(theme: &Theme) -> Style {
    if theme.no_color {
        Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
    } else {
        Style::default()
            .bg(theme.chip_bg)
            .fg(theme.chip_fg)
            .add_modifier(Modifier::BOLD)
    }
}

/// Secondary action pill style for modal footer/header buttons.
pub fn modal_pill_secondary(theme: &Theme) -> Style {
    if theme.no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().bg(theme.bg_elevated).fg(theme.fg)
    }
}

/// Muted cancel/secondary pill style for modal footer buttons.
pub fn modal_pill_muted(theme: &Theme) -> Style {
    if theme.no_color {
        Style::default().add_modifier(Modifier::DIM)
    } else {
        Style::default().bg(theme.bg_elevated).fg(theme.muted)
    }
}

/// Renders a horizontal row of clickable pill buttons (and optional trailing hint text)
/// inside `area`, registering each button's exact rendered span in `hitmap`.
pub fn render_button_bar(
    frame: &mut Frame,
    area: Rect,
    buttons: &[(&str, ButtonId, Style)],
    trailing_hint: Option<&str>,
    theme: &Theme,
    hitmap: &mut HitMap,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let surface = if theme.no_color {
        Style::default()
    } else {
        Style::default().bg(theme.card_bg).fg(theme.fg)
    };
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut cx = area.x;

    if cx < area.right() {
        spans.push(Span::styled(" ", surface));
        cx = cx.saturating_add(1);
    }

    for (label, btn_id, style) in buttons {
        let w = label.width() as u16;
        if w == 0 || cx.saturating_add(w) > area.right() {
            continue;
        }
        spans.push(Span::styled((*label).to_string(), *style));
        hitmap.add_line(cx, area.y, w, HitTarget::Button(*btn_id));
        cx = cx.saturating_add(w);
        if cx < area.right() {
            spans.push(Span::styled(" ", surface));
            cx = cx.saturating_add(1);
        }
    }

    if let Some(hint) = trailing_hint {
        let rem = area.right().saturating_sub(cx) as usize;
        if rem > 1 {
            spans.push(Span::styled(
                truncate_width(hint, rem),
                Style::default().fg(theme.muted).add_modifier(Modifier::DIM),
            ));
        }
    }

    frame.render_widget(Paragraph::new(Line::from(spans)).style(surface), area);
}

/// Wraps multiline form text to `width` and returns `(wrapped_lines, cursor_visual_line)`.
pub fn wrap_text_with_cursor_line(text: &str, cursor: usize, width: usize) -> (Vec<String>, u16) {
    let w = width.max(4);
    let wrapped = wrap_plain_text(text, w);
    let mut cur = cursor.min(text.len());
    while cur > 0 && !text.is_char_boundary(cur) {
        cur -= 1;
    }
    let before_wrapped = wrap_plain_text(&text[..cur], w);
    let cursor_line = before_wrapped.len().saturating_sub(1) as u16;
    (wrapped, cursor_line)
}

pub fn centered_rect(area: Rect, width: u16, height: u16) -> Rect {
    let w = width.min(area.width).max(1);
    let h = height.min(area.height).max(1);
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height.saturating_sub(h) / 2;
    Rect::new(x, y, w, h)
}

/// Positions a popup rectangle at `(col, row)` while clamping it inside `area`.
pub fn anchored_rect(area: Rect, anchor: (u16, u16), width: u16, height: u16) -> Rect {
    bitefoundry_tui_chrome::anchored_popup_rect(area, anchor, width.max(1), height.max(1))
}

/// Maps an Atlassian TUI [`Action`] into [`bitefoundry_theme::ThemePickerState::handle_key`] /
/// [`bitefoundry_theme::ThemePickerState::handle_paste`].
pub fn handle_theme_picker_action(
    picker: &mut bitefoundry_theme::ThemePickerState,
    action: &Action,
) -> bitefoundry_theme::ThemePickerOutcome {
    let key = |code: KeyCode| KeyEvent::new(code, KeyModifiers::NONE);
    match action {
        Action::MoveUp | Action::CursorUp | Action::ScrollUp => picker.handle_key(key(KeyCode::Up)),
        Action::MoveDown | Action::CursorDown | Action::ScrollDown => {
            picker.handle_key(key(KeyCode::Down))
        }
        Action::MouseScroll { delta, .. } if *delta < 0 => picker.handle_key(key(KeyCode::Up)),
        Action::MouseScroll { delta, .. } if *delta > 0 => picker.handle_key(key(KeyCode::Down)),
        Action::PageUp => picker.handle_key(key(KeyCode::PageUp)),
        Action::PageDown => picker.handle_key(key(KeyCode::PageDown)),
        Action::GoTop => picker.handle_key(key(KeyCode::Home)),
        Action::GoBottom => picker.handle_key(key(KeyCode::End)),
        Action::Input('/') if !picker.filter_active => picker.handle_key(key(KeyCode::Char('/'))),
        Action::Input(ch) if picker.filter_active => picker.handle_key(key(KeyCode::Char(*ch))),
        Action::Paste(s) => {
            let cleaned = sanitize_single_line(s);
            picker.handle_paste(&cleaned)
        }
        Action::Backspace => picker.handle_key(key(KeyCode::Backspace)),
        Action::Activate | Action::Submit => picker.handle_key(key(KeyCode::Enter)),
        Action::CloseOverlay => picker.handle_key(key(KeyCode::Esc)),
        _ => bitefoundry_theme::ThemePickerOutcome::None,
    }
}

/// Reads plain text from the OS clipboard for `Ctrl+V` paste in text forms.
pub fn read_clipboard_text() -> Option<String> {
    let mut clipboard = arboard::Clipboard::new().ok()?;
    let text = clipboard.get_text().ok()?;
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

/// Encodes raw RGBA pixels into a PNG file at `<dir>/atlassian-pasted-<unix-ms>.png`.
pub fn encode_rgba_to_temp_png(
    width: usize,
    height: usize,
    rgba: &[u8],
    dir: &Path,
) -> Result<PathBuf, String> {
    if width == 0 || height == 0 {
        return Err("Clipboard image has 0x0 dimensions".to_string());
    }
    let expected = width
        .checked_mul(height)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| "Clipboard image dimensions overflowed".to_string())?;
    if rgba.len() < expected {
        return Err(format!(
            "Clipboard image buffer too short ({} < {expected})",
            rgba.len()
        ));
    }
    let img = image::RgbaImage::from_raw(width as u32, height as u32, rgba[..expected].to_vec())
        .ok_or_else(|| "Failed to build RGBA image buffer".to_string())?;
    let unix_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let path = dir.join(format!("atlassian-pasted-{unix_ms}.png"));
    image::DynamicImage::ImageRgba8(img)
        .save_with_format(&path, image::ImageFormat::Png)
        .map_err(|e| format!("Failed to encode pasted PNG: {e}"))?;
    Ok(path)
}

/// Checks if the OS clipboard holds an image (`arboard::Clipboard::get_image()`), and if so
/// saves it as `<temp_dir>/atlassian-pasted-<unix-ms>.png`. Returns `None` if clipboard has no image.
pub fn read_clipboard_image_to_temp() -> Option<Result<PathBuf, String>> {
    let mut clipboard = arboard::Clipboard::new().ok()?;
    let img = clipboard.get_image().ok()?;
    if img.width == 0 || img.height == 0 || img.bytes.is_empty() {
        return None;
    }
    Some(encode_rgba_to_temp_png(
        img.width,
        img.height,
        img.bytes.as_ref(),
        &std::env::temp_dir(),
    ))
}

/// Copies plain text to the OS clipboard (used by context menu Copy key / Copy URL).
pub fn copy_to_clipboard(text: &str) -> Result<(), String> {
    let mut clipboard =
        arboard::Clipboard::new().map_err(|e| format!("Clipboard unavailable: {e}"))?;
    clipboard
        .set_text(text.to_string())
        .map_err(|e| format!("Failed to copy to clipboard: {e}"))
}

/// Collapses CR/LF characters for single-line input fields on paste.
pub fn sanitize_single_line(text: &str) -> String {
    text.replace("\r\n", " ")
        .replace(['\r', '\n'], " ")
        .trim()
        .to_string()
}
