use super::{
    circuit_breaker::{AUTH_EXPIRY_PAUSE_SECS, FORBIDDEN_COOLDOWN_SECS, MAX_RETRY_AFTER_SECS},
    full_sync::{
        format_sync_summary, run_full_sync, run_full_sync_for_site, select_default_board,
        select_default_space,
    },
    resources::sync_board,
    *,
};
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

use anyhow::anyhow;
use axum::{
    http::StatusCode as AxumStatus,
    response::IntoResponse,
    routing::{get, post},
    Json, Router,
};
use reqwest::StatusCode;
use serde_json::json;
use tokio::{net::TcpListener, sync::mpsc};

use crate::{
    atlassian::{client::HttpStatusError, AtlassianClient},
    auth::{AuthManager, StoredCredentials},
    config::{AppConfig, DeploymentKind},
    models::{BoardSummary, CoreEvent, OpenItemTarget, SpaceSummary},
    storage::Storage,
};

#[test]
fn test_format_sync_summary_and_default_selection() {
    assert_eq!(
        format_sync_summary(3, 2, 28, 4),
        "Synced 3 projects, 2 boards, 28 issues, 4 spaces"
    );

    let cfg = AppConfig {
        default_board_id: Some(20),
        default_space_key: Some("ENG".into()),
        ..Default::default()
    };
    let boards = vec![
        BoardSummary {
            id: 10,
            name: "First".into(),
            ..Default::default()
        },
        BoardSummary {
            id: 20,
            name: "Target".into(),
            ..Default::default()
        },
    ];
    assert_eq!(select_default_board(&boards, &cfg).unwrap().id, 20);

    let spaces = vec![
        SpaceSummary {
            key: "OPS".into(),
            ..Default::default()
        },
        SpaceSummary {
            key: "ENG".into(),
            ..Default::default()
        },
    ];
    assert_eq!(select_default_space(&spaces, &cfg).unwrap().key, "ENG");
}

#[test]
fn test_classify_sync_error_http_and_string_variants() {
    let err_401: anyhow::Error = HttpStatusError {
        status: StatusCode::UNAUTHORIZED,
        message: "Unauthorized".into(),
        body: String::new(),
    }
    .into();
    assert_eq!(
        classify_sync_error(&err_401),
        SyncErrorKind::Unauthorized401
    );

    let err_403: anyhow::Error = HttpStatusError {
        status: StatusCode::FORBIDDEN,
        message: "Forbidden".into(),
        body: String::new(),
    }
    .into();
    assert_eq!(classify_sync_error(&err_403), SyncErrorKind::Forbidden403);

    let err_404: anyhow::Error = HttpStatusError {
        status: StatusCode::NOT_FOUND,
        message: "Not Found".into(),
        body: String::new(),
    }
    .into();
    assert_eq!(classify_sync_error(&err_404), SyncErrorKind::NotFound404);

    let err_429: anyhow::Error = HttpStatusError {
        status: StatusCode::TOO_MANY_REQUESTS,
        message: "Rate limited (Retry-After: 42)".into(),
        body: String::new(),
    }
    .into();
    assert_eq!(
        classify_sync_error(&err_429),
        SyncErrorKind::RateLimited429 {
            retry_after_secs: Some(42)
        }
    );

    let err_503: anyhow::Error = HttpStatusError {
        status: StatusCode::SERVICE_UNAVAILABLE,
        message: "Service Unavailable".into(),
        body: String::new(),
    }
    .into();
    assert_eq!(classify_sync_error(&err_503), SyncErrorKind::Server5xx);

    let err_net = anyhow!("connection reset by peer");
    assert_eq!(classify_sync_error(&err_net), SyncErrorKind::Transient);
    assert!(classify_sync_error(&err_net).is_quiet_transient());
    assert!(!classify_sync_error(&err_403).is_quiet_transient());
}

#[test]
fn test_circuit_breaker_state_transitions_and_cooldown_expiry() {
    let base = Instant::now();
    let mut breaker = EndpointCircuitBreaker::new(SyncEndpoint::JiraAgileBoards);

    // Initially Closed and allows requests.
    assert_eq!(breaker.state_at(base), CircuitState::Closed);
    assert!(breaker.should_allow(base));
    assert!(breaker.remaining_cooldown(base).is_none());

    // 403 Forbidden trips breaker into Open with 300s cooldown.
    let trip = breaker.record_failure_with_jitter(SyncErrorKind::Forbidden403, base, 1.0);
    assert!(trip.newly_opened);
    assert_eq!(trip.reason, CircuitOpenReason::Forbidden403);
    assert_eq!(trip.cooldown, Duration::from_secs(FORBIDDEN_COOLDOWN_SECS));

    // Before cooldown expires: Open and blocked.
    let mid = base + Duration::from_secs(120);
    assert!(matches!(
        breaker.state_at(mid),
        CircuitState::Open {
            reason: CircuitOpenReason::Forbidden403,
            ..
        }
    ));
    assert!(!breaker.should_allow(mid));
    assert_eq!(
        breaker.remaining_cooldown(mid),
        Some(Duration::from_secs(FORBIDDEN_COOLDOWN_SECS - 120))
    );

    // Once cooldown expires: transitions to HalfOpen and allows a probe.
    let after = base + Duration::from_secs(FORBIDDEN_COOLDOWN_SECS);
    assert_eq!(breaker.state_at(after), CircuitState::HalfOpen);
    assert!(breaker.should_allow(after));

    // Failed probe re-opens the circuit.
    let retrip = breaker.record_failure_with_jitter(SyncErrorKind::Forbidden403, after, 1.0);
    assert!(retrip.newly_opened);
    assert!(!breaker.should_allow(after + Duration::from_secs(1)));

    // After second cooldown expires and probe succeeds: returns to Closed.
    let after2 = after + Duration::from_secs(FORBIDDEN_COOLDOWN_SECS);
    assert!(breaker.should_allow(after2));
    assert!(breaker.record_success());
    assert_eq!(breaker.state_at(after2), CircuitState::Closed);
    assert_eq!(breaker.consecutive_failures(), 0);
    assert!(!breaker.record_success());
}

