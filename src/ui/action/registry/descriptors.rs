//! Static [`ActionDescriptor`] table backing [`super::ATLASSIAN_ACTIONS`].

use bitefoundry_tui_chrome::ActionDescriptor;

use super::{AtlassianActionId, AtlassianActionScope};

const BROWSE_SCOPES: &[AtlassianActionScope] = &[
    AtlassianActionScope::Nav,
    AtlassianActionScope::Main,
    AtlassianActionScope::Detail,
];
const NAV_ONLY: &[AtlassianActionScope] = &[AtlassianActionScope::Nav];
const MAIN_AND_DETAIL: &[AtlassianActionScope] =
    &[AtlassianActionScope::Main, AtlassianActionScope::Detail];

const GROUP_NAV: &str = "Navigation & Go (g)";
const GROUP_PREVIEW: &str = "Preview & Yank (y)";
const GROUP_DOMAIN: &str = "Jira & Confluence Actions";
const GROUP_VIEW: &str = "View & Workspace";

macro_rules! desc {
    ($id:ident, $keys:expr, $label:expr, $group:expr, $scopes:expr, $priority:expr) => {
        ActionDescriptor {
            id: AtlassianActionId::$id,
            keys: $keys,
            leader: None,
            chord: None,
            label: $label,
            group: $group,
            scopes: $scopes,
            priority: $priority,
            hint_label: None,
        }
    };
    ($id:ident, $keys:expr, $label:expr, $group:expr, $scopes:expr, $priority:expr, hint: $hint:expr) => {
        ActionDescriptor {
            id: AtlassianActionId::$id,
            keys: $keys,
            leader: None,
            chord: None,
            label: $label,
            group: $group,
            scopes: $scopes,
            priority: $priority,
            hint_label: Some($hint),
        }
    };
    ($id:ident, $keys:expr, leader: $leader:expr, chord: $chord:expr, $label:expr, $group:expr, $scopes:expr, $priority:expr) => {
        ActionDescriptor {
            id: AtlassianActionId::$id,
            keys: $keys,
            leader: Some($leader),
            chord: Some($chord),
            label: $label,
            group: $group,
            scopes: $scopes,
            priority: $priority,
            hint_label: None,
        }
    };
}

