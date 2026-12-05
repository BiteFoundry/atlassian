use std::{
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

use bitefoundry_runtime::daemon::{
    connect_ipc, dir_short_hash, read_json_or_clean, read_limited_line,
    select_unix_socket_path_with_xdg, write_json_line, AuthenticatedRequest, DaemonRequest,
    DaemonResponse, DaemonRuntimeInfo, StartupLockGuard, DEFAULT_LOCK_STALE_AGE,
    DEFAULT_MAX_IPC_FRAME_BYTES,
};
use tokio::io::{AsyncBufReadExt, BufReader};

use super::*;
use crate::{atlassian::SiteClientPool, storage::Storage, sync};

fn daemon_paths_from_data_dir(dir: &Path) -> DaemonPaths {
    DaemonPaths::prefixed(dir, "atlassian")
}

struct TestDaemonHarness {
    _dir: tempfile::TempDir,
    paths: DaemonPaths,
    cmd_rx: mpsc::UnboundedReceiver<SyncCommand>,
    engine_event_tx: mpsc::UnboundedSender<CoreEvent>,
    handle: Option<tokio::task::JoinHandle<Result<()>>>,
}

impl TestDaemonHarness {
    async fn start(profile: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let paths = daemon_paths_from_data_dir(dir.path());
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel::<SyncCommand>();
        let (engine_event_tx, engine_event_rx) = mpsc::unbounded_channel::<CoreEvent>();
        let sync_ctrl = SyncController::from_channels(cmd_tx);

        let task_paths = paths.clone();
        let prof = profile.to_string();
        let storage = Storage::open_in_memory().unwrap();
        let handle = tokio::spawn(async move {
            run_daemon_with_engine(
                task_paths,
                prof,
                "https://acme.atlassian.net".to_string(),
                storage,
                sync_ctrl,
                engine_event_rx,
                false,
            )
            .await
        });

        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if paths.state_file.exists() && is_daemon_alive_fast_at(&paths, profile) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        Self {
            _dir: dir,
            paths,
            cmd_rx,
            engine_event_tx,
            handle: Some(handle),
        }
    }

    async fn wait_exit(&mut self) -> Result<()> {
        if let Some(handle) = self.handle.take() {
            handle.await??;
        }
        Ok(())
    }
}

impl Drop for TestDaemonHarness {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            handle.abort();
        }
    }
}

fn daemon_test_pool(
    sites: Vec<crate::config::SiteProfile>,
    logged_in: &[&str],
) -> (tempfile::TempDir, SiteClientPool) {
    use crate::auth::StoredCredentials;
    let dir = tempfile::tempdir().unwrap();
    let cred_path = dir.path().join("credentials.json");
    for site in &sites {
        if logged_in.contains(&site.id.as_str()) {
            AuthManager::for_account(&site.account_id)
                .with_fallback_path(cred_path.clone())
                .save_credentials(&StoredCredentials::ApiToken {
                    site_url: site.site_url.clone(),
                    email: "me@example.com".into(),
                    api_token: "tok".into(),
                    deployment: site.deployment,
                })
                .unwrap();
        }
    }
    let cfg = AppConfig {
        sites,
        ..AppConfig::default()
    };
    let pool = SiteClientPool::from_config_with_options(&cfg, Some(cred_path), None, None).unwrap();
    (dir, pool)
}

fn daemon_test_site(id: &str, cloud_id: Option<&str>) -> crate::config::SiteProfile {
    crate::config::SiteProfile {
        id: id.into(),
        name: id.into(),
        site_url: format!("https://{id}.atlassian.net"),
        account_id: id.into(),
        cloud_id: cloud_id.map(str::to_string),
        ..Default::default()
    }
}