#[test]
fn test_circuit_breaker_rate_limit_retry_after_and_exponential_backoff() {
    let base = Instant::now();
    let mut breaker = EndpointCircuitBreaker::new(SyncEndpoint::JiraIssues);

    // Explicit Retry-After is respected and clamped to [5s, 300s].
    let t1 = breaker.record_failure_with_jitter(
        SyncErrorKind::RateLimited429 {
            retry_after_secs: Some(45),
        },
        base,
        1.0,
    );
    assert_eq!(t1.reason, CircuitOpenReason::RateLimited429);
    assert_eq!(t1.cooldown, Duration::from_secs(45));

    let t_clamped = breaker.record_failure_with_jitter(
        SyncErrorKind::RateLimited429 {
            retry_after_secs: Some(9999),
        },
        base,
        1.0,
    );
    assert_eq!(
        t_clamped.cooldown,
        Duration::from_secs(MAX_RETRY_AFTER_SECS)
    );

    // Reset and check exponential backoff on repeated transient / 5xx errors.
    breaker.reset();
    let b1 = breaker.record_failure_with_jitter(SyncErrorKind::Server5xx, base, 1.0);
    let b2 = breaker.record_failure_with_jitter(SyncErrorKind::Server5xx, base, 1.0);
    let b3 = breaker.record_failure_with_jitter(SyncErrorKind::Transient, base, 1.0);
    assert_eq!(b1.cooldown, Duration::from_millis(15_000));
    assert_eq!(b2.cooldown, Duration::from_millis(30_000));
    assert_eq!(b3.cooldown, Duration::from_millis(60_000));
}

#[test]
fn test_registry_auth_pause_blocks_all_endpoints_until_reset_or_expiry() {
    let now = Instant::now();
    let mut reg = CircuitBreakerRegistry::new();

    reg.record_failure_kind(
        SyncEndpoint::JiraProjects,
        SyncErrorKind::Unauthorized401,
        now,
    );
    assert!(reg.is_auth_paused(now));
    assert!(!reg.should_allow(SyncEndpoint::JiraProjects, now));
    assert!(!reg.should_allow(SyncEndpoint::ConfluenceSpaces, now));

    let after_pause = now + Duration::from_secs(AUTH_EXPIRY_PAUSE_SECS + 1);
    assert!(!reg.is_auth_paused(after_pause));
    assert!(reg.should_allow(SyncEndpoint::ConfluenceSpaces, after_pause));
    assert!(reg.should_allow(SyncEndpoint::JiraProjects, after_pause));

    // Explicit reset clears auth pause immediately.
    reg.record_failure_kind(
        SyncEndpoint::JiraIssues,
        SyncErrorKind::Unauthorized401,
        after_pause,
    );
    assert!(reg.is_auth_paused(after_pause));
    reg.reset_all();
    assert!(!reg.is_auth_paused(after_pause));
    assert!(reg.should_allow(SyncEndpoint::JiraIssues, after_pause));
}

