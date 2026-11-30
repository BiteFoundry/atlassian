use super::*;
use crate::{
    atlassian::AtlassianClient,
    auth::{AuthManager, StoredCredentials},
    config::{AppConfig, DeploymentKind, Persona, ThemePreset},
    models::{ProjectSummary, SpaceSummary},
    storage::Storage,
    sync,
    ui::theme::Theme,
};
use ratatui::{backend::TestBackend, Terminal};
use tokio::sync::mpsc;

fn test_app() -> (AppState, UiState) {
    let cfg = AppConfig {
        site_url: "https://acme.atlassian.net".into(),
        deployment: DeploymentKind::Cloud,
        ..Default::default()
    };
    let auth = AuthManager::with_credentials(
        "test",
        StoredCredentials::ApiToken {
            site_url: "https://acme.atlassian.net".into(),
            email: "dev@acme.io".into(),
            api_token: "secret".into(),
            deployment: DeploymentKind::Cloud,
        },
    );
    let client = AtlassianClient::new(cfg.clone(), auth.clone()).unwrap();
    let storage = Storage::open_in_memory().unwrap();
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
    app.projects = vec![ProjectSummary {
        id: "100".into(),
        key: "ENG".into(),
        name: "Engineering".into(),
        project_type: "software".into(),
        pinned: true,
        ..Default::default()
    }];
    app.spaces = vec![SpaceSummary {
        id: "200".into(),
        key: "DOCS".into(),
        name: "Documentation".into(),
        space_type: "global".into(),
        ..Default::default()
    }];
    let ui = UiState::from_config_with_persona(&cfg, Persona::Jira);
    (app, ui)
}

#[tokio::test]
async fn directory_renders_connected_sites_table_and_preserves_projects_and_spaces() {
    let (app, mut ui) = test_app();
    let sites = vec![
        ConnectedSiteRow {
            site_id: "acme-cloud".into(),
            name: "acme".into(),
            site_url: "https://acme.atlassian.net".into(),
            deployment_label: "Cloud".into(),
            auth_label: "Cloud OAuth".into(),
            enabled: true,
            is_active: true,
            sync_status: "Synced 2m ago".into(),
        },
        ConnectedSiteRow {
            site_id: "corp-dc".into(),
            name: "corp-dc".into(),
            site_url: "https://jira.corp.internal".into(),
            deployment_label: "Data Center".into(),
            auth_label: "DC PAT".into(),
            enabled: false,
            is_active: false,
            sync_status: "Paused".into(),
        },
    ];

    let backend = TestBackend::new(124, 30);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|f| draw_with_sites(f, f.area(), &app, &mut ui, &sites, None))
        .unwrap();
    let text: String = terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|c| c.symbol())
        .collect();

    assert!(
        text.contains("Connected Sites & Accounts (1/2)"),
        "missing section header:\n{text}"
    );
    assert!(
        text.contains("acme.atlassian.net"),
        "missing URL column:\n{text}"
    );
    assert!(text.contains("Cloud OAuth"), "missing Auth column:\n{text}");
    assert!(
        text.contains("Data Center"),
        "missing Deployment column:\n{text}"
    );
    assert!(text.contains("● On"), "missing enabled state:\n{text}");
    assert!(text.contains("○ Off"), "missing disabled state:\n{text}");
    assert!(
        text.contains("Synced 2m ago"),
        "missing sync status:\n{text}"
    );
    assert!(
        text.contains("Ctrl+S switch site") && text.contains("atlassian login --oauth"),
        "missing site management hint:\n{text}"
    );
    assert!(
        text.contains("Jira Projects (1)"),
        "missing projects:\n{text}"
    );
    assert!(
        text.contains("Confluence Spaces (1)"),
        "missing spaces:\n{text}"
    );

    // Narrow viewport + NoColor preset renders cleanly without panic
    ui.theme = Theme::detect(ThemePreset::NoColor);
    let narrow_backend = TestBackend::new(66, 22);
    let mut narrow_term = Terminal::new(narrow_backend).unwrap();
    narrow_term
        .draw(|f| draw(f, f.area(), &app, &mut ui))
        .unwrap();
    let narrow_text: String = narrow_term
        .backend()
        .buffer()
        .content
        .iter()
        .map(|c| c.symbol())
        .collect();
    assert!(narrow_text.contains("Connected Sites & Accounts"));
    assert!(narrow_text.contains("Jira Projects (1)"));
}
