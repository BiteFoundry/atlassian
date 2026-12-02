//! Crossterm key and mouse event translation to `Action`.

use std::time::Instant;

use bitefoundry_tui_chrome::WHICH_KEY_TIMEOUT;
use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};

use crate::ui::{
    app::{PaneFocus, UiState, WorkspaceTab},
    hitmap::{ButtonId, HitMap},
    keymap::{Action, Keymap},
};

/// Leader-aware key event resolver that handles active `which-key` leader states
/// (including expiry, `Esc` cancel, and Korean 2-beolsik IME chord normalization),
/// `Esc` unzoom, and standard [`key_to_action`] bindings.
pub fn resolve_key_with_leader(key: KeyEvent, ui: &mut UiState) -> Option<Action> {
    if !bitefoundry_tui_chrome::is_actionable_key(key) {
        return None;
    }

    // A committed drag selection owns Ctrl+C / y (copy) and Esc (clear) before quit, leader and unzoom.
    if ui.drag_selection.has_selection() {
        let norm = bitefoundry_tui_chrome::normalize_ime_key(key);
        let read_mode = ui.leader.is_none() && !ui.has_overlay() && !ui.accepts_text_input();
        match norm.code {
            KeyCode::Char('c' | 'C') if norm.modifiers.contains(KeyModifiers::CONTROL) => {
                return Some(Action::CopySelection);
            }
            KeyCode::Char('y') if norm.modifiers.is_empty() && read_mode => {
                return Some(Action::CopySelection);
            }
            KeyCode::Esc => return Some(Action::ClearSelection),
            _ => {}
        }
    }

    let now = Instant::now();
    if let Some(leader) = ui.leader {
        if leader.is_expired(now, WHICH_KEY_TIMEOUT) || ui.has_overlay() || ui.accepts_text_input()
        {
            ui.leader = None;
        } else {
            let norm = bitefoundry_tui_chrome::normalize_ime_key(key);
            if norm.code == KeyCode::Esc {
                return Some(Action::CancelLeader);
            }
            if matches!(norm.code, KeyCode::Char('c' | 'C'))
                && norm.modifiers.contains(KeyModifiers::CONTROL)
            {
                ui.leader = None;
                return Some(Action::Quit);
            }
            let has_ctrl_or_alt = norm
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
            if !has_ctrl_or_alt {
                if let KeyCode::Char(ch) = norm.code {
                    return Some(Action::LeaderChord(ch));
                }
            }
            // Any non-chord key cancels the pending leader and falls through normally.
            ui.leader = None;
        }
    }

    if ui.item_drag.is_engaged() && key.code == KeyCode::Esc {
        return Some(Action::CancelDrag);
    }

    if !ui.has_overlay()
        && !ui.accepts_text_input()
        && ui.zoomed_pane.is_some()
        && key.code == KeyCode::Esc
    {
        return Some(Action::Unzoom);
    }

    key_to_action(
        key,
        ui.active_tab,
        ui.focus,
        ui.has_overlay(),
        ui.accepts_text_input(),
        &ui.keymap,
    )
}

pub fn key_to_action(
    key: KeyEvent,
    tab: WorkspaceTab,
    focus: PaneFocus,
    has_overlay: bool,
    accepts_text: bool,
    keymap: &Keymap,
) -> Option<Action> {
    if !bitefoundry_tui_chrome::is_actionable_key(key) {
        return None;
    }
    keymap.resolve(key, tab, focus, has_overlay, accepts_text)
}

