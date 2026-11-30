use super::*;
use crate::{
    atlassian::AtlassianClient,
    auth::AuthManager,
    config::{AppConfig, DensityMode, Persona, ThemePreset},
    models::{
        IssueDetail, IssuePriority, IssueStatus, IssueSummary, IssueType, PageDetail, PageSummary,
        SpaceSummary, StatusCategory,
    },
    storage::Storage,
    sync,
    ui::{
        action,
        app::{self, PaneFocus, SiteKey},
        chrome::{visible_window, SPINNER_FRAMES},
        event,
        hitmap::{ButtonId, HitTarget},
        keymap::Action,
        overlays,
        theme::Theme,
    },
};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{backend::TestBackend, Terminal};
use tokio::sync::mpsc;
use unicode_width::UnicodeWidthStr;

fn test_app(persona: Persona) -> (AppState, UiState) {
    let cfg = AppConfig {
        site_url: "https://acme.atlassian.net".into(),
        ..Default::default()
    };
    let auth = AuthManager::new("test");
    let client = AtlassianClient::new(cfg.clone(), auth.clone()).unwrap();
    let storage = Storage::open_in_memory().unwrap();
    let (core_tx, _) = mpsc::unbounded_channel();
    let sync_ctrl = sync::spawn_sync_engine(cfg.clone(), client.clone(), storage.clone(), core_tx);
    let (ui_tx, _) = mpsc::unbounded_channel();

    let mut app = AppState::new_with_persona(
        cfg.clone(),
        persona,
        auth,
        client,
        storage,
        sync_ctrl,
        ui_tx,
    );
    let ui = UiState::from_config_with_persona(&cfg, persona);

    app.board_issues = vec![
        IssueSummary {
            key: "ATL-1".into(),
            project_key: "ATL".into(),
            summary: "Implement Kanban board".into(),
            status: IssueStatus {
                id: "1".into(),
                name: "To Do".into(),
                category: StatusCategory::Todo,
            },
            priority: Some(IssuePriority {
                id: "2".into(),
                name: "High".into(),
            }),
            issue_type: IssueType {
                id: "10".into(),
                name: "Story".into(),
                subtask: false,
                epic: false,
            },
            ..Default::default()
        },
        IssueSummary {
            key: "ATL-2".into(),
            project_key: "ATL".into(),
            summary: "Render Confluence page tree".into(),
            status: IssueStatus {
                id: "2".into(),
                name: "In Progress".into(),
                category: StatusCategory::InProgress,
            },
            ..Default::default()
        },
    ];
    app.issues = app.board_issues.clone();
    app.active_issue = Some(IssueDetail {
        summary: app.board_issues[0].clone(),
        description_markdown: "Review architecture documentation".into(),
        ..Default::default()
    });

    app.spaces = vec![SpaceSummary {
        id: "sp1".into(),
        key: "ENG".into(),
        name: "Engineering".into(),
        space_type: "global".into(),
        ..Default::default()
    }];
    let root_page = PageSummary {
        id: "p1".into(),
        space_key: "ENG".into(),
        title: "System Architecture".into(),
        version_number: 3,
        has_children: Some(true),
        ..Default::default()
    };
    let tree_site = app.tree_site(&ui);
    app.root_pages_by_space
        .insert(SiteKey::new(&tree_site, "ENG"), vec![root_page.clone()]);
    app.active_page = Some(PageDetail {
        summary: root_page,
        body_markdown: "Linked with ATL-1 issue".into(),
        ..Default::default()
    });

    (app, ui)
}

#[test]
fn visible_window_keeps_selection_in_view() {
    // Top: a selection above the window pulls it up.
    assert_eq!(visible_window(0, 5, 10, 100), (0, 0..10));
    assert_eq!(visible_window(3, 5, 10, 100), (3, 3..13));
    // A selection inside the window leaves it where it is.
    assert_eq!(visible_window(8, 5, 10, 100), (5, 5..15));
    // Bottom: a selection below the window pushes it down just enough.
    assert_eq!(visible_window(250, 0, 10, 300), (241, 241..251));
    assert_eq!(visible_window(299, 0, 10, 300), (290, 290..300));
    assert_eq!(visible_window(500, 0, 10, 300), (290, 290..300));
    // Shrink: a shorter list or viewport never leaves the window past the end.
    assert_eq!(visible_window(19, 50, 10, 20), (10, 10..20));
    assert_eq!(visible_window(2, 50, 10, 20), (2, 2..12));
    assert_eq!(visible_window(15, 10, 3, 40), (13, 13..16));
    assert_eq!(visible_window(4, 7, 10, 5), (0, 0..5));
    // Nothing to show.
    assert_eq!(visible_window(0, 3, 10, 0), (0, 0..0));
    assert_eq!(visible_window(5, 3, 0, 10), (0, 0..0));
}

