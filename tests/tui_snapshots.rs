//! Deterministic Ratatui `TestBackend` snapshot tests for `atlassian-cli`.
//!
//! Uses `insta` to lock rendered TUI frames across core Jira & Confluence tabs,
//! responsive breakpoints (`120x36` Wide and `80x24` Medium), and modal overlays.
//! All fixtures use in-memory SQLite, channel-backed `SyncController` (zero live
//! background tasks or wall-clock spinners), isolated fallback credentials (zero
//! OS keyring access), explicit theme presets, fixed ISO timestamps, and POSIX
//! virtual paths so snapshots match byte-for-byte across Windows, macOS, and Linux CI.

use std::path::PathBuf;

use atlassian_cli::{
    atlassian::AtlassianClient,
    auth::{AuthManager, StoredCredentials},
    config::{
        AppConfig, DensityMode, DeploymentKind, ImageProtocolPreference, Persona, SiteProfile,
        ThemePreset,
    },
    img_preview::{TerminalGraphicsCaps, TerminalImageProtocol},
    models::{
        AttachmentItem, BoardColumn, BoardSummary, ConfluenceComment, DocBlock, InlineNode,
        InlineStyle, IssueComment, IssueDetail, IssuePriority, IssueStatus, IssueSummary,
        IssueTransition, IssueType, LinkedConfluencePage, PageAncestor, PageDetail, PageSummary,
        PanelKind, ProjectSummary, SearchHitKind, SiteScope, SpaceSummary, SprintSummary,
        StatusCategory, SubtaskSummary, TaskItem, TocEntry, UnifiedSearchHit, UserSummary,
    },
    storage::{CacheCounts, SiteRecord, Storage},
    sync::{SyncCommand, SyncController},
    ui::{
        self,
        app::{AppState, PaneFocus, SiteKey, UiState, WorkspaceTab},
        overlays::{
            command_palette::CommandPalette,
            settings::SettingsOverlay,
            site_switcher::{SiteSwitcherEntry, SiteSwitcherOverlay},
            transition::TransitionOverlay,
            Overlay,
        },
        theme::Theme,
    },
};
use ratatui::{
    backend::TestBackend,
    buffer::{Buffer, CellDiffOption},
    Terminal,
};
use tokio::sync::mpsc;

/// Converts a Ratatui [`Buffer`] into a deterministic, human-readable UTF-8 string
/// suitable for `insta::assert_snapshot!`.
///
/// Each row is extracted cell-by-cell (skipping continuation cells of double-width
/// glyphs), trailing spaces are trimmed per line, and rows are joined with `\n`.
fn buffer_to_snapshot_string(buf: &Buffer) -> String {
    let area = buf.area;
    let mut lines = Vec::with_capacity(area.height as usize);
    for y in area.top()..area.bottom() {
        let mut row = String::with_capacity(area.width as usize);
        for x in area.left()..area.right() {
            if let Some(cell) = buf.cell((x, y)) {
                if cell.diff_option == CellDiffOption::Skip {
                    continue;
                }
                let sym = cell.symbol();
                if sym.is_empty() {
                    row.push(' ');
                } else {
                    row.push_str(sym);
                }
            }
        }
        lines.push(row.trim_end_matches(' ').to_string());
    }
    lines.join("\n")
}

/// Renders a single frame of the full TUI into a `TestBackend` of size `width x height`
/// and returns its deterministic text snapshot representation.
fn render_snapshot(app: &AppState, ui: &mut UiState, width: u16, height: u16) -> String {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).expect("create test terminal");
    terminal
        .draw(|frame| {
            let _ = ui::draw(frame, app, ui);
        })
        .expect("draw test frame");
    buffer_to_snapshot_string(terminal.backend().buffer())
}

