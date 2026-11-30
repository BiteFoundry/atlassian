use super::jql_bar::draw_jql_bar;
use super::*;
use crate::{
    atlassian::AtlassianClient,
    auth::AuthManager,
    config::{AppConfig, Persona},
    models::{
        AttachmentItem, IssueDetail, IssuePriority, IssueStatus, IssueSummary, IssueType,
        LinkedIssueItem, StatusCategory, UserSummary,
    },
    storage::Storage,
    sync,
};
use ratatui::{backend::TestBackend, Terminal};
use tokio::sync::mpsc;

fn test_app_ui() -> (AppState, UiState) {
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
    let app = AppState::new_with_persona(
        cfg.clone(),
        Persona::Jira,
        auth,
        client,
        storage,
        sync_ctrl,
        ui_tx,
    );
    let ui = UiState::from_config_with_persona(&cfg, Persona::Jira);
    (app, ui)
}

#[tokio::test]
async fn narrow_drawer_stacks_metadata_and_preserves_linked_issue_summary_and_attachments() {
    let (app, ui) = test_app_ui();
    let detail = IssueDetail {
        summary: IssueSummary {
            id: "1".into(),
            key: "ENG-42".into(),
            project_key: "ENG".into(),
            summary: "Kanban narrow drawer wrapping invariant".into(),
            status: IssueStatus {
                id: "3".into(),
                name: "In Progress".into(),
                category: StatusCategory::InProgress,
            },
            priority: Some(IssuePriority {
                id: "2".into(),
                name: "High".into(),
            }),
            issue_type: IssueType {
                id: "10001".into(),
                name: "Story".into(),
                subtask: false,
                epic: false,
            },
            assignee: Some(UserSummary {
                id: "u1".into(),
                display_name: "Kim Minseo".into(),
                ..Default::default()
            }),
            reporter: Some(UserSummary {
                id: "u2".into(),
                display_name: "Lee Jihun".into(),
                ..Default::default()
            }),
            labels: vec![
                "platform-core".into(),
                "unicode-wrapping".into(),
                "track-d".into(),
            ],
            story_points: Some(5.0),
            sprint_name: Some("Sprint 42 — Core Layout Hardening".into()),
            updated_at: "2026-11-25T10:00:00Z".into(),
            ..Default::default()
        },
        fix_versions: vec!["v2.4.0-release-candidate".into(), "v2.5.0".into()],
        linked_issues: vec![LinkedIssueItem {
            link_type: "Blocks".into(),
            direction: "outward".into(),
            relation_label: "blocks".into(),
            key: "ENG-99".into(),
            summary: "핵심 연결 이슈 요약이 32컬럼 드로어에서도 완전히 보존되어야 합니다".into(),
            status: IssueStatus {
                id: "2".into(),
                name: "To Do".into(),
                category: StatusCategory::Todo,
            },
        }],
        attachments: vec![AttachmentItem {
            id: "a1".into(),
            filename: "very-long-architecture-specification-document-v3.pdf".into(),
            mime_type: "application/pdf".into(),
            size: 4096,
            ..Default::default()
        }],
        ..Default::default()
    };

    let lines = build_issue_inspector_lines(&detail, 32, &app, &ui, true);
    let rendered_rows: Vec<String> = lines
        .iter()
        .map(|l| {
            l.spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
        })
        .collect();

    // 1-col stacked metadata when w = 32 (< 44): Status and Priority on distinct lines.
    let status_row = rendered_rows
        .iter()
        .position(|r| r.contains("Status:"))
        .expect("Status row present");
    let prio_row = rendered_rows
        .iter()
        .position(|r| r.contains("Priority:"))
        .expect("Priority row present");
    assert_ne!(
        status_row,
        prio_row,
        "Status and Priority must stack at w = 32:\n{}",
        rendered_rows.join("\n")
    );

    let compact: String = rendered_rows
        .join("")
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    for expected in [
        "INPROGRESS",
        "High",
        "KimMinseo",
        "LeeJihun",
        "Sprint42—CoreLayoutHardening",
        "5.0",
        "platform-core,unicode-wrapping,track-d",
        "v2.4.0-release-candidate,v2.5.0",
        "ENG-99",
        "핵심연결이슈요약이32컬럼드로어에서도완전히보존되어야합니다",
        "very-long-architecture-specification-document-v3.pdf",
    ] {
        assert!(
            compact.contains(expected),
            "expected `{expected}` preserved at w=32:\n{}",
            rendered_rows.join("\n")
        );
    }

    // Width invariant for metadata, linked issues, and attachments (skipping divider & action bar).
    for (i, line) in lines.iter().enumerate() {
        assert!(
            line.width() <= 32,
            "issue inspector line {i} exceeded 32 cols (width={}): {:?}",
            line.width(),
            line
        );
    }
}

