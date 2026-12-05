//! Interactive native HTML viewer modal (`H` / `[H: HTML]` / HTML attachments) backed by
//! `bitefoundry_html::HtmlViewSession` (0 MB idle on static HTML, on-demand 8 MiB QuickJS-NG
//! only when `<script>` or `on*` handlers are present, dropped immediately on close) and
//! lazy localhost Axum browser serving (`o` via `bitefoundry_html::NativeHtmlServer`).

mod confluence_xhtml;
mod render;
#[cfg(test)]
mod tests;

use std::{collections::HashMap, fmt, sync::Arc};

use bitefoundry_html::{ContentKind, HtmlEffect, HtmlTheme, HtmlViewSession, SourceKind};
use bitefoundry_tui_preview::{rect_contains, HtmlPreviewState};
use ratatui::layout::Rect;

pub use confluence_xhtml::{
    is_html_attachment, is_markdown_attachment, is_previewable_markup_attachment,
    issue_detail_to_html, normalize_confluence_storage_xhtml, page_detail_to_html,
};
pub use render::theme_to_html_theme;

use crate::{
    img_preview::{RenderedTerminalImage, TerminalImageProtocol},
    ui::{
        keymap::Action,
        overlays::{read_clipboard_text, sanitize_single_line, OverlayOutcome},
    },
};

/// Deferred side-effect intent emitted by [`HtmlPreviewOverlay`] for coordinator handling in `action.rs`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HtmlPreviewCommand {
    /// Serve the current HTML document via `AppState::html_server` (`NativeHtmlServer`) and open in browser.
    ServeInBrowser { title: String, html: String },
    /// Open an external link clicked/activated inside the HTML document.
    OpenUrl(String),
    /// Surface a status/alert message as a TUI toast.
    Toast(String),
}

/// Interactive HTML preview modal backed by `bitefoundry_html::HtmlViewSession`.
pub struct HtmlPreviewOverlay {
    pub title: String,
    pub source_url: String,
    pub session: Option<HtmlViewSession>,
    pub loading: bool,
    pub error: Option<String>,
    pub last_served_url: Option<String>,
    pub pending_commands: Vec<HtmlPreviewCommand>,
    /// Last rendered HTML viewport area (used to map screen clicks `(row, col)` to `click_at(line, col)`).
    pub last_content_rect: Rect,
    /// Clamped scroll offset from the last frame (used for `click_at` vertical line math).
    pub last_scroll_y: u16,
    pub(super) last_mode_pill_rect: Rect,
    pub(super) last_browser_pill_rect: Rect,
    /// Decoded/encoded inline graphic cache keyed by `(node_id, width_cols, protocol)`.
    /// Also tracks source `Arc<[u8]>` identity so dynamic JS canvas/SVG updates invalidate cleanly.
    pub(super) graphic_cache: HashMap<GraphicCacheKey, GraphicCacheEntry>,
    /// Pixel payloads of the last frame keyed by `(graphic, crop_y, rows)`: while the same crop of
    /// the same decode stays on screen it is reused instead of re-cropped and re-encoded.
    pub(super) crop_memo: Vec<CropMemoEntry>,
}

type GraphicCacheKey = (usize, u16, TerminalImageProtocol);
type GraphicCacheEntry = (Arc<[u8]>, RenderedTerminalImage);
type CropMemoEntry = ((GraphicCacheKey, u16, u16), (Arc<str>, u16, u16));

impl Drop for HtmlPreviewOverlay {
    fn drop(&mut self) {
        self.graphic_cache.clear();
    }
}

impl fmt::Debug for HtmlPreviewOverlay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HtmlPreviewOverlay")
            .field("title", &self.title)
            .field("source_url", &self.source_url)
            .field("has_session", &self.session.is_some())
            .field("raw_mode", &self.is_raw_mode())
            .field("js_active", &self.is_js_active())
            .field("loading", &self.loading)
            .field("error", &self.error)
            .field("last_served_url", &self.last_served_url)
            .finish()
    }
}

impl HtmlPreviewOverlay {
    /// Opens an interactive HTML preview immediately for the given HTML markup.
    pub fn new(title: impl Into<String>, html: impl Into<String>) -> Self {
        let title_str = title.into();
        let html_str = html.into();
        let title_opt = (!title_str.trim().is_empty()).then(|| title_str.clone());
        let mut session = HtmlViewSession::new(title_opt, html_str);
        let init_effects = session.take_pending_effects();
        let resolved_title = session.title().map(ToString::to_string).unwrap_or_else(|| {
            if title_str.trim().is_empty() {
                "HTML Document".to_string()
            } else {
                title_str
            }
        });

        let mut overlay = Self {
            title: resolved_title,
            source_url: String::new(),
            session: Some(session),
            loading: false,
            error: None,
            last_served_url: None,
            pending_commands: Vec::new(),
            last_content_rect: Rect::default(),
            last_scroll_y: 0,
            last_mode_pill_rect: Rect::default(),
            last_browser_pill_rect: Rect::default(),
            graphic_cache: HashMap::new(),
            crop_memo: Vec::new(),
        };
        overlay.apply_effects(init_effects);
        overlay
    }