pub fn mouse_to_action(mouse: MouseEvent, _hitmap: &HitMap) -> Option<Action> {
    match mouse.kind {
        MouseEventKind::Down(MouseButton::Left) => {
            if mouse.modifiers.contains(KeyModifiers::ALT) {
                Some(Action::MouseAltClick {
                    row: mouse.row,
                    col: mouse.column,
                })
            } else {
                Some(Action::MouseClick {
                    row: mouse.row,
                    col: mouse.column,
                })
            }
        }
        MouseEventKind::Down(MouseButton::Right) => Some(Action::MouseRightClick {
            row: mouse.row,
            col: mouse.column,
        }),
        MouseEventKind::Drag(MouseButton::Left) => Some(Action::MouseDrag {
            row: mouse.row,
            col: mouse.column,
        }),
        MouseEventKind::Up(MouseButton::Left) => Some(Action::MouseUp {
            row: mouse.row,
            col: mouse.column,
        }),
        MouseEventKind::Moved => Some(Action::MouseMove {
            row: mouse.row,
            col: mouse.column,
        }),
        MouseEventKind::ScrollUp => Some(Action::MouseScroll {
            delta: -3,
            row: mouse.row,
            col: mouse.column,
        }),
        MouseEventKind::ScrollDown => Some(Action::MouseScroll {
            delta: 3,
            row: mouse.row,
            col: mouse.column,
        }),
        MouseEventKind::ScrollLeft => Some(Action::MouseScrollHoriz {
            delta: -1,
            row: mouse.row,
            col: mouse.column,
        }),
        MouseEventKind::ScrollRight => Some(Action::MouseScrollHoriz {
            delta: 1,
            row: mouse.row,
            col: mouse.column,
        }),
        _ => None,
    }
}

pub fn button_to_action(btn: ButtonId) -> Action {
    match btn {
        ButtonId::SyncAll => Action::SyncAll,
        ButtonId::CommandPalette => Action::OpenCommandPalette,
        ButtonId::Help => Action::OpenHelp,
        ButtonId::Transition => Action::OpenTransition,
        ButtonId::AssignToMe => Action::AssignToMe,
        ButtonId::Assignee => Action::OpenAssignee,
        ButtonId::Comment => Action::OpenComment,
        ButtonId::Edit => Action::EditItem,
        ButtonId::NewItem => Action::NewItem,
        ButtonId::UploadAttachment => Action::UploadAttachment,
        ButtonId::DownloadAttachment => Action::DownloadAttachment,
        ButtonId::ImagePreview => Action::OpenImagePreview,
        ButtonId::HtmlPreview => Action::OpenHtmlPreview,
        ButtonId::CrossLinks => Action::OpenCrossLinks,
        ButtonId::OpenBrowser => Action::OpenInBrowser,
        ButtonId::ToggleToc => Action::ToggleDrawerOrToc,
        ButtonId::FocusJql => Action::FocusJql,
        ButtonId::BackHistory => Action::PopNavHistory,
        ButtonId::CheckUpdate => Action::CheckUpdate,
        ButtonId::ToggleInlineImages => Action::ToggleInlineImages,
        ButtonId::ToggleDrawer => Action::ToggleDrawerOrToc,
        ButtonId::SiteSwitcher => Action::OpenSiteSwitcher,
        ButtonId::ToggleZoom => Action::ToggleZoom,
        ButtonId::ToggleNavRail => Action::ToggleNavRail,
        ButtonId::ToggleDensity => Action::ToggleDensity,
        ButtonId::ToggleMouseCapture => Action::ToggleMouseCapture,
        ButtonId::CycleTheme => Action::CycleTheme,
        ButtonId::TogglePin => Action::TogglePin,
        ButtonId::Quit => Action::Quit,
        ButtonId::RunJql => Action::Activate,
        ButtonId::FocusLocalFilter => Action::FocusFilter,
        ButtonId::CloseLocalFilter => Action::CloseOverlay,
        ButtonId::RemoteSearch => Action::RemoteSearch,
        ButtonId::BoardColPrev => Action::MoveLeft,
        ButtonId::BoardColNext => Action::MoveRight,
        ButtonId::OverlaySubmit => Action::Submit,
        ButtonId::OverlayCancel => Action::CloseOverlay,
        ButtonId::ConfirmOk => Action::ConfirmAcceptClick,
        ButtonId::ConfirmCancel => Action::CloseOverlay,
        ButtonId::OverlayExternalEditor => Action::ExternalEditor,
        ButtonId::OverlayDiscoverSites => Action::DiscoverCloudSites,
        ButtonId::OverlayCopyUrl => Action::Input('y'),
        ButtonId::OverlayFileParent => Action::CollapseNode,
        ButtonId::OverlayFileZoxide => Action::Input('z'),
        ButtonId::OverlayImagePrev => Action::MoveLeft,
        ButtonId::OverlayImageNext => Action::MoveRight,
        ButtonId::OverlayImageZoomIn => Action::Input('+'),
        ButtonId::OverlayImageZoomOut => Action::Input('-'),
        ButtonId::OverlayImageFit => Action::Input('0'),
        ButtonId::OverlayImageProtocol => Action::CycleImageProtocol,
    }
}
