//! Keyboard bindings & `Action` definitions for Jira + Confluence TUI.

use bitefoundry_tui_chrome::{is_actionable_key, normalize_ime_key, printable_text_char};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::ui::app::{PaneFocus, WorkspaceTab};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Quit,
    SwitchTab(usize),
    FocusNextPane,
    FocusPrevPane,

    // Directional / list navigation
    MoveUp,
    MoveDown,
    MoveLeft,
    MoveRight,
    PageUp,
    PageDown,
    ScrollUp,
    ScrollDown,
    PreviewScrollDown,
    PreviewScrollUp,
    PreviewScrollHalfPageDown,
    PreviewScrollHalfPageUp,
    GoTop,
    GoBottom,
    GoSidebar,
    GoDetail,
    Activate,
    ExpandOrToggle,
    CollapseNode,

    // Pane zoom & which-key leader chords
    ToggleZoom,
    Unzoom,
    BeginLeader(char),
    CancelLeader,
    LeaderChord(char),

    // Yank & destructive remote actions
    YankUrl,
    YankId,
    YankBody,
    /// Copy the committed mouse drag selection (`Ctrl+C` / `y`).
    CopySelection,
    /// Clear the committed mouse drag selection (`Esc`).
    ClearSelection,
    RequestDeleteItem,
    DeleteIssue {
        site_id: Option<String>,
        key: String,
    },
    DeletePage {
        site_id: Option<String>,
        page_id: String,
    },

    // Jira / Confluence domain actions
    OpenTransition,
    AssignToMe,
    OpenAssignee,
    OpenComment,
    NewItem,
    EditItem,
    UploadAttachment,
    OpenFilePicker,
    DownloadAttachment,
    OpenImagePreview,
    OpenHtmlPreview,
    OpenCrossLinks,
    OpenLinks,
    ToggleHrefDisplay,
    PopNavHistory,
    OpenInBrowser,
    FocusJql,
    FocusFilter,
    ToggleDrawerOrToc,
    TogglePin,
    SyncAll,
    RemoteSearch,
    CheckUpdate,
    ToggleInlineImages,
    ToggleNavRail,
    ToggleMouseCapture,
    ToggleNotify,
    ToggleDensity,
    CycleTheme,
    CycleImageProtocol,

    // Overlays
    OpenCommandPalette,
    OpenSiteSwitcher,
    DiscoverCloudSites,
    OpenSettings,
    OpenThemePicker,
    OpenContextMenu,
    OpenAttachments,
    OpenHelp,
    CloseOverlay,
    ConfirmYes,
    ConfirmNo,
    ConfirmAcceptClick,

    // Text editing / forms / modals
    Input(char),
    Backspace,
    Delete,
    CursorLeft,
    CursorRight,
    CursorUp,
    CursorDown,
    CursorHome,
    CursorEnd,
    InsertNewline,
    Paste(String),
    PasteClipboard,
    Submit,
    ExternalEditor,
    NextField,
    PrevField,

    // Mouse
    MouseClick {
        row: u16,
        col: u16,
    },
    MouseAltClick {
        row: u16,
        col: u16,
    },
    MouseRightClick {
        row: u16,
        col: u16,
    },
    MouseDrag {
        row: u16,
        col: u16,
    },
    MouseUp {
        row: u16,
        col: u16,
    },
    CancelDrag,
    MouseMove {
        row: u16,
        col: u16,
    },
    MouseScroll {
        delta: i32,
        row: u16,
        col: u16,
    },
    MouseScrollHoriz {
        delta: i32,
        row: u16,
        col: u16,
    },
    LoadPreviewImage,
    DownloadPreviewImage,
}

#[derive(Debug, Clone, Default)]
pub struct Keymap;