/// Scrubs the OS-dependent `Config file path` value rendered inside the borderless
/// `SettingsOverlay` with a fixed POSIX virtual path while preserving column alignment.
fn scrub_settings_config_path(rendered: &str) -> String {
    const LABEL: &str = "Config file path";
    const VIRTUAL_PATH: &str = "/config/atlassian-cli/config.toml";
    const LABEL_COL_W: usize = 24;
    const VALUE_SLOT_WIDTH: usize = 48;

    rendered
        .lines()
        .map(|line| {
            let Some(label_pos) = line.find(LABEL) else {
                return line.to_string();
            };
            // `padded_label` is `prefix` (2 cols) + `LABEL` padded to `LABEL_COL_W` + 1 separator space.
            let val_start = label_pos + LABEL_COL_W + 1;
            if val_start >= line.len() {
                return line.to_string();
            }
            let rest = &line[val_start..];
            let mut consumed = 0usize;
            let mut suffix_byte = rest.len();
            for (byte_idx, ch) in rest.char_indices() {
                if consumed >= VALUE_SLOT_WIDTH {
                    suffix_byte = byte_idx;
                    break;
                }
                consumed += unicode_width::UnicodeWidthChar::width(ch).unwrap_or(1);
            }
            let suffix = &rest[suffix_byte..];
            let repl_width = unicode_width::UnicodeWidthStr::width(VIRTUAL_PATH);
            let replacement = if repl_width >= VALUE_SLOT_WIDTH {
                VIRTUAL_PATH
                    .chars()
                    .take(VALUE_SLOT_WIDTH)
                    .collect::<String>()
            } else {
                format!(
                    "{VIRTUAL_PATH}{}",
                    " ".repeat(VALUE_SLOT_WIDTH - repl_width)
                )
            };
            format!("{}{replacement}{suffix}", &line[..val_start])
                .trim_end_matches(' ')
                .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Replaces the compiled package version (`vX.Y.Z`) with a stable placeholder so
/// snapshots never churn on routine Cargo.toml version bumps.
fn scrub_pkg_version(rendered: &str) -> String {
    let needle = format!("Version: v{}", env!("CARGO_PKG_VERSION"));
    rendered.replace(&needle, "Version: v<VERSION>")
}

fn user(id: &str, name: &str, email: &str) -> UserSummary {
    UserSummary {
        id: id.into(),
        display_name: name.into(),
        email: Some(email.into()),
        avatar_url: None,
        active: true,
    }
}

fn plain(text: &str) -> InlineNode {
    InlineNode::Text {
        text: text.into(),
        style: InlineStyle::default(),
    }
}

fn bold(text: &str) -> InlineNode {
    InlineNode::Text {
        text: text.into(),
        style: InlineStyle {
            bold: true,
            ..Default::default()
        },
    }
}

fn code(text: &str) -> InlineNode {
    InlineNode::Text {
        text: text.into(),
        style: InlineStyle {
            code: true,
            ..Default::default()
        },
    }
}

fn link(text: &str, url: &str) -> InlineNode {
    InlineNode::Text {
        text: text.into(),
        style: InlineStyle {
            link_url: Some(url.into()),
            ..Default::default()
        },
    }
}

struct SampleIssueSpec<'a> {
    key: &'a str,
    summary: &'a str,
    status_name: &'a str,
    cat: StatusCategory,
    priority: &'a str,
    issue_type: &'a str,
    assignee: UserSummary,
    points: f64,
    comments: usize,
    attachments: usize,
    labels: &'a [&'a str],
}

fn make_issue(spec: SampleIssueSpec<'_>) -> IssueSummary {
    let SampleIssueSpec {
        key,
        summary,
        status_name,
        cat,
        priority,
        issue_type,
        assignee,
        points,
        comments,
        attachments,
        labels,
    } = spec;
    IssueSummary {
        id: format!("id-{key}"),
        key: key.into(),
        project_key: "ENG".into(),
        summary: summary.into(),
        status: IssueStatus {
            id: status_name.to_ascii_lowercase().replace(' ', "_"),
            name: status_name.into(),
            category: cat,
        },
        priority: Some(IssuePriority {
            id: priority.to_ascii_lowercase(),
            name: priority.into(),
        }),
        issue_type: IssueType {
            id: issue_type.to_ascii_lowercase(),
            name: issue_type.into(),
            subtask: false,
            epic: false,
        },
        assignee: Some(assignee),
        reporter: Some(user("u-alex", "Alex Rivera", "alex.rivera@acme.example")),
        parent_key: Some("ENG-90".into()),
        parent_summary: Some("Platform Reliability Q4".into()),
        labels: labels.iter().map(|s| (*s).to_string()).collect(),
        story_points: Some(points),
        sprint_id: Some(42),
        sprint_name: Some("Sprint 42 — Core Scale".into()),
        comment_count: comments,
        attachment_count: attachments,
        created_at: "2025-11-10T09:15:00Z".into(),
        updated_at: "2025-11-19T14:22:00Z".into(),
        web_url: format!("https://acme.atlassian.net/browse/{key}"),
    }
}

struct SnapshotFixture {
    _tmp: tempfile::TempDir,
    _sync_rx: mpsc::UnboundedReceiver<SyncCommand>,
    app: AppState,
    ui: UiState,
}

impl SnapshotFixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().expect("tempdir");

        let cloud_site = SiteProfile {
            id: "acme-cloud".into(),
            name: "Acme Cloud".into(),
            site_url: "https://acme.atlassian.net".into(),
            confluence_url: "https://acme.atlassian.net/wiki".into(),
            deployment: DeploymentKind::Cloud,
            cloud_id: Some("a1b2c3d4-acme-cloud".into()),
            account_id: "acme-oauth".into(),
            enabled: true,
            scopes: vec![
                "read:jira-work".into(),
                "read:confluence-content.all".into(),
            ],
            confluence_account_id: None,
        };
        let dc_site = SiteProfile {
            id: "acme-dc".into(),
            name: "Acme DC".into(),
            site_url: "https://jira.acme.internal".into(),
            confluence_url: "https://wiki.acme.internal".into(),
            deployment: DeploymentKind::DataCenter,
            cloud_id: None,
            account_id: "acme-dc-pat".into(),
            enabled: true,
            scopes: vec![],
            confluence_account_id: None,
        };

        let cfg = AppConfig {
            site_url: "https://acme.atlassian.net".into(),
            confluence_url: "https://acme.atlassian.net/wiki".into(),
            deployment: DeploymentKind::Cloud,
            sites: vec![cloud_site, dc_site],
            active_site: None,
            default_site: Some("acme-cloud".into()),
            theme: ThemePreset::Dark,
            density: DensityMode::Cozy,
            image_protocol: ImageProtocolPreference::Auto,
            inline_images: false,
            notify: true,
            show_nav_rail: true,
            auto_detail_drawer: true,
            download_dir: Some(PathBuf::from("/downloads/atlassian")),
            ..Default::default()
        };

        let fallback_creds = tmp.path().join("snapshot-credentials.json");
        let auth = AuthManager::with_credentials(
            "acme-oauth",
            StoredCredentials::ApiToken {
                site_url: "https://acme.atlassian.net".into(),
                email: "alex.rivera@acme.example".into(),
                api_token: "snapshot-placeholder-token".into(),
                deployment: DeploymentKind::Cloud,
            },
        )
        .with_fallback_path(fallback_creds);

        let client = AtlassianClient::new(cfg.clone(), auth.clone()).expect("client");
        let storage = Storage::open_in_memory().expect("in-memory sqlite");
        storage
            .upsert_site(&SiteRecord {
                site_id: "acme-cloud".into(),
                name: "Acme Cloud".into(),
                site_url: "https://acme.atlassian.net".into(),
                deployment: "cloud".into(),
                enabled: true,
                last_synced_at: Some("2025-11-19T14:20:00Z".into()),
                last_error: None,
            })
            .expect("upsert cloud site");
        storage
            .upsert_site(&SiteRecord {
                site_id: "acme-dc".into(),
                name: "Acme DC".into(),
                site_url: "https://jira.acme.internal".into(),
                deployment: "datacenter".into(),
                enabled: true,
                last_synced_at: Some("2025-11-19T14:18:00Z".into()),
                last_error: None,
            })
            .expect("upsert dc site");

        let (sync_tx, sync_rx) = mpsc::unbounded_channel::<SyncCommand>();
        let sync_ctrl = SyncController::from_channels(sync_tx);
        let (ui_tx, _ui_rx) = mpsc::unbounded_channel();

        let mut app = AppState::new_with_persona(
            cfg.clone(),
            Persona::Jira,
            auth,
            client,
            storage,
            sync_ctrl,
            ui_tx,
        );
        app.syncing = false;
        app.sync_summary = "Synced".into();
        app.site_scope = SiteScope::All;

        let mut ui = UiState::from_config_with_persona(&cfg, Persona::Jira);
        ui.theme = Theme::midnight_dark();
        ui.graphics_caps = TerminalGraphicsCaps {
            protocol: TerminalImageProtocol::Kitty,
            cell_px: (8, 16),
            cell_px_exact: true,
        };
        ui.toasts.clear();

        let alex = user("u-alex", "Alex Rivera", "alex.rivera@acme.example");
        let maya = user("u-maya", "Maya Chen", "maya.chen@acme.example");
        let liam = user("u-liam", "Liam Brooks", "liam.brooks@acme.example");
        let priya = user("u-priya", "Priya Nair", "priya.nair@acme.example");
        app.me = Some(alex.clone());

        app.projects = vec![
            ProjectSummary {
                id: "10001".into(),
                key: "ENG".into(),
                name: "Core Platform".into(),
                project_type: "software".into(),
                lead_name: Some("Alex Rivera".into()),
                avatar_url: None,
                pinned: true,
            },
            ProjectSummary {
                id: "10002".into(),
                key: "INFRA".into(),
                name: "Cloud Infrastructure".into(),
                project_type: "software".into(),
                lead_name: Some("Priya Nair".into()),
                avatar_url: None,
                pinned: false,
            },
        ];

        app.boards = vec![
            BoardSummary {
                id: 11,
                name: "Platform Core — Sprint 42".into(),
                board_type: "scrum".into(),
                project_key: Some("ENG".into()),
                project_name: Some("Core Platform".into()),
                columns_fallback: false,
                columns: vec![
                    BoardColumn {
                        name: "To Do".into(),
                        status_ids: vec!["to_do".into()],
                        status_names: vec!["To Do".into()],
                        category_hint: StatusCategory::Todo,
                    },
                    BoardColumn {
                        name: "In Progress".into(),
                        status_ids: vec!["in_progress".into()],
                        status_names: vec!["In Progress".into()],
                        category_hint: StatusCategory::InProgress,
                    },
                    BoardColumn {
                        name: "In Review".into(),
                        status_ids: vec!["in_review".into()],
                        status_names: vec!["In Review".into()],
                        category_hint: StatusCategory::InProgress,
                    },
                    BoardColumn {
                        name: "Done".into(),
                        status_ids: vec!["done".into()],
                        status_names: vec!["Done".into()],
                        category_hint: StatusCategory::Done,
                    },
                ],
            },
            BoardSummary {
                id: 24,
                name: "DC Ops Kanban".into(),
                board_type: "kanban".into(),
                project_key: Some("INFRA".into()),
                project_name: Some("Cloud Infrastructure".into()),
                columns_fallback: false,
                columns: vec![],
            },
        ];
        app.board_site_ids = vec!["acme-cloud".into(), "acme-dc".into()];

        app.sprints = vec![
            SprintSummary {
                id: 42,
                board_id: 11,
                origin_board_id: None,
                name: "Sprint 42 — Core Scale".into(),
                state: "active".into(),
                start_date: Some("2025-11-10".into()),
                end_date: Some("2025-11-24".into()),
                goal: Some("Zero-downtime multi-region failover & FTS5 query latency <15ms".into()),
            },
            SprintSummary {
                id: 43,
                board_id: 11,
                origin_board_id: None,
                name: "Sprint 43 — Hardening".into(),
                state: "future".into(),
                start_date: Some("2025-11-25".into()),
                end_date: Some("2025-12-09".into()),
                goal: None,
            },
        ];

        let issues = vec![
            make_issue(SampleIssueSpec {
                key: "ENG-101",
                summary: "Blue/green EU gateway cutover",
                status_name: "In Progress",
                cat: StatusCategory::InProgress,
                priority: "Highest",
                issue_type: "Story",
                assignee: alex.clone(),
                points: 5.0,
                comments: 4,
                attachments: 2,
                labels: &["gateway", "reliability", "q4"],
            }),
            make_issue(SampleIssueSpec {
                key: "ENG-102",
                summary: "Token-bucket GraphQL limiter",
                status_name: "To Do",
                cat: StatusCategory::Todo,
                priority: "High",
                issue_type: "Story",
                assignee: maya.clone(),
                points: 3.0,
                comments: 2,
                attachments: 1,
                labels: &["edge", "security"],
            }),
            make_issue(SampleIssueSpec {
                key: "ENG-103",
                summary: "Fix FTS5 WAL burst sync stall",
                status_name: "To Do",
                cat: StatusCategory::Todo,
                priority: "High",
                issue_type: "Bug",
                assignee: liam.clone(),
                points: 2.0,
                comments: 3,
                attachments: 0,
                labels: &["sqlite", "perf"],
            }),
            make_issue(SampleIssueSpec {
                key: "ENG-104",
                summary: "Cloud OAuth + DC health probe",
                status_name: "In Progress",
                cat: StatusCategory::InProgress,
                priority: "High",
                issue_type: "Task",
                assignee: priya.clone(),
                points: 3.0,
                comments: 5,
                attachments: 1,
                labels: &["auth", "federation"],
            }),
            make_issue(SampleIssueSpec {
                key: "ENG-105",
                summary: "OTel spans for webhook retries",
                status_name: "In Review",
                cat: StatusCategory::InProgress,
                priority: "Medium",
                issue_type: "Story",
                assignee: maya.clone(),
                points: 3.0,
                comments: 6,
                attachments: 1,
                labels: &["observability"],
            }),
            make_issue(SampleIssueSpec {
                key: "ENG-106",
                summary: "Rotate SAML certs on DC nodes",
                status_name: "In Review",
                cat: StatusCategory::InProgress,
                priority: "High",
                issue_type: "Task",
                assignee: liam.clone(),
                points: 2.0,
                comments: 2,
                attachments: 0,
                labels: &["security", "dc"],
            }),
            make_issue(SampleIssueSpec {
                key: "ENG-107",
                summary: "Markdown export for Wiki v2",
                status_name: "Done",
                cat: StatusCategory::Done,
                priority: "Medium",
                issue_type: "Story",
                assignee: alex.clone(),
                points: 3.0,
                comments: 4,
                attachments: 1,
                labels: &["confluence", "cli"],
            }),
            make_issue(SampleIssueSpec {
                key: "ENG-108",
                summary: "Trim npm binary cold-start",
                status_name: "Done",
                cat: StatusCategory::Done,
                priority: "Low",
                issue_type: "Task",
                assignee: priya.clone(),
                points: 2.0,
                comments: 1,
                attachments: 0,
                labels: &["release", "npm"],
            }),
        ];

        app.board_issues = issues.clone();
        app.issues = issues.clone();
        app.issue_site_ids = vec![
            "acme-cloud".into(),
            "acme-cloud".into(),
            "acme-cloud".into(),
            "acme-cloud".into(),
            "acme-cloud".into(),
            "acme-dc".into(),
            "acme-cloud".into(),
            "acme-dc".into(),
        ];

        app.my_issues = vec![issues[0].clone(), issues[2].clone(), issues[6].clone()];
        app.my_issue_site_labels = vec![
            Some("Acme Cloud".into()),
            Some("Acme Cloud".into()),
            Some("Acme DC".into()),
        ];

        app.active_issue = Some(IssueDetail {
            summary: issues[0].clone(),
            custom_fields: Default::default(),
            description_raw: String::new(),
            description_markdown:
                "Roll out weighted DNS cutover across `eu-central-1` with automated rollback triggers."
                    .into(),
            description_blocks: vec![
                DocBlock::Panel {
                    kind: PanelKind::Info,
                    title: Some("Cutover Guardrails".into()),
                    blocks: vec![DocBlock::Paragraph {
                        spans: vec![
                            plain("Keep p99 latency below "),
                            bold("45ms"),
                            plain(" and error budget burn <0.1% during canary ramp. See "),
                            link(
                                "Migration Runbook",
                                "https://acme.atlassian.net/wiki/spaces/ENG/pages/40211",
                            ),
                            plain("."),
                        ],
                    }],
                },
                DocBlock::Heading {
                    level: 2,
                    spans: vec![plain("Rollout Checklist")],
                },
                DocBlock::TaskList {
                    items: vec![
                        TaskItem {
                            checked: true,
                            content: vec![plain("Pre-warm Envoy clusters & validate mTLS certs")],
                        },
                        TaskItem {
                            checked: true,
                            content: vec![
                                plain("Shift 25% canary traffic via "),
                                code("gatewayctl route --weight 25"),
                            ],
                        },
                        TaskItem {
                            checked: false,
                            content: vec![
                                plain("Promote to 100% and archive legacy DC pool "),
                                InlineNode::IssueRef {
                                    key: "ENG-104".into(),
                                },
                            ],
                        },
                    ],
                },
            ],
            fix_versions: vec!["v2.14.0".into()],
            components: vec!["Edge Gateway".into(), "Traffic Mesh".into()],
            subtasks: vec![
                SubtaskSummary {
                    key: "ENG-109".into(),
                    summary: "Verify synthetic health checks on eu-central-1b".into(),
                    status: IssueStatus {
                        id: "done".into(),
                        name: "Done".into(),
                        category: StatusCategory::Done,
                    },
                    issue_type: "Sub-task".into(),
                    assignee_name: Some("Maya Chen".into()),
                },
                SubtaskSummary {
                    key: "ENG-110".into(),
                    summary: "Automate DNS weight rollback on 5xx spike".into(),
                    status: IssueStatus {
                        id: "in_progress".into(),
                        name: "In Progress".into(),
                        category: StatusCategory::InProgress,
                    },
                    issue_type: "Sub-task".into(),
                    assignee_name: Some("Alex Rivera".into()),
                },
            ],
            linked_issues: vec![],
            linked_pages: vec![LinkedConfluencePage {
                page_id: "40211".into(),
                title: "Zero-Downtime Migration Runbook".into(),
                space_key: Some("ENG".into()),
                web_url: "https://acme.atlassian.net/wiki/spaces/ENG/pages/40211".into(),
            }],
            attachments: vec![
                AttachmentItem {
                    id: "att-1".into(),
                    filename: "eu-gateway-topology.png".into(),
                    mime_type: "image/png".into(),
                    size: 184_320,
                    author_name: Some("Alex Rivera".into()),
                    created_at: "2025-11-18T11:30:00Z".into(),
                    content_url:
                        "https://acme.atlassian.net/rest/api/3/attachment/content/att-1".into(),
                    thumbnail_url: None,
                },
                AttachmentItem {
                    id: "att-2".into(),
                    filename: "canary-latency-p99.csv".into(),
                    mime_type: "text/csv".into(),
                    size: 42_110,
                    author_name: Some("Maya Chen".into()),
                    created_at: "2025-11-19T09:05:00Z".into(),
                    content_url:
                        "https://acme.atlassian.net/rest/api/3/attachment/content/att-2".into(),
                    thumbnail_url: None,
                },
            ],
            comments: vec![
                IssueComment {
                    id: "c-1".into(),
                    issue_key: "ENG-101".into(),
                    author: maya.clone(),
                    body_raw: String::new(),
                    body_markdown:
                        "Canary at 25% held steady at 18ms p99 over the last 4 hours.".into(),
                    blocks: vec![DocBlock::Paragraph {
                        spans: vec![plain(
                            "Canary at 25% held steady at 18ms p99 over the last 4 hours.",
                        )],
                    }],
                    created_at: "2025-11-19T12:10:00Z".into(),
                    updated_at: "2025-11-19T12:10:00Z".into(),
                },
                IssueComment {
                    id: "c-2".into(),
                    issue_key: "ENG-101".into(),
                    author: priya.clone(),
                    body_raw: String::new(),
                    body_markdown:
                        "Confirmed Data Center mirror replication lag is <120ms across both regions."
                            .into(),
                    blocks: vec![DocBlock::Paragraph {
                        spans: vec![plain(
                            "Confirmed Data Center mirror replication lag is <120ms across both regions.",
                        )],
                    }],
                    created_at: "2025-11-19T14:05:00Z".into(),
                    updated_at: "2025-11-19T14:05:00Z".into(),
                },
            ],
            incomplete: vec![],
        });

        // Confluence Spaces & Hierarchical Page Tree
        app.spaces = vec![
            SpaceSummary {
                id: "sp-eng".into(),
                key: "ENG".into(),
                name: "Engineering".into(),
                space_type: "global".into(),
                homepage_id: Some("40200".into()),
                description: Some("Architecture & Runbooks".into()),
                web_url: "https://acme.atlassian.net/wiki/spaces/ENG".into(),
                pinned: true,
            },
            SpaceSummary {
                id: "sp-ops".into(),
                key: "OPS".into(),
                name: "DC Operations".into(),
                space_type: "global".into(),
                homepage_id: Some("50100".into()),
                description: Some("On-prem Data Center playbooks".into()),
                web_url: "https://wiki.acme.internal/display/OPS".into(),
                pinned: false,
            },
        ];
        app.space_site_ids = vec!["acme-cloud".into(), "acme-dc".into()];

        let root_arch = PageSummary {
            id: "40200".into(),
            space_id: "sp-eng".into(),
            space_key: "ENG".into(),
            parent_id: None,
            title: "System Architecture".into(),
            status: "current".into(),
            version_number: 14,
            author_id: None,
            author_name: Some("Alex Rivera".into()),
            updated_at: "2025-11-19T13:45:00Z".into(),
            position: 0,
            has_children: Some(true),
            web_url: "https://acme.atlassian.net/wiki/spaces/ENG/pages/40200".into(),
        };
        let child_runbook = PageSummary {
            id: "40211".into(),
            space_id: "sp-eng".into(),
            space_key: "ENG".into(),
            parent_id: Some("40200".into()),
            title: "Zero-Downtime Migration Runbook".into(),
            status: "current".into(),
            version_number: 9,
            author_id: None,
            author_name: Some("Alex Rivera".into()),
            updated_at: "2025-11-19T14:20:00Z".into(),
            position: 0,
            has_children: Some(false),
            web_url: "https://acme.atlassian.net/wiki/spaces/ENG/pages/40211".into(),
        };
        let child_gateway = PageSummary {
            id: "40212".into(),
            space_id: "sp-eng".into(),
            space_key: "ENG".into(),
            parent_id: Some("40200".into()),
            title: "API Gateway & Rate Limits".into(),
            status: "current".into(),
            version_number: 6,
            author_id: None,
            author_name: Some("Maya Chen".into()),
            updated_at: "2025-11-18T16:10:00Z".into(),
            position: 1,
            has_children: Some(false),
            web_url: "https://acme.atlassian.net/wiki/spaces/ENG/pages/40212".into(),
        };
        let root_oncall = PageSummary {
            id: "40230".into(),
            space_id: "sp-eng".into(),
            space_key: "ENG".into(),
            parent_id: None,
            title: "Incident Response Playbook".into(),
            status: "current".into(),
            version_number: 11,
            author_id: None,
            author_name: Some("Priya Nair".into()),
            updated_at: "2025-11-17T08:00:00Z".into(),
            position: 1,
            has_children: Some(true),
            web_url: "https://acme.atlassian.net/wiki/spaces/ENG/pages/40230".into(),
        };

        app.my_pages = vec![
            child_runbook.clone(),
            child_gateway.clone(),
            root_oncall.clone(),
        ];
        app.my_page_site_labels = vec![
            Some("Acme Cloud".into()),
            Some("Acme Cloud".into()),
            Some("Acme DC".into()),
        ];

        let tree_site = app.tree_site(&ui);
        app.root_pages_by_space.insert(
            SiteKey::new(&tree_site, "ENG"),
            vec![root_arch, root_oncall],
        );
        app.page_children_map.insert(
            SiteKey::new(&tree_site, "40200"),
            vec![child_runbook.clone(), child_gateway],
        );
        app.expanded_pages.insert(SiteKey::new(&tree_site, "40200"));

        app.active_page = Some(PageDetail {
            summary: child_runbook,
            ancestors: vec![PageAncestor {
                id: "40200".into(),
                title: "System Architecture".into(),
            }],
            labels: vec!["runbook".into(), "gateway".into(), "sre".into()],
            body_raw: String::new(),
            body_representation: "atlas_doc_format".into(),
            body_markdown: String::new(),
            blocks: vec![
                DocBlock::Panel {
                    kind: PanelKind::Success,
                    title: Some("Production Verified — Sprint 42".into()),
                    blocks: vec![DocBlock::Paragraph {
                        spans: vec![
                            plain("Validated against "),
                            InlineNode::IssueRef {
                                key: "ENG-101".into(),
                            },
                            plain(" and "),
                            InlineNode::IssueRef {
                                key: "ENG-104".into(),
                            },
                            plain(" across Acme Cloud & Acme DC clusters."),
                        ],
                    }],
                },
                DocBlock::Heading {
                    level: 1,
                    spans: vec![plain("1. Traffic Shift Sequence")],
                },
                DocBlock::Table {
                    headers: vec![
                        vec![bold("Stage")],
                        vec![bold("Weight")],
                        vec![bold("SLO Gate")],
                        vec![bold("Owner")],
                    ],
                    rows: vec![
                        vec![
                            vec![plain("Canary")],
                            vec![code("25%")],
                            vec![plain("p99 <40ms")],
                            vec![plain("Maya C.")],
                        ],
                        vec![
                            vec![plain("Half Ramp")],
                            vec![code("50%")],
                            vec![plain("WAL <150ms")],
                            vec![plain("Alex R.")],
                        ],
                        vec![
                            vec![plain("Cutover")],
                            vec![code("100%")],
                            vec![plain("Zero 5xx")],
                            vec![plain("Priya N.")],
                        ],
                    ],
                },
                DocBlock::Heading {
                    level: 2,
                    spans: vec![plain("2. Verification Command")],
                },
                DocBlock::CodeBlock {
                    language: Some("bash".into()),
                    code: "jira transition ENG-101 \"In Review\"\nconf view 40211 --json | jq '.version'".into(),
                },
            ],
            toc: vec![
                TocEntry {
                    level: 1,
                    text: "1. Traffic Shift Sequence".into(),
                    line_hint: 5,
                },
                TocEntry {
                    level: 2,
                    text: "2. Verification Command".into(),
                    line_hint: 14,
                },
                TocEntry {
                    level: 2,
                    text: "3. Rollback Triggers".into(),
                    line_hint: 20,
                },
            ],
            attachments: vec![],
            comments: vec![ConfluenceComment {
                id: "cc-1".into(),
                page_id: "40211".into(),
                author_id: None,
                author_name: "Liam Brooks".into(),
                body_raw: String::new(),
                body_markdown: "Updated rollback command for secondary Data Center pool.".into(),
                blocks: vec![DocBlock::Paragraph {
                    spans: vec![plain(
                        "Updated rollback command for secondary Data Center pool.",
                    )],
                }],
                created_at: "2025-11-19T13:55:00Z".into(),
            }],
            linked_issue_keys: vec!["ENG-101".into(), "ENG-104".into()],
            incomplete: vec![],
        });

        app.search_hits = vec![
            UnifiedSearchHit {
                kind: SearchHitKind::JiraIssue,
                id_or_key: "ENG-101".into(),
                container: "ENG".into(),
                title: "Blue/green EU gateway cutover".into(),
                snippet: "Roll out weighted DNS cutover across eu-central-1 with automated rollback triggers.".into(),
                status_or_version: "In Progress".into(),
                updated_at: "2025-11-19T14:22:00Z".into(),
                web_url: "https://acme.atlassian.net/browse/ENG-101".into(),
            },
            UnifiedSearchHit {
                kind: SearchHitKind::ConfluencePage,
                id_or_key: "40211".into(),
                container: "ENG".into(),
                title: "Zero-Downtime Migration Runbook".into(),
                snippet: "Validated against ENG-101 and ENG-104 across Acme Cloud & Acme DC clusters.".into(),
                status_or_version: "v9".into(),
                updated_at: "2025-11-19T14:20:00Z".into(),
                web_url: "https://acme.atlassian.net/wiki/spaces/ENG/pages/40211".into(),
            },
            UnifiedSearchHit {
                kind: SearchHitKind::JiraIssue,
                id_or_key: "ENG-104".into(),
                container: "ENG".into(),
                title: "Cloud OAuth + DC health probe".into(),
                snippet: "Unified health probe validating multi-region gateway failover targets.".into(),
                status_or_version: "In Progress".into(),
                updated_at: "2025-11-19T11:05:00Z".into(),
                web_url: "https://acme.atlassian.net/browse/ENG-104".into(),
            },
            UnifiedSearchHit {
                kind: SearchHitKind::ConfluencePage,
                id_or_key: "40212".into(),
                container: "ENG".into(),
                title: "API Gateway & Rate Limits".into(),
                snippet: "Token-bucket limiter defaults and per-tenant burst quotas for EU gateway.".into(),
                status_or_version: "v6".into(),
                updated_at: "2025-11-18T16:10:00Z".into(),
                web_url: "https://acme.atlassian.net/wiki/spaces/ENG/pages/40212".into(),
            },
        ];
        app.search_hit_site_labels = vec![
            Some("Acme Cloud".into()),
            Some("Acme Cloud".into()),
            Some("Acme DC".into()),
            Some("Acme Cloud".into()),
        ];

        app.cache_counts = CacheCounts {
            projects: 6,
            boards: 4,
            issues: 142,
            spaces: 5,
            pages: 89,
        };

        Self {
            _tmp: tmp,
            _sync_rx: sync_rx,
            app,
            ui,
        }
    }
}