fn render_buffer_text(app: &AppState, ui: &mut UiState, width: u16, height: u16) -> String {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|f| {
            let _ = draw(f, app, ui);
        })
        .unwrap();
    let buf = terminal.backend().buffer();
    let mut out = String::new();
    for y in 0..height {
        let mut x = 0;
        while x < width {
            let sym = buf[(x, y)].symbol();
            out.push_str(sym);
            let w = sym.width().max(1) as u16;
            x += w;
        }
        out.push('\n');
    }
    out
}

#[tokio::test]
async fn jira_persona_renders_kanban_board_and_navigates_columns_and_cards() {
    let (mut app, mut ui) = test_app(Persona::Jira);
    assert_eq!(ui.active_tab, WorkspaceTab::Board);

    let screen = render_buffer_text(&app, &mut ui, 130, 36);
    assert!(
        screen.contains(" JIRA "),
        "expected clean JIRA pill:\n{screen}"
    );
    assert!(
        screen.contains("acme.atlassian.net"),
        "expected site:\n{screen}"
    );
    assert!(screen.contains("ATL-1"), "expected card ATL-1:\n{screen}");
    assert!(screen.contains("ATL-2"), "expected card ATL-2:\n{screen}");
    assert!(screen.contains("│"), "expected hairline divider:\n{screen}");

    // Navigate right column with `l` / `MoveRight`
    assert_eq!(ui.board_ui.selected_col, 0);
    action::dispatch(Action::MoveRight, &mut app, &mut ui);
    assert_eq!(ui.board_ui.selected_col, 1);
    assert_eq!(app.selected_board_issue(&ui).unwrap().key, "ATL-2");

    // Transitioning ATL-2 immediately moves the card to the target column
    app.request_transition_issue(
        &mut ui,
        "ATL-2",
        crate::models::IssueTransition {
            id: "31".into(),
            name: "Done".into(),
            to_status: IssueStatus {
                id: "3".into(),
                name: "Done".into(),
                category: StatusCategory::Done,
            },
        },
    );
    let cols = app.build_kanban_columns(&ui);
    assert!(cols[2].issues.iter().any(|i| i.key == "ATL-2"));
}

#[tokio::test]
async fn confluence_persona_renders_page_tree_and_wiki_reader() {
    let (mut app, mut ui) = test_app(Persona::Confluence);
    assert_eq!(ui.active_tab, WorkspaceTab::Confluence);

    let screen = render_buffer_text(&app, &mut ui, 130, 36);
    assert!(
        screen.contains(" CONFLUENCE "),
        "expected clean CONFLUENCE pill:\n{screen}"
    );
    assert!(
        screen.contains("System Architecture"),
        "expected page title in tree/reader:\n{screen}"
    );

    // Toggle TOC drawer (`t`) and verify other tabs render cleanly too
    action::dispatch(Action::ToggleDrawerOrToc, &mut app, &mut ui);
    assert!(ui.confluence_ui.toc_open);
    let _ = render_buffer_text(&app, &mut ui, 130, 36);

    for tab in 0..=5 {
        action::dispatch(Action::SwitchTab(tab), &mut app, &mut ui);
        let _ = render_buffer_text(&app, &mut ui, 130, 36);
        let _ = render_buffer_text(&app, &mut ui, 70, 24);
    }
}

