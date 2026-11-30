//! Single-source-of-truth action registry (`ATLASSIAN_ACTIONS`) for `which-key` leader popups,
//! scoped responsive hints, `?` Help groups, and Command Palette commands.

mod descriptors;

use bitefoundry_tui_chrome::ActionRegistry;

use crate::ui::{app::PaneFocus, keymap::Action};

pub use descriptors::ATLASSIAN_ACTION_DESCRIPTORS;

/// Logical UI scope for filtering [`ATLASSIAN_ACTIONS`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AtlassianActionScope {
    Nav,
    Main,
    Detail,
    TextInput,
}

impl AtlassianActionScope {
    #[must_use]
    pub const fn from_focus(focus: PaneFocus) -> Self {
        match focus {
            PaneFocus::Nav => Self::Nav,
            PaneFocus::Main => Self::Main,
            PaneFocus::Detail => Self::Detail,
            PaneFocus::JqlBar | PaneFocus::SearchBar => Self::TextInput,
        }
    }
}

/// Canonical identifier for every action declared in [`ATLASSIAN_ACTIONS`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AtlassianActionId {
    // Leader `g` (Go)
    GoJira,
    GoBoard,
    GoConfluence,
    GoSidebar,
    GoDetail,
    GoCrossLinks,
    GoTop,
    GoBottom,

    // Leader `y` (Yank)
    YankLink,
    YankId,
    YankBody,
    YankBodyQuick,

    // Navigation & Preview
    SwitchBoardTab,
    SwitchIssuesTab,
    SwitchMyWorkTab,
    SwitchWikiTab,
    SwitchSearchTab,
    SwitchDirectoryTab,
    FocusNextPane,
    PopNavHistory,
    PreviewScrollDown,
    PreviewScrollUp,
    PreviewScrollHalfPageDown,
    PreviewScrollHalfPageUp,
    FocusJql,
    FocusFilter,

    // Jira & Confluence Domain Actions
    OpenTransition,
    AssignToMe,
    OpenAssignee,
    OpenComment,
    NewItem,
    EditItem,
    RequestDeleteItem,
    OpenLinks,
    ToggleHrefDisplay,
    OpenImagePreview,
    OpenHtmlPreview,
    OpenAttachments,
    OpenFilePicker,
    UploadAttachment,
    DownloadAttachment,
    OpenInBrowser,
    OpenContextMenu,
    TogglePin,

    // View, Workspace & Overlays
    ToggleZoom,
    ToggleDrawerOrToc,
    ToggleNavRail,
    OpenCommandPalette,
    OpenSiteSwitcher,
    DiscoverCloudSites,
    SyncAll,
    OpenSettings,
    ToggleNotify,
    ToggleDensity,
    OpenThemePicker,
    CycleTheme,
    CycleImageProtocol,
    ToggleInlineImages,
    CheckUpdate,
    OpenHelp,
    Quit,
}

impl AtlassianActionId {
    /// Converts a registry identifier into a dispatchable [`Action`].
    #[must_use]
    pub fn to_action(self) -> Action {
        match self {
            Self::GoJira => Action::SwitchTab(1),
            Self::GoBoard => Action::SwitchTab(0),
            Self::GoConfluence => Action::SwitchTab(3),
            Self::GoSidebar => Action::GoSidebar,
            Self::GoDetail => Action::GoDetail,
            Self::GoCrossLinks => Action::OpenCrossLinks,
            Self::GoTop => Action::GoTop,
            Self::GoBottom => Action::GoBottom,
            Self::YankLink => Action::YankUrl,
            Self::YankId => Action::YankId,
            Self::YankBody | Self::YankBodyQuick => Action::YankBody,
            Self::SwitchBoardTab => Action::SwitchTab(0),
            Self::SwitchIssuesTab => Action::SwitchTab(1),
            Self::SwitchMyWorkTab => Action::SwitchTab(2),
            Self::SwitchWikiTab => Action::SwitchTab(3),
            Self::SwitchSearchTab => Action::SwitchTab(4),
            Self::SwitchDirectoryTab => Action::SwitchTab(5),
            Self::FocusNextPane => Action::FocusNextPane,
            Self::PopNavHistory => Action::PopNavHistory,
            Self::PreviewScrollDown => Action::PreviewScrollDown,
            Self::PreviewScrollUp => Action::PreviewScrollUp,
            Self::PreviewScrollHalfPageDown => Action::PreviewScrollHalfPageDown,
            Self::PreviewScrollHalfPageUp => Action::PreviewScrollHalfPageUp,
            Self::FocusJql => Action::FocusJql,
            Self::FocusFilter => Action::FocusFilter,
            Self::OpenTransition => Action::OpenTransition,
            Self::AssignToMe => Action::AssignToMe,
            Self::OpenAssignee => Action::OpenAssignee,
            Self::OpenComment => Action::OpenComment,
            Self::NewItem => Action::NewItem,
            Self::EditItem => Action::EditItem,
            Self::RequestDeleteItem => Action::RequestDeleteItem,
            Self::OpenLinks => Action::OpenLinks,
            Self::ToggleHrefDisplay => Action::ToggleHrefDisplay,
            Self::OpenImagePreview => Action::OpenImagePreview,
            Self::OpenHtmlPreview => Action::OpenHtmlPreview,
            Self::OpenAttachments => Action::OpenAttachments,
            Self::OpenFilePicker => Action::OpenFilePicker,
            Self::UploadAttachment => Action::UploadAttachment,
            Self::DownloadAttachment => Action::DownloadAttachment,
            Self::OpenInBrowser => Action::OpenInBrowser,
            Self::OpenContextMenu => Action::OpenContextMenu,
            Self::TogglePin => Action::TogglePin,
            Self::ToggleZoom => Action::ToggleZoom,
            Self::ToggleDrawerOrToc => Action::ToggleDrawerOrToc,
            Self::ToggleNavRail => Action::ToggleNavRail,
            Self::OpenCommandPalette => Action::OpenCommandPalette,
            Self::OpenSiteSwitcher => Action::OpenSiteSwitcher,
            Self::DiscoverCloudSites => Action::DiscoverCloudSites,
            Self::SyncAll => Action::SyncAll,
            Self::OpenSettings => Action::OpenSettings,
            Self::ToggleNotify => Action::ToggleNotify,
            Self::ToggleDensity => Action::ToggleDensity,
            Self::OpenThemePicker => Action::OpenThemePicker,
            Self::CycleTheme => Action::CycleTheme,
            Self::CycleImageProtocol => Action::CycleImageProtocol,
            Self::ToggleInlineImages => Action::ToggleInlineImages,
            Self::CheckUpdate => Action::CheckUpdate,
            Self::OpenHelp => Action::OpenHelp,
            Self::Quit => Action::Quit,
        }
    }
}

/// Single-source-of-truth action registry for the Atlassian Jira & Confluence TUI.
pub static ATLASSIAN_ACTIONS: ActionRegistry<AtlassianActionId, AtlassianActionScope> =
    ActionRegistry::new(ATLASSIAN_ACTION_DESCRIPTORS);