#[tokio::test]
async fn test_circuit_breaker_skips_403_and_404_endpoints_across_poll_cycles() {
    let project_hits = Arc::new(AtomicUsize::new(0));
    let board_hits = Arc::new(AtomicUsize::new(0));
    let issue_hits = Arc::new(AtomicUsize::new(0));
    let space_hits = Arc::new(AtomicUsize::new(0));

    let p_hits = project_hits.clone();
    let b_hits = board_hits.clone();
    let i_hits = issue_hits.clone();
    let s_hits = space_hits.clone();

    let app = Router::new()
        .route(
            "/rest/api/3/project/search",
            get(move || {
                let hits = p_hits.clone();
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    Json(json!({
                        "values": [{
                            "id": "10001",
                            "key": "ENG",
                            "name": "Engineering",
                            "projectTypeKey": "software"
                        }]
                    }))
                }
            }),
        )
        .route(
            "/rest/agile/1.0/board",
            get(move || {
                let hits = b_hits.clone();
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    (
                        AxumStatus::FORBIDDEN,
                        Json(json!({"errorMessages": ["Agile disabled"]})),
                    )
                        .into_response()
                }
            }),
        )
        .route(
            "/rest/api/3/search/jql",
            post(move || {
                let hits = i_hits.clone();
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    Json(json!({ "issues": [] }))
                }
            }),
        )
        .route(
            "/wiki/api/v2/spaces",
            get(move || {
                let hits = s_hits.clone();
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    (
                        AxumStatus::NOT_FOUND,
                        Json(json!({"message": "Confluence not installed"})),
                    )
                        .into_response()
                }
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let base_url = format!("http://{addr}");
    let cfg = AppConfig {
        site_url: base_url.clone(),
        deployment: DeploymentKind::Cloud,
        sync_interval_secs: 300,
        ..Default::default()
    };
    let auth = AuthManager::with_credentials(
        "test",
        StoredCredentials::BearerPat {
            site_url: base_url,
            token: "tok".into(),
            deployment: DeploymentKind::Cloud,
        },
    );
    let client = AtlassianClient::new(cfg, auth).unwrap();
    let storage = Storage::open_in_memory().unwrap();
    let mut breakers = CircuitBreakerRegistry::new();

    // Cycle 1: hits all 4 endpoints; projects & issues succeed, boards (403) & spaces (404) trip breakers.
    let out1 = run_full_sync(&client, &storage, None, &mut breakers).await;
    assert_eq!(out1.attempted_steps, 4);
    assert_eq!(out1.succeeded_steps, 2);
    assert_eq!(out1.skipped_steps, 0);
    assert_eq!(
        out1.warnings.len(),
        2,
        "partial sync keeps both step errors: {:?}",
        out1.warnings
    );
    assert_eq!(project_hits.load(Ordering::SeqCst), 1);
    assert_eq!(board_hits.load(Ordering::SeqCst), 1);
    assert_eq!(issue_hits.load(Ordering::SeqCst), 1);
    assert_eq!(space_hits.load(Ordering::SeqCst), 1);
    assert_eq!(breakers.open_count(Instant::now()), 2);

    // Cycle 2: boards & spaces are skipped while projects & issues keep syncing cleanly.
    let out2 = run_full_sync(&client, &storage, None, &mut breakers).await;
    assert_eq!(out2.attempted_steps, 2);
    assert_eq!(out2.succeeded_steps, 2);
    assert_eq!(out2.skipped_steps, 2);
    assert!(out2.warnings.is_empty(), "{:?}", out2.warnings);
    assert_eq!(project_hits.load(Ordering::SeqCst), 2);
    assert_eq!(board_hits.load(Ordering::SeqCst), 1);
    assert_eq!(issue_hits.load(Ordering::SeqCst), 2);
    assert_eq!(space_hits.load(Ordering::SeqCst), 1);

    server.abort();
}

#[tokio::test]
async fn test_sync_engine_shutdown_and_quiet_transient_error_handling() {
    // Offline bootstrap returns Err rather than panicking.
    let offline_cfg = AppConfig {
        site_url: "http://127.0.0.1:1".into(),
        deployment: DeploymentKind::Cloud,
        sync_interval_secs: 300,
        ..Default::default()
    };
    let offline_auth = AuthManager::with_credentials(
        "test",
        StoredCredentials::ApiToken {
            site_url: offline_cfg.site_url.clone(),
            email: "user@example.com".into(),
            api_token: "tok".into(),
            deployment: DeploymentKind::Cloud,
        },
    );
    let offline_client = AtlassianClient::new(offline_cfg, offline_auth).unwrap();
    let offline_storage = Storage::open_in_memory().unwrap();
    assert!(bootstrap_workspace(&offline_client, &offline_storage)
        .await
        .is_err());

    // Mock server returning transient 503 errors on all endpoints so the test runs
    // deterministically without waiting on Windows loopback WSAECONNREFUSED delays.
    let app = Router::new()
        .route(
            "/rest/api/3/project/search",
            get(|| async { AxumStatus::SERVICE_UNAVAILABLE }),
        )
        .route(
            "/rest/agile/1.0/board",
            get(|| async { AxumStatus::SERVICE_UNAVAILABLE }),
        )
        .route(
            "/rest/api/3/search/jql",
            post(|| async { AxumStatus::SERVICE_UNAVAILABLE }),
        )
        .route(
            "/wiki/api/v2/spaces",
            get(|| async { AxumStatus::SERVICE_UNAVAILABLE }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let cfg = AppConfig {
        site_url: format!("http://{addr}"),
        deployment: DeploymentKind::Cloud,
        sync_interval_secs: 300,
        ..Default::default()
    };
    let auth = AuthManager::with_credentials(
        "test",
        StoredCredentials::ApiToken {
            site_url: cfg.site_url.clone(),
            email: "user@example.com".into(),
            api_token: "tok".into(),
            deployment: DeploymentKind::Cloud,
        },
    );
    let client = AtlassianClient::new(cfg.clone(), auth).unwrap();
    let storage = Storage::open_in_memory().unwrap();
    let (core_tx, mut core_rx) = mpsc::unbounded_channel();

    let ctrl = spawn_sync_engine(cfg, client, storage, core_tx);
    assert!(ctrl.request(SyncCommand::RefreshAll));

    let ev1 = tokio::time::timeout(Duration::from_secs(2), core_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(ev1, CoreEvent::SyncStarted));

    // Transient failure emits a quiet retry summary rather than an alarming SyncError toast.
    let ev2 = tokio::time::timeout(Duration::from_secs(5), core_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(ev2, CoreEvent::SyncFinished { ref summary } if summary == POLL_RETRY_SUMMARY),
        "expected quiet retry summary, got: {ev2:?}"
    );

    assert!(ctrl.request(SyncCommand::Shutdown));
    server.abort();
}

fn make_mock_client(base_url: &str) -> AtlassianClient {
    let cfg = AppConfig {
        site_url: base_url.to_string(),
        deployment: DeploymentKind::Cloud,
        sync_interval_secs: 300,
        ..Default::default()
    };
    let auth = AuthManager::with_credentials(
        "test",
        StoredCredentials::BearerPat {
            site_url: base_url.to_string(),
            token: "tok".into(),
            deployment: DeploymentKind::Cloud,
        },
    );
    AtlassianClient::new(cfg, auth).unwrap()
}

async fn spawn_healthy_mock_site(
    project_key: &'static str,
    space_key: &'static str,
    delay_ms: u64,
    in_flight: Option<Arc<AtomicUsize>>,
    peak_in_flight: Option<Arc<AtomicUsize>>,
    hits: Arc<AtomicUsize>,
) -> (String, tokio::task::JoinHandle<()>) {
    let p_hits = hits.clone();
    let p_in = in_flight.clone();
    let p_peak = peak_in_flight.clone();

    let app = Router::new()
        .route(
            "/rest/api/3/project/search",
            get(move || {
                let hits = p_hits.clone();
                let in_f = p_in.clone();
                let peak = p_peak.clone();
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    if let (Some(cur_ref), Some(peak_ref)) = (&in_f, &peak) {
                        let cur = cur_ref.fetch_add(1, Ordering::SeqCst) + 1;
                        let mut prev = peak_ref.load(Ordering::SeqCst);
                        while cur > prev {
                            match peak_ref.compare_exchange(
                                prev,
                                cur,
                                Ordering::SeqCst,
                                Ordering::SeqCst,
                            ) {
                                Ok(_) => break,
                                Err(actual) => prev = actual,
                            }
                        }
                    }
                    if delay_ms > 0 {
                        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                    }
                    if let Some(cur_ref) = &in_f {
                        cur_ref.fetch_sub(1, Ordering::SeqCst);
                    }
                    Json(json!({
                        "values": [{
                            "id": format!("id-{project_key}"),
                            "key": project_key,
                            "name": format!("{project_key} Project"),
                            "projectTypeKey": "software"
                        }]
                    }))
                }
            }),
        )
        .route(
            "/rest/agile/1.0/board",
            get(|| async { Json(json!({ "values": [] })) }),
        )
        .route(
            "/rest/api/3/search/jql",
            post(|| async { Json(json!({ "issues": [] })) }),
        )
        .route(
            "/wiki/api/v2/spaces",
            get(move || async move {
                Json(json!({
                    "results": [{
                        "id": format!("sp-{space_key}"),
                        "key": space_key,
                        "name": format!("{space_key} Space"),
                        "type": "global"
                    }]
                }))
            }),
        )
        .route(
            "/wiki/api/v2/spaces/{space_id}/pages",
            get(|| async { Json(json!({ "results": [] })) }),
        )
        .route(
            "/wiki/rest/api/space/{space_key}/content/page",
            get(|| async { Json(json!({ "results": [] })) }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), handle)
}

async fn spawn_failing_mock_site(
    status: AxumStatus,
    hits: Arc<AtomicUsize>,
) -> (String, tokio::task::JoinHandle<()>) {
    let h1 = hits.clone();
    let h2 = hits.clone();
    let h3 = hits.clone();
    let h4 = hits.clone();
    let app = Router::new()
        .route(
            "/rest/api/3/project/search",
            get(move || {
                let h = h1.clone();
                async move {
                    h.fetch_add(1, Ordering::SeqCst);
                    status
                }
            }),
        )
        .route(
            "/rest/agile/1.0/board",
            get(move || {
                let h = h2.clone();
                async move {
                    h.fetch_add(1, Ordering::SeqCst);
                    status
                }
            }),
        )
        .route(
            "/rest/api/3/search/jql",
            post(move || {
                let h = h3.clone();
                async move {
                    h.fetch_add(1, Ordering::SeqCst);
                    status
                }
            }),
        )
        .route(
            "/wiki/api/v2/spaces",
            get(move || {
                let h = h4.clone();
                async move {
                    h.fetch_add(1, Ordering::SeqCst);
                    status
                }
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), handle)
}

#[test]
fn test_per_site_circuit_breaker_isolation() {
    let now = Instant::now();
    let mut breakers = CircuitBreakerMap::new();

    // Site A encounters 403 on JiraAgileBoards and 401 on JiraProjects.
    let key_a_boards = SiteEndpointKey::new("acme-cloud", SyncEndpoint::JiraAgileBoards);
    let key_b_boards = SiteEndpointKey::new("corp-dc", SyncEndpoint::JiraAgileBoards);

    breakers.record_failure_kind_key(&key_a_boards, SyncErrorKind::Forbidden403, now);
    assert!(!breakers.should_allow_key(&key_a_boards, now));
    assert!(matches!(
        breakers.state_at_key(&key_a_boards, now),
        CircuitState::Open {
            reason: CircuitOpenReason::Forbidden403,
            ..
        }
    ));

    // Site B MUST remain completely unaffected.
    assert!(breakers.should_allow_key(&key_b_boards, now));
    assert_eq!(
        breakers.state_at_key(&key_b_boards, now),
        CircuitState::Closed
    );
    assert_eq!(breakers.open_count_for_site("acme-cloud", now), 1);
    assert_eq!(breakers.open_count_for_site("corp-dc", now), 0);
    assert!(breakers.has_open_circuit_for_site("acme-cloud", now));
    assert!(!breakers.has_open_circuit_for_site("corp-dc", now));

    // Site A encountering 401 pauses all endpoints for Site A ONLY, never Site B.
    breakers.record_failure_kind_site(
        "acme-cloud",
        SyncEndpoint::JiraProjects,
        SyncErrorKind::Unauthorized401,
        now,
    );
    assert!(breakers.is_auth_paused_for_site("acme-cloud", now));
    assert!(!breakers.should_allow_site("acme-cloud", SyncEndpoint::ConfluenceSpaces, now));
    assert!(!breakers.is_auth_paused_for_site("corp-dc", now));
    assert!(breakers.should_allow_site("corp-dc", SyncEndpoint::JiraProjects, now));
    assert!(breakers.should_allow_site("corp-dc", SyncEndpoint::ConfluenceSpaces, now));

    // Site B 429 rate-limit is isolated to Site B, and resetting Site A preserves Site B state.
    breakers.record_failure_kind_site(
        "corp-dc",
        SyncEndpoint::JiraIssues,
        SyncErrorKind::RateLimited429 {
            retry_after_secs: Some(30),
        },
        now,
    );
    breakers.reset_site("acme-cloud");
    assert!(!breakers.has_open_circuit_for_site("acme-cloud", now));
    assert!(breakers.should_allow_key(&key_a_boards, now));
    assert!(!breakers.should_allow_site("corp-dc", SyncEndpoint::JiraIssues, now));
}

#[tokio::test]
async fn test_run_multi_site_sync_partial_failure_resilience_and_bounded_concurrency() {
    let in_flight = Arc::new(AtomicUsize::new(0));
    let peak_in_flight = Arc::new(AtomicUsize::new(0));
    let hits_a = Arc::new(AtomicUsize::new(0));
    let hits_b = Arc::new(AtomicUsize::new(0));
    let hits_c = Arc::new(AtomicUsize::new(0));
    let hits_bad = Arc::new(AtomicUsize::new(0));

    let (url_a, srv_a) = spawn_healthy_mock_site(
        "ACME",
        "DOCS",
        60,
        Some(in_flight.clone()),
        Some(peak_in_flight.clone()),
        hits_a.clone(),
    )
    .await;
    let (url_b, srv_b) = spawn_healthy_mock_site(
        "SIDE",
        "WIKI",
        60,
        Some(in_flight.clone()),
        Some(peak_in_flight.clone()),
        hits_b.clone(),
    )
    .await;
    let (url_c, srv_c) = spawn_healthy_mock_site(
        "PART",
        "KB",
        60,
        Some(in_flight.clone()),
        Some(peak_in_flight.clone()),
        hits_c.clone(),
    )
    .await;
    let (url_bad, srv_bad) = spawn_failing_mock_site(AxumStatus::FORBIDDEN, hits_bad.clone()).await;

    let targets = vec![
        SiteSyncTarget {
            site_id: "acme-cloud".into(),
            site_name: "Acme Cloud".into(),
            client: make_mock_client(&url_a),
        },
        SiteSyncTarget {
            site_id: "offline-dc".into(),
            site_name: "Offline DC".into(),
            client: make_mock_client(&url_bad),
        },
        SiteSyncTarget {
            site_id: "side-cloud".into(),
            site_name: "Side Cloud".into(),
            client: make_mock_client(&url_b),
        },
        SiteSyncTarget {
            site_id: "partner-cloud".into(),
            site_name: "Partner Cloud".into(),
            client: make_mock_client(&url_c),
        },
    ];

    let storage = Storage::open_in_memory().unwrap();
    let mut breakers = CircuitBreakerMap::new();

    // Cycle 1: max_concurrency = 2 across 4 sites; 1 failing site does not block 3 healthy sites.
    let outcome1 = run_multi_site_sync(&targets, &storage, &mut breakers, 2, None).await;
    assert_eq!(outcome1.total_sites, 4);
    assert_eq!(outcome1.succeeded_sites, 3);
    assert_eq!(outcome1.per_site.len(), 4);
    assert!(outcome1.summary.contains("3/4 sites"));
    assert!(
        peak_in_flight.load(Ordering::SeqCst) <= 2,
        "bounded semaphore must cap concurrency at 2, observed {}",
        peak_in_flight.load(Ordering::SeqCst)
    );

    let bad_res = outcome1
        .per_site
        .iter()
        .find(|r| r.site_id == "offline-dc")
        .unwrap();
    assert!(!bad_res.succeeded);
    assert!(bad_res.circuit_open);
    assert!(bad_res.error.is_some());

    for healthy_id in ["acme-cloud", "side-cloud", "partner-cloud"] {
        let res = outcome1
            .per_site
            .iter()
            .find(|r| r.site_id == healthy_id)
            .unwrap();
        assert!(res.succeeded, "site {healthy_id} should succeed");
        assert!(!res.circuit_open);
        assert!(res.error.is_none());
    }

    // Cycle 2: offline-dc endpoints are now in cooldown and skipped, while healthy sites keep syncing.
    let bad_hits_after_cycle1 = hits_bad.load(Ordering::SeqCst);
    let outcome2 = run_multi_site_sync(&targets, &storage, &mut breakers, 2, None).await;
    assert_eq!(outcome2.succeeded_sites, 3);
    assert_eq!(hits_bad.load(Ordering::SeqCst), bad_hits_after_cycle1);
    assert_eq!(hits_a.load(Ordering::SeqCst), 2);
    assert_eq!(hits_b.load(Ordering::SeqCst), 2);
    assert_eq!(hits_c.load(Ordering::SeqCst), 2);

    let bad_res2 = outcome2
        .per_site
        .iter()
        .find(|r| r.site_id == "offline-dc")
        .unwrap();
    assert_eq!(bad_res2.attempted_steps, 0);
    assert_eq!(bad_res2.skipped_steps, 4);

    srv_a.abort();
    srv_b.abort();
    srv_c.abort();
    srv_bad.abort();
}

#[test]
fn sync_command_site_id_defaults_when_absent_on_wire() {
    // The shape an older client sends over the daemon pipe.
    let old: SyncCommand =
        serde_json::from_str(r#"{"type":"refresh_board","board_id":7,"sprint_id":null}"#).unwrap();
    assert_eq!(
        old,
        SyncCommand::RefreshBoard {
            board_id: 7,
            sprint_id: None,
            site_id: None
        }
    );
    let space: SyncCommand =
        serde_json::from_str(r#"{"type":"refresh_space","space_key":"ENG"}"#).unwrap();
    assert_eq!(
        space,
        SyncCommand::RefreshSpace {
            space_key: "ENG".into(),
            site_id: None
        }
    );
    // And a command without a site serializes exactly as before.
    let wire = serde_json::to_string(&SyncCommand::RefreshProjectIssues {
        project_key: "ENG".into(),
        site_id: None,
    })
    .unwrap();
    assert!(!wire.contains("site_id"), "{wire}");
}

#[tokio::test]
async fn refresh_board_routes_to_named_site() {
    async fn counting_site(hits: Arc<AtomicUsize>) -> (String, tokio::task::JoinHandle<()>) {
        let app = Router::new().fallback(move || {
            let hits = hits.clone();
            async move {
                hits.fetch_add(1, Ordering::SeqCst);
                (axum::http::StatusCode::NOT_FOUND, "no such board")
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let handle = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (url, handle)
    }
    let hits_a = Arc::new(AtomicUsize::new(0));
    let hits_b = Arc::new(AtomicUsize::new(0));
    let (url_a, srv_a) = counting_site(hits_a.clone()).await;
    let (url_b, srv_b) = counting_site(hits_b.clone()).await;
    let targets = vec![
        SiteSyncTarget {
            site_id: "acme-cloud".into(),
            site_name: "Acme".into(),
            client: make_mock_client(&url_a),
        },
        SiteSyncTarget {
            site_id: "corp-dc".into(),
            site_name: "Corp".into(),
            client: make_mock_client(&url_b),
        },
    ];
    let cfg = AppConfig {
        sync_interval_secs: 300,
        ..Default::default()
    };
    let (core_tx, mut core_rx) = mpsc::unbounded_channel();
    let ctrl =
        spawn_multi_site_sync_engine(cfg, targets, Storage::open_in_memory().unwrap(), 2, core_tx);

    async fn next_outcome(rx: &mut mpsc::UnboundedReceiver<CoreEvent>) -> CoreEvent {
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if let Ok(Some(ev)) = tokio::time::timeout(Duration::from_millis(200), rx.recv()).await
            {
                if matches!(ev, CoreEvent::SyncError(_) | CoreEvent::SyncFinished { .. }) {
                    return ev;
                }
            }
        }
        panic!("no sync outcome");
    }

    assert!(ctrl.request(SyncCommand::RefreshBoard {
        board_id: 5,
        sprint_id: None,
        site_id: Some("CORP-DC".into())
    }));
    next_outcome(&mut core_rx).await;
    assert!(
        hits_b.load(Ordering::SeqCst) > 0,
        "the named site is refreshed"
    );
    assert_eq!(
        hits_a.load(Ordering::SeqCst),
        0,
        "the first site is not touched"
    );

    assert!(ctrl.request(SyncCommand::RefreshBoard {
        board_id: 5,
        sprint_id: None,
        site_id: Some("nope".into())
    }));
    match next_outcome(&mut core_rx).await {
        CoreEvent::SyncError(msg) => assert!(msg.contains("unknown site 'nope'"), "{msg}"),
        other => panic!("expected SyncError, got {other:?}"),
    }
    assert_eq!(hits_a.load(Ordering::SeqCst), 0);

    assert!(ctrl.request(SyncCommand::Shutdown));
    srv_a.abort();
    srv_b.abort();
}

#[tokio::test]
async fn test_spawn_multi_site_sync_engine_refresh_site_command() {
    let hits_a = Arc::new(AtomicUsize::new(0));
    let hits_b = Arc::new(AtomicUsize::new(0));
    let (url_a, srv_a) =
        spawn_healthy_mock_site("ACME", "DOCS", 0, None, None, hits_a.clone()).await;
    let (url_b, srv_b) =
        spawn_healthy_mock_site("CORP", "WIKI", 0, None, None, hits_b.clone()).await;

    let targets = vec![
        SiteSyncTarget {
            site_id: "acme-cloud".into(),
            site_name: "Acme Cloud".into(),
            client: make_mock_client(&url_a),
        },
        SiteSyncTarget {
            site_id: "corp-dc".into(),
            site_name: "Corp DC".into(),
            client: make_mock_client(&url_b),
        },
    ];

    let cfg = AppConfig {
        sync_interval_secs: 300,
        ..Default::default()
    };
    let storage = Storage::open_in_memory().unwrap();
    let (core_tx, mut core_rx) = mpsc::unbounded_channel();
    let (site_tx, mut site_rx) = mpsc::unbounded_channel();

    let ctrl = spawn_multi_site_sync_engine_with_status(
        cfg,
        targets,
        storage,
        DEFAULT_MULTI_SITE_CONCURRENCY,
        core_tx,
        Some(site_tx),
    );

    // Request refresh for only corp-dc.
    assert!(ctrl.request(SyncCommand::RefreshSite {
        site_id: "corp-dc".into(),
    }));

    let results = tokio::time::timeout(Duration::from_secs(3), site_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].site_id, "corp-dc");
    assert!(results[0].succeeded);
    assert_eq!(hits_a.load(Ordering::SeqCst), 0);
    assert_eq!(hits_b.load(Ordering::SeqCst), 1);

    // Drain until SyncFinished arrives.
    let mut finished = false;
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if let Ok(Some(ev)) = tokio::time::timeout(Duration::from_millis(200), core_rx.recv()).await
        {
            if matches!(ev, CoreEvent::SyncFinished { .. }) {
                finished = true;
                break;
            }
        }
    }
    assert!(finished, "expected SyncFinished after RefreshSite");

    assert!(ctrl.request(SyncCommand::Shutdown));
    srv_a.abort();
    srv_b.abort();
}

#[tokio::test]
async fn open_item_focus_and_timer_share_one_probe_while_board_is_held() {
    use tokio::sync::Notify;

    for multi_site in [false, true] {
        let board_started = Arc::new(Notify::new());
        let board_release = Arc::new(Notify::new());
        let issue_started = Arc::new(Notify::new());
        let issue_release = Arc::new(Notify::new());
        let issue_hits = Arc::new(AtomicUsize::new(0));

        let app = Router::new()
            .route(
                "/rest/agile/1.0/board",
                get({
                    let started = board_started.clone();
                    let release = board_release.clone();
                    move || {
                        let started = started.clone();
                        let release = release.clone();
                        async move {
                            started.notify_one();
                            release.notified().await;
                            Json(json!({"values": [], "isLast": true}))
                        }
                    }
                }),
            )
            .route(
                "/rest/api/3/issue/OFF-42",
                get({
                    let started = issue_started.clone();
                    let release = issue_release.clone();
                    let hits = issue_hits.clone();
                    move || {
                        let started = started.clone();
                        let release = release.clone();
                        let hits = hits.clone();
                        async move {
                            let attempt = hits.fetch_add(1, Ordering::SeqCst);
                            started.notify_one();
                            if attempt == 0 {
                                release.notified().await;
                            }
                            Json(json!({
                                "id": "42",
                                "key": "OFF-42",
                                "fields": {
                                    "project": {"key": "OFF"},
                                    "summary": "Off-board issue",
                                    "status": {"name": "Done"},
                                    "updated": "2026-11-20T12:30:00.000+0000"
                                }
                            }))
                        }
                    }
                }),
            );

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = make_mock_client(&url).with_site_id("focus-site");
        let config = AppConfig {
            sync_interval_secs: 300,
            ..Default::default()
        };
        let storage = Storage::open_in_memory().unwrap();
        let (core_tx, mut core_rx) = mpsc::unbounded_channel();
        let ctrl = if multi_site {
            spawn_multi_site_sync_engine(
                config,
                vec![SiteSyncTarget {
                    site_id: "focus-site".into(),
                    site_name: "Focus Site".into(),
                    client,
                }],
                storage,
                1,
                core_tx,
            )
        } else {
            spawn_sync_engine(config, client, storage, core_tx)
        };
        assert!(ctrl.request(SyncCommand::RefreshAll));
        tokio::time::timeout(Duration::from_secs(2), board_started.notified())
            .await
            .expect("board request should be held");

        let target = OpenItemTarget::JiraIssue {
            site_id: "focus-site".into(),
            key: "OFF-42".into(),
        };
        assert!(ctrl.request(SyncCommand::WatchOpenItem {
            target: Some(target.clone()),
        }));
        assert!(ctrl.request(SyncCommand::CheckOpenItemNow {
            target: target.clone()
        }));
        tokio::time::timeout(Duration::from_millis(500), issue_started.notified())
            .await
            .expect("focused issue must start before the board responds");

        // Rapid focus messages for the same target must fold into the active request.
        for _ in 0..16 {
            assert!(ctrl.request(SyncCommand::CheckOpenItemNow {
                target: target.clone()
            }));
        }
        issue_release.notify_one();
        tokio::time::timeout(Duration::from_millis(500), async {
            while let Some(event) = core_rx.recv().await {
                if let CoreEvent::OpenIssueRevision { site_id, summary } = event {
                    assert_eq!(site_id, "focus-site");
                    assert_eq!(summary.key, "OFF-42");
                    break;
                }
            }
        })
        .await
        .expect("revision should arrive before the board responds");
        assert!(
            tokio::time::timeout(Duration::from_millis(70), issue_started.notified())
                .await
                .is_err()
        );
        assert_eq!(issue_hits.load(Ordering::SeqCst), 1);

        // The watched item keeps polling while there is no further input and the board
        // is still waiting. Repeated focus messages did not leave pending network work.
        tokio::time::timeout(
            Duration::from_secs(OPEN_ITEM_POLL_SECS) + Duration::from_millis(500),
            issue_started.notified(),
        )
        .await
        .expect("the open item timer must ignore the held board");
        assert_eq!(issue_hits.load(Ordering::SeqCst), 2);

        assert!(ctrl.request(SyncCommand::Shutdown));
        board_release.notify_one();
        server.abort();
    }
}

#[test]
fn concurrent_success_does_not_cancel_an_active_provider_backoff() {
    let now = Instant::now();
    let mut background = CircuitBreakerRegistry::new();
    let mut open_item = background.clone();
    background.record_failure_kind_site(
        "selected",
        SyncEndpoint::JiraIssues,
        SyncErrorKind::RateLimited429 {
            retry_after_secs: Some(30),
        },
        now,
    );
    assert!(!open_item.record_success_site("selected", SyncEndpoint::JiraIssues));
    assert!(!open_item.should_allow_site("selected", SyncEndpoint::JiraIssues, now));
    assert!(open_item.should_allow_site("other", SyncEndpoint::JiraIssues, now));

    open_item.record_failure_kind_site(
        "selected",
        SyncEndpoint::ConfluencePages,
        SyncErrorKind::Unauthorized401,
        now,
    );
    assert!(!background.record_success_site("selected", SyncEndpoint::JiraAgileBoards));
    assert!(!background.should_allow_site("selected", SyncEndpoint::JiraAgileBoards, now));
}

#[tokio::test]
async fn test_open_item_revision_check_cloud_and_dc_isolated_from_full_sweep() {
    use axum::extract::Query;
    use std::sync::Mutex;

    let cloud_paths: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let dc_paths: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));

    let cloud_log = cloud_paths.clone();
    let cloud_app = Router::new()
        .route(
            "/rest/api/3/issue/{key}",
            get({
                let log = cloud_log.clone();
                move |axum::extract::Path(key): axum::extract::Path<String>,
                      Query(q): Query<HashMap<String, String>>| async move {
                    let fields = q.get("fields").cloned().unwrap_or_default();
                    log.lock()
                        .unwrap()
                        .push(format!("/rest/api/3/issue/{key}?fields={fields}"));
                    Json(json!({
                        "id": "999",
                        "key": key,
                        "fields": {
                            "project": { "key": "OFF" },
                            "summary": "Off-board Cloud Issue v2",
                            "issuetype": { "name": "Task" },
                            "status": { "id": "3", "name": "Done", "statusCategory": { "key": "done" } },
                            "updated": "2026-11-20T12:30:00.000+0000"
                        }
                    }))
                }
            }),
        )
        .route(
            "/wiki/api/v2/pages/{id}",
            get({
                let log = cloud_log.clone();
                move |axum::extract::Path(id): axum::extract::Path<String>,
                      Query(q): Query<HashMap<String, String>>| async move {
                    let bf = q.get("body-format").cloned().unwrap_or_default();
                    log.lock()
                        .unwrap()
                        .push(format!("/wiki/api/v2/pages/{id}?body-format={bf}"));
                    Json(json!({
                        "id": id,
                        "spaceId": "5002",
                        "spaceKey": "OPS",
                        "parentId": "2001",
                        "title": "Nested Cloud Page v2",
                        "status": "current",
                        "version": { "number": 2, "createdAt": "2026-11-20T12:31:00.000Z" },
                        "_links": { "webui": "/spaces/OPS/pages/2002" }
                    }))
                }
            }),
        );

    let dc_log = dc_paths.clone();
    let dc_app = Router::new()
        .route(
            "/rest/api/2/issue/{key}",
            get({
                let log = dc_log.clone();
                move |axum::extract::Path(key): axum::extract::Path<String>,
                      Query(q): Query<HashMap<String, String>>| async move {
                    let fields = q.get("fields").cloned().unwrap_or_default();
                    log.lock()
                        .unwrap()
                        .push(format!("/rest/api/2/issue/{key}?fields={fields}"));
                    Json(json!({
                        "id": "888",
                        "key": key,
                        "fields": {
                            "project": { "key": "DC" },
                            "summary": "Off-board DC Issue v2",
                            "issuetype": { "name": "Bug" },
                            "status": { "id": "2", "name": "In Progress", "statusCategory": { "key": "indeterminate" } },
                            "updated": "2026-11-20T12:32:00.000+0000"
                        }
                    }))
                }
            }),
        )
        .route(
            "/rest/api/content/{id}",
            get({
                let log = dc_log.clone();
                move |axum::extract::Path(id): axum::extract::Path<String>,
                      Query(q): Query<HashMap<String, String>>| async move {
                    let expand = q.get("expand").cloned().unwrap_or_default();
                    log.lock()
                        .unwrap()
                        .push(format!("/rest/api/content/{id}?expand={expand}"));
                    Json(json!({
                        "id": id,
                        "type": "page",
                        "title": "Nested DC Page v3",
                        "status": "current",
                        "space": { "id": "77", "key": "OPS" },
                        "ancestors": [{ "id": "2001", "title": "Parent" }],
                        "version": { "number": 3, "when": "2026-11-20T12:33:00.000Z" },
                        "_links": { "webui": "/display/OPS/Nested" }
                    }))
                }
            }),
        );

    let cloud_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let cloud_url = format!("http://{}", cloud_listener.local_addr().unwrap());
    let cloud_srv = tokio::spawn(async move {
        let _ = axum::serve(cloud_listener, cloud_app).await;
    });

    let dc_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dc_url = format!("http://{}", dc_listener.local_addr().unwrap());
    let dc_srv = tokio::spawn(async move {
        let _ = axum::serve(dc_listener, dc_app).await;
    });

    let cloud_client = make_mock_client(&cloud_url).with_site_id("cloud-site");
    let dc_dir = tempfile::tempdir().unwrap();
    let dc_auth = AuthManager::new("dc-test").with_fallback_path(dc_dir.path().join("creds.json"));
    dc_auth
        .save_credentials(&StoredCredentials::BearerPat {
            site_url: dc_url.clone(),
            token: "dc-pat".into(),
            deployment: DeploymentKind::DataCenter,
        })
        .unwrap();
    let dc_client = AtlassianClient::with_base_urls(
        dc_url.clone(),
        dc_url.clone(),
        DeploymentKind::DataCenter,
        dc_auth,
    )
    .unwrap()
    .with_site_id("dc-site");

    let targets = vec![
        SiteSyncTarget {
            site_id: "cloud-site".into(),
            site_name: "Cloud Site".into(),
            client: cloud_client,
        },
        SiteSyncTarget {
            site_id: "dc-site".into(),
            site_name: "DC Site".into(),
            client: dc_client,
        },
    ];

    let cfg = AppConfig {
        sync_interval_secs: 300,
        ..Default::default()
    };
    let storage = Storage::open_in_memory().unwrap();
    let (core_tx, mut core_rx) = mpsc::unbounded_channel();
    let ctrl = spawn_multi_site_sync_engine(cfg, targets, storage, 2, core_tx);

    // 1) Check Cloud off-board Jira issue -> only 1 Cloud revision call, 0 DC calls, 0 board/space calls
    assert!(ctrl.request(SyncCommand::CheckOpenItemNow {
        target: OpenItemTarget::JiraIssue {
            site_id: "cloud-site".into(),
            key: "OFF-42".into(),
        },
    }));
    let ev1 = tokio::time::timeout(Duration::from_secs(2), core_rx.recv())
        .await
        .unwrap()
        .unwrap();
    match ev1 {
        CoreEvent::OpenIssueRevision { site_id, summary } => {
            assert_eq!(site_id, "cloud-site");
            assert_eq!(summary.key, "OFF-42");
            assert_eq!(summary.status.name, "Done");
        }
        other => panic!("expected OpenIssueRevision, got {other:?}"),
    }
    assert_eq!(cloud_paths.lock().unwrap().len(), 1);
    assert!(cloud_paths.lock().unwrap()[0].contains("/rest/api/3/issue/OFF-42?fields="));
    assert!(!cloud_paths.lock().unwrap()[0].contains("description"));
    assert!(dc_paths.lock().unwrap().is_empty());

    // 2) Check Cloud nested Confluence page -> 1 lightweight GET without body-format
    assert!(ctrl.request(SyncCommand::CheckOpenItemNow {
        target: OpenItemTarget::ConfluencePage {
            site_id: "cloud-site".into(),
            page_id: "2002".into(),
        },
    }));
    let ev2 = tokio::time::timeout(Duration::from_secs(2), core_rx.recv())
        .await
        .unwrap()
        .unwrap();
    match ev2 {
        CoreEvent::OpenPageRevision { site_id, summary } => {
            assert_eq!(site_id, "cloud-site");
            assert_eq!(summary.id, "2002");
            assert_eq!(summary.version_number, 2);
            assert_eq!(summary.parent_id.as_deref(), Some("2001"));
        }
        other => panic!("expected OpenPageRevision, got {other:?}"),
    }
    assert_eq!(cloud_paths.lock().unwrap().len(), 2);
    assert_eq!(
        cloud_paths.lock().unwrap()[1],
        "/wiki/api/v2/pages/2002?body-format="
    );

    // 3) Check Data Center Jira issue + nested Confluence page
    assert!(ctrl.request(SyncCommand::CheckOpenItemNow {
        target: OpenItemTarget::JiraIssue {
            site_id: "dc-site".into(),
            key: "DC-7".into(),
        },
    }));
    let ev3 = tokio::time::timeout(Duration::from_secs(2), core_rx.recv())
        .await
        .unwrap()
        .unwrap();
    match ev3 {
        CoreEvent::OpenIssueRevision { site_id, summary } => {
            assert_eq!(site_id, "dc-site");
            assert_eq!(summary.key, "DC-7");
            assert_eq!(summary.status.name, "In Progress");
        }
        other => panic!("expected OpenIssueRevision for DC, got {other:?}"),
    }

    assert!(ctrl.request(SyncCommand::CheckOpenItemNow {
        target: OpenItemTarget::ConfluencePage {
            site_id: "dc-site".into(),
            page_id: "2002".into(),
        },
    }));
    let ev4 = tokio::time::timeout(Duration::from_secs(2), core_rx.recv())
        .await
        .unwrap()
        .unwrap();
    match ev4 {
        CoreEvent::OpenPageRevision { site_id, summary } => {
            assert_eq!(site_id, "dc-site");
            assert_eq!(summary.id, "2002");
            assert_eq!(summary.version_number, 3);
            assert_eq!(summary.parent_id.as_deref(), Some("2001"));
        }
        other => panic!("expected OpenPageRevision for DC, got {other:?}"),
    }
    assert_eq!(dc_paths.lock().unwrap().len(), 2);
    assert!(dc_paths.lock().unwrap()[0].starts_with("/rest/api/2/issue/DC-7?fields="));
    assert_eq!(
        dc_paths.lock().unwrap()[1],
        "/rest/api/content/2002?expand=version,space,ancestors"
    );
    // Cloud was NOT touched during DC checks.
    assert_eq!(cloud_paths.lock().unwrap().len(), 2);

    assert!(ctrl.request(SyncCommand::Shutdown));
    cloud_srv.abort();
    dc_srv.abort();
}

#[tokio::test]
async fn run_full_sync_overlaps_four_domains_and_board_subrequests() {
    use crate::{
        auth::{AuthManager, StoredCredentials},
        config::DeploymentKind,
    };
    use axum::{
        routing::{get, post},
        Json, Router,
    };
    use serde_json::json;
    use tokio::{net::TcpListener, sync::Barrier};

    let domain_barrier = Arc::new(Barrier::new(4));
    let board_barrier = Arc::new(Barrier::new(2));
    let bd1 = domain_barrier.clone();
    let bd2 = domain_barrier.clone();
    let bd3 = domain_barrier.clone();
    let bd4 = domain_barrier.clone();
    let bb1 = board_barrier.clone();
    let bb2 = board_barrier.clone();

    let mock = Router::new()
        .route(
            "/rest/api/3/project/search",
            get(move || {
                let b = bd1.clone();
                async move {
                    b.wait().await;
                    Json(json!({ "values": [{ "id": "1", "key": "ENG", "name": "Eng" }] }))
                }
            }),
        )
        .route(
            "/rest/agile/1.0/board",
            get(move || {
                let b = bd2.clone();
                async move {
                    b.wait().await;
                    Json(json!({
                        "isLast": true,
                        "values": [{ "id": 11, "name": "Eng Board", "type": "scrum", "location": { "projectKey": "ENG" } }]
                    }))
                }
            }),
        )
        .route(
            "/rest/agile/1.0/board/11/configuration",
            get(move || {
                let b = bb1.clone();
                async move {
                    b.wait().await;
                    Json(json!({ "columnConfig": { "columns": [{ "name": "To Do", "statuses": [{ "id": "1" }] }] } }))
                }
            }),
        )
        .route(
            "/rest/agile/1.0/board/11/sprint",
            get(move || {
                let b = bb2.clone();
                async move {
                    b.wait().await;
                    Json(json!({ "isLast": true, "values": [{ "id": 101, "name": "Sprint 1", "state": "active" }] }))
                }
            }),
        )
        .route(
            "/rest/agile/1.0/sprint/101/issue",
            get(|| async { Json(json!({ "issues": [], "total": 0 })) }),
        )
        .route(
            "/rest/api/3/search/jql",
            post(move || {
                let b = bd3.clone();
                async move {
                    b.wait().await;
                    Json(json!({ "issues": [] }))
                }
            }),
        )
        .route(
            "/wiki/api/v2/spaces",
            get(move || {
                let b = bd4.clone();
                async move {
                    b.wait().await;
                    Json(json!({ "results": [{ "id": "5001", "key": "ENG", "name": "Eng" }] }))
                }
            }),
        )
        .route(
            "/wiki/api/v2/spaces/5001/pages",
            get(|| async { Json(json!({ "results": [] })) }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, mock).await;
    });

    let auth = AuthManager::with_credentials(
        "sync-par",
        StoredCredentials::ApiToken {
            site_url: base_url.clone(),
            email: "alice@example.com".into(),
            api_token: "tok".into(),
            deployment: DeploymentKind::Cloud,
        },
    );
    let client = AtlassianClient::with_base_urls(
        &base_url,
        format!("{base_url}/wiki"),
        DeploymentKind::Cloud,
        auth,
    )
    .unwrap();
    let storage = Storage::open_in_memory().unwrap();
    let mut breakers = CircuitBreakerRegistry::new();

    let outcome = tokio::time::timeout(
        Duration::from_secs(3),
        run_full_sync_for_site("default", &client, &storage, None, &mut breakers),
    )
    .await
    .expect("run_full_sync_for_site must overlap all 4 domains and board columns/sprints");

    assert_eq!(outcome.attempted_steps, 4);
    assert_eq!(outcome.succeeded_steps, 4);
    assert_eq!(outcome.project_count, 1);
    assert_eq!(outcome.board_count, 1);
    assert_eq!(outcome.space_count, 1);
    srv.abort();
}

#[tokio::test]
async fn sync_board_with_explicit_sprint_overlaps_columns_sprints_and_issues() {
    use crate::{
        auth::{AuthManager, StoredCredentials},
        config::DeploymentKind,
    };
    use axum::{routing::get, Json, Router};
    use serde_json::json;
    use tokio::{net::TcpListener, sync::Barrier};

    let barrier = Arc::new(Barrier::new(3));
    let b1 = barrier.clone();
    let b2 = barrier.clone();
    let b3 = barrier.clone();

    let mock = Router::new()
        .route(
            "/rest/agile/1.0/board/11/configuration",
            get(move || {
                let b = b1.clone();
                async move {
                    b.wait().await;
                    Json(json!({ "columnConfig": { "columns": [{ "name": "To Do", "statuses": [{ "id": "1" }] }] } }))
                }
            }),
        )
        .route(
            "/rest/agile/1.0/board/11/sprint",
            get(move || {
                let b = b2.clone();
                async move {
                    b.wait().await;
                    Json(json!({ "isLast": true, "values": [{ "id": 101, "name": "Sprint 1", "state": "active" }] }))
                }
            }),
        )
        .route(
            "/rest/agile/1.0/sprint/101/issue",
            get(move || {
                let b = b3.clone();
                async move {
                    b.wait().await;
                    Json(json!({ "issues": [], "total": 0 }))
                }
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, mock).await;
    });

    let auth = AuthManager::with_credentials(
        "board-par",
        StoredCredentials::ApiToken {
            site_url: base_url.clone(),
            email: "alice@example.com".into(),
            api_token: "tok".into(),
            deployment: DeploymentKind::Cloud,
        },
    );
    let client =
        AtlassianClient::with_base_urls(&base_url, "", DeploymentKind::Cloud, auth).unwrap();
    let storage = Storage::open_in_memory().unwrap();

    let (sprint, count) = tokio::time::timeout(
        Duration::from_secs(3),
        sync_board(&client, &storage, 11, Some(101), None),
    )
    .await
    .expect("sync_board with explicit sprint must overlap columns, sprints, and issues")
    .unwrap();
    assert_eq!(sprint.unwrap().id, 101);
    assert_eq!(count, 0);
    srv.abort();
}