#[test]
fn daemon_mode_is_multi_for_two_logged_in_sites() {
    let (_dir, pool) = daemon_test_pool(
        vec![
            daemon_test_site("acme", None),
            daemon_test_site("beta", None),
        ],
        &["acme", "beta"],
    );
    match plan_daemon_mode(&pool) {
        DaemonMode::Multi(targets) => {
            let ids: Vec<&str> = targets.iter().map(|t| t.site_id.as_str()).collect();
            assert_eq!(ids, ["acme", "beta"]);
        }
        _ => panic!("two logged-in sites must run the multi-site engine"),
    }
}

#[test]
fn daemon_mode_single_uses_pool_client_with_cloud_id() {
    let (_dir, pool) = daemon_test_pool(
        vec![
            daemon_test_site("acme", Some("cloud-123")),
            daemon_test_site("beta", None),
        ],
        &["acme"],
    );
    match plan_daemon_mode(&pool) {
        DaemonMode::Single(client) => {
            assert_eq!(client.site_id(), "acme");
            assert_eq!(client.cloud_id(), Some("cloud-123"));
        }
        _ => panic!("one logged-in site must run the single-site engine"),
    }
}

#[test]
fn daemon_mode_not_logged_in_when_no_site_has_credentials() {
    let (_dir, pool) = daemon_test_pool(
        vec![
            daemon_test_site("acme", None),
            daemon_test_site("beta", None),
        ],
        &[],
    );
    assert!(matches!(plan_daemon_mode(&pool), DaemonMode::NotLoggedIn));
}

#[test]
fn test_daemon_status_and_ipc_frame_serialization_roundtrip() {
    let status = DaemonStatus {
        running: true,
        pid: Some(4242),
        version: Some("0.1.1".into()),
        transport: Some("tcp".into()),
        endpoint: Some("127.0.0.1:54321".into()),
        profile: Some("work".into()),
        site_url: Some("https://acme.atlassian.net".into()),
        uptime_secs: Some(128),
        attached_clients: 2,
        sync_busy: false,
        sync_summary: "Synced 3 projects, 2 boards, 10 issues, 4 spaces".into(),
        last_sync_at: Some("2026-11-19T13:00:00Z".into()),
        last_error: None,
        sites: Vec::new(),
    };
    let encoded = serde_json::to_string(&status).unwrap();
    let decoded: DaemonStatus = serde_json::from_str(&encoded).unwrap();
    assert_eq!(decoded, status);

    let client_frame = AuthenticatedRequest::<SyncCommand, ()> {
        secret: "abcd".repeat(16),
        request: DaemonRequest::Nudge {
            cmd: Some(SyncCommand::RefreshBoard {
                board_id: 77,
                sprint_id: Some(12),
                site_id: None,
            }),
            focus: None,
        },
    };
    let cf_json = serde_json::to_string(&client_frame).unwrap();
    let cf_back: AuthenticatedRequest<SyncCommand, ()> = serde_json::from_str(&cf_json).unwrap();
    assert_eq!(cf_back.secret, client_frame.secret);
    assert!(matches!(
        cf_back.request,
        DaemonRequest::Nudge {
            cmd: Some(SyncCommand::RefreshBoard {
                board_id: 77,
                sprint_id: Some(12),
                site_id: None,
            }),
            ..
        }
    ));

    let stream_cmd = DaemonRequest::<SyncCommand, ()>::Command {
        cmd: SyncCommand::RefreshSpace {
            space_key: "ENG".into(),
            site_id: None,
        },
    };
    let sc_json = serde_json::to_string(&stream_cmd).unwrap();
    let sc_back: DaemonRequest<SyncCommand, ()> = serde_json::from_str(&sc_json).unwrap();
    assert!(matches!(
        sc_back,
        DaemonRequest::Command { cmd: SyncCommand::RefreshSpace { ref space_key, .. } } if space_key == "ENG"
    ));
    let ping_json = serde_json::to_string(&DaemonRequest::<SyncCommand, ()>::Ping).unwrap();
    let ping_back: DaemonRequest<SyncCommand, ()> = serde_json::from_str(&ping_json).unwrap();
    assert!(matches!(ping_back, DaemonRequest::Ping));

    let events = vec![
        CoreEvent::SyncStarted,
        CoreEvent::SyncFinished {
            summary: "Synced 1 projects, 1 boards, 2 issues, 1 spaces".into(),
        },
        CoreEvent::ProjectsUpdated {
            site_id: "default".into(),
            items: vec![ProjectSummary {
                id: "1".into(),
                key: "ENG".into(),
                name: "Engineering".into(),
                ..Default::default()
            }],
        },
        CoreEvent::BoardsUpdated {
            site_id: "default".into(),
            items: vec![BoardSummary {
                id: 10,
                name: "ENG Board".into(),
                ..Default::default()
            }],
        },
        CoreEvent::BoardIssuesUpdated {
            site_id: "default".into(),
            board_id: 10,
            sprint: Some(SprintSummary {
                id: 5,
                board_id: 10,
                name: "Sprint 5".into(),
                state: "active".into(),
                ..Default::default()
            }),
            issues: vec![],
        },
        CoreEvent::IssuesUpdated {
            site_id: "default".into(),
            issues: vec![],
        },
        CoreEvent::SpacesUpdated {
            site_id: "default".into(),
            items: vec![SpaceSummary {
                id: "sp-1".into(),
                key: "ENG".into(),
                name: "Engineering".into(),
                ..Default::default()
            }],
        },
        CoreEvent::SpacePagesUpdated {
            site_id: "default".into(),
            space_key: "ENG".into(),
            pages: vec![],
        },
        CoreEvent::SyncError("401 Unauthorized".into()),
    ];

    for ev in events {
        let sf = DaemonResponse::Event(WireCoreEvent::from(ev));
        let raw = serde_json::to_string(&sf).unwrap();
        let parsed: DaemonResponse<WireCoreEvent> = serde_json::from_str(&raw).unwrap();
        assert!(matches!(parsed, DaemonResponse::Event(_)));
    }
}

