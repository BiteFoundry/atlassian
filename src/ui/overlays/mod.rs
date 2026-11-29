//! Overlay stack, HelpOverlay (`?`), shared modal chrome, clipboard helpers, and modal dispatch.

pub mod assignee;
pub mod attachments;
pub mod command_palette;
pub mod comment;
pub mod confirm;
pub mod context_menu;
pub mod cross_link;
pub mod file_picker;
pub mod html_preview;
pub mod image_preview;
pub mod issue_form;
pub mod links;
pub mod page_form;
pub mod path_input;
pub mod settings;
pub mod site_switcher;
pub mod transition;

use std::{
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use ratatui::{
    layout::{Constraint, Direction, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{
        Block, BorderType, Borders, Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState,
        Wrap,
    },
    Frame,
};
use unicode_width::UnicodeWidthStr;

use crate::ui::{
    app::{AppState, UiState},
    doc_view::{truncate_width, wrap_plain_text},
    hitmap::{ButtonId, HitMap, HitTarget, ScrollbarId},
    keymap::Action,
    overlays::{
        assignee::AssigneeOverlay, attachments::AttachmentsOverlay,
        command_palette::CommandPalette, comment::CommentOverlay, confirm::ConfirmDialog,
        context_menu::ContextMenuOverlay, cross_link::CrossLinkOverlay,
        file_picker::FilePickerOverlay, html_preview::HtmlPreviewOverlay,
        image_preview::ImagePreviewOverlay, issue_form::IssueFormOverlay, links::LinksOverlay,
        page_form::PageFormOverlay, path_input::PathInputOverlay, settings::SettingsOverlay,
        site_switcher::SiteSwitcherOverlay, transition::TransitionOverlay,
    },
    theme::Theme,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayKind {
    Transition,
    Assignee,
    IssueForm,
    PageForm,
    Comment,
    CrossLink,
    Links,
    ImagePreview,
    HtmlPreview,
    PathInput,
    FilePicker,
    CommandPalette,
    SiteSwitcher,
    Settings,
    ThemePicker,
    ContextMenu,
    Attachments,
    Help,
    Confirm,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OverlayOutcome {
    Handled,
    Close,
    Dispatch(Action),
    CloseAndDispatch(Action),
}

#[derive(Debug)]
pub enum Overlay {
    Transition(TransitionOverlay),
    Assignee(AssigneeOverlay),
    IssueForm(IssueFormOverlay),
    PageForm(PageFormOverlay),
    Comment(CommentOverlay),
    CrossLink(CrossLinkOverlay),
    Links(LinksOverlay),
    ImagePreview(ImagePreviewOverlay),
    HtmlPreview(Box<HtmlPreviewOverlay>),
    PathInput(PathInputOverlay),
    FilePicker(FilePickerOverlay),
    CommandPalette(CommandPalette),
    SiteSwitcher(SiteSwitcherOverlay),
    Settings(SettingsOverlay),
    ThemePicker(Box<bitefoundry_theme::ThemePickerState>),
    ContextMenu(ContextMenuOverlay),
    Attachments(AttachmentsOverlay),
    Help,
    Confirm(ConfirmDialog),
}

impl Overlay {
    pub fn kind(&self) -> OverlayKind {
        match self {
            Overlay::Transition(_) => OverlayKind::Transition,
            Overlay::Assignee(_) => OverlayKind::Assignee,
            Overlay::IssueForm(_) => OverlayKind::IssueForm,
            Overlay::PageForm(_) => OverlayKind::PageForm,
            Overlay::Comment(_) => OverlayKind::Comment,
            Overlay::CrossLink(_) => OverlayKind::CrossLink,
            Overlay::Links(_) => OverlayKind::Links,
            Overlay::ImagePreview(_) => OverlayKind::ImagePreview,
            Overlay::HtmlPreview(_) => OverlayKind::HtmlPreview,
            Overlay::PathInput(_) => OverlayKind::PathInput,
            Overlay::FilePicker(_) => OverlayKind::FilePicker,
            Overlay::CommandPalette(_) => OverlayKind::CommandPalette,
            Overlay::SiteSwitcher(_) => OverlayKind::SiteSwitcher,
            Overlay::Settings(_) => OverlayKind::Settings,
            Overlay::ThemePicker(_) => OverlayKind::ThemePicker,
            Overlay::ContextMenu(_) => OverlayKind::ContextMenu,
            Overlay::Attachments(_) => OverlayKind::Attachments,
            Overlay::Help => OverlayKind::Help,
            Overlay::Confirm(_) => OverlayKind::Confirm,
        }
    }

    pub fn settings() -> Self {
        Overlay::Settings(SettingsOverlay::new())
    }

    pub fn context_menu(menu: ContextMenuOverlay) -> Self {
        Overlay::ContextMenu(menu)
    }

    pub fn attachments(overlay: AttachmentsOverlay) -> Self {
        Overlay::Attachments(overlay)
    }

    pub fn command_palette() -> Self {
        Overlay::CommandPalette(CommandPalette::new())
    }

    pub fn site_switcher(overlay: SiteSwitcherOverlay) -> Self {
        Overlay::SiteSwitcher(overlay)
    }

    pub fn confirm(message: impl Into<String>, on_confirm: Option<Action>) -> Self {
        Overlay::Confirm(ConfirmDialog::new(message, on_confirm))
    }

    pub fn help() -> Self {
        Overlay::Help
    }

    pub fn accepts_text(&self) -> bool {
        match self {
            Overlay::HtmlPreview(o) => o.is_editing_input(),
            Overlay::ThemePicker(picker) => picker.filter_active,
            Overlay::Assignee(_)
            | Overlay::IssueForm(_)
            | Overlay::PageForm(_)
            | Overlay::Comment(_)
            | Overlay::PathInput(_)
            | Overlay::FilePicker(_)
            | Overlay::CommandPalette(_)
            | Overlay::SiteSwitcher(_) => true,
            _ => false,
        }
    }

    /// Returns the `DraftStore` key for overlays that support local draft auto-saving.
    pub fn draft_key(&self) -> Option<String> {
        match self {
            Overlay::IssueForm(o) => Some(o.draft_key()),
            Overlay::PageForm(o) => Some(o.draft_key()),
            Overlay::Comment(o) => Some(o.draft_key()),
            _ => None,
        }
    }

    /// Pastes text from the system clipboard (`Ctrl+V`) into the active text field if supported.
    pub fn paste_from_clipboard(&mut self) -> bool {
        match self {
            Overlay::Assignee(o) => o.paste_from_clipboard(),
            Overlay::IssueForm(o) => o.paste_from_clipboard(),
            Overlay::PageForm(o) => o.paste_from_clipboard(),
            Overlay::Comment(o) => o.paste_from_clipboard(),
            Overlay::HtmlPreview(o) => o.paste_from_clipboard(),
            Overlay::PathInput(o) => o.paste_from_clipboard(),
            Overlay::FilePicker(o) => o.paste_from_clipboard(),
            Overlay::CommandPalette(o) => o.paste_from_clipboard(),
            Overlay::SiteSwitcher(o) => o.paste_from_clipboard(),
            Overlay::ThemePicker(picker) => {
                let Some(text) = read_clipboard_text() else {
                    return false;
                };
                let cleaned = sanitize_single_line(&text);
                if cleaned.is_empty() {
                    return false;
                }
                for ch in cleaned.chars() {
                    picker.push_filter_char(ch);
                }
                true
            }
            _ => false,
        }
    }

    /// Selects a list item by index (e.g. from mouse hitmap clicks).
    pub fn select(&mut self, index: usize) {
        match self {
            Overlay::Transition(o) => o.select(index),
            Overlay::Assignee(o) => o.select(index),
            Overlay::CrossLink(o) => o.select(index),
            Overlay::Links(o) => o.select(index),
            Overlay::FilePicker(o) => o.select(index),
            Overlay::CommandPalette(o) => o.select(index),
            Overlay::SiteSwitcher(o) => o.select(index),
            Overlay::Settings(o) => o.select(index),
            Overlay::ThemePicker(picker) => {
                if index < picker.filtered.len() {
                    picker.selected = index;
                }
            }
            Overlay::ContextMenu(o) => o.select(index),
            Overlay::Attachments(o) => o.select(index),
            Overlay::IssueForm(_)
            | Overlay::PageForm(_)
            | Overlay::Comment(_)
            | Overlay::ImagePreview(_)
            | Overlay::HtmlPreview(_)
            | Overlay::PathInput(_)
            | Overlay::Help
            | Overlay::Confirm(_) => {}
        }
    }

    /// Focuses a form field by index (and cycles IssueType on click in `IssueForm`).
    pub fn click_field(&mut self, field_idx: usize) {
        match self {
            Overlay::IssueForm(o) => o.click_field(field_idx),
            Overlay::PageForm(o) => o.click_field(field_idx),
            Overlay::Comment(o) => o.click_field(field_idx),
            Overlay::PathInput(o) => o.click_field(field_idx),
            _ => {}
        }
    }

    /// Triggers an overlay item's secondary toggle (e.g. `SiteSwitcherOverlay` enabled dot).
    pub fn click_toggle(&mut self, idx: usize) -> OverlayOutcome {
        match self {
            Overlay::SiteSwitcher(o) => o.toggle_item(idx),
            _ => OverlayOutcome::Handled,
        }
    }

    /// Exits any active nested text-input edit mode so `[✕ Esc]` closes the modal immediately.
    pub fn force_close_if_editing(&mut self) {
        if let Overlay::HtmlPreview(o) = self {
            o.force_close_if_editing();
        }
    }

    pub fn handle(&mut self, action: &Action) -> OverlayOutcome {
        let scroll_as_move = match action {
            Action::ScrollUp => Some(Action::MoveUp),
            Action::ScrollDown => Some(Action::MoveDown),
            Action::MouseScroll { delta, .. } if *delta < 0 => Some(Action::MoveUp),
            Action::MouseScroll { delta, .. } if *delta > 0 => Some(Action::MoveDown),
            _ => None,
        };
        let wheel_as_scroll = match action {
            Action::MouseScroll { delta, .. } if *delta < 0 => Some(Action::ScrollUp),
            Action::MouseScroll { delta, .. } if *delta > 0 => Some(Action::ScrollDown),
            _ => None,
        };
        match self {
            Overlay::Transition(o) => o.handle(scroll_as_move.as_ref().unwrap_or(action)),
            Overlay::Assignee(o) => o.handle(scroll_as_move.as_ref().unwrap_or(action)),
            Overlay::IssueForm(o) => o.handle(wheel_as_scroll.as_ref().unwrap_or(action)),
            Overlay::PageForm(o) => o.handle(wheel_as_scroll.as_ref().unwrap_or(action)),
            Overlay::Comment(o) => o.handle(wheel_as_scroll.as_ref().unwrap_or(action)),
            Overlay::CrossLink(o) => o.handle(scroll_as_move.as_ref().unwrap_or(action)),
            Overlay::Links(o) => o.handle(scroll_as_move.as_ref().unwrap_or(action)),
            Overlay::ImagePreview(o) => o.handle(wheel_as_scroll.as_ref().unwrap_or(action)),
            Overlay::HtmlPreview(o) => o.handle(wheel_as_scroll.as_ref().unwrap_or(action)),
            Overlay::PathInput(o) => o.handle(action),
            Overlay::FilePicker(o) => o.handle(scroll_as_move.as_ref().unwrap_or(action)),
            Overlay::CommandPalette(o) => o.handle(scroll_as_move.as_ref().unwrap_or(action)),
            Overlay::SiteSwitcher(o) => o.handle(scroll_as_move.as_ref().unwrap_or(action)),
            Overlay::Settings(o) => o.handle(scroll_as_move.as_ref().unwrap_or(action)),
            Overlay::ThemePicker(picker) => match scroll_as_move.as_ref().unwrap_or(action) {
                Action::MoveUp | Action::CursorUp => {
                    picker.move_up();
                    OverlayOutcome::Handled
                }
                Action::MoveDown | Action::CursorDown => {
                    picker.move_down();
                    OverlayOutcome::Handled
                }
                Action::PageUp => {
                    picker.page_up(8);
                    OverlayOutcome::Handled
                }
                Action::PageDown => {
                    picker.page_down(8);
                    OverlayOutcome::Handled
                }
                Action::Input('/') if !picker.filter_active => {
                    picker.filter_active = true;
                    OverlayOutcome::Handled
                }
                Action::Input(ch) if picker.filter_active => {
                    picker.push_filter_char(*ch);
                    OverlayOutcome::Handled
                }
                Action::Backspace if picker.filter_active || !picker.query.is_empty() => {
                    picker.pop_filter_char();
                    OverlayOutcome::Handled
                }
                Action::Activate | Action::Submit => {
                    picker.confirm();
                    OverlayOutcome::Close
                }
                Action::CloseOverlay => {
                    if picker.filter_active || !picker.query.is_empty() {
                        picker.clear_filter();
                        OverlayOutcome::Handled
                    } else {
                        OverlayOutcome::Close
                    }
                }
                _ => OverlayOutcome::Handled,
            },
            Overlay::ContextMenu(o) => o.handle(scroll_as_move.as_ref().unwrap_or(action)),
            Overlay::Attachments(o) => o.handle(scroll_as_move.as_ref().unwrap_or(action)),
            Overlay::Confirm(o) => o.handle(action),
            Overlay::Help => match action {
                Action::CloseOverlay | Action::OpenHelp | Action::Input('q') | Action::Activate => {
                    OverlayOutcome::Close
                }
                _ => OverlayOutcome::Handled,
            },
        }
    }

    pub fn draw(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        app: &AppState,
        ui: &mut UiState,
        hitmap: &mut HitMap,
    ) {
        match self {
            Overlay::Transition(o) => o.draw(frame, area, app, ui, hitmap),
            Overlay::Assignee(o) => o.draw(frame, area, app, ui, hitmap),
            Overlay::IssueForm(o) => o.draw(frame, area, app, ui, hitmap),
            Overlay::PageForm(o) => o.draw(frame, area, app, ui, hitmap),
            Overlay::Comment(o) => o.draw(frame, area, app, ui, hitmap),
            Overlay::CrossLink(o) => o.draw(frame, area, app, ui, hitmap),
            Overlay::Links(o) => o.draw(frame, area, app, ui, hitmap),
            Overlay::ImagePreview(o) => {
                if let Some(pg) = o.draw_with_pending(frame, area, app, ui, hitmap) {
                    ui.pending_pixel_graphics.push(pg);
                }
            }
            Overlay::HtmlPreview(o) => o.draw(frame, area, app, ui, hitmap),
            Overlay::PathInput(o) => o.draw(frame, area, app, ui, hitmap),
            Overlay::FilePicker(o) => o.draw(frame, area, app, ui, hitmap),
            Overlay::CommandPalette(o) => o.draw(frame, area, app, ui, hitmap),
            Overlay::SiteSwitcher(o) => o.draw(frame, area, app, ui, hitmap),
            Overlay::Settings(o) => o.draw(frame, area, app, ui, hitmap),
            Overlay::ThemePicker(picker) => {
                let tokens = ui.theme.to_tokens();
                let layout = bitefoundry_theme::draw_theme_picker_layout(
                    frame,
                    area,
                    picker,
                    &tokens,
                    ui.theme_picker_hover,
                );
                if layout.modal_area.width > 0 && layout.modal_area.height > 0 {
                    hitmap.add(layout.modal_area, HitTarget::OverlayBody);
                }
                ui.theme_picker_layout = layout;
            }
            Overlay::ContextMenu(o) => o.draw(frame, area, app, ui, hitmap),
            Overlay::Attachments(o) => o.draw(frame, area, app, ui, hitmap),
            Overlay::Confirm(o) => o.draw(frame, area, app, ui, hitmap),
            Overlay::Help => draw_help_overlay(frame, area, ui, hitmap),
        }
    }
}

/// Shared elevated rounded modal chrome aligned with `teams` and `outlook`.
pub fn modal_block<'a>(title: impl Into<String>, theme: &Theme, focused: bool) -> Block<'a> {
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .style(Style::default().bg(theme.card_bg).fg(theme.fg))
        .title(Line::from(Span::styled(title.into(), theme.title(focused))))
        .border_style(theme.border_style(focused))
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
    let close_label = "[✕ Esc]";
    let close_w = close_label.width() as u16;
    if popup.width <= close_w + 2 {
        return;
    }
    let close_x = popup.right().saturating_sub(close_w + 1);
    let close_style = if theme.no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().bg(theme.card_bg).fg(theme.fg)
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
    let w = width.min(area.width).max(1);
    let h = height.min(area.height).max(1);
    let max_x = area.x + area.width.saturating_sub(w);
    let max_y = area.y + area.height.saturating_sub(h);
    let x = anchor.0.max(area.x).min(max_x);
    let y = anchor.1.max(area.y).min(max_y);
    Rect::new(x, y, w, h)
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

const HELP_SECTIONS: [(&str, &[(&str, &str)]); 4] = [
    (
        "Global & Workspace Tabs",
        &[
            (
                "1..6 / Ctrl+1..6",
                "Switch Board / Issues / My Work / Wiki / Search / Dir",
            ),
            (
                "Tab / Shift+Tab",
                "Cycle focus Nav <-> Main <-> Detail drawer",
            ),
            ("Ctrl+P / :", "Open Command Palette"),
            ("Ctrl+S", "Switch site / All Sites federation"),
            ("Ctrl+,", "Open Settings (theme, density, protocol)"),
            (
                "g / Backspace",
                "Jump to cross-linked Jira/Confluence / nav back",
            ),
            (
                "r / U / ?",
                "Sync all / check updates / keyboard shortcuts help",
            ),
        ],
    ),
    (
        "Jira Board & Issues",
        &[
            (
                "h/l, j/k, Enter",
                "Move columns/cards and open detail drawer",
            ),
            (
                "m / i / a",
                "Transition status / Assign to me / Change assignee",
            ),
            (
                "n / e / c",
                "New issue / Edit issue ($EDITOR) / Add comment",
            ),
            ("J / /", "Focus JQL query bar / Local quick filter"),
            ("Right-click", "Open context menu for issue or page actions"),
        ],
    ),
    (
        "Confluence Wiki & Media",
        &[
            (
                "Space / → / ←",
                "Expand (lazy-load) or collapse page tree node",
            ),
            (
                "/ (in SPACES)",
                "Filter spaces (~ = personal) · Esc clears, then closes",
            ),
            (
                "t / e / n / c",
                "Toggle TOC / Edit page / New child page / Comment",
            ),
            (
                "A / v / H / h",
                "Attachments / Images / HTML Preview / Inline hrefs",
            ),
            (
                "u / Ctrl+F / d / o",
                "Link extractor / File picker / Download / Browser",
            ),
            ("p", "Pin or unpin project / space in Directory"),
        ],
    ),
    (
        "Forms & Editing",
        &[
            ("Tab / Shift+Tab", "Move between form fields"),
            (
                "Shift+Enter",
                "Insert newline in description / comment body",
            ),
            ("Ctrl+V", "Paste text or attach clipboard image"),
            ("Ctrl+E", "Open active Markdown body in external $EDITOR"),
            ("Ctrl+S / Enter", "Confirm and submit form"),
            ("Esc / q", "Cancel modal / Quit Atlassian TUI"),
        ],
    ),
];

fn help_modal_rect(area: Rect) -> (Rect, bool) {
    let wide = area.width >= 92;
    let rect = centered_rect(
        area,
        if wide {
            area.width.saturating_sub(4).min(102)
        } else {
            area.width.saturating_sub(4).clamp(32, 76)
        },
        area.height
            .saturating_sub(2)
            .min(if wide { 22 } else { 28 })
            .max(12),
    );
    (rect, wide)
}

fn build_help_section_lines(
    idx: usize,
    title: &str,
    entries: &[(&str, &str)],
    bracketed: bool,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let mut lines = Vec::with_capacity(entries.len() + 1);
    let header = if bracketed {
        format!(" [{title}]")
    } else {
        format!(" {title}")
    };
    lines.push(Line::from(Span::styled(
        header,
        Style::default()
            .fg(section_color(idx, theme))
            .add_modifier(Modifier::BOLD),
    )));
    for (k, desc) in entries {
        lines.push(Line::from(vec![
            Span::styled(format!("  {k:<18}"), theme.accent_style()),
            Span::raw((*desc).to_string()),
        ]));
    }
    lines
}

/// Computes the maximum vertical scroll offset for `Overlay::Help` at the given terminal area.
pub fn help_max_scroll_for(area: Rect) -> u16 {
    let (rect, wide) = help_modal_rect(area);
    let inner_h = rect.height.saturating_sub(2);
    let body_h = inner_h.saturating_sub(1) as usize;
    if body_h == 0 {
        return 0;
    }
    let total_lines = if wide {
        let left = (HELP_SECTIONS[0].1.len() + 1) + 1 + (HELP_SECTIONS[2].1.len() + 1);
        let right = (HELP_SECTIONS[1].1.len() + 1) + 1 + (HELP_SECTIONS[3].1.len() + 1);
        left.max(right)
    } else {
        HELP_SECTIONS
            .iter()
            .enumerate()
            .map(|(i, (_, entries))| entries.len() + 1 + usize::from(i > 0))
            .sum()
    };
    total_lines.saturating_sub(body_h) as u16
}

fn draw_help_overlay(frame: &mut Frame, area: Rect, ui: &mut UiState, hitmap: &mut HitMap) {
    let max_scroll = help_max_scroll_for(area);
    ui.help_max_scroll = max_scroll;
    let theme = &ui.theme;
    let (rect, wide) = help_modal_rect(area);
    bitefoundry_tui_chrome::clear_box_area(frame.buffer_mut(), rect);

    let block = modal_block(" Atlassian TUI Keyboard Shortcuts (?) ", theme, true);
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    register_modal_chrome(rect, frame, theme, hitmap, true);
    if inner.width == 0 || inner.height < 3 {
        return;
    }

    let body_area = Rect::new(
        inner.x,
        inner.y,
        inner.width,
        inner.height.saturating_sub(1),
    );
    let footer_area = Rect::new(inner.x, inner.y + inner.height - 1, inner.width, 1);
    hitmap.add(body_area, HitTarget::OverlayScrollArea);

    let scroll = ui.help_scroll.min(max_scroll);
    let show_scrollbar = max_scroll > 0 && body_area.width > 2;
    let content_area = if show_scrollbar {
        Rect::new(
            body_area.x,
            body_area.y,
            body_area.width.saturating_sub(1),
            body_area.height,
        )
    } else {
        body_area
    };

    if wide {
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
            .split(content_area);

        let mut left_lines =
            build_help_section_lines(0, HELP_SECTIONS[0].0, HELP_SECTIONS[0].1, false, theme);
        left_lines.push(Line::from(""));
        left_lines.extend(build_help_section_lines(
            2,
            HELP_SECTIONS[2].0,
            HELP_SECTIONS[2].1,
            false,
            theme,
        ));

        let mut right_lines =
            build_help_section_lines(1, HELP_SECTIONS[1].0, HELP_SECTIONS[1].1, false, theme);
        right_lines.push(Line::from(""));
        right_lines.extend(build_help_section_lines(
            3,
            HELP_SECTIONS[3].0,
            HELP_SECTIONS[3].1,
            false,
            theme,
        ));

        if cols[0].width > 0 {
            frame.render_widget(
                Paragraph::new(left_lines)
                    .wrap(Wrap { trim: false })
                    .scroll((scroll, 0)),
                cols[0],
            );
        }
        if cols[1].width > 0 {
            frame.render_widget(
                Paragraph::new(right_lines)
                    .wrap(Wrap { trim: false })
                    .scroll((scroll, 0)),
                cols[1],
            );
        }
    } else {
        let mut lines = Vec::new();
        for (idx, (title, entries)) in HELP_SECTIONS.iter().enumerate() {
            if idx > 0 {
                lines.push(Line::from(""));
            }
            lines.extend(build_help_section_lines(idx, title, entries, true, theme));
        }
        frame.render_widget(
            Paragraph::new(lines)
                .wrap(Wrap { trim: false })
                .scroll((scroll, 0)),
            content_area,
        );
    }

    if show_scrollbar {
        let sb_area = Rect::new(
            body_area.right().saturating_sub(1),
            body_area.y,
            1,
            body_area.height,
        );
        let mut sb_state =
            ScrollbarState::new(max_scroll.saturating_add(1) as usize).position(scroll as usize);
        let scrollbar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
            .thumb_style(Style::default().fg(theme.accent))
            .track_style(theme.muted_style());
        frame.render_stateful_widget(scrollbar, sb_area, &mut sb_state);
        let viewport_len = usize::from(body_area.height);
        let content_len = viewport_len.saturating_add(usize::from(max_scroll));
        let geom = bitefoundry_tui_mouse::ScrollbarGeom::new(
            sb_area,
            content_len,
            viewport_len,
            usize::from(scroll),
        );
        hitmap.add(
            sb_area,
            HitTarget::Scrollbar {
                id: ScrollbarId::HelpModal,
                geom,
            },
        );
    }

    let hint = if max_scroll > 0 {
        " Wheel/↑↓ scroll · Enter / Esc / ? close help"
    } else {
        " Enter / Esc / ? close help"
    };
    frame.render_widget(
        Paragraph::new(Span::styled(
            truncate_width(hint, footer_area.width as usize),
            Style::default().fg(theme.muted).add_modifier(Modifier::DIM),
        )),
        footer_area,
    );
}

fn section_color(idx: usize, theme: &Theme) -> ratatui::style::Color {
    match idx {
        0 => theme.confluence_teal,
        1 => theme.accent,
        2 => theme.success,
        _ => theme.warning,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anchored_rect_clamps_within_viewport() {
        let area = Rect::new(0, 0, 80, 24);
        let r = anchored_rect(area, (75, 22), 30, 10);
        assert_eq!(r.x, 50);
        assert_eq!(r.y, 14);
        assert_eq!(r.width, 30);
        assert_eq!(r.height, 10);
    }

    #[test]
    fn overlay_kind_and_draft_keys_map_correctly() {
        let settings = Overlay::settings();
        assert_eq!(settings.kind(), OverlayKind::Settings);
        assert!(!settings.accepts_text());
        assert_eq!(settings.draft_key(), None);

        let comment = Overlay::Comment(CommentOverlay::new(comment::CommentTarget::Issue(
            "ENG-12".into(),
        )));
        assert_eq!(comment.kind(), OverlayKind::Comment);
        assert!(comment.accepts_text());
        assert_eq!(comment.draft_key().as_deref(), Some("comment:issue:ENG-12"));

        let att = Overlay::attachments(AttachmentsOverlay::new("ENG-12", vec![]));
        assert_eq!(att.kind(), OverlayKind::Attachments);
        assert!(!att.accepts_text());

        let ctx = Overlay::context_menu(ContextMenuOverlay::for_global((0, 0)));
        assert_eq!(ctx.kind(), OverlayKind::ContextMenu);
        assert!(!ctx.accepts_text());

        let switcher = Overlay::site_switcher(SiteSwitcherOverlay::new(vec![]));
        assert_eq!(switcher.kind(), OverlayKind::SiteSwitcher);
        assert!(switcher.accepts_text());
        assert_eq!(switcher.draft_key(), None);
    }

    #[test]
    fn sanitize_single_line_strips_newlines() {
        assert_eq!(sanitize_single_line("  foo\r\nbar\nbaz  "), "foo bar baz");
    }

    #[test]
    fn encode_rgba_to_temp_png_creates_valid_png_with_expected_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let rgba = vec![
            255u8, 0, 128, 255, 0, 255, 64, 255, 32, 64, 96, 255, 10, 20, 30, 255,
        ];
        let path = encode_rgba_to_temp_png(2, 2, &rgba, dir.path()).unwrap();
        let fname = path.file_name().unwrap().to_str().unwrap();
        assert!(fname.starts_with("atlassian-pasted-"));
        assert!(fname.ends_with(".png"));
        let decoded = image::open(&path).unwrap();
        assert_eq!(decoded.width(), 2);
        assert_eq!(decoded.height(), 2);

        assert!(encode_rgba_to_temp_png(0, 2, &rgba, dir.path()).is_err());
        assert!(encode_rgba_to_temp_png(2, 2, &[0u8; 4], dir.path()).is_err());
    }
}