#[tokio::test]
async fn nav_rail_density_themes_and_spinner_render_cleanly() {
    let (mut app, mut ui) = test_app(Persona::Jira);

    // Toggle nav rail off
    ui.show_nav_rail = false;
    let without_nav = render_buffer_text(&app, &mut ui, 130, 36);
    assert!(!without_nav.contains("Boards & Sprints"));
    assert!(without_nav.contains("Nav Hidden"));

    // Density compact + syncing spinner
    app.config.density = DensityMode::Compact;
    app.syncing = true;
    let compact_sync = render_buffer_text(&app, &mut ui, 130, 36);
    assert!(compact_sync.contains("Compact"));
    assert!(compact_sync.contains("Syncing"));
    assert!(
        SPINNER_FRAMES.iter().any(|f| compact_sync.contains(f)),
        "expected braille spinner in:\n{compact_sync}"
    );

    // Verify all 5 theme presets render without panicking
    app.syncing = false;
    ui.show_nav_rail = true;
    for preset in [
        ThemePreset::Dark,
        ThemePreset::Light,
        ThemePreset::Ansi256,
        ThemePreset::Ansi16,
        ThemePreset::NoColor,
    ] {
        ui.theme = Theme::detect(preset);
        let out = render_buffer_text(&app, &mut ui, 130, 36);
        assert!(out.contains("ATL-1"));
    }
}

#[tokio::test]
async fn keymap_and_dispatch_actions_work_end_to_end() {
    let (mut app, mut ui) = test_app(Persona::Jira);

    // `J` focuses JQL bar in Issues tab
    let act_j = event::key_to_action(
        KeyEvent::new(KeyCode::Char('J'), KeyModifiers::NONE),
        ui.active_tab,
        ui.focus,
        ui.has_overlay(),
        ui.accepts_text_input(),
        &ui.keymap,
    )
    .unwrap();
    assert_eq!(act_j, Action::FocusJql);
    action::dispatch(act_j, &mut app, &mut ui);
    assert_eq!(ui.active_tab, WorkspaceTab::Issues);
    assert_eq!(ui.focus, PaneFocus::JqlBar);

    // Esc exits JQL bar
    action::dispatch(Action::CloseOverlay, &mut app, &mut ui);
    assert_eq!(ui.focus, PaneFocus::Main);

    // `m` opens TransitionOverlay
    let act_m = event::key_to_action(
        KeyEvent::new(KeyCode::Char('m'), KeyModifiers::NONE),
        ui.active_tab,
        ui.focus,
        ui.has_overlay(),
        ui.accepts_text_input(),
        &ui.keymap,
    )
    .unwrap();
    action::dispatch(act_m, &mut app, &mut ui);
    assert!(matches!(
        ui.overlays.last(),
        Some(overlays::Overlay::Transition(_))
    ));
    action::dispatch(Action::CloseOverlay, &mut app, &mut ui);

    // `g` enters leader `'g'`, then `x` opens CrossLinkOverlay and finds ATL-1 / linked refs
    let act_g = event::resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE),
        &mut ui,
    )
    .unwrap();
    assert_eq!(act_g, Action::BeginLeader('g'));
    action::dispatch(act_g, &mut app, &mut ui);
    assert!(ui.leader.is_some());
    let act_x = event::resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE),
        &mut ui,
    )
    .unwrap();
    assert_eq!(act_x, Action::LeaderChord('x'));
    action::dispatch(act_x, &mut app, &mut ui);
    assert!(matches!(
        ui.overlays.last(),
        Some(overlays::Overlay::CrossLink(_))
    ));
    action::dispatch(Action::CloseOverlay, &mut app, &mut ui);

    // `i` maps to AssignToMe
    let act_i = event::key_to_action(
        KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE),
        ui.active_tab,
        ui.focus,
        ui.has_overlay(),
        ui.accepts_text_input(),
        &ui.keymap,
    )
    .unwrap();
    assert_eq!(act_i, Action::AssignToMe);

    // `v` maps to OpenImagePreview
    let act_v = event::key_to_action(
        KeyEvent::new(KeyCode::Char('v'), KeyModifiers::NONE),
        ui.active_tab,
        ui.focus,
        ui.has_overlay(),
        ui.accepts_text_input(),
        &ui.keymap,
    )
    .unwrap();
    assert_eq!(act_v, Action::OpenImagePreview);
}