#[test]
fn wire_core_event_roundtrips_site_id() {
    let ev = CoreEvent::BoardsUpdated {
        site_id: "site-b".into(),
        items: vec![BoardSummary {
            id: 10,
            name: "B board".into(),
            ..Default::default()
        }],
    };
    let raw = serde_json::to_string(&DaemonResponse::Event(WireCoreEvent::from(ev))).unwrap();
    assert!(raw.contains("\"site_id\":\"site-b\""), "{raw}");
    let DaemonResponse::Event(wire) =
        serde_json::from_str::<DaemonResponse<WireCoreEvent>>(&raw).unwrap()
    else {
        panic!("expected event frame: {raw}");
    };
    match CoreEvent::from(wire) {
        CoreEvent::BoardsUpdated { site_id, items } => {
            assert_eq!(site_id, "site-b");
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].id, 10);
        }
        other => panic!("unexpected event: {other:?}"),
    }

    for ev in [
        CoreEvent::ProjectsUpdated {
            site_id: "site-a".into(),
            items: vec![],
        },
        CoreEvent::SpacesUpdated {
            site_id: "site-a".into(),
            items: vec![],
        },
    ] {
        let raw = serde_json::to_string(&WireCoreEvent::from(ev)).unwrap();
        let back: CoreEvent = serde_json::from_str::<WireCoreEvent>(&raw).unwrap().into();
        match back {
            CoreEvent::ProjectsUpdated { site_id, .. }
            | CoreEvent::SpacesUpdated { site_id, .. } => {
                assert_eq!(site_id, "site-a")
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }
}

#[test]
fn wire_core_event_accepts_legacy_shape() {
    let legacy_space = SpaceSummary {
        id: "sp-1".into(),
        key: "ENG".into(),
        name: "Engineering".into(),
        ..Default::default()
    };
    let raw = serde_json::json!({ "event": "spaces_updated", "payload": [legacy_space] });
    let wire: WireCoreEvent = serde_json::from_value(raw).unwrap();
    match CoreEvent::from(wire) {
        CoreEvent::SpacesUpdated { site_id, items } => {
            assert_eq!(site_id, "");
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].key, "ENG");
        }
        other => panic!("unexpected event: {other:?}"),
    }
    let raw = r#"{"event":"projects_updated","payload":[]}"#;
    let wire: WireCoreEvent = serde_json::from_str(raw).unwrap();
    assert!(matches!(
        CoreEvent::from(wire),
        CoreEvent::ProjectsUpdated { ref site_id, ref items } if site_id.is_empty() && items.is_empty()
    ));
}

