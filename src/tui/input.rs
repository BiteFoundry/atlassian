//! Terminal input dispatch, layout-change snapshot, hover reactivity,
//! OSC 52 / mouse-capture I/O flushing, and Windows ConPTY paste-burst coalescing.

use std::io::{self, Write};

use bitefoundry_tui_chrome::{
    event_invalidates_hitmap, PasteBurstDetector, TermEventBacklog, TerminalGuard, BATCH_EVENT_CAP,
};
use ratatui::{crossterm::event::Event as CrosstermEvent, layout::Position};
use tokio::sync::mpsc;

use crate::ui::{
    self, action,
    app::{AppState, ExternalEditorTarget, UiState},
    event,
    keymap::Action,
    overlays::Overlay,
};

use super::pixel::PixelPreviewRuntime;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct LayoutSnapshot {
    pub(super) active_tab: ui::app::WorkspaceTab,
    pub(super) overlays_len: usize,
    pub(super) top_overlay: Option<ui::overlays::OverlayKind>,
    pub(super) show_nav_rail: bool,
    pub(super) zoomed_pane: Option<ui::app::PaneFocus>,
    pub(super) leader: Option<char>,
    pub(super) board_drawer_open: bool,
    pub(super) confluence_toc_open: bool,
    pub(super) issue_local_filter_active: bool,
    pub(super) confluence_space_filter_active: bool,
    pub(super) nav_width_override: Option<u16>,
    pub(super) drawer_width_override: Option<u16>,
    pub(super) term_size: (u16, u16),
}

