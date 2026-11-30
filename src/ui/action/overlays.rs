//! Overlay launchers, active-overlay interception, draft saving, theme picker live preview,
//! clipboard image paste, and image/HTML preview helpers.

use crate::{
    config::{self, ImageProtocolPreference as ConfigImageProtocol},
    ui::{
        app::{AppState, UiState, WorkspaceTab},
        keymap::Action,
        overlays::{
            self,
            attachments::AttachmentCommand,
            context_menu::ContextMenuAction,
            cross_link::CrossLinkOverlay,
            file_picker::FilePickerOverlay,
            html_preview::{self, HtmlPreviewCommand, HtmlPreviewOverlay},
            image_preview::ImagePreviewOverlay,
            links::{LinkCommand, LinksOverlay},
            path_input::UploadTarget,
            settings::{SettingsCommand, SettingsOverlay},
            site_switcher::SiteSwitcherOverlay,
            Overlay, OverlayOutcome,
        },
    },
};

use super::workspace::{
    apply_settings_command, open_upload_attachment, sync_open_settings_overlay,
};

/// Result of handling an action inside an overlay; `ReDispatch(act)` asks the top-level
/// dispatcher to process `act` without introducing a module cycle back into `action::mod`.
pub(super) enum OverlayStep {
    Done,
    ReDispatch(Action),
}

pub(super) fn try_dispatch(
    action: Action,
    app: &mut AppState,
    ui: &mut UiState,
) -> Result<bool, Action> {
    match action {
        Action::OpenCommandPalette => {
            ui.push_overlay(Overlay::CommandPalette(
                crate::ui::overlays::command_palette::CommandPalette::new(),
            ));
        }
        Action::OpenSiteSwitcher => {
            let entries = app.build_site_switcher_entries();
            ui.push_overlay(Overlay::SiteSwitcher(SiteSwitcherOverlay::new(entries)));
        }
        Action::OpenSettings => {
            ui.push_overlay(Overlay::Settings(SettingsOverlay::from_config(app, ui)));
        }
        Action::OpenThemePicker => {
            open_theme_picker(app, ui);
        }
        Action::OpenContextMenu => {
            let anchor = (ui.term_width / 3, ui.term_height / 3);
            open_context_menu_at(anchor, app, ui);
        }
        Action::OpenAttachments => {
            open_attachments(app, ui, None);
        }
        Action::OpenHelp => {
            ui.help_scroll = 0;
            ui.push_overlay(Overlay::Help);
        }
        Action::OpenCrossLinks => {
            let (label, targets) = app.collect_cross_links(ui.active_tab);
            let mut ov = CrossLinkOverlay::new(label, targets);
            ov.site_id = app.current_item_site(ui.active_tab);
            ui.push_overlay(Overlay::CrossLink(ov));
        }
        Action::OpenLinks => {
            ui.push_overlay(Overlay::Links(LinksOverlay::from_app(app, ui)));
        }
        Action::OpenFilePicker => open_file_picker(app, ui),
        Action::OpenImagePreview => open_image_preview(app, ui),
        Action::OpenHtmlPreview => open_html_preview(app, ui),
        Action::PasteClipboard => {
            let target = app.active_upload_ref(ui);
            if !try_paste_clipboard_image(target, app, ui) {
                ui.info("No image in clipboard to attach");
            }
        }
        other => return Err(other),
    }
    Ok(false)
}

fn open_theme_picker(app: &AppState, ui: &mut UiState) {
    let dirs = bitefoundry_theme::default_theme_dirs(&config::config_dir());
    let dir_refs: Vec<&std::path::Path> = dirs.iter().map(std::path::PathBuf::as_path).collect();
    let catalog = bitefoundry_theme::discover_themes(&dir_refs);
    let current_id = app
        .cli_theme_override
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(bitefoundry_theme::resolve_builtin_alias)
        .unwrap_or_else(|| app.config.active_theme_id());
    let picker = bitefoundry_theme::ThemePickerState::new(catalog, &current_id);
    ui.theme_picker_hover = None;
    ui.theme_picker_layout = bitefoundry_theme::ThemePickerLayout::default();
    ui.push_overlay(Overlay::ThemePicker(Box::new(picker)));
}

