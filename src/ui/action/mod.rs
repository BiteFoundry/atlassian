//! Action dispatcher for keyboard, mouse, overlays, and workspace tabs.

mod mouse;
mod navigation;
mod overlays;
pub mod registry;
#[cfg(test)]
mod tests;
mod workspace;

use ratatui::layout::Rect;

use crate::ui::{
    app::{AppState, UiState},
    hitmap::{ButtonId, HitTarget},
    keymap::Action,
    overlays::{
        self as ui_overlays, comment::CommentTarget, path_input::UploadTarget,
        settings::SettingsCommand, Overlay, OverlayOutcome,
    },
};

pub use self::registry::{AtlassianActionId, AtlassianActionScope, ATLASSIAN_ACTIONS};
pub use self::workspace::apply_settings_command;
pub use crate::ui::keymap::Action as UiAction;

pub(crate) fn finish_quit(
    app: &mut AppState,
    ui: &mut UiState,
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<crate::ui::app::UiMsg>,
    quit: bool,
) -> bool {
    let n = app.pending_writes();
    if !quit
        && !ui
            .quit_after_writes
            .is_some_and(|end| n == 0 || std::time::Instant::now() >= end)
    {
        return false;
    }
    while let Ok(msg) = rx.try_recv() {
        app.handle_ui_msg(ui, msg);
    }
    while ui.has_overlay() {
        close_top_overlay_and_save_draft(app, ui);
    }
    if n > 0 {
        eprintln!("Quitting with {n} unfinished change(s). Check remote status before retrying.");
    }
    true
}

use self::{
    mouse::{
        arm_drag_selection, copy_drag_selection, handle_mouse_click, handle_mouse_drag,
        handle_mouse_move, handle_mouse_right_click, handle_mouse_scroll, handle_mouse_up,
        handle_scrollbar_down, record_click, MouseStep,
    },
    navigation::handle_inline_text_action,
    overlays::{
        apply_html_preview_commands, close_top_overlay_and_save_draft, dispatch_active_overlay,
        handle_overlay_item_click, handle_theme_picker_mouse_click, handle_theme_picker_mouse_move,
        try_paste_clipboard_image, OverlayStep,
    },
};

fn open_url(url: &str, ui: &mut UiState) {
    if !bitefoundry_runtime::is_openable_url(url) {
        ui.error("Cannot open this URL in the browser");
    } else if cfg!(test) {
        ui.info(format!("Open URL: {url}"));
    } else if let Err(err) = open::that(url.trim()) {
        ui.error(format!("Failed to open browser: {err}"));
    }
}