    /// Opens an interactive Markdown preview immediately backed by `HtmlViewSession::new_markdown`.
    pub fn new_markdown(title: impl Into<String>, raw_md: impl Into<String>) -> Self {
        let title_str = title.into();
        let md_str = raw_md.into();
        let title_opt = (!title_str.trim().is_empty()).then(|| title_str.clone());
        let session = HtmlViewSession::new_markdown(title_opt, md_str);
        let resolved_title = session.title().map(ToString::to_string).unwrap_or_else(|| {
            if title_str.trim().is_empty() {
                "Markdown Document".to_string()
            } else {
                title_str
            }
        });

        Self {
            title: resolved_title,
            source_url: String::new(),
            session: Some(session),
            loading: false,
            error: None,
            last_served_url: None,
            pending_commands: Vec::new(),
            last_content_rect: Rect::default(),
            last_scroll_y: 0,
            last_mode_pill_rect: Rect::default(),
            last_browser_pill_rect: Rect::default(),
            graphic_cache: HashMap::new(),
            crop_memo: Vec::new(),
        }
    }

    /// Creates a placeholder overlay while an HTML or Markdown attachment is being downloaded asynchronously.
    pub fn loading(title: impl Into<String>, source_url: impl Into<String>) -> Self {
        let title_str = title.into();
        Self {
            title: if title_str.trim().is_empty() {
                "HTML Attachment".to_string()
            } else {
                title_str
            },
            source_url: source_url.into(),
            session: None,
            loading: true,
            error: None,
            last_served_url: None,
            pending_commands: Vec::new(),
            last_content_rect: Rect::default(),
            last_scroll_y: 0,
            last_mode_pill_rect: Rect::default(),
            last_browser_pill_rect: Rect::default(),
            graphic_cache: HashMap::new(),
            crop_memo: Vec::new(),
        }
    }

    /// Populates the overlay after an async HTML or Markdown attachment fetch completes.
    pub fn set_loaded_with_kind(&mut self, kind: ContentKind, result: Result<String, String>) {
        self.loading = false;
        self.graphic_cache.clear();
        match result {
            Ok(body) => {
                self.error = None;
                let title_opt = (!self.title.trim().is_empty()).then(|| self.title.clone());
                let mut session = HtmlViewSession::from_content(title_opt, kind, body);
                let init_effects = session.take_pending_effects();
                if self.title.trim().is_empty() {
                    if let Some(t) = session.title() {
                        self.title = t.to_string();
                    }
                }
                self.session = Some(session);
                self.apply_effects(init_effects);
            }
            Err(err) => {
                self.session = None;
                self.error = Some(err);
            }
        }
    }

    pub fn is_markdown(&self) -> bool {
        self.session
            .as_ref()
            .is_some_and(|s| s.source_kind() == SourceKind::Markdown)
    }

    pub fn is_editing_input(&self) -> bool {
        self.session
            .as_ref()
            .is_some_and(|s| s.editing_input.is_some())
    }

    /// Exits active `<input>`/`<textarea>` editing so clicking `[✕ Esc]` closes the modal immediately.
    pub fn force_close_if_editing(&mut self) {
        if self.is_editing_input() {
            let effects = self
                .session
                .as_mut()
                .map(HtmlViewSession::finish_editing)
                .unwrap_or_default();
            self.apply_effects(effects);
        }
    }

    pub fn is_raw_mode(&self) -> bool {
        self.session.as_ref().is_some_and(|s| s.raw_mode)
    }

    pub fn is_js_active(&self) -> bool {
        self.session.as_ref().is_some_and(|s| s.js_active)
    }

    pub fn session(&self) -> Option<&HtmlViewSession> {
        self.session.as_ref()
    }

    pub fn session_mut(&mut self) -> Option<&mut HtmlViewSession> {
        self.session.as_mut()
    }

    pub fn take_pending_commands(&mut self) -> Vec<HtmlPreviewCommand> {
        std::mem::take(&mut self.pending_commands)
    }