fn revert_theme_picker(
    picker: &bitefoundry_theme::ThemePickerState,
    app: &AppState,
    ui: &mut UiState,
) {
    if let Some(orig) = picker.original_entry() {
        if app.config.theme_name.is_none()
            && app.cli_theme_override.is_none()
            && orig.id == app.config.active_theme_id()
        {
            ui.theme = crate::ui::theme::Theme::detect(app.config.theme);
        } else {
            ui.theme = crate::ui::theme::Theme::from_tokens(&orig.tokens);
        }
    } else {
        ui.theme = crate::ui::theme::Theme::resolve_theme(
            app.config.theme,
            app.config.theme_name.as_deref(),
            app.cli_theme_override.as_deref(),
            &config::config_dir(),
        );
    }
    ui.wiki_render_cache.clear();
    ui.issue_render_cache.clear();
}

fn handle_theme_picker_action(action: Action, app: &mut AppState, ui: &mut UiState) -> OverlayStep {
    let preview_tokens = match ui.overlays.last_mut() {
        Some(Overlay::ThemePicker(picker)) => match action {
            Action::MoveUp | Action::CursorUp | Action::ScrollUp => {
                picker.move_up().map(|e| e.tokens.clone())
            }
            Action::MoveDown | Action::CursorDown | Action::ScrollDown => {
                picker.move_down().map(|e| e.tokens.clone())
            }
            Action::MouseScroll { delta, .. } if delta < 0 => {
                picker.move_up().map(|e| e.tokens.clone())
            }
            Action::MouseScroll { delta, .. } if delta > 0 => {
                picker.move_down().map(|e| e.tokens.clone())
            }
            Action::PageUp => picker.page_up(8).map(|e| e.tokens.clone()),
            Action::PageDown => picker.page_down(8).map(|e| e.tokens.clone()),
            Action::GoTop => picker
                .page_up(picker.entries.len().max(1))
                .map(|e| e.tokens.clone()),
            Action::GoBottom => picker
                .page_down(picker.entries.len().max(1))
                .map(|e| e.tokens.clone()),
            Action::Input('/') if !picker.filter_active => {
                picker.filter_active = true;
                None
            }
            Action::Input(ch) if picker.filter_active => {
                picker.push_filter_char(ch).map(|e| e.tokens.clone())
            }
            Action::Paste(ref s) => {
                let cleaned = overlays::sanitize_single_line(s);
                let mut last = None;
                for ch in cleaned.chars() {
                    last = picker.push_filter_char(ch).map(|e| e.tokens.clone());
                }
                last
            }
            Action::Backspace if picker.filter_active || !picker.query.is_empty() => {
                picker.pop_filter_char().map(|e| e.tokens.clone())
            }
            Action::Activate | Action::Submit => {
                let confirmed = picker
                    .confirm()
                    .map(|e| (e.id.clone(), e.label.clone(), e.tokens.clone()));
                ui.theme_picker_hover = None;
                ui.theme_picker_layout = bitefoundry_theme::ThemePickerLayout::default();
                ui.pop_overlay();
                if let Some((id, label, tokens)) = confirmed {
                    ui.theme = crate::ui::theme::Theme::from_tokens(&tokens);
                    ui.wiki_render_cache.clear();
                    ui.issue_render_cache.clear();
                    app.cli_theme_override = None;
                    app.config.theme_name = Some(id);
                    app.image_cache.clear();
                    if let Err(err) = app.save_config() {
                        ui.error(format!("Failed to save config.toml: {err}"));
                    } else {
                        ui.success(format!("Theme saved: {label}"));
                    }
                    sync_open_settings_overlay(app, ui);
                }
                return OverlayStep::Done;
            }
            Action::CloseOverlay => {
                if picker.filter_active || !picker.query.is_empty() {
                    picker.clear_filter().map(|e| e.tokens.clone())
                } else {
                    close_top_overlay_and_save_draft(app, ui);
                    return OverlayStep::Done;
                }
            }
            _ => None,
        },
        _ => return OverlayStep::Done,
    };

    if let Some(tokens) = preview_tokens {
        ui.theme = crate::ui::theme::Theme::from_tokens(&tokens);
        ui.wiki_render_cache.clear();
        ui.issue_render_cache.clear();
    }
    OverlayStep::Done
}