#[test]
fn snapshot_board_kanban_120x36() {
    let mut fx = SnapshotFixture::new();
    fx.app.persona = Persona::Jira;
    fx.ui.active_tab = WorkspaceTab::Board;
    fx.ui.focus = PaneFocus::Main;
    fx.ui.show_nav_rail = false;
    fx.ui.board_ui.selected_col = 1;
    fx.ui.board_ui.selected_row = 0;
    fx.ui.board_ui.drawer_open = false;
    let rendered = render_snapshot(&fx.app, &mut fx.ui, 120, 36);
    insta::assert_snapshot!(rendered);
}

#[test]
fn snapshot_issues_split_detail_120x36() {
    let mut fx = SnapshotFixture::new();
    fx.app.persona = Persona::Jira;
    fx.ui.active_tab = WorkspaceTab::Issues;
    fx.ui.show_nav_rail = true;
    fx.ui.focus = PaneFocus::Main;
    fx.ui.issue_ui.selected_issue = 0;
    fx.ui.issue_ui.jql.text =
        "project = ENG AND sprint in openSprints() ORDER BY priority DESC".into();
    let rendered = render_snapshot(&fx.app, &mut fx.ui, 120, 36);
    insta::assert_snapshot!(rendered);
}

#[test]
fn snapshot_issues_narrow_80x24() {
    let mut fx = SnapshotFixture::new();
    fx.app.persona = Persona::Jira;
    fx.ui.active_tab = WorkspaceTab::Issues;
    fx.ui.show_nav_rail = true;
    fx.ui.focus = PaneFocus::Main;
    fx.ui.issue_ui.selected_issue = 0;
    fx.ui.issue_ui.jql.text = "project = ENG ORDER BY priority DESC".into();
    let rendered = render_snapshot(&fx.app, &mut fx.ui, 80, 24);
    insta::assert_snapshot!(rendered);
}