    /// Pastes clipboard text into the currently focused `<input>` / `<textarea>` if editing.
    pub fn paste_from_clipboard(&mut self) -> bool {
        if !self.is_editing_input() {
            return false;
        }
        let Some(text) = read_clipboard_text() else {
            return false;
        };
        let cleaned = sanitize_single_line(&text);
        if cleaned.is_empty() {
            return false;
        }
        if let Some(sess) = self.session.as_mut() {
            for ch in cleaned.chars() {
                sess.input_char(ch);
            }
            return true;
        }
        false
    }

    pub fn modal_rect(area: Rect) -> Rect {
        HtmlPreviewState::modal_rect(area)
    }

    pub fn handle(&mut self, action: &Action) -> OverlayOutcome {
        if self.is_editing_input() {
            match action {
                Action::Input(ch) => {
                    if let Some(sess) = self.session.as_mut() {
                        sess.input_char(*ch);
                    }
                    return OverlayOutcome::Handled;
                }
                Action::Backspace => {
                    if let Some(sess) = self.session.as_mut() {
                        sess.backspace();
                    }
                    return OverlayOutcome::Handled;
                }
                Action::Paste(s) => {
                    let cleaned = sanitize_single_line(s);
                    if let Some(sess) = self.session.as_mut() {
                        for ch in cleaned.chars() {
                            sess.input_char(ch);
                        }
                    }
                    return OverlayOutcome::Handled;
                }
                Action::Submit | Action::Activate | Action::CloseOverlay => {
                    let effects = self
                        .session
                        .as_mut()
                        .map(HtmlViewSession::finish_editing)
                        .unwrap_or_default();
                    self.apply_effects(effects);
                    return OverlayOutcome::Handled;
                }
                Action::NextField => {
                    let effects = self
                        .session
                        .as_mut()
                        .map(HtmlViewSession::finish_editing)
                        .unwrap_or_default();
                    self.apply_effects(effects);
                    if let Some(sess) = self.session.as_mut() {
                        sess.focus_next_control();
                    }
                    self.scroll_focused_control_into_view();
                    return OverlayOutcome::Handled;
                }
                Action::PrevField => {
                    let effects = self
                        .session
                        .as_mut()
                        .map(HtmlViewSession::finish_editing)
                        .unwrap_or_default();
                    self.apply_effects(effects);
                    if let Some(sess) = self.session.as_mut() {
                        sess.focus_prev_control();
                    }
                    self.scroll_focused_control_into_view();
                    return OverlayOutcome::Handled;
                }
                _ => return OverlayOutcome::Handled,
            }
        }

        match action {
            Action::CloseOverlay | Action::Input('q') | Action::Quit => OverlayOutcome::Close,
            Action::NextField | Action::FocusNextPane => {
                if let Some(sess) = self.session.as_mut() {
                    sess.focus_next_control();
                }
                self.scroll_focused_control_into_view();
                OverlayOutcome::Handled
            }
            Action::PrevField | Action::FocusPrevPane => {
                if let Some(sess) = self.session.as_mut() {
                    sess.focus_prev_control();
                }
                self.scroll_focused_control_into_view();
                OverlayOutcome::Handled
            }
            Action::Activate | Action::Submit | Action::Input(' ') => {
                let effects = self
                    .session
                    .as_mut()
                    .map(HtmlViewSession::activate_focused)
                    .unwrap_or_default();
                self.apply_effects(effects);
                OverlayOutcome::Handled
            }
            Action::Input('m') | Action::Input('M') | Action::Input('r') | Action::Input('R') => {
                self.toggle_raw_mode();
                OverlayOutcome::Handled
            }
            Action::Input('o') | Action::Input('O') | Action::OpenInBrowser => {
                self.queue_serve_in_browser();
                OverlayOutcome::Handled
            }
            Action::MoveUp | Action::Input('k') => {
                if let Some(sess) = self.session.as_mut() {
                    sess.scroll_y = sess.scroll_y.saturating_sub(2);
                }
                OverlayOutcome::Handled
            }
            Action::MoveDown | Action::Input('j') => {
                if let Some(sess) = self.session.as_mut() {
                    sess.scroll_y = sess.scroll_y.saturating_add(2);
                }
                OverlayOutcome::Handled
            }
            Action::ScrollUp => {
                if let Some(sess) = self.session.as_mut() {
                    sess.scroll_y = sess.scroll_y.saturating_sub(3);
                }
                OverlayOutcome::Handled
            }
            Action::ScrollDown => {
                if let Some(sess) = self.session.as_mut() {
                    sess.scroll_y = sess.scroll_y.saturating_add(3);
                }
                OverlayOutcome::Handled
            }
            Action::PageUp => {
                let step = self.last_content_rect.height.saturating_sub(2).max(10);
                if let Some(sess) = self.session.as_mut() {
                    sess.scroll_y = sess.scroll_y.saturating_sub(step);
                }
                OverlayOutcome::Handled
            }
            Action::PageDown => {
                let step = self.last_content_rect.height.saturating_sub(2).max(10);
                if let Some(sess) = self.session.as_mut() {
                    sess.scroll_y = sess.scroll_y.saturating_add(step);
                }
                OverlayOutcome::Handled
            }
            Action::GoTop | Action::CursorHome | Action::Input('g') => {
                if let Some(sess) = self.session.as_mut() {
                    sess.scroll_y = 0;
                }
                OverlayOutcome::Handled
            }
            Action::GoBottom | Action::CursorEnd | Action::Input('G') => {
                if let Some(sess) = self.session.as_mut() {
                    sess.scroll_y = u16::MAX;
                }
                OverlayOutcome::Handled
            }
            _ => OverlayOutcome::Handled,
        }
    }