#[tokio::test]
async fn multi_site_header_pill_switcher_federated_views_and_collapsible_groups() {
    use crate::{
        config::{DeploymentKind, SiteProfile},
        models::{BoardSummary, SiteScope},
        ui::overlays::OverlayKind,
    };

    let mut cfg = AppConfig::default();
    cfg.upsert_site(SiteProfile {
        id: "acme-cloud".into(),
        name: "Acme Cloud".into(),
        site_url: "https://acme.atlassian.net".into(),
        confluence_url: String::new(),
        deployment: DeploymentKind::Cloud,
        cloud_id: Some("cid-acme".into()),
        account_id: "cloud-oauth".into(),
        enabled: true,
        scopes: vec![],
        confluence_account_id: None,
    });
    cfg.upsert_site(SiteProfile {
        id: "corp-dc".into(),
        name: "Corp DC".into(),
        site_url: "https://jira.corp.internal".into(),
        confluence_url: String::new(),
        deployment: DeploymentKind::DataCenter,
        cloud_id: None,
        account_id: "corp-dc".into(),
        enabled: true,
        scopes: vec![],
        confluence_account_id: None,
    });

    let auth = AuthManager::new("test");
    let client = AtlassianClient::new(cfg.clone(), auth.clone()).unwrap();
    let storage = Storage::open_in_memory().unwrap();
    storage
        .upsert_boards_for_site(
            "acme-cloud",
            &[BoardSummary {
                id: 1,
                name: "Acme Board".into(),
                board_type: "scrum".into(),
                ..Default::default()
            }],
        )
        .unwrap();
    storage
        .upsert_boards_for_site(
            "corp-dc",
            &[BoardSummary {
                id: 2,
                name: "Corp Board".into(),
                board_type: "kanban".into(),
                ..Default::default()
            }],
        )
        .unwrap();
    storage
        .upsert_issues_for_site(
            "acme-cloud",
            &[IssueSummary {
                id: "1".into(),
                key: "ENG-1".into(),
                project_key: "ENG".into(),
                summary: "Acme federated ticket".into(),
                status: IssueStatus {
                    id: "1".into(),
                    name: "In Progress".into(),
                    category: StatusCategory::InProgress,
                },
                issue_type: IssueType {
                    id: "10".into(),
                    name: "Task".into(),
                    subtask: false,
                    epic: false,
                },
                updated_at: "2026-11-19T12:00:00Z".into(),
                ..Default::default()
            }],
        )
        .unwrap();
    storage
        .upsert_issues_for_site(
            "corp-dc",
            &[IssueSummary {
                id: "2".into(),
                key: "ENG-1".into(),
                project_key: "ENG".into(),
                summary: "Corp federated ticket".into(),
                status: IssueStatus {
                    id: "1".into(),
                    name: "To Do".into(),
                    category: StatusCategory::Todo,
                },
                issue_type: IssueType {
                    id: "10".into(),
                    name: "Task".into(),
                    subtask: false,
                    epic: false,
                },
                updated_at: "2026-11-19T13:00:00Z".into(),
                ..Default::default()
            }],
        )
        .unwrap();
    storage
        .upsert_spaces_for_site(
            "acme-cloud",
            &[SpaceSummary {
                id: "sp1".into(),
                key: "DOCS".into(),
                name: "Acme Docs".into(),
                space_type: "global".into(),
                ..Default::default()
            }],
        )
        .unwrap();
    storage
        .upsert_spaces_for_site(
            "corp-dc",
            &[SpaceSummary {
                id: "sp2".into(),
                key: "DOCS".into(),
                name: "Corp Docs".into(),
                space_type: "global".into(),
                ..Default::default()
            }],
        )
        .unwrap();

    let (core_tx, _) = mpsc::unbounded_channel();
    let sync_ctrl = sync::spawn_sync_engine(cfg.clone(), client.clone(), storage.clone(), core_tx);
    let (ui_tx, _) = mpsc::unbounded_channel();
    let mut app = AppState::new_with_persona(
        cfg.clone(),
        Persona::Jira,
        auth,
        client,
        storage,
        sync_ctrl,
        ui_tx,
    );
    app.load_cached_initial();
    let mut ui = UiState::from_config_with_persona(&cfg, Persona::Jira);

    // 1. Top header shows clickable All Sites pill and Board nav shows collapsible site groups
    let board_screen = render_buffer_text(&app, &mut ui, 130, 36);
    assert!(
        board_screen.contains("All Sites (2)"),
        "expected All Sites pill:\n{board_screen}"
    );
    assert!(
        board_screen.contains("▾ Acme Cloud"),
        "expected Acme site group:\n{board_screen}"
    );
    assert!(
        board_screen.contains("▾ Corp DC"),
        "expected Corp site group:\n{board_screen}"
    );

    // Collapse first site group header via collapsed_site_groups
    assert!(!ui.site_group_keys.is_empty());
    let first_key = ui.site_group_keys[0].clone();
    ui.collapsed_site_groups.insert(first_key);
    let collapsed_screen = render_buffer_text(&app, &mut ui, 130, 36);
    assert!(
        collapsed_screen.contains("▸ Acme Cloud"),
        "expected collapsed chevron:\n{collapsed_screen}"
    );

    // 2. My Work shows federated [site] pills & All Sites scope
    action::dispatch(
        Action::SwitchTab(WorkspaceTab::MyWork.index()),
        &mut app,
        &mut ui,
    );
    let my_work_screen = render_buffer_text(&app, &mut ui, 130, 36);
    assert!(
        my_work_screen.contains("[Acme Cloud]") || my_work_screen.contains("[Corp DC]"),
        "expected site pills:\n{my_work_screen}"
    );

    // 3. Directory shows Connected Sites & Accounts
    action::dispatch(
        Action::SwitchTab(WorkspaceTab::Directory.index()),
        &mut app,
        &mut ui,
    );
    let dir_screen = render_buffer_text(&app, &mut ui, 130, 36);
    assert!(
        dir_screen.contains("Connected Sites & Accounts"),
        "expected Connected Sites table:\n{dir_screen}"
    );
    assert!(
        dir_screen.contains("Acme Cloud"),
        "expected Acme Cloud row:\n{dir_screen}"
    );
    assert!(
        dir_screen.contains("Corp DC"),
        "expected Corp DC row:\n{dir_screen}"
    );

    // 4. Open Site Switcher via Ctrl+S, select Acme Cloud, verify SiteScope & header pill update
    action::dispatch(Action::OpenSiteSwitcher, &mut app, &mut ui);
    assert_eq!(
        ui.overlays.last().map(|o| o.kind()),
        Some(OverlayKind::SiteSwitcher)
    );
    action::dispatch(Action::MoveDown, &mut app, &mut ui);
    action::dispatch(Action::Activate, &mut app, &mut ui);
    assert!(!ui.has_overlay());
    assert_eq!(app.site_scope, SiteScope::Only("acme-cloud".into()));
    let scoped_screen = render_buffer_text(&app, &mut ui, 130, 36);
    assert!(
        scoped_screen.contains(" Acme Cloud ▾ "),
        "expected active site pill:\n{scoped_screen}"
    );
}