impl Keymap {
    pub fn resolve(
        &self,
        key: KeyEvent,
        tab: WorkspaceTab,
        focus: PaneFocus,
        has_overlay: bool,
        accepts_text: bool,
    ) -> Option<Action> {
        if !is_actionable_key(key) {
            return None;
        }

        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let ctrl_only = ctrl && !alt;
        let alt_only = alt && !ctrl;

        // Normalize Korean 2-beolsik Hangul jamo only for command/shortcut chords — never
        // for plain text typing or Windows AltGr compositions inside text inputs.
        let shortcut_key = if !accepts_text || (ctrl ^ alt) {
            normalize_ime_key(key)
        } else {
            key
        };

        if let Some(action) =
            resolve_global_shortcut(shortcut_key, ctrl_only, alt_only, has_overlay, accepts_text)
        {
            return Some(action);
        }

        if key.code == KeyCode::Esc {
            if has_overlay || accepts_text {
                return Some(Action::CloseOverlay);
            }
            return None;
        }

        // Text-input mode (overlay form, JQL bar, filter bar, search bar).
        // Uses the raw (non-IME-normalized) key event + AltGr-aware `printable_text_char`.
        if accepts_text {
            return resolve_text_input(key, shift);
        }

        // Non-text overlay mode (e.g. TransitionOverlay, CrossLinkOverlay, ImagePreview, HtmlPreview, Confirm, Help).
        if has_overlay {
            return resolve_overlay_nav(shortcut_key);
        }

        // Main workspace command mode.
        if ctrl_only {
            return resolve_workspace_ctrl(shortcut_key, focus);
        }

        resolve_workspace_key(shortcut_key, tab, focus)
    }
}

fn resolve_global_shortcut(
    shortcut_key: KeyEvent,
    ctrl_only: bool,
    alt_only: bool,
    has_overlay: bool,
    accepts_text: bool,
) -> Option<Action> {
    if ctrl_only && matches!(shortcut_key.code, KeyCode::Char('c') | KeyCode::Char('C')) {
        return Some(Action::Quit);
    }

    // Global workspace tab switching (Ctrl+1..6 / Alt+1..6).
    if (ctrl_only || alt_only) && !has_overlay {
        if let KeyCode::Char(c @ '1'..='6') = shortcut_key.code {
            return Some(Action::SwitchTab((c as usize) - ('1' as usize)));
        }
    }

    // Alt+Left pops Cross-App nav history globally when no modal is open.
    if alt_only && shortcut_key.code == KeyCode::Left && !has_overlay {
        return Some(Action::PopNavHistory);
    }

    if ctrl_only && matches!(shortcut_key.code, KeyCode::Char('p') | KeyCode::Char('P')) {
        return Some(Action::OpenCommandPalette);
    }

    if ctrl_only && shortcut_key.code == KeyCode::Char(',') {
        return Some(Action::OpenSettings);
    }

    if ctrl_only
        && matches!(shortcut_key.code, KeyCode::Char('t') | KeyCode::Char('T'))
        && !has_overlay
    {
        return Some(Action::OpenThemePicker);
    }

    if ctrl_only
        && matches!(shortcut_key.code, KeyCode::Char('b') | KeyCode::Char('B'))
        && !has_overlay
    {
        return Some(Action::ToggleNavRail);
    }

    if alt_only && matches!(shortcut_key.code, KeyCode::Char('m') | KeyCode::Char('M')) {
        return Some(Action::ToggleMouseCapture);
    }

    if ctrl_only
        && matches!(shortcut_key.code, KeyCode::Char('r') | KeyCode::Char('R'))
        && !has_overlay
    {
        return Some(Action::RemoteSearch);
    }

    if ctrl_only
        && matches!(shortcut_key.code, KeyCode::Char('e') | KeyCode::Char('E'))
        && accepts_text
    {
        return Some(Action::ExternalEditor);
    }

    if ctrl_only
        && matches!(shortcut_key.code, KeyCode::Char('v') | KeyCode::Char('V'))
        && (accepts_text || !has_overlay)
    {
        return Some(Action::PasteClipboard);
    }

    if ctrl_only
        && matches!(shortcut_key.code, KeyCode::Char('f') | KeyCode::Char('F'))
        && !has_overlay
    {
        return Some(Action::OpenFilePicker);
    }

    if ctrl_only && matches!(shortcut_key.code, KeyCode::Char('s') | KeyCode::Char('S')) {
        if accepts_text {
            return Some(Action::Submit);
        }
        return Some(Action::OpenSiteSwitcher);
    }

    if alt_only && shortcut_key.code == KeyCode::Enter && accepts_text {
        return Some(Action::Submit);
    }

    None
}