/// Dispatches an `Action`; returns `true` when the application should exit.
pub fn dispatch(mut action: Action, app: &mut AppState, ui: &mut UiState) -> bool {
    loop {
        if action == Action::ToggleMouseCapture {
            let enabled = ui.hover.toggle_capture();
            if !enabled {
                ui.drag_selection.clear();
                ui.divider_drag.cancel();
                ui.scrollbar_drag.cancel();
                ui.item_drag.cancel();
                ui.theme_picker_hover = None;
            }
            ui.pending_mouse_capture = Some(enabled);
            if enabled {
                ui.info("Mouse capture ON (Alt+M to toggle)");
            } else {
                ui.info(
                    "Mouse capture OFF — native terminal selection active (Alt+M to re-enable)",
                );
            }
            return false;
        }

        match action {
            Action::CancelDrag => {
                ui.item_drag.cancel();
                return false;
            }
            Action::CopySelection => {
                copy_drag_selection(ui);
                return false;
            }
            Action::ClearSelection => {
                ui.drag_selection.clear();
                return false;
            }
            Action::MouseDrag { row, col } => {
                handle_mouse_drag(row, col, app, ui);
                return false;
            }
            Action::MouseUp { row, col } => {
                handle_mouse_up(row, col, app, ui);
                return false;
            }
            Action::MouseMove { row, col } => {
                if matches!(ui.overlays.last(), Some(Overlay::ThemePicker(_))) {
                    handle_theme_picker_mouse_move(row, col, ui);
                } else {
                    handle_mouse_move(row, col, ui);
                }
                return false;
            }
            _ => {}
        }

        match action {
            Action::Quit => {
                if ui.has_overlay() {
                    close_top_overlay_and_save_draft(app, ui);
                    return false;
                }
                let n = app.pending_writes();
                if n > 0 && ui.quit_after_writes.is_none() {
                    ui.quit_after_writes =
                        Some(std::time::Instant::now() + std::time::Duration::from_secs(5));
                    ui.info(format!("Saving {n} change(s)… press q again to force quit"));
                    return false;
                }
                return true;
            }
            Action::OpenCommandPalette
                if matches!(ui.overlays.last(), Some(Overlay::CommandPalette(_))) =>
            {
                return false
            }
            Action::SwitchTab(_) | Action::OpenCommandPalette => {
                while ui.has_overlay() {
                    close_top_overlay_and_save_draft(app, ui);
                }
            }
            Action::OpenSettings if ui.has_overlay() => {
                if !matches!(ui.overlays.last(), Some(Overlay::Settings(_))) {
                    ui.push_overlay(Overlay::Settings(
                        ui_overlays::settings::SettingsOverlay::from_config(app, ui),
                    ));
                }
                return false;
            }
            _ => {}
        }

        // Handle active overlay first (except mouse clicks outside/on items).
        if !ui.overlays.is_empty() {
            match dispatch_when_overlay_active(action, app, ui) {
                OverlayStep::Done => return false,
                OverlayStep::ReDispatch(next) => {
                    action = next;
                    continue;
                }
            }
        }

        // Mouse click dispatch outside overlays.
        match action {
            Action::MouseClick { row, col } => match handle_mouse_click(row, col, false, app, ui) {
                MouseStep::Done => return false,
                MouseStep::Quit => return true,
                MouseStep::ReDispatch(next) => {
                    action = next;
                    continue;
                }
            },
            Action::MouseAltClick { row, col } => {
                match handle_mouse_click(row, col, true, app, ui) {
                    MouseStep::Done => return false,
                    MouseStep::Quit => return true,
                    MouseStep::ReDispatch(next) => {
                        action = next;
                        continue;
                    }
                }
            }
            Action::MouseRightClick { row, col } => {
                return handle_mouse_right_click(row, col, app, ui);
            }
            _ => {}
        }

        // Inline text bar input (JQL / Local Filter / Unified Search).
        if ui.accepts_text_input()
            && matches!(
                action,
                Action::Input(_)
                    | Action::Paste(_)
                    | Action::PasteClipboard
                    | Action::CloseOverlay
                    | Action::Submit
                    | Action::Backspace
                    | Action::Delete
                    | Action::CursorLeft
                    | Action::CursorRight
                    | Action::CursorUp
                    | Action::CursorDown
                    | Action::CursorHome
                    | Action::CursorEnd
                    | Action::RemoteSearch
            )
        {
            return handle_inline_text_action(action, app, ui);
        }

        if let Action::MouseScroll { delta, row, col } = action {
            handle_mouse_scroll(delta, row, col, app, ui);
            return false;
        }

        let action = match navigation::try_dispatch(action, app, ui) {
            Ok(quit) => return quit,
            Err(action) => action,
        };
        let action = match overlays::try_dispatch(action, app, ui) {
            Ok(quit) => return quit,
            Err(action) => action,
        };
        if let Ok(quit) = workspace::try_dispatch(action, app, ui) {
            return quit;
        }
        return false;
    }
}