#[test]
fn group_rows_by_site_keeps_site_and_row_order() {
    let grouped = group_rows_by_site(vec![
        ("b".to_string(), 1),
        ("a".to_string(), 2),
        ("b".to_string(), 3),
    ]);
    assert_eq!(
        grouped,
        vec![("b".to_string(), vec![1, 3]), ("a".to_string(), vec![2])]
    );
}

#[tokio::test]
async fn test_read_limited_line_trims_crlf_and_enforces_frame_limit() {
    let mut ok_reader = BufReader::new(&b"{\"type\":\"pong\"}\r\n"[..]);
    let line = read_limited_line(&mut ok_reader).await.unwrap().unwrap();
    assert_eq!(line, "{\"type\":\"pong\"}");

    let oversized = vec![b'a'; DEFAULT_MAX_IPC_FRAME_BYTES + 16];
    let mut bad_reader = BufReader::new(oversized.as_slice());
    let err = read_limited_line(&mut bad_reader).await.unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);
}

#[tokio::test]
async fn test_daemon_lifecycle_auth_and_graceful_shutdown() {
    let mut harness = TestDaemonHarness::start("work").await;

    assert!(is_daemon_alive_fast_at(&harness.paths, "work"));
    assert!(is_daemon_alive_fast_at(&harness.paths, ""));
    assert!(!is_daemon_alive_fast_at(&harness.paths, "other"));

    let status = query_daemon_status_at(&harness.paths).await.unwrap();
    assert!(status.running);
    assert_eq!(status.pid, Some(std::process::id()));
    assert_eq!(status.version.as_deref(), Some(env!("CARGO_PKG_VERSION")));
    assert_eq!(status.profile.as_deref(), Some("work"));
    assert_eq!(
        status.site_url.as_deref(),
        Some("https://acme.atlassian.net")
    );
    assert_eq!(status.attached_clients, 0);

    let info = read_json_or_clean::<DaemonRuntimeInfo>(&harness.paths.state_file).unwrap();
    assert_eq!(info.secret.len(), 64);
    let stream = connect_ipc(
        &ipc_config(),
        &info.transport,
        &info.endpoint,
        Duration::from_millis(500),
    )
    .await
    .unwrap();
    let (read_half, mut write_half) = tokio::io::split(stream);
    write_json_line(
        &mut write_half,
        &AuthenticatedRequest::<SyncCommand, ()> {
            secret: "0".repeat(64),
            request: DaemonRequest::Status,
        },
    )
    .await
    .unwrap();
    let mut lines = BufReader::new(read_half).lines();
    let resp_line = lines.next_line().await.unwrap().unwrap();
    let resp: DaemonResponse<WireCoreEvent> = serde_json::from_str(&resp_line).unwrap();
    assert!(matches!(resp, DaemonResponse::Error { ref message } if message == "unauthorized"));

    assert!(
        nudge_daemon_at(&harness.paths, Some(SyncCommand::RefreshAll))
            .await
            .unwrap()
    );
    let nudged = tokio::time::timeout(Duration::from_secs(1), harness.cmd_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(nudged, SyncCommand::RefreshAll);

    assert!(stop_daemon_at(&harness.paths).await.unwrap());
    harness.wait_exit().await.unwrap();

    assert!(!harness.paths.state_file.exists());
    assert!(!is_daemon_alive_fast_at(&harness.paths, "work"));
    let after = query_daemon_status_at(&harness.paths).await.unwrap();
    assert!(!after.running);
}

#[tokio::test]
async fn test_tui_attach_broadcast_and_disconnect_keeps_daemon_alive() {
    let mut harness = TestDaemonHarness::start("default").await;
    let cfg = AppConfig {
        profile: "default".into(),
        ..Default::default()
    };

    let mut conn = try_connect_tui_at(&cfg, &harness.paths)
        .await
        .expect("should attach to running daemon");
    assert!(conn.status.running);
    assert_eq!(conn.status.attached_clients, 1);

    let first_cmd = tokio::time::timeout(Duration::from_secs(1), harness.cmd_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(first_cmd, SyncCommand::NotifyUserActivity);

    assert!(conn.sync_ctrl.request(SyncCommand::RefreshSpace {
        space_key: "ENG".into(),
        site_id: None,
    }));
    let forwarded = tokio::time::timeout(Duration::from_secs(1), harness.cmd_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        forwarded,
        SyncCommand::RefreshSpace {
            space_key: "ENG".into(),
            site_id: None,
        }
    );

    harness
        .engine_event_tx
        .send(CoreEvent::SyncStarted)
        .unwrap();
    harness
        .engine_event_tx
        .send(CoreEvent::SyncFinished {
            summary: "Synced 2 projects, 1 boards, 5 issues, 1 spaces".into(),
        })
        .unwrap();

    let ev1 = tokio::time::timeout(Duration::from_secs(1), conn.events_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(ev1, CoreEvent::SyncStarted));

    let ev2 = tokio::time::timeout(Duration::from_secs(1), conn.events_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(ev2, CoreEvent::SyncFinished { .. }));

    let updated = query_daemon_status_at(&harness.paths).await.unwrap();
    assert!(!updated.sync_busy);
    assert_eq!(
        updated.sync_summary,
        "Synced 2 projects, 1 boards, 5 issues, 1 spaces"
    );
    assert!(updated.last_sync_at.is_some());

    let _ = conn.sync_ctrl.request(SyncCommand::Shutdown);
    drop(conn);

    let deadline = Instant::now() + Duration::from_secs(1);
    let mut detached = false;
    while Instant::now() < deadline {
        let st = query_daemon_status_at(&harness.paths).await.unwrap();
        assert!(st.running);
        if st.attached_clients == 0 {
            detached = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        detached,
        "attached_clients should return to 0 after disconnect"
    );

    assert!(stop_daemon_at(&harness.paths).await.unwrap());
    harness.wait_exit().await.unwrap();
}

#[test]
fn test_daemon_status_multi_site_serialization_roundtrip_and_backwards_compat() {
    let status = DaemonStatus {
        running: true,
        pid: Some(9001),
        version: Some(env!("CARGO_PKG_VERSION").into()),
        transport: Some("tcp".into()),
        endpoint: Some("127.0.0.1:55555".into()),
        profile: Some("default".into()),
        site_url: Some("https://acme.atlassian.net".into()),
        uptime_secs: Some(42),
        attached_clients: 1,
        sync_busy: false,
        sync_summary: "Synced 1/2 sites (2 projects, 1 boards, 5 issues, 1 spaces)".into(),
        last_sync_at: Some("2026-11-19T14:00:00Z".into()),
        last_error: None,
        sites: vec![
            DaemonSiteStatus {
                site_id: "acme-cloud".into(),
                name: "Acme Cloud".into(),
                site_url: "https://acme.atlassian.net".into(),
                last_sync_at: Some("2026-11-19T14:00:00Z".into()),
                last_error: None,
                circuit_open: false,
            },
            DaemonSiteStatus {
                site_id: "corp-dc".into(),
                name: "Corp Data Center".into(),
                site_url: "https://jira.corp.local".into(),
                last_sync_at: None,
                last_error: Some("HTTP 403 Forbidden".into()),
                circuit_open: true,
            },
        ],
    };

    let encoded = serde_json::to_string(&status).unwrap();
    let decoded: DaemonStatus = serde_json::from_str(&encoded).unwrap();
    assert_eq!(decoded, status);
    assert_eq!(decoded.sites.len(), 2);
    assert!(!decoded.sites[0].circuit_open);
    assert!(decoded.sites[1].circuit_open);

    let legacy_json = r#"{
        "running": true,
        "pid": 1234,
        "version": "0.2.0",
        "transport": "tcp",
        "endpoint": "127.0.0.1:12345",
        "profile": "default",
        "site_url": "https://acme.atlassian.net",
        "uptime_secs": 10,
        "attached_clients": 0,
        "sync_busy": false,
        "sync_summary": "",
        "last_sync_at": null,
        "last_error": null
    }"#;
    let legacy: DaemonStatus = serde_json::from_str(legacy_json).unwrap();
    assert!(legacy.running);
    assert!(legacy.sites.is_empty());

    let refresh_frame = AuthenticatedRequest::<SyncCommand, ()> {
        secret: "ab".repeat(32),
        request: DaemonRequest::Nudge {
            cmd: Some(SyncCommand::RefreshSite {
                site_id: "corp-dc".into(),
            }),
            focus: None,
        },
    };
    let raw = serde_json::to_string(&refresh_frame).unwrap();
    let parsed: AuthenticatedRequest<SyncCommand, ()> = serde_json::from_str(&raw).unwrap();
    assert!(matches!(
        parsed.request,
        DaemonRequest::Nudge {
            cmd: Some(SyncCommand::RefreshSite { ref site_id }),
            ..
        } if site_id == "corp-dc"
    ));
}

#[tokio::test]
async fn startup_lock_fails_instead_of_spinning_when_lock_cannot_be_removed() {
    let dir = tempfile::tempdir().unwrap();
    let lock_path = dir.path().join("daemon.lock");
    #[cfg(windows)]
    let _holder = {
        use std::fs::OpenOptions;
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ_WRITE: u32 = 0x1 | 0x2;
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .share_mode(FILE_SHARE_READ_WRITE)
            .open(&lock_path)
            .unwrap()
    };
    #[cfg(not(windows))]
    fs::create_dir(&lock_path).unwrap();

    let result = tokio::time::timeout(
        Duration::from_secs(5),
        StartupLockGuard::acquire(&lock_path),
    )
    .await
    .expect("acquire must give up instead of spinning");
    let err = result.expect_err("the lock cannot be acquired").to_string();
    assert!(
        err.contains("Could not acquire daemon startup lock"),
        "{err}"
    );
    assert!(err.contains("Delete the file manually or retry."), "{err}");
    assert!(lock_path.exists());
}

#[tokio::test]
async fn startup_lock_replaces_stale_file() {
    let dir = tempfile::tempdir().unwrap();
    let lock_path = dir.path().join("daemon.lock");
    let stale = fs::File::create(&lock_path).unwrap();
    stale
        .set_modified(SystemTime::now() - (DEFAULT_LOCK_STALE_AGE + Duration::from_secs(5)))
        .unwrap();
    drop(stale);

    let started = Instant::now();
    let guard = StartupLockGuard::acquire(&lock_path).await.unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "a stale lock is replaced without waiting for the deadline"
    );
    assert_eq!(
        fs::read_to_string(&lock_path).unwrap().trim(),
        std::process::id().to_string()
    );
    drop(guard);
    assert!(!lock_path.exists());
}

#[tokio::test]
async fn test_daemon_forwards_refresh_site_ipc_and_tracks_site_status() {
    let dir = tempfile::tempdir().unwrap();
    let paths = daemon_paths_from_data_dir(dir.path());
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<SyncCommand>();
    let (_engine_event_tx, engine_event_rx) = mpsc::unbounded_channel::<CoreEvent>();
    let (site_results_tx, site_results_rx) = mpsc::unbounded_channel::<Vec<sync::SiteSyncResult>>();
    let sync_ctrl = SyncController::from_channels(cmd_tx);

    let initial_sites = vec![
        DaemonSiteStatus {
            site_id: "acme-cloud".into(),
            name: "Acme Cloud".into(),
            site_url: "https://acme.atlassian.net".into(),
            last_sync_at: None,
            last_error: None,
            circuit_open: false,
        },
        DaemonSiteStatus {
            site_id: "corp-dc".into(),
            name: "Corp DC".into(),
            site_url: "https://jira.corp.local".into(),
            last_sync_at: None,
            last_error: None,
            circuit_open: false,
        },
    ];

    let task_paths = paths.clone();
    let storage = Storage::open_in_memory().unwrap();
    let handle = tokio::spawn(async move {
        run_daemon_with_engine_and_sites(
            task_paths,
            "default".into(),
            "https://acme.atlassian.net".into(),
            storage,
            sync_ctrl,
            engine_event_rx,
            initial_sites,
            Some(site_results_rx),
            false,
        )
        .await
    });

    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if paths.state_file.exists() && is_daemon_alive_fast_at(&paths, "default") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    assert!(!nudge_daemon_at(
        &paths,
        Some(SyncCommand::RefreshSite {
            site_id: "   ".into(),
        }),
    )
    .await
    .unwrap());

    assert!(nudge_daemon_at(
        &paths,
        Some(SyncCommand::RefreshSite {
            site_id: "acme-cloud".into(),
        }),
    )
    .await
    .unwrap());
    let forwarded = tokio::time::timeout(Duration::from_secs(1), cmd_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        forwarded,
        SyncCommand::RefreshSite {
            site_id: "acme-cloud".into(),
        }
    );

    let cfg = AppConfig {
        profile: "default".into(),
        ..Default::default()
    };
    let conn = try_connect_tui_at(&cfg, &paths)
        .await
        .expect("should attach to running multi-site daemon");
    assert_eq!(conn.status.sites.len(), 2);
    let _notify = tokio::time::timeout(Duration::from_secs(1), cmd_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(conn.sync_ctrl.request(SyncCommand::RefreshSite {
        site_id: "corp-dc".into(),
    }));
    let streamed = tokio::time::timeout(Duration::from_secs(1), cmd_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        streamed,
        SyncCommand::RefreshSite {
            site_id: "corp-dc".into(),
        }
    );

    site_results_tx
        .send(vec![
            sync::SiteSyncResult {
                site_id: "acme-cloud".into(),
                site_name: "Acme Cloud".into(),
                site_url: "https://acme.atlassian.net".into(),
                succeeded: true,
                attempted_steps: 4,
                succeeded_steps: 4,
                skipped_steps: 0,
                projects: 2,
                boards: 1,
                issues: 5,
                spaces: 1,
                summary: "Synced 2 projects, 1 boards, 5 issues, 1 spaces".into(),
                error: None,
                circuit_open: false,
                warnings: Vec::new(),
            },
            sync::SiteSyncResult {
                site_id: "corp-dc".into(),
                site_name: "Corp DC".into(),
                site_url: "https://jira.corp.local".into(),
                succeeded: false,
                attempted_steps: 4,
                succeeded_steps: 0,
                skipped_steps: 0,
                projects: 0,
                boards: 0,
                issues: 0,
                spaces: 0,
                summary: "Synced 0 projects, 0 boards, 0 issues, 0 spaces".into(),
                error: Some("HTTP 403 Forbidden".into()),
                circuit_open: true,
                warnings: Vec::new(),
            },
        ])
        .unwrap();

    let status_deadline = Instant::now() + Duration::from_secs(1);
    let mut updated = DaemonStatus::default();
    while Instant::now() < status_deadline {
        updated = query_daemon_status_at(&paths).await.unwrap();
        if updated
            .sites
            .iter()
            .any(|s| s.site_id == "corp-dc" && s.circuit_open)
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    let acme = updated
        .sites
        .iter()
        .find(|s| s.site_id == "acme-cloud")
        .unwrap();
    assert!(acme.last_sync_at.is_some());
    assert!(acme.last_error.is_none());
    assert!(!acme.circuit_open);

    let corp = updated
        .sites
        .iter()
        .find(|s| s.site_id == "corp-dc")
        .unwrap();
    assert!(corp.last_sync_at.is_none());
    assert_eq!(corp.last_error.as_deref(), Some("HTTP 403 Forbidden"));
    assert!(corp.circuit_open);

    drop(conn);
    assert!(stop_daemon_at(&paths).await.unwrap());
    handle.await.unwrap().unwrap();
}

#[test]
fn select_unix_socket_path_xdg_distinguishes_long_profiles() {
    let cfg = ipc_config();
    let long_base = format!("/home/{}", "verylongdirectorysegment/".repeat(5));
    let profile_a = PathBuf::from(&long_base).join("profile-alpha");
    let profile_b = PathBuf::from(&long_base).join("profile-beta");

    let sock_a = select_unix_socket_path_with_xdg(&cfg, &profile_a, Some("/run/user/1000"));
    let sock_b = select_unix_socket_path_with_xdg(&cfg, &profile_b, Some("/run/user/1000"));

    assert_ne!(
        sock_a, sock_b,
        "distinct profiles must not collide in XDG_RUNTIME_DIR"
    );
    let hash_a = dir_short_hash(&profile_a);
    let hash_b = dir_short_hash(&profile_b);
    assert!(
        sock_a.to_string_lossy().contains(&hash_a),
        "expected hash {hash_a} in {}",
        sock_a.display()
    );
    assert!(
        sock_b.to_string_lossy().contains(&hash_b),
        "expected hash {hash_b} in {}",
        sock_b.display()
    );
    assert!(sock_a.to_string_lossy().len() <= 90);
    assert!(sock_b.to_string_lossy().len() <= 90);
}

#[test]
fn data_dir_short_hash_is_stable_across_symlinks_and_canonical_paths() {
    let cfg = ipc_config();
    let tmp = tempfile::tempdir().unwrap();
    let real_home = tmp.path().join("real-home");
    fs::create_dir(&real_home).unwrap();

    let real_data = real_home.join("atlassian-cli").join("default");
    let non_canon_data = real_home
        .join(".")
        .join("..")
        .join("real-home")
        .join("atlassian-cli")
        .join("default");
    assert_eq!(dir_short_hash(&real_data), dir_short_hash(&non_canon_data));

    let sym_home = tmp.path().join("sym-home");
    let linked = {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&real_home, &sym_home).unwrap();
            true
        }
        #[cfg(windows)]
        {
            match std::os::windows::fs::symlink_dir(&real_home, &sym_home) {
                Ok(()) => true,
                Err(e) if e.raw_os_error() == Some(1314) => false,
                Err(e) => panic!("unexpected symlink_dir error: {e}"),
            }
        }
    };
    if linked {
        let sym_data = sym_home.join("atlassian-cli").join("default");
        assert_eq!(dir_short_hash(&real_data), dir_short_hash(&sym_data));
        let long_suffix = "a".repeat(95);
        let long_real = real_home.join(&long_suffix);
        let long_sym = sym_home.join(&long_suffix);
        assert_eq!(
            select_unix_socket_path_with_xdg(&cfg, &long_real, Some("/run/user/1000")),
            select_unix_socket_path_with_xdg(&cfg, &long_sym, Some("/run/user/1000"))
        );
    }
}