fn resolve_text_input(key: KeyEvent, shift: bool) -> Option<Action> {
    match key.code {
        KeyCode::Enter if shift => Some(Action::InsertNewline),
        KeyCode::Enter => Some(Action::Submit),
        KeyCode::Tab => Some(Action::NextField),
        KeyCode::BackTab => Some(Action::PrevField),
        KeyCode::Backspace => Some(Action::Backspace),
        KeyCode::Delete => Some(Action::Delete),
        KeyCode::Left => Some(Action::CursorLeft),
        KeyCode::Right => Some(Action::CursorRight),
        KeyCode::Up => Some(Action::CursorUp),
        KeyCode::Down => Some(Action::CursorDown),
        KeyCode::Home => Some(Action::CursorHome),
        KeyCode::End => Some(Action::CursorEnd),
        _ => printable_text_char(key).map(Action::Input),
    }
}

fn resolve_overlay_nav(key: KeyEvent) -> Option<Action> {
    match key.code {
        KeyCode::Tab => Some(Action::NextField),
        KeyCode::BackTab => Some(Action::PrevField),
        KeyCode::Up | KeyCode::Char('k') => Some(Action::MoveUp),
        KeyCode::Down | KeyCode::Char('j') => Some(Action::MoveDown),
        KeyCode::Left | KeyCode::Char('h') => Some(Action::MoveLeft),
        KeyCode::Right | KeyCode::Char('l') => Some(Action::MoveRight),
        KeyCode::PageUp => Some(Action::PageUp),
        KeyCode::PageDown => Some(Action::PageDown),
        KeyCode::Home => Some(Action::GoTop),
        KeyCode::End => Some(Action::GoBottom),
        KeyCode::Enter => Some(Action::Activate),
        KeyCode::Backspace => Some(Action::CloseOverlay),
        KeyCode::Char('y') => Some(Action::ConfirmYes),
        KeyCode::Char('Y') => Some(Action::Input('Y')),
        KeyCode::Char('n') | KeyCode::Char('N') => Some(Action::ConfirmNo),
        _ => printable_text_char(key).map(Action::Input),
    }
}

fn resolve_workspace_ctrl(key: KeyEvent, focus: PaneFocus) -> Option<Action> {
    match key.code {
        KeyCode::Char('u') | KeyCode::Char('U') => {
            if focus == PaneFocus::Nav {
                Some(Action::PreviewScrollHalfPageUp)
            } else {
                Some(Action::PageUp)
            }
        }
        KeyCode::Char('d') | KeyCode::Char('D') => {
            if focus == PaneFocus::Nav {
                Some(Action::PreviewScrollHalfPageDown)
            } else {
                Some(Action::PageDown)
            }
        }
        _ => None,
    }
}