fn dispatch_when_overlay_active(
    action: Action,
    app: &mut AppState,
    ui: &mut UiState,
) -> OverlayStep {
    match action {
        Action::MouseClick { row, col } | Action::MouseAltClick { row, col } => {
            if matches!(ui.overlays.last(), Some(Overlay::ThemePicker(_))) {
                let is_double_click = record_click(ui, row, col).is_double();
                return handle_theme_picker_mouse_click(row, col, is_double_click, app, ui);
            }
            let hit = ui.hitmap.hit(row, col);
            if let Some(HitTarget::Scrollbar { id, geom }) = hit {
                handle_scrollbar_down(id, geom, row, ui);
                return OverlayStep::Done;
            }
            let is_double_click = record_click(ui, row, col).is_double();
            match hit {
                Some(HitTarget::OverlayItem(idx)) => {
                    ui.drag_selection.clear();
                    if let Some(Overlay::FilePicker(fp)) = ui.overlays.last_mut() {
                        let was_selected = fp.selected == idx;
                        fp.select(idx);
                        if fp.is_selected_directory() || is_double_click || was_selected {
                            return dispatch_active_overlay(Action::Activate, app, ui);
                        }
                        return OverlayStep::Done;
                    }
                    return handle_overlay_item_click(idx, app, ui);
                }
                Some(HitTarget::OverlayItemToggle(idx)) => {
                    ui.drag_selection.clear();
                    let outcome = ui.overlays.last_mut().map(|o| o.click_toggle(idx));
                    if let Some(Overlay::SiteSwitcher(ov)) = ui.overlays.last_mut() {
                        if let Some(cmd) = ov.take_pending_command() {
                            if matches!(outcome, Some(OverlayOutcome::Close)) {
                                ui.pop_overlay();
                            }
                            app.apply_site_switcher_command(cmd, ui);
                            return OverlayStep::Done;
                        }
                    }
                    return OverlayStep::Done;
                }
                Some(HitTarget::OverlayField(idx)) => {
                    ui.drag_selection.clear();
                    if let Some(top) = ui.overlays.last_mut() {
                        top.click_field(idx);
                    }
                    return OverlayStep::Done;
                }
                Some(HitTarget::OverlayClose) => {
                    ui.drag_selection.clear();
                    if let Some(top) = ui.overlays.last_mut() {
                        top.force_close_if_editing();
                    }
                    close_top_overlay_and_save_draft(app, ui);
                    return OverlayStep::Done;
                }
                Some(HitTarget::Button(btn)) => {
                    ui.drag_selection.clear();
                    if btn == ButtonId::OverlayCancel {
                        close_top_overlay_and_save_draft(app, ui);
                        return OverlayStep::Done;
                    }
                    if btn == ButtonId::OverlayImageProtocol {
                        apply_settings_command(SettingsCommand::CycleImageProtocol, app, ui);
                        return OverlayStep::Done;
                    }
                    return dispatch_active_overlay(
                        crate::ui::event::button_to_action(btn),
                        app,
                        ui,
                    );
                }
                Some(HitTarget::OverlayBody | HitTarget::OverlayScrollArea) => {
                    arm_drag_selection(row, col, ui);
                    let cmds = if let Some(Overlay::HtmlPreview(ov)) = ui.overlays.last_mut() {
                        ov.handle_mouse_click(row, col);
                        ov.take_pending_commands()
                    } else {
                        Vec::new()
                    };
                    apply_html_preview_commands(cmds, app, ui);
                    return OverlayStep::Done;
                }
                _ => {}
            }
            // Backdrop click outside any modal closes it (saving drafts if applicable).
            ui.drag_selection.clear();
            close_top_overlay_and_save_draft(app, ui);
            OverlayStep::Done
        }
        Action::MouseRightClick { row, col } => {
            if matches!(ui.overlays.last(), Some(Overlay::ContextMenu(_))) {
                ui.pop_overlay();
                let _ = handle_mouse_right_click(row, col, app, ui);
            }
            OverlayStep::Done
        }
        Action::MouseScroll { .. }
        | Action::ScrollUp
        | Action::ScrollDown
        | Action::PageUp
        | Action::PageDown
        | Action::GoTop
        | Action::GoBottom
        | Action::MoveUp
        | Action::MoveDown
            if matches!(ui.overlays.last(), Some(Overlay::Help)) =>
        {
            let max =
                ui_overlays::help_max_scroll_for(Rect::new(0, 0, ui.term_width, ui.term_height));
            ui.help_max_scroll = max;
            let delta = match action {
                Action::MouseScroll { delta, .. } => delta,
                Action::ScrollUp | Action::PageUp => -4,
                Action::ScrollDown | Action::PageDown => 4,
                Action::GoTop => -i32::from(u16::MAX),
                Action::GoBottom => i32::from(max),
                Action::MoveUp => -1,
                _ => 1,
            };
            ui.help_scroll =
                (i32::from(ui.help_scroll).saturating_add(delta)).clamp(0, i32::from(max)) as u16;
            OverlayStep::Done
        }
        Action::PasteClipboard => {
            let image_target = match ui.overlays.last() {
                Some(Overlay::Comment(ov)) => Some((
                    ov.site_id.clone(),
                    match &ov.target {
                        CommentTarget::Issue(key) => UploadTarget::Issue(key.clone()),
                        CommentTarget::Page { page_id, .. } => UploadTarget::Page(page_id.clone()),
                    },
                )),
                Some(Overlay::IssueForm(ov)) => ov
                    .edit_key
                    .clone()
                    .map(|key| (ov.site_id.clone(), UploadTarget::Issue(key)))
                    .or_else(|| app.active_upload_ref(ui)),
                Some(Overlay::PageForm(ov)) => ov
                    .edit_page_id
                    .clone()
                    .map(|id| (ov.site_id.clone(), UploadTarget::Page(id)))
                    .or_else(|| app.active_upload_ref(ui)),
                _ => None,
            };
            if matches!(
                ui.overlays.last(),
                Some(Overlay::Comment(_) | Overlay::IssueForm(_) | Overlay::PageForm(_))
            ) && try_paste_clipboard_image(image_target, app, ui)
            {
                return OverlayStep::Done;
            }
            if let Some(top) = ui.overlays.last_mut() {
                if top.paste_from_clipboard() {
                    match top {
                        Overlay::Assignee(ov) => {
                            let site = ov.site_id.clone();
                            let key = ov.project_or_issue_key.clone();
                            let query = ov.query.text.clone();
                            app.request_assignable_users(site.as_deref(), &key, &query);
                        }
                        Overlay::ThemePicker(picker) => {
                            if let Some(entry) = picker.selected_entry() {
                                ui.theme = crate::ui::theme::Theme::from_tokens(&entry.tokens);
                                ui.wiki_render_cache.clear();
                                ui.issue_render_cache.clear();
                            }
                        }
                        _ => {}
                    }
                }
            }
            OverlayStep::Done
        }
        other => dispatch_active_overlay(other, app, ui),
    }
}