#[test]
fn snapshot_my_work_tab_120x36() {
    let mut fx = SnapshotFixture::new();
    fx.app.persona = Persona::Jira;
    fx.ui.active_tab = WorkspaceTab::MyWork;
    fx.ui.focus = PaneFocus::Main;
    let rendered = render_snapshot(&fx.app, &mut fx.ui, 120, 36);
    insta::assert_snapshot!(rendered);
}

#[test]
fn snapshot_confluence_wiki_page_120x36() {
    let mut fx = SnapshotFixture::new();
    fx.app.persona = Persona::Confluence;
    fx.ui.active_tab = WorkspaceTab::Confluence;
    fx.ui.show_nav_rail = true;
    fx.ui.confluence_ui.selected_space = 0;
    fx.ui.confluence_ui.selected_tree_row = 1;
    fx.ui.confluence_ui.toc_open = true;
    fx.ui.focus = PaneFocus::Main;
    let rendered = render_snapshot(&fx.app, &mut fx.ui, 120, 36);
    insta::assert_snapshot!(rendered);
}

#[test]
fn snapshot_search_unified_120x36() {
    let mut fx = SnapshotFixture::new();
    fx.app.persona = Persona::Jira;
    fx.ui.active_tab = WorkspaceTab::Search;
    fx.ui.focus = PaneFocus::Main;
    fx.ui.search_ui.query.text = "gateway cutover".into();
    fx.ui.search_ui.selected_hit = 0;
    fx.ui.search_ui.is_remote = false;
    let rendered = render_snapshot(&fx.app, &mut fx.ui, 120, 36);
    insta::assert_snapshot!(rendered);
}