#[tokio::test]
async fn newly_wired_buttons_register_hit_targets_and_dispatch_on_mouse_click() {
    use crate::models::{AttachmentItem, CrossRefTarget};
    use crate::ui::overlays::{image_preview::ImagePreviewOverlay, Overlay, OverlayKind};

    let (mut app, mut ui) = test_app(Persona::Jira);
    app.nav_history.push(app::NavEntry {
        site_id: None,
        target: CrossRefTarget::ConfluencePage {
            page_id: "p1".into(),
            title: Some("System Architecture".into()),
        },
    });

    // 1. Board view: status bar has BackHistory, CommandPalette, Help; board header has ToggleDrawer
    let _ = render_buffer_text(&app, &mut ui, 140, 36);

    let palette_rect = ui
        .hitmap
        .region_of(HitTarget::Button(ButtonId::CommandPalette))
        .expect("CommandPalette button must be registered in status bar");
    let help_rect = ui
        .hitmap
        .region_of(HitTarget::Button(ButtonId::Help))
        .expect("Help button must be registered in status bar");
    let back_rect = ui
        .hitmap
        .region_of(HitTarget::Button(ButtonId::BackHistory))
        .expect("BackHistory button must be registered when nav_history is non-empty");
    let drawer_rect = ui
        .hitmap
        .region_of(HitTarget::Button(ButtonId::ToggleDrawer))
        .expect("ToggleDrawer button must be registered in Board header");

    // Click CommandPalette via MouseClick
    action::dispatch(
        Action::MouseClick {
            row: palette_rect.y,
            col: palette_rect.x + 1,
        },
        &mut app,
        &mut ui,
    );
    assert_eq!(
        ui.overlays.last().map(|o| o.kind()),
        Some(OverlayKind::CommandPalette)
    );
    ui.pop_overlay();

    // Click Help via MouseClick
    let _ = render_buffer_text(&app, &mut ui, 140, 36);
    action::dispatch(
        Action::MouseClick {
            row: help_rect.y,
            col: help_rect.x + 1,
        },
        &mut app,
        &mut ui,
    );
    assert_eq!(
        ui.overlays.last().map(|o| o.kind()),
        Some(OverlayKind::Help)
    );
    ui.pop_overlay();

    // Click ToggleDrawer on Board header via MouseClick
    let drawer_before = ui.board_ui.drawer_open;
    let _ = render_buffer_text(&app, &mut ui, 140, 36);
    action::dispatch(
        Action::MouseClick {
            row: drawer_rect.y,
            col: drawer_rect.x + 1,
        },
        &mut app,
        &mut ui,
    );
    assert_ne!(ui.board_ui.drawer_open, drawer_before);

    // Click BackHistory in status bar via MouseClick -> pops nav history to Confluence
    let _ = render_buffer_text(&app, &mut ui, 140, 36);
    action::dispatch(
        Action::MouseClick {
            row: back_rect.y,
            col: back_rect.x + 1,
        },
        &mut app,
        &mut ui,
    );
    assert!(app.nav_history.is_empty());
    assert_eq!(ui.active_tab, WorkspaceTab::Confluence);

    // 2. Issues tab: FocusJql button in JQL bar focuses JqlBar on MouseClick
    action::dispatch(
        Action::SwitchTab(WorkspaceTab::Issues.index()),
        &mut app,
        &mut ui,
    );
    ui.focus = PaneFocus::Main;
    let _ = render_buffer_text(&app, &mut ui, 140, 36);
    let jql_btn = ui
        .hitmap
        .region_of(HitTarget::Button(ButtonId::FocusJql))
        .expect("FocusJql button must be registered in JQL bar");
    action::dispatch(
        Action::MouseClick {
            row: jql_btn.y,
            col: jql_btn.x + 1,
        },
        &mut app,
        &mut ui,
    );
    assert_eq!(ui.focus, PaneFocus::JqlBar);
    ui.focus = PaneFocus::Main;

    // 3. Directory tab: ToggleInlineImages & ToggleDrawer pills work on MouseClick
    action::dispatch(
        Action::SwitchTab(WorkspaceTab::Directory.index()),
        &mut app,
        &mut ui,
    );
    let _ = render_buffer_text(&app, &mut ui, 140, 36);
    let img_btn = ui
        .hitmap
        .region_of(HitTarget::Button(ButtonId::ToggleInlineImages))
        .expect("ToggleInlineImages pill must be registered in Directory view");
    let dir_drawer_btn = ui
        .hitmap
        .region_of(HitTarget::Button(ButtonId::ToggleDrawer))
        .expect("ToggleDrawer pill must be registered in Directory view");
    let inline_before = ui.inline_images;
    action::dispatch(
        Action::MouseClick {
            row: img_btn.y,
            col: img_btn.x + 1,
        },
        &mut app,
        &mut ui,
    );
    assert_ne!(ui.inline_images, inline_before);

    let auto_drawer_before = ui.auto_detail_drawer;
    let _ = render_buffer_text(&app, &mut ui, 140, 36);
    action::dispatch(
        Action::MouseClick {
            row: dir_drawer_btn.y,
            col: dir_drawer_btn.x + 1,
        },
        &mut app,
        &mut ui,
    );
    assert_ne!(ui.auto_detail_drawer, auto_drawer_before);

    // 4. ImagePreviewOverlay: click inside stays open; click outside or on [✕ Esc] closes
    let att = AttachmentItem {
        id: "img-1".into(),
        filename: "diagram.png".into(),
        mime_type: "image/png".into(),
        size: 1024,
        author_name: None,
        created_at: String::new(),
        content_url: String::new(),
        thumbnail_url: None,
    };
    let ov = ImagePreviewOverlay::from_attachments("ATL-1", &[att], None).unwrap();
    ui.push_overlay(Overlay::ImagePreview(ov));
    let _ = render_buffer_text(&app, &mut ui, 120, 32);

    let body = ui
        .hitmap
        .region_of(HitTarget::OverlayBody)
        .expect("ImagePreviewOverlay must register OverlayBody");
    // Click inside modal -> stays open
    action::dispatch(
        Action::MouseClick {
            row: body.y + 3,
            col: body.x + 5,
        },
        &mut app,
        &mut ui,
    );
    assert_eq!(
        ui.overlays.last().map(|o| o.kind()),
        Some(OverlayKind::ImagePreview)
    );
    // Click outside modal (top-left corner 0,0) -> closes cleanly
    action::dispatch(Action::MouseClick { row: 0, col: 0 }, &mut app, &mut ui);
    assert!(!ui.has_overlay());
}