fn resolve_workspace_key(key: KeyEvent, tab: WorkspaceTab, focus: PaneFocus) -> Option<Action> {
    match key.code {
        KeyCode::Char(c @ '1'..='6') => Some(Action::SwitchTab((c as usize) - ('1' as usize))),
        KeyCode::Tab => Some(Action::FocusNextPane),
        KeyCode::BackTab => Some(Action::FocusPrevPane),
        KeyCode::Up | KeyCode::Char('k') => Some(Action::MoveUp),
        KeyCode::Down | KeyCode::Char('j') => Some(Action::MoveDown),
        KeyCode::Left => {
            if tab == WorkspaceTab::Confluence && focus == PaneFocus::Nav {
                Some(Action::CollapseNode)
            } else {
                Some(Action::MoveLeft)
            }
        }
        KeyCode::Char('h') => {
            if matches!(
                (tab, focus),
                (WorkspaceTab::Confluence, PaneFocus::Main)
                    | (WorkspaceTab::Issues, PaneFocus::Main | PaneFocus::Detail)
                    | (WorkspaceTab::Board, PaneFocus::Detail)
            ) {
                Some(Action::ToggleHrefDisplay)
            } else if tab == WorkspaceTab::Confluence && focus == PaneFocus::Nav {
                Some(Action::CollapseNode)
            } else {
                Some(Action::MoveLeft)
            }
        }
        KeyCode::Right | KeyCode::Char('l') => {
            if tab == WorkspaceTab::Confluence && focus == PaneFocus::Nav {
                Some(Action::ExpandOrToggle)
            } else {
                Some(Action::MoveRight)
            }
        }
        KeyCode::Char(' ') => {
            if tab == WorkspaceTab::Confluence && focus == PaneFocus::Nav {
                Some(Action::ExpandOrToggle)
            } else {
                Some(Action::PageDown)
            }
        }
        KeyCode::PageUp => Some(Action::PageUp),
        KeyCode::PageDown => Some(Action::PageDown),
        KeyCode::Home | KeyCode::Char('G') => {
            if key.code == KeyCode::Home {
                Some(Action::GoTop)
            } else {
                Some(Action::GoBottom)
            }
        }
        KeyCode::End => Some(Action::GoBottom),
        KeyCode::Enter => Some(Action::Activate),
        KeyCode::Backspace => Some(Action::PopNavHistory),
        KeyCode::Char('m') => Some(Action::OpenTransition),
        KeyCode::Char('i') => Some(Action::AssignToMe),
        KeyCode::Char('a') => Some(Action::OpenAssignee),
        KeyCode::Char('A') => Some(Action::OpenAttachments),
        KeyCode::Char('c') => Some(Action::OpenComment),
        KeyCode::Char('e') => Some(Action::EditItem),
        KeyCode::Char('n') => Some(Action::NewItem),
        KeyCode::Char('u') => Some(Action::OpenLinks),
        KeyCode::Char('d') => Some(Action::DownloadAttachment),
        KeyCode::Char('v') => Some(Action::OpenImagePreview),
        KeyCode::Char('H') => Some(Action::OpenHtmlPreview),
        KeyCode::Char('g') => Some(Action::BeginLeader('g')),
        KeyCode::Char('y') => Some(Action::BeginLeader('y')),
        KeyCode::Char('z') | KeyCode::Char('Z') => Some(Action::ToggleZoom),
        KeyCode::Char('o') => Some(Action::OpenInBrowser),
        KeyCode::Char('J') => {
            if focus == PaneFocus::Nav {
                Some(Action::PreviewScrollDown)
            } else {
                Some(Action::FocusJql)
            }
        }
        KeyCode::Char('K') => Some(Action::PreviewScrollUp),
        KeyCode::Delete => Some(Action::RequestDeleteItem),
        KeyCode::Char('/') => Some(Action::FocusFilter),
        KeyCode::Char('t') => Some(Action::ToggleDrawerOrToc),
        KeyCode::Char('T') if key.modifiers.difference(KeyModifiers::SHIFT).is_empty() => {
            Some(Action::OpenThemePicker)
        }
        KeyCode::Char(',') if key.modifiers.is_empty() => Some(Action::OpenSettings),
        KeyCode::Char('p') => Some(Action::TogglePin),
        KeyCode::Char('r') => Some(Action::SyncAll),
        KeyCode::Char('U') => Some(Action::CheckUpdate),
        KeyCode::Char('.') => Some(Action::OpenContextMenu),
        KeyCode::Char(':') => Some(Action::OpenCommandPalette),
        KeyCode::Char('?') => Some(Action::OpenHelp),
        KeyCode::Char('q') => Some(Action::Quit),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_settings_and_theme_keys_are_workspace_shortcuts() {
        for (event, ch, shortcut) in [
            (key(KeyCode::Char(',')), ',', Action::OpenSettings),
            (
                KeyEvent::new(KeyCode::Char('T'), KeyModifiers::SHIFT),
                'T',
                Action::OpenThemePicker,
            ),
        ] {
            assert_eq!(
                Keymap.resolve(event, WorkspaceTab::Issues, PaneFocus::Main, false, false),
                Some(shortcut)
            );
            assert_eq!(
                Keymap.resolve(event, WorkspaceTab::Issues, PaneFocus::JqlBar, false, true),
                Some(Action::Input(ch))
            );
        }
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ctrl(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::CONTROL)
    }

    #[test]
    fn keymap_maps_jira_and_confluence_shortcuts() {
        let km = Keymap;
        assert_eq!(
            km.resolve(
                key(KeyCode::Char('i')),
                WorkspaceTab::Issues,
                PaneFocus::Main,
                false,
                false
            ),
            Some(Action::AssignToMe)
        );
        assert_eq!(
            km.resolve(
                key(KeyCode::Char('m')),
                WorkspaceTab::Board,
                PaneFocus::Main,
                false,
                false
            ),
            Some(Action::OpenTransition)
        );
        assert_eq!(
            km.resolve(
                ctrl(KeyCode::Char('s')),
                WorkspaceTab::Board,
                PaneFocus::Main,
                false,
                false
            ),
            Some(Action::OpenSiteSwitcher)
        );
        assert_eq!(
            km.resolve(
                ctrl(KeyCode::Char('s')),
                WorkspaceTab::Issues,
                PaneFocus::Main,
                true,
                true
            ),
            Some(Action::Submit)
        );
        assert_eq!(
            km.resolve(
                key(KeyCode::Char('g')),
                WorkspaceTab::Issues,
                PaneFocus::Main,
                false,
                false
            ),
            Some(Action::BeginLeader('g'))
        );
        assert_eq!(
            km.resolve(
                key(KeyCode::Char('y')),
                WorkspaceTab::Issues,
                PaneFocus::Main,
                false,
                false
            ),
            Some(Action::BeginLeader('y'))
        );
        assert_eq!(
            km.resolve(
                key(KeyCode::Char('z')),
                WorkspaceTab::Issues,
                PaneFocus::Main,
                false,
                false
            ),
            Some(Action::ToggleZoom)
        );
        assert_eq!(
            km.resolve(
                key(KeyCode::Char('J')),
                WorkspaceTab::Issues,
                PaneFocus::Nav,
                false,
                false
            ),
            Some(Action::PreviewScrollDown)
        );
        assert_eq!(
            km.resolve(
                key(KeyCode::Char('K')),
                WorkspaceTab::Confluence,
                PaneFocus::Nav,
                false,
                false
            ),
            Some(Action::PreviewScrollUp)
        );
        assert_eq!(
            km.resolve(
                ctrl(KeyCode::Char('d')),
                WorkspaceTab::Confluence,
                PaneFocus::Nav,
                false,
                false
            ),
            Some(Action::PreviewScrollHalfPageDown)
        );
        assert_eq!(
            km.resolve(
                ctrl(KeyCode::Char('u')),
                WorkspaceTab::Confluence,
                PaneFocus::Nav,
                false,
                false
            ),
            Some(Action::PreviewScrollHalfPageUp)
        );
        assert_eq!(
            km.resolve(
                key(KeyCode::Char('v')),
                WorkspaceTab::Confluence,
                PaneFocus::Main,
                false,
                false
            ),
            Some(Action::OpenImagePreview)
        );
        assert_eq!(
            km.resolve(
                key(KeyCode::Char('J')),
                WorkspaceTab::Issues,
                PaneFocus::Main,
                false,
                false
            ),
            Some(Action::FocusJql)
        );
        assert_eq!(
            km.resolve(
                ctrl(KeyCode::Char('4')),
                WorkspaceTab::Board,
                PaneFocus::Main,
                false,
                false
            ),
            Some(Action::SwitchTab(3))
        );
        assert_eq!(
            km.resolve(
                ctrl(KeyCode::Char(',')),
                WorkspaceTab::Board,
                PaneFocus::Main,
                false,
                false
            ),
            Some(Action::OpenSettings)
        );
        assert_eq!(
            km.resolve(
                ctrl(KeyCode::Char('t')),
                WorkspaceTab::Board,
                PaneFocus::Main,
                false,
                false
            ),
            Some(Action::OpenThemePicker)
        );
        assert_eq!(
            km.resolve(
                ctrl(KeyCode::Char('b')),
                WorkspaceTab::Board,
                PaneFocus::Main,
                false,
                false
            ),
            Some(Action::ToggleNavRail)
        );
        assert_eq!(
            km.resolve(
                key(KeyCode::Char('.')),
                WorkspaceTab::Board,
                PaneFocus::Main,
                false,
                false
            ),
            Some(Action::OpenContextMenu)
        );
        assert_eq!(
            km.resolve(
                KeyEvent::new(KeyCode::Char('m'), KeyModifiers::ALT),
                WorkspaceTab::Board,
                PaneFocus::Main,
                false,
                false
            ),
            Some(Action::ToggleMouseCapture)
        );
        assert_eq!(
            km.resolve(
                key(KeyCode::Char('A')),
                WorkspaceTab::Issues,
                PaneFocus::Main,
                false,
                false
            ),
            Some(Action::OpenAttachments)
        );
        assert_eq!(
            km.resolve(
                key(KeyCode::Char('u')),
                WorkspaceTab::Issues,
                PaneFocus::Main,
                false,
                false
            ),
            Some(Action::OpenLinks)
        );
        assert_eq!(
            km.resolve(
                ctrl(KeyCode::Char('f')),
                WorkspaceTab::Issues,
                PaneFocus::Main,
                false,
                false
            ),
            Some(Action::OpenFilePicker)
        );
        assert_eq!(
            km.resolve(
                ctrl(KeyCode::Char('v')),
                WorkspaceTab::Issues,
                PaneFocus::Main,
                false,
                false
            ),
            Some(Action::PasteClipboard)
        );
        assert_eq!(
            km.resolve(
                key(KeyCode::Char('h')),
                WorkspaceTab::Confluence,
                PaneFocus::Main,
                false,
                false
            ),
            Some(Action::ToggleHrefDisplay)
        );
        assert_eq!(
            km.resolve(
                key(KeyCode::Char('h')),
                WorkspaceTab::Issues,
                PaneFocus::Main,
                false,
                false
            ),
            Some(Action::ToggleHrefDisplay)
        );
        assert_eq!(
            km.resolve(
                key(KeyCode::Char('h')),
                WorkspaceTab::Board,
                PaneFocus::Detail,
                false,
                false
            ),
            Some(Action::ToggleHrefDisplay)
        );
        assert_eq!(
            km.resolve(
                key(KeyCode::Char('h')),
                WorkspaceTab::Board,
                PaneFocus::Main,
                false,
                false
            ),
            Some(Action::MoveLeft)
        );
        assert_eq!(
            km.resolve(
                key(KeyCode::Char('h')),
                WorkspaceTab::Confluence,
                PaneFocus::Nav,
                false,
                false
            ),
            Some(Action::CollapseNode)
        );
        assert_eq!(
            km.resolve(
                key(KeyCode::Char('H')),
                WorkspaceTab::Confluence,
                PaneFocus::Main,
                false,
                false
            ),
            Some(Action::OpenHtmlPreview)
        );
        assert_eq!(
            km.resolve(
                key(KeyCode::Char('H')),
                WorkspaceTab::Issues,
                PaneFocus::Main,
                false,
                false
            ),
            Some(Action::OpenHtmlPreview)
        );
        assert_eq!(
            km.resolve(
                key(KeyCode::Tab),
                WorkspaceTab::Confluence,
                PaneFocus::Main,
                true,
                false
            ),
            Some(Action::NextField)
        );
        assert_eq!(
            km.resolve(
                key(KeyCode::BackTab),
                WorkspaceTab::Confluence,
                PaneFocus::Main,
                true,
                false
            ),
            Some(Action::PrevField)
        );
    }

    #[test]
    fn keymap_sends_plain_letters_as_input_when_accepting_text() {
        let km = Keymap;
        assert_eq!(
            km.resolve(
                key(KeyCode::Char('i')),
                WorkspaceTab::Issues,
                PaneFocus::JqlBar,
                false,
                true
            ),
            Some(Action::Input('i'))
        );
        assert_eq!(
            km.resolve(
                key(KeyCode::Char('J')),
                WorkspaceTab::Issues,
                PaneFocus::JqlBar,
                false,
                true
            ),
            Some(Action::Input('J'))
        );
        assert_eq!(
            km.resolve(
                ctrl(KeyCode::Char('e')),
                WorkspaceTab::Issues,
                PaneFocus::Main,
                true,
                true
            ),
            Some(Action::ExternalEditor)
        );
        assert_eq!(
            km.resolve(
                ctrl(KeyCode::Char('v')),
                WorkspaceTab::Issues,
                PaneFocus::Main,
                true,
                true
            ),
            Some(Action::PasteClipboard)
        );
    }

    #[test]
    fn keymap_handles_release_altgr_and_korean_2beolsik_ime() {
        use ratatui::crossterm::event::KeyEventKind;

        let km = Keymap;

        // Release events are ignored; Repeat events remain actionable.
        let release = KeyEvent::new_with_kind(
            KeyCode::Char('q'),
            KeyModifiers::NONE,
            KeyEventKind::Release,
        );
        assert_eq!(
            km.resolve(release, WorkspaceTab::Issues, PaneFocus::Main, false, false),
            None
        );
        let repeat =
            KeyEvent::new_with_kind(KeyCode::Char('j'), KeyModifiers::NONE, KeyEventKind::Repeat);
        assert_eq!(
            km.resolve(repeat, WorkspaceTab::Issues, PaneFocus::Main, false, false),
            Some(Action::MoveDown)
        );

        // Korean 2-beolsik Hangul jamo works in command mode & shortcuts...
        assert_eq!(
            km.resolve(
                key(KeyCode::Char('ㅂ')),
                WorkspaceTab::Issues,
                PaneFocus::Main,
                false,
                false
            ),
            Some(Action::Quit)
        );
        assert_eq!(
            km.resolve(
                key(KeyCode::Char('ㅓ')),
                WorkspaceTab::Issues,
                PaneFocus::Main,
                false,
                false
            ),
            Some(Action::MoveDown)
        );
        assert_eq!(
            km.resolve(
                ctrl(KeyCode::Char('ㅅ')),
                WorkspaceTab::Issues,
                PaneFocus::Main,
                false,
                false
            ),
            Some(Action::OpenThemePicker)
        );
        assert_eq!(
            km.resolve(
                KeyEvent::new(KeyCode::Char('ㅡ'), KeyModifiers::ALT),
                WorkspaceTab::Issues,
                PaneFocus::Main,
                false,
                false
            ),
            Some(Action::ToggleMouseCapture)
        );

        // ...but NEVER mutates Korean text typing inside text inputs!
        assert_eq!(
            km.resolve(
                key(KeyCode::Char('ㅂ')),
                WorkspaceTab::Issues,
                PaneFocus::JqlBar,
                false,
                true
            ),
            Some(Action::Input('ㅂ'))
        );
        assert_eq!(
            km.resolve(
                key(KeyCode::Char('한')),
                WorkspaceTab::Issues,
                PaneFocus::JqlBar,
                false,
                true
            ),
            Some(Action::Input('한'))
        );

        // Windows European AltGr (CONTROL | ALT + non-alphanumeric symbol) works in text input.
        let altgr = KeyModifiers::CONTROL | KeyModifiers::ALT;
        for sym in ['@', '€', '{', '}', '[', ']', '\\'] {
            assert_eq!(
                km.resolve(
                    KeyEvent::new(KeyCode::Char(sym), altgr),
                    WorkspaceTab::Issues,
                    PaneFocus::JqlBar,
                    false,
                    true
                ),
                Some(Action::Input(sym))
            );
        }
        // Ctrl+Alt+alphanumeric is not printable text.
        assert_eq!(
            km.resolve(
                KeyEvent::new(KeyCode::Char('a'), altgr),
                WorkspaceTab::Issues,
                PaneFocus::JqlBar,
                false,
                true
            ),
            None
        );
    }
}