    /// Maps a screen-space mouse click `(row, col)` inside the overlay to header pills or
    /// `HtmlViewSession::click_at(line_index, col)`.
    pub fn handle_mouse_click(&mut self, row: u16, col: u16) -> bool {
        if rect_contains(self.last_mode_pill_rect, col, row) {
            self.toggle_raw_mode();
            return true;
        }
        if rect_contains(self.last_browser_pill_rect, col, row) {
            self.queue_serve_in_browser();
            return true;
        }
        if !rect_contains(self.last_content_rect, col, row) {
            return false;
        }
        let rel_row = row.saturating_sub(self.last_content_rect.y) as usize;
        let line_index = rel_row.saturating_add(self.last_scroll_y as usize);
        let rel_col = col.saturating_sub(self.last_content_rect.x);
        let effects = self
            .session
            .as_mut()
            .map(|sess| sess.click_at(line_index, rel_col))
            .unwrap_or_default();
        let interacted = !effects.is_empty();
        self.apply_effects(effects);
        interacted
    }

    fn toggle_raw_mode(&mut self) {
        if let Some(sess) = self.session.as_mut() {
            sess.toggle_raw_mode();
            sess.scroll_y = 0;
            self.last_scroll_y = 0;
        }
    }

    fn queue_serve_in_browser(&mut self) {
        if let Some(sess) = self.session.as_ref() {
            self.pending_commands
                .push(HtmlPreviewCommand::ServeInBrowser {
                    title: self.title.clone(),
                    html: sess.serve_html(),
                });
        } else if !self.source_url.trim().is_empty() {
            self.pending_commands
                .push(HtmlPreviewCommand::OpenUrl(self.source_url.clone()));
        }
    }

    fn apply_effects(&mut self, effects: Vec<HtmlEffect>) {
        for eff in effects {
            match eff {
                HtmlEffect::None | HtmlEffect::DomChanged => {}
                HtmlEffect::OpenUrl(url) => {
                    self.pending_commands.push(HtmlPreviewCommand::OpenUrl(url));
                }
                HtmlEffect::Toast(msg) => {
                    if let Some(sess) = self.session.as_mut() {
                        sess.last_status = Some(msg.clone());
                    }
                    self.pending_commands.push(HtmlPreviewCommand::Toast(msg));
                }
                HtmlEffect::FormSubmitted { action, fields } => {
                    let target = if action.trim().is_empty() {
                        "form".to_string()
                    } else {
                        action
                    };
                    let msg = format!("Submitted to {target} ({} field(s))", fields.len());
                    if let Some(sess) = self.session.as_mut() {
                        sess.last_status = Some(msg.clone());
                    }
                    self.pending_commands.push(HtmlPreviewCommand::Toast(msg));
                }
            }
        }
    }

    fn scroll_focused_control_into_view(&mut self) {
        let view_h = self.last_content_rect.height;
        if view_h == 0 {
            return;
        }
        let Some(sess) = self.session.as_mut() else {
            return;
        };
        let Some(focus_idx) = sess.focused_control else {
            return;
        };
        let width = self.last_content_rect.width.max(12);
        let theme = HtmlTheme::dark();
        let line_opt = {
            let rendered = sess.render(width, &theme, false);
            rendered.controls.get(focus_idx).map(|c| c.line as u16)
        };
        if let Some(line) = line_opt {
            if line < sess.scroll_y {
                sess.scroll_y = line;
            } else if line >= sess.scroll_y.saturating_add(view_h) {
                sess.scroll_y = line.saturating_sub(view_h.saturating_sub(1));
            }
        }
    }
}