#[test]
fn snapshot_directory_projects_spaces_120x36() {
    let mut fx = SnapshotFixture::new();
    fx.app.persona = Persona::Jira;
    fx.ui.active_tab = WorkspaceTab::Directory;
    fx.ui.focus = PaneFocus::Main;
    let rendered = scrub_pkg_version(&render_snapshot(&fx.app, &mut fx.ui, 120, 36));
    insta::assert_snapshot!(rendered);
}

#[test]
fn snapshot_overlay_command_palette_120x36() {
    let mut fx = SnapshotFixture::new();
    fx.app.persona = Persona::Jira;
    fx.ui.active_tab = WorkspaceTab::Issues;
    let mut palette = CommandPalette::new();
    palette.selected = 2;
    fx.ui.overlays = vec![Overlay::CommandPalette(palette)];
    let rendered = render_snapshot(&fx.app, &mut fx.ui, 120, 36);
    insta::assert_snapshot!(rendered);
}

#[test]
fn snapshot_overlay_site_switcher_120x36() {
    let mut fx = SnapshotFixture::new();
    fx.app.persona = Persona::Jira;
    fx.ui.active_tab = WorkspaceTab::Issues;
    let mut ov = SiteSwitcherOverlay::new(vec![
        SiteSwitcherEntry {
            site_id: "acme-cloud".into(),
            name: "Acme Cloud".into(),
            site_url: "https://acme.atlassian.net".into(),
            deployment_label: "Cloud".into(),
            auth_label: "Cloud OAuth".into(),
            enabled: true,
            is_active: false,
            issue_count: 98,
            page_count: 64,
        },
        SiteSwitcherEntry {
            site_id: "acme-dc".into(),
            name: "Acme DC".into(),
            site_url: "https://jira.acme.internal".into(),
            deployment_label: "Data Center".into(),
            auth_label: "Data Center".into(),
            enabled: true,
            is_active: false,
            issue_count: 44,
            page_count: 25,
        },
    ]);
    ov.selected = 0;
    fx.ui.overlays = vec![Overlay::site_switcher(ov)];
    let rendered = render_snapshot(&fx.app, &mut fx.ui, 120, 36);
    insta::assert_snapshot!(rendered);
}