/// Static descriptor table backing [`super::ATLASSIAN_ACTIONS`].
pub const ATLASSIAN_ACTION_DESCRIPTORS: &[ActionDescriptor<
    AtlassianActionId,
    AtlassianActionScope,
>] = &[
    // --- Navigation & Go (g) ---
    desc!(
        SwitchBoardTab,
        &["1"],
        "Switch to Kanban Board",
        GROUP_NAV,
        BROWSE_SCOPES,
        20
    ),
    desc!(
        SwitchIssuesTab,
        &["2"],
        "Switch to Issues & JQL Explorer",
        GROUP_NAV,
        BROWSE_SCOPES,
        21
    ),
    desc!(
        SwitchMyWorkTab,
        &["3"],
        "Switch to My Work",
        GROUP_NAV,
        BROWSE_SCOPES,
        22
    ),
    desc!(
        SwitchWikiTab,
        &["4"],
        "Switch to Confluence Wiki & Tree",
        GROUP_NAV,
        BROWSE_SCOPES,
        23
    ),
    desc!(
        SwitchSearchTab,
        &["5"],
        "Switch to Unified Search",
        GROUP_NAV,
        BROWSE_SCOPES,
        24
    ),
    desc!(
        SwitchDirectoryTab,
        &["6"],
        "Switch to Directory & Sync",
        GROUP_NAV,
        BROWSE_SCOPES,
        25
    ),
    desc!(GoJira, &["g", "j"], leader: 'g', chord: 'j', "Go to Jira Issues", GROUP_NAV, BROWSE_SCOPES, 26),
    desc!(GoBoard, &["g", "b"], leader: 'g', chord: 'b', "Go to Kanban Board", GROUP_NAV, BROWSE_SCOPES, 27),
    desc!(GoConfluence, &["g", "c"], leader: 'g', chord: 'c', "Go to Confluence Wiki", GROUP_NAV, BROWSE_SCOPES, 28),
    desc!(GoSidebar, &["g", "s"], leader: 'g', chord: 's', "Go to Sidebar / List", GROUP_NAV, BROWSE_SCOPES, 29),
    desc!(GoDetail, &["g", "d"], leader: 'g', chord: 'd', "Go to Detail / Doc", GROUP_NAV, BROWSE_SCOPES, 30),
    desc!(GoCrossLinks, &["g", "x"], leader: 'g', chord: 'x', "Jump to Cross-Linked Jira / Confluence", GROUP_NAV, BROWSE_SCOPES, 31),
    desc!(GoTop, &["g", "g"], leader: 'g', chord: 'g', "Jump to Top", GROUP_NAV, BROWSE_SCOPES, 32),
    desc!(
        GoBottom,
        &["G"],
        "Jump to Bottom",
        GROUP_NAV,
        BROWSE_SCOPES,
        33
    ),
    desc!(FocusNextPane, &["Tab"], "Cycle Pane Focus", GROUP_NAV, BROWSE_SCOPES, 4, hint: "Pane"),
    desc!(
        PopNavHistory,
        &["Backspace"],
        "Navigate Back in History",
        GROUP_NAV,
        BROWSE_SCOPES,
        34
    ),
    // --- Preview & Yank (y) ---
    desc!(YankLink, &["y", "l"], leader: 'y', chord: 'l', "Copy URL", GROUP_PREVIEW, BROWSE_SCOPES, 35),
    desc!(YankId, &["y", "i"], leader: 'y', chord: 'i', "Copy Issue Key / Page ID", GROUP_PREVIEW, BROWSE_SCOPES, 36),
    desc!(YankBody, &["y", "m"], leader: 'y', chord: 'm', "Copy Markdown / Body", GROUP_PREVIEW, BROWSE_SCOPES, 37),
    desc!(YankBodyQuick, &["y", "y"], leader: 'y', chord: 'y', "Copy Markdown / Body (quick)", GROUP_PREVIEW, BROWSE_SCOPES, 38),
    desc!(PreviewScrollDown, &["J"], "Scroll preview down 3 lines", GROUP_PREVIEW, NAV_ONLY, 6, hint: "Preview ↓"),
    desc!(PreviewScrollUp, &["K"], "Scroll preview up 3 lines", GROUP_PREVIEW, NAV_ONLY, 7, hint: "Preview ↑"),
    desc!(
        PreviewScrollHalfPageDown,
        &["Ctrl+D"],
        "Scroll preview half-page down",
        GROUP_PREVIEW,
        NAV_ONLY,
        39
    ),
    desc!(
        PreviewScrollHalfPageUp,
        &["Ctrl+U"],
        "Scroll preview half-page up",
        GROUP_PREVIEW,
        NAV_ONLY,
        40
    ),
    desc!(
        FocusJql,
        &["J"],
        "Focus JQL Query Bar",
        GROUP_PREVIEW,
        MAIN_AND_DETAIL,
        41
    ),
    desc!(FocusFilter, &["/"], "Local Quick Filter / Search", GROUP_PREVIEW, BROWSE_SCOPES, 8, hint: "Filter"),
    // --- Jira & Confluence Actions ---
    desc!(
        OpenTransition,
        &["m"],
        "Transition Issue Status",
        GROUP_DOMAIN,
        BROWSE_SCOPES,
        42
    ),
    desc!(
        AssignToMe,
        &["i"],
        "Assign Issue to Me",
        GROUP_DOMAIN,
        BROWSE_SCOPES,
        43
    ),
    desc!(
        OpenAssignee,
        &["a"],
        "Change Issue Assignee",
        GROUP_DOMAIN,
        BROWSE_SCOPES,
        44
    ),
    desc!(
        OpenComment,
        &["c"],
        "Add Comment",
        GROUP_DOMAIN,
        BROWSE_SCOPES,
        45
    ),
    desc!(
        NewItem,
        &["n"],
        "Create New Issue / Child Page",
        GROUP_DOMAIN,
        BROWSE_SCOPES,
        46
    ),
    desc!(
        EditItem,
        &["e"],
        "Edit Issue / Page ($EDITOR)",
        GROUP_DOMAIN,
        BROWSE_SCOPES,
        47
    ),
    desc!(
        RequestDeleteItem,
        &["Del"],
        "Delete Issue / Page (Shift+Y confirm)",
        GROUP_DOMAIN,
        BROWSE_SCOPES,
        48
    ),
    desc!(
        OpenLinks,
        &["u"],
        "Extract Links from Issue / Page",
        GROUP_DOMAIN,
        BROWSE_SCOPES,
        49
    ),
    desc!(
        ToggleHrefDisplay,
        &["h"],
        "Toggle Inline Link URLs (href)",
        GROUP_DOMAIN,
        MAIN_AND_DETAIL,
        50
    ),
    desc!(
        OpenImagePreview,
        &["v"],
        "Preview Image Attachments",
        GROUP_DOMAIN,
        BROWSE_SCOPES,
        51
    ),
    desc!(
        OpenHtmlPreview,
        &["H"],
        "Open Interactive HTML Preview",
        GROUP_DOMAIN,
        BROWSE_SCOPES,
        52
    ),
    desc!(
        OpenAttachments,
        &["A"],
        "Browse Attachments",
        GROUP_DOMAIN,
        BROWSE_SCOPES,
        53
    ),
    desc!(
        OpenFilePicker,
        &["Ctrl+F"],
        "Pick File to Upload (File Picker)",
        GROUP_DOMAIN,
        &[],
        54
    ),
    desc!(
        UploadAttachment,
        &[],
        "Upload Attachment by Path",
        GROUP_DOMAIN,
        &[],
        55
    ),
    desc!(
        DownloadAttachment,
        &["d"],
        "Download Attachment",
        GROUP_DOMAIN,
        BROWSE_SCOPES,
        56
    ),
    desc!(
        OpenInBrowser,
        &["o"],
        "Open in Browser",
        GROUP_DOMAIN,
        BROWSE_SCOPES,
        57
    ),
    desc!(
        OpenContextMenu,
        &["."],
        "Open Context Menu",
        GROUP_DOMAIN,
        BROWSE_SCOPES,
        58
    ),
    desc!(
        TogglePin,
        &["p"],
        "Pin / Unpin Project or Space",
        GROUP_DOMAIN,
        BROWSE_SCOPES,
        59
    ),
    // --- View & Workspace ---
    desc!(ToggleZoom, &["z"], "Toggle Pane Zoom", GROUP_VIEW, BROWSE_SCOPES, 2, hint: "Zoom"),
    desc!(
        ToggleDrawerOrToc,
        &["t"],
        "Toggle Detail Drawer / Wiki TOC",
        GROUP_VIEW,
        BROWSE_SCOPES,
        60
    ),
    desc!(ToggleNavRail, &["Ctrl+B"], "Toggle Left Sidebar", GROUP_VIEW, &[], 3, hint: "Nav"),
    desc!(OpenCommandPalette, &["Ctrl+P / :"], "Open Command Palette", GROUP_VIEW, &[], 1, hint: "Palette"),
    desc!(
        OpenSiteSwitcher,
        &["Ctrl+S"],
        "Switch Site / All Sites Federation",
        GROUP_VIEW,
        &[],
        61
    ),
    desc!(
        DiscoverCloudSites,
        &[],
        "Discover Cloud Sites (OAuth)",
        GROUP_VIEW,
        &[],
        62
    ),
    desc!(
        SyncAll,
        &["r"],
        "Sync All Workspace Data",
        GROUP_VIEW,
        BROWSE_SCOPES,
        63
    ),
    desc!(
        OpenSettings,
        &["Ctrl+,", ","],
        "Open Settings",
        GROUP_VIEW,
        &[],
        64
    ),
    desc!(
        ToggleNotify,
        &[],
        "Toggle Desktop Notifications",
        GROUP_VIEW,
        &[],
        65
    ),
    desc!(
        ToggleDensity,
        &[],
        "Toggle View Density (Cozy / Compact)",
        GROUP_VIEW,
        &[],
        66
    ),
    desc!(
        OpenThemePicker,
        &["Ctrl+T", "T"],
        "Theme: Switch Theme",
        GROUP_VIEW,
        &[],
        67
    ),
    desc!(CycleTheme, &[], "Cycle Color Theme", GROUP_VIEW, &[], 68),
    desc!(
        CycleImageProtocol,
        &[],
        "Cycle Image Protocol",
        GROUP_VIEW,
        &[],
        69
    ),
    desc!(
        ToggleInlineImages,
        &[],
        "Toggle Inline Image Previews",
        GROUP_VIEW,
        &[],
        70
    ),
    desc!(
        CheckUpdate,
        &["U"],
        "Check for Updates",
        GROUP_VIEW,
        BROWSE_SCOPES,
        71
    ),
    desc!(OpenHelp, &["?"], "Open Keyboard Shortcuts Help", GROUP_VIEW, BROWSE_SCOPES, 9, hint: "Help"),
    desc!(Quit, &["q"], "Quit Atlassian TUI", GROUP_VIEW, BROWSE_SCOPES, 10, hint: "Quit"),
];