pub(super) fn handle_theme_picker_mouse_move(row: u16, col: u16, ui: &mut UiState) {
    let _ = ui.hover.set_coords(col, row);
    ui.theme_picker_hover = ui.theme_picker_layout.row_at(col, row);
}

pub(super) fn handle_theme_picker_mouse_click(
    row: u16,
    col: u16,
    is_double_click: bool,
    app: &mut AppState,
    ui: &mut UiState,
) -> OverlayStep {
    ui.drag_selection.clear();
    if !ui.theme_picker_layout.is_in_modal(col, row) {
        close_top_overlay_and_save_draft(app, ui);
        return OverlayStep::Done;
    }

    if ui.theme_picker_layout.is_in_filter(col, row) {
        if let Some(Overlay::ThemePicker(picker)) = ui.overlays.last_mut() {
            picker.filter_active = true;
        }
        return OverlayStep::Done;
    }

    if let Some(idx) = ui.theme_picker_layout.row_at(col, row) {
        let should_confirm = match ui.overlays.last() {
            Some(Overlay::ThemePicker(picker)) => picker.selected == idx || is_double_click,
            _ => false,
        };
        if should_confirm {
            if let Some(Overlay::ThemePicker(picker)) = ui.overlays.last_mut() {
                let _ = picker.select_filtered(idx);
            }
            return handle_theme_picker_action(Action::Activate, app, ui);
        }
        let preview_tokens = match ui.overlays.last_mut() {
            Some(Overlay::ThemePicker(picker)) => {
                picker.select_filtered(idx).map(|e| e.tokens.clone())
            }
            _ => None,
        };
        if let Some(tokens) = preview_tokens {
            ui.theme = crate::ui::theme::Theme::from_tokens(&tokens);
            ui.wiki_render_cache.clear();
            ui.issue_render_cache.clear();
        }
    }

    OverlayStep::Done
}

