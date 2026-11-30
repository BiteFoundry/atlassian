use super::canvas::draw_kanban_column;
use super::*;
use crate::{
    atlassian::AtlassianClient,
    auth::AuthManager,
    config::{AppConfig, Persona},
    models::{IssueStatus, IssueSummary, IssueType, StatusCategory},
    storage::Storage,
    sync,
    ui::app::KanbanColumn,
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

fn sample_issue(key: &str, summary: &str) -> IssueSummary {
    IssueSummary {
        id: key.into(),
        key: key.into(),
        project_key: "ENG".into(),
        summary: summary.into(),
        status: IssueStatus {
            id: "1".into(),
            name: "In Progress".into(),
            category: StatusCategory::InProgress,
        },
        issue_type: IssueType {
            id: "10001".into(),
            name: "Task".into(),
            subtask: false,
            epic: false,
        },
        ..Default::default()
    }
}

#[tokio::test]
async fn korean_column_header_preserves_issue_count_and_cozy_card_appends_ellipsis() {
    let (app, mut ui) = test_app_ui();
    let long_summary =
        "한글과 영문이 섞인 아주 긴 이슈 요약 텍스트라서 Cozy 카드의 2줄 표시 영역을 반드시 초과하여 3줄 이상이 됩니다";
    let issues: Vec<IssueSummary> = (0..12)
        .map(|i| sample_issue(&format!("ENG-{i}"), long_summary))
        .collect();
    let col = KanbanColumn {
        title: "코드 리뷰 및 최종 품질 검증 대기중".into(),
        category: StatusCategory::InProgress,
        issues,
    };

    let width = 26u16;
    let height = 14u16;
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|f| {
            draw_kanban_column(
                f,
                Rect::new(0, 0, width, height),
                0,
                &col,
                true,
                &app,
                &mut ui,
            )
        })
        .unwrap();
    let buf = terminal.backend().buffer();
    let rows: Vec<String> = (0..height)
        .map(|y| (0..width).map(|x| buf[(x, y)].symbol()).collect())
        .collect();

    // Header row keeps `(12)` even on a long Korean status title.
    assert!(
        rows[0].contains("(12)"),
        "expected `(12)` preserved in Korean column header:\n{}",
        rows[0]
    );

    // First Cozy card starts at y = 2:
    // y = 2: type/key/priority
    // y = 3: summary line 1
    // y = 4: summary line 2 (final visible summary line -> must end with `…`)
    let second_summary_line = rows[4].trim_end();
    assert!(
        second_summary_line.ends_with('…'),
        "expected Cozy card 3+ line summary to end with `…`, got:\n{}",
        rows[2..6].join("\n")
    );
}