#[tokio::test]
async fn jql_and_local_filter_bars_window_100_char_queries_with_cursor_visible() {
    let (app, mut ui) = test_app_ui();
    let long_jql = format!(
        "{}ORDER BY updated DESC END_TAIL_999",
        "project = ENG AND ".repeat(5)
    );
    assert!(long_jql.len() >= 100);

    ui.focus = PaneFocus::JqlBar;
    ui.issue_ui.local_filter_active = false;
    ui.issue_ui.jql.set_text(long_jql);

    let mut terminal = Terminal::new(TestBackend::new(64, 4)).unwrap();
    terminal
        .draw(|f| draw_jql_bar(f, Rect::new(0, 0, 64, 2), &app, &mut ui))
        .unwrap();
    let buf = terminal.backend().buffer();
    let jql_row: String = (0..64).map(|x| buf[(x, 0)].symbol()).collect();
    assert!(
        jql_row.contains("END_TAIL_999"),
        "expected JQL tail in row:\n{jql_row}"
    );
    assert!(
        jql_row.contains('▏'),
        "expected cursor `▏` in JQL row:\n{jql_row}"
    );
    assert!(
        jql_row.contains('‹'),
        "expected left clip indicator `‹` in JQL row:\n{jql_row}"
    );
    assert!(
        jql_row.contains("[Enter] Run"),
        "expected right-aligned hint in JQL row:\n{jql_row}"
    );

    // Local Filter input mode with 100+ char query
    let long_filter = format!("{}FILTER_TAIL_777", "filter_term_".repeat(8));
    assert!(long_filter.len() >= 100);
    ui.issue_ui.local_filter_active = true;
    ui.issue_ui.local_filter.set_text(long_filter);

    terminal
        .draw(|f| draw_jql_bar(f, Rect::new(0, 0, 64, 2), &app, &mut ui))
        .unwrap();
    let buf = terminal.backend().buffer();
    let filter_row: String = (0..64).map(|x| buf[(x, 0)].symbol()).collect();
    assert!(
        filter_row.contains("FILTER_TAIL_777"),
        "expected local filter tail in row:\n{filter_row}"
    );
    assert!(
        filter_row.contains('▏'),
        "expected cursor `▏` in local filter row:\n{filter_row}"
    );
}

#[tokio::test]
async fn incremental_issue_cache_reuses_sections_on_scroll_hover_and_single_comment_append() {
    use crate::models::IssueComment;
    use crate::ui::doc_view::{
        reset_section_render_cache_for_tests, section_render_misses_for_tests,
    };

    reset_section_render_cache_for_tests();
    let (mut app, mut ui) = test_app_ui();

    let make_comment = |id: &str, body: &str| IssueComment {
        id: id.into(),
        issue_key: "ATL-42".into(),
        author: UserSummary {
            id: "u1".into(),
            display_name: "Alice".into(),
            ..Default::default()
        },
        body_markdown: body.into(),
        created_at: "2026-11-30T10:00:00Z".into(),
        ..Default::default()
    };

    let issue_v1 = IssueDetail {
        summary: IssueSummary {
            key: "ATL-42".into(),
            project_key: "ATL".into(),
            summary: "Incremental render cache verification".into(),
            status: IssueStatus {
                id: "1".into(),
                name: "In Progress".into(),
                category: StatusCategory::InProgress,
            },
            issue_type: IssueType {
                id: "1".into(),
                name: "Task".into(),
                ..Default::default()
            },
            updated_at: "2026-11-30T10:00:00Z".into(),
            ..Default::default()
        },
        description_markdown: "# Heading\n\nDetailed description paragraph for cache testing."
            .into(),
        comments: vec![
            make_comment("c1", "First existing comment body."),
            make_comment("c2", "Second existing comment body."),
        ],
        ..Default::default()
    };
    app.active_issue = Some(issue_v1.clone());

    let area = Rect::new(0, 0, 80, 14);
    let mut terminal = Terminal::new(TestBackend::new(80, 14)).unwrap();

    // Initial draw: 1 description + 2 comments = 3 section renders.
    terminal
        .draw(|f| draw_issue_inspector_pane(f, area, &app, &mut ui, true, 0, false))
        .unwrap();
    assert_eq!(section_render_misses_for_tests(), 3);
    assert_eq!(ui.issue_render_cache.len(), 1);

    // Scrolling and moving hover hit DocRenderCache with zero section re-renders.
    let _ = ui.hover.set_coords(20, 5);
    terminal
        .draw(|f| draw_issue_inspector_pane(f, area, &app, &mut ui, true, 4, false))
        .unwrap();
    assert_eq!(section_render_misses_for_tests(), 3);
    assert_eq!(ui.issue_render_cache.len(), 1);

    // Appending 1 new comment re-renders ONLY the new comment (description + c1 + c2 hit cache).
    app.active_issue
        .as_mut()
        .unwrap()
        .comments
        .push(make_comment("c3", "Brand-new third comment."));
    terminal
        .draw(|f| draw_issue_inspector_pane(f, area, &app, &mut ui, true, 4, false))
        .unwrap();
    assert_eq!(section_render_misses_for_tests(), 4);
    assert_eq!(ui.issue_render_cache.len(), 2);

    // Switching back to the previous issue hits bounded DocRenderCache with zero misses.
    app.active_issue = Some(issue_v1);
    terminal
        .draw(|f| draw_issue_inspector_pane(f, area, &app, &mut ui, true, 0, false))
        .unwrap();
    assert_eq!(section_render_misses_for_tests(), 4);
    assert_eq!(ui.issue_render_cache.len(), 2);
}
