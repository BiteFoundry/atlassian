//! Theme Picker modal lifecycle, live preview, confirmation, revert, and mouse interaction
//! backed by [`bitefoundry_theme::ThemePickerState::handle_key`] and `handle_paste`.

use bitefoundry_theme::{ThemePickerLayout, ThemePickerOutcome, ThemePickerState};

use crate::{
    config,
    ui::{
        app::{AppState, UiState},
        keymap::Action,
        overlays::{self, Overlay},
    },
};

use super::super::workspace::sync_open_settings_overlay;
use super::{close_top_overlay_and_save_draft, OverlayStep};

pub(super) fn open_theme_picker(app: &AppState, ui: &mut UiState) {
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
    let picker = ThemePickerState::new(catalog, &current_id);
    ui.theme_picker_hover = None;
    ui.theme_picker_layout = ThemePickerLayout::default();
    ui.push_overlay(Overlay::ThemePicker(Box::new(picker)));
}

pub(super) fn revert_theme_picker(picker: &ThemePickerState, app: &AppState, ui: &mut UiState) {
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

pub(super) fn handle_theme_picker_action(
    action: Action,
    app: &mut AppState,
    ui: &mut UiState,
) -> OverlayStep {
    let outcome = match ui.overlays.last_mut() {
        Some(Overlay::ThemePicker(picker)) => overlays::handle_theme_picker_action(picker, &action),
        _ => return OverlayStep::Done,
    };

    match outcome {
        ThemePickerOutcome::PreviewChanged(ref id) => {
            let tokens = match ui.overlays.last() {
                Some(Overlay::ThemePicker(picker)) => {
                    picker.entry_by_id(id).map(|e| e.tokens.clone())
                }
                _ => None,
            };
            if let Some(tokens) = tokens {
                ui.theme = crate::ui::theme::Theme::from_tokens(&tokens);
                ui.wiki_render_cache.clear();
                ui.issue_render_cache.clear();
            }
        }
        ThemePickerOutcome::Confirmed(id) => {
            let confirmed = match ui.overlays.last() {
                Some(Overlay::ThemePicker(picker)) => picker
                    .entry_by_id(&id)
                    .map(|e| (e.id.clone(), e.label.clone(), e.tokens.clone())),
                _ => None,
            };
            ui.theme_picker_hover = None;
            ui.theme_picker_layout = ThemePickerLayout::default();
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
        }
        ThemePickerOutcome::Cancelled { .. } => {
            close_top_overlay_and_save_draft(app, ui);
        }
        ThemePickerOutcome::FilterChanged | ThemePickerOutcome::None => {}
    }
    OverlayStep::Done
}

pub(in crate::ui::action) fn handle_theme_picker_mouse_move(row: u16, col: u16, ui: &mut UiState) {
    let _ = ui.hover.set_coords(col, row);
    ui.theme_picker_hover = ui.theme_picker_layout.row_at(col, row);
}

pub(in crate::ui::action) fn handle_theme_picker_mouse_click(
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