impl LayoutSnapshot {
    pub(super) fn capture(ui: &UiState) -> Self {
        Self {
            active_tab: ui.active_tab,
            overlays_len: ui.overlays.len(),
            top_overlay: ui.overlays.last().map(Overlay::kind),
            show_nav_rail: ui.show_nav_rail,
            zoomed_pane: ui.zoomed_pane,
            leader: ui.leader.map(|l| l.leader),
            board_drawer_open: ui.board_ui.drawer_open,
            confluence_toc_open: ui.confluence_ui.toc_open,
            issue_local_filter_active: ui.issue_ui.local_filter_active,
            confluence_space_filter_active: ui.confluence_ui.space_filter_active,
            nav_width_override: ui.nav_width_override,
            drawer_width_override: ui.drawer_width_override,
            term_size: (ui.term_width, ui.term_height),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TermEventOutcome {
    Continue,
    RedrawNow,
    Resized,
    Quit,
}

/// What a pointer position changes on screen: the hovered pane divider (highlighted) and
/// whether it is inside a scrollable detail body (which reveals that body's scrollbar).
fn hover_reactive_state(
    pos: Option<Position>,
    ui: &UiState,
) -> (Option<ui::hitmap::DividerId>, bool) {
    let Some(p) = pos else {
        return (None, false);
    };
    let divider = match ui.hitmap.hit(p.y, p.x) {
        Some(ui::hitmap::HitTarget::PaneDivider(id)) => Some(id),
        _ => None,
    };
    let detail_scrollable = match ui.active_tab {
        ui::app::WorkspaceTab::Issues => ui.issue_ui.detail_max_scroll > 0,
        ui::app::WorkspaceTab::Board => {
            ui.board_ui.drawer_open && ui.board_ui.detail_max_scroll > 0
        }
        ui::app::WorkspaceTab::Confluence => ui.confluence_ui.reader_max_scroll > 0,
        _ => false,
    };
    (
        divider,
        detail_scrollable && ui.detail_body_rect.contains(p),
    )
}

pub(super) fn flush_pending_terminal_io(guard: &TerminalGuard, ui: &mut UiState) {
    if let Some(enabled) = ui.pending_mouse_capture.take() {
        let _ = guard.set_mouse_capture(enabled);
    }
    if let Some(seq) = ui.pending_osc52.take() {
        let mut stdout = io::stdout();
        let _ = stdout.write_all(seq.as_bytes());
        let _ = stdout.flush();
    }
}

pub(super) fn handle_terminal_event(
    ev: CrosstermEvent,
    app: &mut AppState,
    ui: &mut UiState,
    pixel_rt: &mut PixelPreviewRuntime,
    dirty: &mut bool,
) -> TermEventOutcome {
    let before = LayoutSnapshot::capture(ui);
    let mut force_redraw = event_invalidates_hitmap(&ev);

    match ev {
        CrosstermEvent::Key(key) => {
            if let Some(act) = event::resolve_key_with_leader(key, ui) {
                *dirty = true;
                if action::dispatch(act, app, ui) {
                    return TermEventOutcome::Quit;
                }
                pixel_rt.sync_overlay_state(app, ui);
            }
        }
        CrosstermEvent::Mouse(mouse) => {
            if let Some(act) = event::mouse_to_action(mouse, &ui.hitmap) {
                match act {
                    Action::MouseMove { row, col } => {
                        let next_pos = Position::new(col, row);
                        if ui.hover.pos == Some(next_pos) {
                            return TermEventOutcome::Continue;
                        }
                        let prev_pos = ui.hover.pos;
                        let prev_picker_hover = ui.theme_picker_hover;
                        let _ = action::dispatch(act, app, ui);
                        if matches!(ui.overlays.last(), Some(Overlay::ThemePicker(_))) {
                            if ui.theme_picker_hover != prev_picker_hover {
                                *dirty = true;
                            }
                        } else if !ui.has_overlay()
                            && hover_reactive_state(prev_pos, ui)
                                != hover_reactive_state(ui.hover.pos, ui)
                        {
                            *dirty = true;
                        }
                        return TermEventOutcome::Continue;
                    }
                    Action::MouseDrag { .. } => {
                        let _ = action::dispatch(act, app, ui);
                        if ui.divider_drag.is_dragging()
                            || ui.scrollbar_drag.is_dragging()
                            || ui.item_drag.is_engaged()
                            || ui.drag_selection.is_active()
                        {
                            *dirty = true;
                        }
                        return TermEventOutcome::Continue;
                    }
                    Action::MouseUp { .. } => {
                        let had_drag = ui.divider_drag.is_dragging()
                            || ui.scrollbar_drag.is_dragging()
                            || ui.item_drag.is_engaged()
                            || ui.drag_selection.is_active();
                        let _ = action::dispatch(act, app, ui);
                        if had_drag || ui.pending_osc52.is_some() {
                            *dirty = true;
                            force_redraw = true;
                        }
                    }
                    other => {
                        if matches!(
                            other,
                            Action::MouseClick { .. }
                                | Action::MouseAltClick { .. }
                                | Action::MouseRightClick { .. }
                        ) {
                            force_redraw = true;
                        }
                        *dirty = true;
                        if action::dispatch(other, app, ui) {
                            return TermEventOutcome::Quit;
                        }
                        pixel_rt.sync_overlay_state(app, ui);
                    }
                }
            }
        }
        CrosstermEvent::Paste(text) => {
            *dirty = true;
            if action::dispatch(Action::Paste(text), app, ui) {
                return TermEventOutcome::Quit;
            }
            pixel_rt.sync_overlay_state(app, ui);
        }
        CrosstermEvent::Resize(w, h) => {
            ui.term_width = w;
            ui.term_height = h;
            *dirty = true;
            return TermEventOutcome::Resized;
        }
        CrosstermEvent::FocusGained => app.handle_focus_gained(ui),
        _ => {}
    }

    if force_redraw || LayoutSnapshot::capture(ui) != before {
        TermEventOutcome::RedrawNow
    } else {
        TermEventOutcome::Continue
    }
}

/// Coalesces a Windows ConPTY multi-line paste burst from `backlog` + `term_ev_rx` when
/// bracketed paste is disabled, returning either a single `Event::Paste` or the original keys.
pub(super) fn collect_paste_burst_or_single(
    first: CrosstermEvent,
    bracketed_paste: bool,
    backlog: &mut TermEventBacklog,
    term_ev_rx: &mut mpsc::UnboundedReceiver<CrosstermEvent>,
) -> Vec<CrosstermEvent> {
    if bracketed_paste {
        return vec![first];
    }
    let CrosstermEvent::Key(first_key) = first else {
        return vec![first];
    };
    if !PasteBurstDetector::is_candidate_key(&first_key) {
        return vec![CrosstermEvent::Key(first_key)];
    }

    while let Ok(ev) = term_ev_rx.try_recv() {
        backlog.push(ev);
        if backlog.len() >= BATCH_EVENT_CAP {
            break;
        }
    }

    let mut detector = PasteBurstDetector::new();
    detector.push(first_key);
    while let Some(CrosstermEvent::Key(k)) = backlog.peek() {
        if !PasteBurstDetector::is_candidate_key(k) {
            break;
        }
        if let Some(CrosstermEvent::Key(k)) = backlog.pop() {
            detector.push(k);
        }
    }

    match detector.into_paste_or_keys() {
        Ok(text) => vec![CrosstermEvent::Paste(text)],
        Err(keys) => keys.into_iter().map(CrosstermEvent::Key).collect(),
    }
}

pub(super) fn apply_external_edit_result(
    ui: &mut UiState,
    target: ExternalEditorTarget,
    edited: String,
) {
    let Some(top) = ui.overlays.last_mut() else {
        return;
    };
    match (target, top) {
        (ExternalEditorTarget::IssueFormDescription, Overlay::IssueForm(form)) => {
            form.description.set_text(edited);
        }
        (ExternalEditorTarget::PageFormBody, Overlay::PageForm(form)) => {
            form.body.set_text(edited);
        }
        (ExternalEditorTarget::CommentBody, Overlay::Comment(comment)) => {
            comment.body.set_text(edited);
        }
        _ => {}
    }
}