#[test]
fn snapshot_overlay_transition_picker_120x36() {
    let mut fx = SnapshotFixture::new();
    fx.app.persona = Persona::Jira;
    fx.ui.active_tab = WorkspaceTab::Issues;
    let mut tr = TransitionOverlay::new("ENG-101");
    tr.set_transitions(vec![
        IssueTransition {
            id: "21".into(),
            name: "In Review".into(),
            to_status: IssueStatus {
                id: "in_review".into(),
                name: "In Review".into(),
                category: StatusCategory::InProgress,
            },
        },
        IssueTransition {
            id: "31".into(),
            name: "Done".into(),
            to_status: IssueStatus {
                id: "done".into(),
                name: "Done".into(),
                category: StatusCategory::Done,
            },
        },
        IssueTransition {
            id: "11".into(),
            name: "Move Back to To Do".into(),
            to_status: IssueStatus {
                id: "to_do".into(),
                name: "To Do".into(),
                category: StatusCategory::Todo,
            },
        },
    ]);
    tr.selected = 0;
    fx.ui.overlays = vec![Overlay::Transition(tr)];
    let rendered = render_snapshot(&fx.app, &mut fx.ui, 120, 36);
    insta::assert_snapshot!(rendered);
}

#[test]
fn snapshot_overlay_settings_120x36() {
    let mut fx = SnapshotFixture::new();
    fx.app.persona = Persona::Jira;
    fx.ui.active_tab = WorkspaceTab::Issues;
    let mut settings = SettingsOverlay::from_config(&fx.app, &fx.ui);
    settings.image_protocol_label = Some("Auto (Kitty)".into());
    settings.selected = 3;
    fx.ui.overlays = vec![Overlay::Settings(settings)];
    let rendered = scrub_settings_config_path(&render_snapshot(&fx.app, &mut fx.ui, 120, 36));
    insta::assert_snapshot!(rendered);
}

#[test]
fn snapshot_overlay_help_120x36() {
    let mut fx = SnapshotFixture::new();
    fx.app.persona = Persona::Jira;
    fx.ui.active_tab = WorkspaceTab::Issues;
    fx.ui.overlays = vec![Overlay::Help];
    let rendered = render_snapshot(&fx.app, &mut fx.ui, 120, 36);
    insta::assert_snapshot!(rendered);
}

#[test]
fn snapshot_overlay_theme_picker_120x36() {
    let mut fx = SnapshotFixture::new();
    fx.app.persona = Persona::Jira;
    fx.ui.active_tab = WorkspaceTab::Issues;
    let catalog = bitefoundry_theme::discover_themes(&[]);
    let picker = bitefoundry_theme::ThemePickerState::new(catalog, "midnight-dark");
    fx.ui.overlays = vec![Overlay::ThemePicker(Box::new(picker))];
    let rendered = render_snapshot(&fx.app, &mut fx.ui, 120, 36);
    insta::assert_snapshot!(rendered);
}