pub(super) fn dispatch_active_overlay(
    action: Action,
    app: &mut AppState,
    ui: &mut UiState,
) -> OverlayStep {
    if matches!(ui.overlays.last(), Some(Overlay::ThemePicker(_))) {
        return handle_theme_picker_action(action, app, ui);
    }
    let outcome = ui.overlays.last_mut().map(|o| o.handle(&action));

    // Intercept SiteSwitcherOverlay pending commands so active_site / enabled / discover / sync
    // are persisted and reflected across federated views.
    if let Some(Overlay::SiteSwitcher(ov)) = ui.overlays.last_mut() {
        if let Some(cmd) = ov.take_pending_command() {
            if matches!(outcome, Some(OverlayOutcome::Close)) {
                ui.pop_overlay();
            }
            app.apply_site_switcher_command(cmd, ui);
            return OverlayStep::Done;
        }
    }

    // Intercept SettingsOverlay pending commands so config.toml and live UiState stay in sync.
    if let Some(Overlay::Settings(ov)) = ui.overlays.last_mut() {
        if let Some(cmd) = ov.pending_command.take() {
            if cmd == SettingsCommand::OpenKeyboardShortcuts {
                ui.pop_overlay();
                ui.push_overlay(Overlay::Help);
            } else {
                apply_settings_command(cmd, app, ui);
            }
            return OverlayStep::Done;
        }
    }

    // Intercept LinksOverlay pending commands (open in browser / copy URL).
    if let Some(Overlay::Links(ov)) = ui.overlays.last_mut() {
        if let Some(cmd) = ov.take_pending_command() {
            if matches!(outcome, Some(OverlayOutcome::Close)) {
                ui.pop_overlay();
            }
            match cmd {
                LinkCommand::Open(url) => {
                    if let Err(err) = open::that(&url) {
                        ui.error(format!("Failed to open browser: {err}"));
                    }
                }
                LinkCommand::Copy(url) => match overlays::copy_to_clipboard(&url) {
                    Ok(()) => ui.success(format!("Copied URL: {url}")),
                    Err(err) => ui.error(err),
                },
            }
            return OverlayStep::Done;
        }
    }

    // Intercept AttachmentsOverlay pending commands before popping so selected index/URL is preserved.
    if let Some(Overlay::Attachments(ov)) = ui.overlays.last_mut() {
        if let Some(cmd) = ov.pending_command.take() {
            match cmd {
                AttachmentCommand::PreviewImage(idx) => {
                    let owner = ov.owner_label.clone();
                    let items = ov.items.clone();
                    ui.pop_overlay();
                    open_image_preview_with(app, ui, owner, &items, Some(idx));
                }
                AttachmentCommand::PreviewHtml(idx) => {
                    let owner = ov.owner_label.clone();
                    let att = ov.items.get(idx).cloned();
                    ui.pop_overlay();
                    if let Some(att) = att {
                        open_html_attachment_preview(app, ui, owner, att);
                    }
                }
                AttachmentCommand::Download(idx) => {
                    if let Some(att) = ov.items.get(idx).cloned() {
                        app.request_download_attachment(ui, att);
                    }
                }
                AttachmentCommand::Upload => {
                    ui.pop_overlay();
                    open_upload_attachment(app, ui);
                }
                AttachmentCommand::Refresh => {
                    app.request_attachments_refresh(ui);
                }
                AttachmentCommand::OpenUrl(url) => {
                    if let Err(err) = open::that(&url) {
                        ui.error(format!("Failed to open browser: {err}"));
                    }
                }
            }
            return OverlayStep::Done;
        }
    }

    // Drain HtmlPreviewOverlay side-effect commands (native browser serving, links, alerts/toasts).
    if let Some(Overlay::HtmlPreview(ov)) = ui.overlays.last_mut() {
        let cmds = ov.take_pending_commands();
        if !cmds.is_empty() {
            apply_html_preview_commands(cmds, app, ui);
        }
    }

    if let Some(out) = outcome {
        match out {
            OverlayOutcome::Handled => return OverlayStep::Done,
            OverlayOutcome::Close => {
                close_top_overlay_and_save_draft(app, ui);
                return OverlayStep::Done;
            }
            OverlayOutcome::Dispatch(sub) => {
                return handle_overlay_dispatch(sub, app, ui);
            }
            OverlayOutcome::CloseAndDispatch(sub) => {
                close_top_overlay_and_save_draft(app, ui);
                return OverlayStep::ReDispatch(sub);
            }
        }
    }
    OverlayStep::Done
}

pub(super) fn close_top_overlay_and_save_draft(app: &mut AppState, ui: &mut UiState) {
    let Some(top) = ui.overlays.pop() else {
        return;
    };
    match top {
        Overlay::Comment(ov) => {
            let key = app.scoped_draft_key(ov.site_id.as_deref(), ov.draft_key());
            if ov.has_unsent_content() {
                app.drafts.set(key, ov.draft_text());
                let _ = app.save_drafts();
                ui.info("Saved comment draft");
            } else if app.drafts.remove(&key).is_some() {
                let _ = app.save_drafts();
            }
        }
        Overlay::IssueForm(ov) => {
            let key = app.scoped_draft_key(ov.site_id.as_deref(), ov.draft_key());
            if ov.has_unsent_content() {
                app.drafts.set(key, ov.to_draft_json());
                let _ = app.save_drafts();
                ui.info("Saved issue draft");
            } else if app.drafts.remove(&key).is_some() {
                let _ = app.save_drafts();
            }
        }
        Overlay::PageForm(ov) => {
            let key = app.scoped_draft_key(ov.site_id.as_deref(), ov.draft_key());
            if ov.has_unsent_content() {
                app.drafts.set(key, ov.to_draft_json());
                let _ = app.save_drafts();
                ui.info("Saved page draft");
            } else if app.drafts.remove(&key).is_some() {
                let _ = app.save_drafts();
            }
        }
        Overlay::ThemePicker(picker) => {
            ui.theme_picker_hover = None;
            ui.theme_picker_layout = bitefoundry_theme::ThemePickerLayout::default();
            revert_theme_picker(&picker, app, ui);
        }
        _ => {}
    }
}

