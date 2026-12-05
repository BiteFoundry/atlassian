//! Overlay stack, HelpOverlay (`?`), shared modal chrome, clipboard helpers, and modal dispatch.

pub mod assignee;
pub mod attachments;
mod chrome;
pub mod command_palette;
pub mod comment;
pub mod confirm;
pub mod context_menu;
pub mod cross_link;
pub mod file_picker;
mod help;
pub mod html_preview;
pub mod image_preview;
pub mod issue_form;
pub mod links;
pub mod page_form;
pub mod path_input;
pub mod settings;
pub mod site_switcher;
pub mod transition;

use ratatui::{layout::Rect, Frame};

pub use chrome::{
    anchored_rect, centered_rect, copy_to_clipboard, encode_rgba_to_temp_png,
    handle_theme_picker_action, modal_block, modal_pill_muted, modal_pill_primary,
    modal_pill_secondary, read_clipboard_image_to_temp, read_clipboard_text, register_modal_chrome,
    render_button_bar, render_modal_card, sanitize_single_line, wrap_text_with_cursor_line,
};
pub use help::{build_help_lines, draw_help_overlay, help_max_scroll_for};

use crate::ui::{
    app::{AppState, UiState},
    hitmap::{HitMap, HitTarget},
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

    pub fn confirm_destructive(
        title: impl Into<String>,
        summary: impl Into<String>,
        blast_radius: Vec<(String, String)>,
        on_confirm: Option<Action>,
    ) -> Self {
        Overlay::Confirm(ConfirmDialog::destructive(
            title,
            summary,
            blast_radius,
            on_confirm,
        ))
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
                !matches!(
                    picker.handle_paste(&cleaned),
                    bitefoundry_theme::ThemePickerOutcome::None
                )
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
            Overlay::ThemePicker(picker) => {
                match handle_theme_picker_action(picker, scroll_as_move.as_ref().unwrap_or(action))
                {
                    bitefoundry_theme::ThemePickerOutcome::Confirmed(_)
                    | bitefoundry_theme::ThemePickerOutcome::Cancelled { .. } => {
                        OverlayOutcome::Close
                    }
                    _ => OverlayOutcome::Handled,
                }
            }
            Overlay::ContextMenu(o) => o.handle(scroll_as_move.as_ref().unwrap_or(action)),
            Overlay::Attachments(o) => o.handle(scroll_as_move.as_ref().unwrap_or(action)),
            Overlay::Confirm(o) => o.handle(action),
            Overlay::Help => match action {
                Action::CloseOverlay
                | Action::OpenHelp
                | Action::Input('q' | '?')
                | Action::Activate => OverlayOutcome::Close,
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