fn handle_overlay_dispatch(action: Action, app: &mut AppState, ui: &mut UiState) -> OverlayStep {
    match action {
        Action::ExternalEditor => {
            if let Some(top) = ui.overlays.last() {
                match top {
                    Overlay::IssueForm(f) => ui.editor_request = Some(f.editor_target()),
                    Overlay::PageForm(f) => ui.editor_request = Some(f.editor_target()),
                    Overlay::Comment(c) => ui.editor_request = Some(c.editor_target()),
                    _ => {}
                }
            }
        }
        Action::RemoteSearch => {
            if let Some(Overlay::Assignee(ov)) = ui.overlays.last() {
                app.request_assignable_users(
                    ov.site_id.as_deref(),
                    &ov.project_or_issue_key,
                    &ov.query.text,
                );
            }
        }
        Action::LoadPreviewImage => {
            app.request_load_preview_image(ui);
        }
        Action::DownloadPreviewImage => {
            if let Some(Overlay::ImagePreview(ov)) = ui.overlays.last() {
                if let Some(att) = ov.current().cloned() {
                    app.request_download_attachment(ui, att);
                }
            }
        }
        Action::OpenInBrowser => {
            if let Some(Overlay::ImagePreview(ov)) = ui.overlays.last() {
                if let Some(att) = ov.current() {
                    if !att.content_url.is_empty() {
                        if let Err(err) = open::that(&att.content_url) {
                            ui.error(format!("Failed to open browser: {err}"));
                        }
                    }
                }
            }
        }
        Action::Submit => {
            let Some(top) = ui.overlays.pop() else {
                return OverlayStep::Done;
            };
            match top {
                Overlay::Transition(ov) => {
                    if let Some(tr) = ov.selected_transition().cloned() {
                        app.request_transition_issue_for_site(
                            ui,
                            ov.site_id.as_deref(),
                            &ov.issue_key,
                            tr,
                        );
                    }
                }
                Overlay::Assignee(ov) => {
                    if let Some(choice) = ov.selected_assignee() {
                        app.request_assign_user(
                            ui,
                            ov.site_id.as_deref(),
                            &ov.issue_key,
                            choice.cloned(),
                        );
                    }
                }
                Overlay::IssueForm(ov) => {
                    let draft_key = app.scoped_draft_key(ov.site_id.as_deref(), ov.draft_key());
                    if ov.has_unsent_content() {
                        app.drafts.set(draft_key.clone(), ov.to_draft_json());
                        let _ = app.save_drafts();
                    }
                    app.request_submit_issue_form(ui, &ov, Some(draft_key));
                }
                Overlay::PageForm(ov) => {
                    let draft_key = app.scoped_draft_key(ov.site_id.as_deref(), ov.draft_key());
                    if ov.has_unsent_content() {
                        app.drafts.set(draft_key.clone(), ov.to_draft_json());
                        let _ = app.save_drafts();
                    }
                    app.request_submit_page_form(ui, &ov, Some(draft_key));
                }
                Overlay::Comment(ov) => {
                    let draft_key = app.scoped_draft_key(ov.site_id.as_deref(), ov.draft_key());
                    if ov.has_unsent_content() {
                        app.drafts.set(draft_key.clone(), ov.draft_text());
                        let _ = app.save_drafts();
                    }
                    app.request_submit_comment(ui, &ov, Some(draft_key));
                }
                Overlay::CrossLink(ov) => {
                    if let Some(target) = ov.selected_target().cloned() {
                        app.jump_to_cross_ref_for_site(ui, ov.site_id.as_deref(), target);
                    }
                }
                Overlay::PathInput(ov) => {
                    app.request_upload_attachment(ui, &ov);
                }
                Overlay::FilePicker(ov) => {
                    if let Some(path) = ov.selected_file {
                        let fname = path
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("file")
                            .to_string();
                        app.request_upload_file(ui, ov.site_id.as_deref(), ov.target, path);
                        ui.info(format!("Uploading {fname}…"));
                    }
                }
                Overlay::ContextMenu(ov) => {
                    if let Some(cmd) = ov.selected_command().cloned() {
                        match cmd {
                            ContextMenuAction::Action(act) => return OverlayStep::ReDispatch(act),
                            ContextMenuAction::OpenAttachments => {
                                open_attachments(app, ui, None);
                            }
                            ContextMenuAction::OpenSettings => {
                                ui.push_overlay(Overlay::Settings(SettingsOverlay::from_config(
                                    app, ui,
                                )));
                            }
                            ContextMenuAction::CopyText { label, value } => {
                                if value.trim().is_empty() {
                                    ui.info(format!("{label} is empty"));
                                } else {
                                    match overlays::copy_to_clipboard(&value) {
                                        Ok(()) => ui.success(format!("Copied {label}: {value}")),
                                        Err(err) => ui.error(err),
                                    }
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        other => return OverlayStep::ReDispatch(other),
    }
    OverlayStep::Done
}

pub(super) fn handle_overlay_item_click(
    idx: usize,
    app: &mut AppState,
    ui: &mut UiState,
) -> OverlayStep {
    if let Some(top) = ui.overlays.last_mut() {
        top.select(idx);
    }
    dispatch_active_overlay(Action::Activate, app, ui)
}

pub(super) fn open_context_menu_at(anchor: (u16, u16), app: &AppState, ui: &mut UiState) {
    let menu = app.build_context_menu(anchor, ui);
    ui.push_overlay(Overlay::ContextMenu(menu));
}

pub(super) fn open_attachments(app: &mut AppState, ui: &mut UiState, preferred_idx: Option<usize>) {
    let mut ov = app.build_attachments_overlay(ui);
    if let Some(idx) = preferred_idx {
        ov.select(idx);
    }
    ui.push_overlay(Overlay::Attachments(ov));
    app.request_attachments_refresh(ui);
}

fn open_file_picker(app: &AppState, ui: &mut UiState) {
    if let Some((site, target)) = app.active_upload_ref(ui) {
        let mut overlay = FilePickerOverlay::new(target);
        overlay.site_id = site;
        ui.push_overlay(Overlay::FilePicker(overlay));
    } else {
        ui.info("Select an issue or page to attach a file first");
    }
}

pub(super) fn try_paste_clipboard_image(
    target: Option<(Option<String>, UploadTarget)>,
    app: &AppState,
    ui: &mut UiState,
) -> bool {
    let Some(res) = overlays::read_clipboard_image_to_temp() else {
        return false;
    };
    match res {
        Ok(path) => {
            let fname = path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("pasted.png")
                .to_string();
            if let Some((site, upload_target)) = target {
                let target_label = match &upload_target {
                    UploadTarget::Issue(k) => format!("Issue {k}"),
                    UploadTarget::Page(id) => format!("Page #{id}"),
                };
                app.request_upload_file(ui, site.as_deref(), upload_target, path);
                ui.info(format!(
                    "Pasted clipboard image ({fname}) — uploading to {target_label}…"
                ));
            } else {
                ui.info(format!(
                    "Saved clipboard image to {} (select an issue or page to attach)",
                    path.display()
                ));
            }
            true
        }
        Err(err) => {
            ui.error(format!("Clipboard image paste failed: {err}"));
            true
        }
    }
}

fn open_image_preview(app: &AppState, ui: &mut UiState) {
    let (label, atts) = app.current_attachments(ui);
    open_image_preview_with(app, ui, label, &atts, None);
}

fn open_image_preview_with(
    app: &AppState,
    ui: &mut UiState,
    label: String,
    atts: &[crate::models::AttachmentItem],
    preferred_idx: Option<usize>,
) {
    if let Some(idx) = preferred_idx {
        if let Some(att) = atts.get(idx) {
            if html_preview::is_previewable_markup_attachment(&att.mime_type, &att.filename) {
                open_html_attachment_preview(app, ui, label, att.clone());
                return;
            }
        }
    }
    if let Some(mut ov) = ImagePreviewOverlay::from_attachments(label.clone(), atts, preferred_idx)
    {
        ov.site_id = app.current_attachments_site(ui);
        ov.apply_graphics_caps(ui.graphics_caps);
        if app.config.image_protocol != ConfigImageProtocol::Auto {
            ov.protocol = ui.graphics_caps.protocol;
            ov.protocol_overridden = true;
        }
        ui.push_overlay(Overlay::ImagePreview(ov));
        app.request_load_preview_image(ui);
    } else if let Some(markup_att) = atts
        .iter()
        .find(|att| html_preview::is_previewable_markup_attachment(&att.mime_type, &att.filename))
        .cloned()
    {
        open_html_attachment_preview(app, ui, label, markup_att);
    } else {
        ui.info("No image attachments to preview");
    }
}

fn open_html_preview(app: &AppState, ui: &mut UiState) {
    let prefer_confluence = ui.active_tab == WorkspaceTab::Confluence
        || (ui.active_tab == WorkspaceTab::MyWork && ui.my_work_ui.active_column == 1);

    if prefer_confluence {
        if let Some(page) = &app.active_page {
            let html = html_preview::page_detail_to_html(page);
            let mut ov = HtmlPreviewOverlay::new(page.summary.title.clone(), html);
            ov.source_url = page.summary.web_url.clone();
            let cmds = ov.take_pending_commands();
            ui.push_overlay(Overlay::HtmlPreview(Box::new(ov)));
            apply_html_preview_commands(cmds, app, ui);
            return;
        }
    }

    if let Some(issue) = &app.active_issue {
        let html = html_preview::issue_detail_to_html(issue);
        let title = format!("{} — {}", issue.summary.key, issue.summary.summary);
        let mut ov = HtmlPreviewOverlay::new(title, html);
        ov.source_url = issue.summary.web_url.clone();
        let cmds = ov.take_pending_commands();
        ui.push_overlay(Overlay::HtmlPreview(Box::new(ov)));
        apply_html_preview_commands(cmds, app, ui);
        return;
    }

    if let Some(page) = &app.active_page {
        let html = html_preview::page_detail_to_html(page);
        let mut ov = HtmlPreviewOverlay::new(page.summary.title.clone(), html);
        ov.source_url = page.summary.web_url.clone();
        let cmds = ov.take_pending_commands();
        ui.push_overlay(Overlay::HtmlPreview(Box::new(ov)));
        apply_html_preview_commands(cmds, app, ui);
        return;
    }

    ui.info("Select a Confluence page or Jira issue to preview as HTML");
}

fn open_html_attachment_preview(
    app: &AppState,
    ui: &mut UiState,
    owner: String,
    att: crate::models::AttachmentItem,
) {
    let title = if owner.trim().is_empty() {
        att.filename.clone()
    } else {
        format!("{owner} — {}", att.filename)
    };
    let ov = HtmlPreviewOverlay::loading(title.clone(), att.content_url.clone());
    ui.push_overlay(Overlay::HtmlPreview(Box::new(ov)));
    let site = app.current_attachments_site(ui);
    app.request_load_html_attachment(ui, site.as_deref(), title, att);
}

pub(super) fn apply_html_preview_commands(
    commands: Vec<HtmlPreviewCommand>,
    app: &AppState,
    ui: &mut UiState,
) {
    for cmd in commands {
        match cmd {
            HtmlPreviewCommand::ServeInBrowser { title, html } => {
                app.request_serve_html_in_browser(ui, title, html);
            }
            HtmlPreviewCommand::OpenUrl(url) => {
                if cfg!(test) {
                    ui.info(format!("Open URL: {url}"));
                } else if let Err(err) = open::that(&url) {
                    ui.error(format!("Failed to open browser: {err}"));
                }
            }
            HtmlPreviewCommand::Toast(msg) => {
                ui.info(msg);
            }
        }
    }
}
