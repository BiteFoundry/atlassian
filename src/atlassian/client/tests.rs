use std::{
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};

use axum::{
    http::{HeaderMap, StatusCode as AxumStatus},
    routing::{any, get, post},
    Json, Router,
};
use reqwest::StatusCode;
use serde_json::{json, Value};
use tokio::net::TcpListener;

use crate::{
    auth::{now_epoch_secs, AuthManager, EnvCredentialPolicy, StoredCredentials},
    config::{AppConfig, DeploymentKind, SiteProfile},
    models::UserSummary,
};

use super::{error::is_json_rest_path, tls::base_http_client_builder, *};

async fn spawn_router(app: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}")
}

fn response_headers(pairs: &[(&'static str, &'static str)]) -> reqwest::header::HeaderMap {
    let mut headers = reqwest::header::HeaderMap::new();
    for (name, value) in pairs {
        headers.append(*name, reqwest::header::HeaderValue::from_static(value));
    }
    headers
}

#[test]
fn detect_anonymous_header_x_ausername() {
    assert_eq!(
        detect_anonymous_response(&response_headers(&[("x-ausername", "anonymous")]), None),
        Some(AnonymousSignal::HeaderAnonymous)
    );
    // Header names and the value are case-insensitive.
    assert_eq!(
        detect_anonymous_response(&response_headers(&[("X-AUSERNAME", " Anonymous ")]), None),
        Some(AnonymousSignal::HeaderAnonymous)
    );
    assert_eq!(
        detect_anonymous_response(&response_headers(&[("x-ausername", "jdoe")]), None),
        None
    );
    assert_eq!(
        detect_anonymous_response(&response_headers(&[]), None),
        None
    );
}

#[test]
fn detect_anonymous_seraph_login_reason_failed() {
    for reason in [
        "AUTHENTICATED_FAILED",
        "AUTHENTICATION_DENIED",
        "AUTHORISATION_FAILED",
    ] {
        assert_eq!(
            detect_anonymous_response(&response_headers(&[("x-seraph-loginreason", reason)]), None),
            Some(AnonymousSignal::SeraphLoginFailed(reason.to_string())),
            "{reason}"
        );
    }
    // Jira sends "OUT, AUTHENTICATED_FAILED" when a stale session was dropped first.
    assert!(matches!(
        detect_anonymous_response(
            &response_headers(&[("x-seraph-loginreason", "OUT, AUTHENTICATED_FAILED")]),
            None
        ),
        Some(AnonymousSignal::SeraphLoginFailed(_))
    ));
}

#[test]
fn detect_anonymous_ignores_seraph_ok() {
    for reason in ["OK", "OUT", "OUT, OK"] {
        assert_eq!(
            detect_anonymous_response(
                &response_headers(&[("x-seraph-loginreason", reason), ("x-ausername", "jdoe")]),
                Some("application/json;charset=UTF-8")
            ),
            None,
            "{reason}"
        );
    }
}

#[test]
fn detect_html_login_page_on_json_request() {
    assert_eq!(
        detect_anonymous_response(&response_headers(&[]), Some("text/html;charset=UTF-8")),
        Some(AnonymousSignal::HtmlLoginPage)
    );
    assert_eq!(
        detect_anonymous_response(&response_headers(&[]), Some("application/json")),
        None
    );
    // Only JSON REST paths expect JSON; page and download URLs may legitimately be HTML.
    assert!(is_json_rest_path(
        "https://wiki.corp/rest/api/space?limit=1"
    ));
    assert!(is_json_rest_path(
        "https://acme.atlassian.net/wiki/api/v2/pages/1"
    ));
    assert!(!is_json_rest_path(
        "https://wiki.corp/download/attachments/1/a.html"
    ));
}

#[tokio::test]
async fn get_myself_rejects_empty_identity() {
    let app = Router::new().route(
        "/rest/api/2/myself",
        get(|| async { Json(serde_json::json!({})) }),
    );
    let base_url = spawn_router(app).await;
    let auth = AuthManager::with_credentials(
        "dc",
        StoredCredentials::BearerPat {
            site_url: base_url.clone(),
            token: "pat-rejected".into(),
            deployment: DeploymentKind::DataCenter,
        },
    );
    let client =
        AtlassianClient::with_base_urls(&base_url, "", DeploymentKind::DataCenter, auth).unwrap();
    let err = client
        .get_myself()
        .await
        .expect_err("an empty identity is not a user");
    assert_eq!(http_status_code(&err), Some(StatusCode::UNAUTHORIZED));
    assert!(is_anonymous_error(&err));
    let text = format!("{err:#}");
    assert!(text.contains("anonymous"), "{text}");
    assert!(
        !text.contains("pat-rejected"),
        "the credential must never be printed: {text}"
    );
    assert!(
        client.cached_me().is_none(),
        "an empty identity must not be cached"
    );
}

#[tokio::test]
async fn html_login_page_answer_to_json_request_is_unauthorized() {
    let app = Router::new().route(
        "/rest/api/2/project",
        get(|| async {
            (
                [("content-type", "text/html;charset=UTF-8")],
                "<html><body>Single sign-on</body></html>",
            )
        }),
    );
    let base_url = spawn_router(app).await;
    let auth = AuthManager::with_credentials(
        "dc",
        StoredCredentials::BearerPat {
            site_url: base_url.clone(),
            token: "pat".into(),
            deployment: DeploymentKind::DataCenter,
        },
    );
    let client =
        AtlassianClient::with_base_urls(&base_url, "", DeploymentKind::DataCenter, auth).unwrap();
    let err = client
        .get_json::<Value>(&format!("{base_url}/rest/api/2/project"))
        .await
        .expect_err("an HTML page is not a JSON answer");
    assert_eq!(http_status_code(&err), Some(StatusCode::UNAUTHORIZED));
    assert!(format!("{err:#}").contains("HTML login page"), "{err:#}");
}

#[test]
fn identity_probe_login_user_by_persona() {
    use crate::config::Persona;
    let user = |id: &str| UserSummary {
        id: id.into(),
        display_name: id.into(),
        email: None,
        avatar_url: None,
        active: true,
    };
    let fail = |status: u16, anonymous: bool| ProbeFailure {
        status: Some(status),
        anonymous,
        message: format!("HTTP {status}"),
    };
    let both = IdentityProbe {
        jira: Some(Ok(user("jira-user"))),
        confluence: Some(Ok(user("wiki-user"))),
    };
    assert_eq!(both.login_user(Persona::Jira).unwrap().id, "jira-user");
    assert_eq!(
        both.login_user(Persona::Confluence).unwrap().id,
        "wiki-user"
    );
    assert_eq!(both.status_labels(), ("ok", "ok"));

    let confluence_only = IdentityProbe {
        jira: Some(Err(fail(404, false))),
        confluence: Some(Ok(user("wiki-user"))),
    };
    assert_eq!(
        confluence_only.login_user(Persona::Jira).unwrap().id,
        "wiki-user"
    );
    assert_eq!(confluence_only.status_labels(), ("not_found", "ok"));

    let rejected = IdentityProbe {
        jira: Some(Err(fail(401, false))),
        confluence: Some(Err(fail(401, true))),
    };
    let err = rejected.login_user(Persona::Jira).unwrap_err();
    assert_eq!(http_status_code(&err), Some(StatusCode::UNAUTHORIZED));
    assert_eq!(rejected.status_labels(), ("unauthorized", "anonymous"));
    assert!(is_anonymous_error(
        &rejected.login_user(Persona::Confluence).unwrap_err()
    ));
}

#[tokio::test]
async fn test_get_myself_cloud_and_datacenter_caching() {
    let app = Router::new()
        .route(
            "/rest/api/3/myself",
            get(|headers: HeaderMap| async move {
                assert!(headers
                    .get("authorization")
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .starts_with("Basic "));
                Json(serde_json::json!({
                    "accountId": "acc-123",
                    "displayName": "Chulsoo Kim",
                    "emailAddress": "chulsoo@acme.com",
                    "avatarUrls": { "48x48": "https://cdn.example.com/48.png" },
                    "active": true
                }))
            }),
        )
        .route(
            "/rest/api/2/myself",
            get(|headers: HeaderMap| async move {
                assert_eq!(
                    headers.get("authorization").unwrap().to_str().unwrap(),
                    "Bearer pat-dc-1"
                );
                Json(serde_json::json!({
                    "name": "jdoe",
                    "key": "JIRAUSER100",
                    "displayName": "John Doe",
                    "emailAddress": "jdoe@corp.local",
                    "active": true
                }))
            }),
        );
    let base_url = spawn_router(app).await;

    let cloud_auth = AuthManager::with_credentials(
        "cloud",
        StoredCredentials::ApiToken {
            site_url: base_url.clone(),
            email: "chulsoo@acme.com".into(),
            api_token: "tok".into(),
            deployment: DeploymentKind::Cloud,
        },
    );
    let cloud_client =
        AtlassianClient::with_base_urls(&base_url, "", DeploymentKind::Cloud, cloud_auth).unwrap();
    assert!(cloud_client.cached_me().is_none());
    let me = cloud_client.get_myself().await.unwrap();
    assert_eq!(me.id, "acc-123");
    assert_eq!(me.display_name, "Chulsoo Kim");
    assert_eq!(
        me.avatar_url.as_deref(),
        Some("https://cdn.example.com/48.png")
    );
    assert_eq!(cloud_client.cached_me(), Some(me));

    let dc_auth = AuthManager::with_credentials(
        "dc",
        StoredCredentials::BearerPat {
            site_url: base_url.clone(),
            token: "pat-dc-1".into(),
            deployment: DeploymentKind::DataCenter,
        },
    );
    let dc_client =
        AtlassianClient::with_base_urls(&base_url, "", DeploymentKind::DataCenter, dc_auth)
            .unwrap();
    let dc_me = dc_client.get_myself().await.unwrap();
    assert_eq!(dc_me.id, "jdoe");
    assert_eq!(dc_me.display_name, "John Doe");
}

#[tokio::test]
async fn gateway_errors_do_not_replay_post_mutations() {
    use crate::models::{OutgoingIssue, OutgoingPage};

    for status in [
        StatusCode::BAD_GATEWAY,
        StatusCode::SERVICE_UNAVAILABLE,
        StatusCode::GATEWAY_TIMEOUT,
    ] {
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let handler = post(move || {
            count.fetch_add(1, Ordering::SeqCst);
            async move { status }
        });
        let router = Router::new()
            .route("/rest/api/3/issue", handler.clone())
            .route("/rest/api/3/issue/ATL-1/comment", handler.clone())
            .route("/wiki/api/v2/pages", handler.clone())
            .route("/wiki/api/v2/footer-comments", handler.clone())
            .route("/rest/agile/1.0/sprint/1/issue", handler.clone())
            .route("/upload", handler);
        let base = spawn_router(router).await;
        let auth = AuthManager::with_credentials(
            "test",
            StoredCredentials::BearerPat {
                site_url: base.clone(),
                token: "tok".into(),
                deployment: DeploymentKind::Cloud,
            },
        );
        let client = AtlassianClient::with_base_urls(
            &base,
            format!("{base}/wiki"),
            DeploymentKind::Cloud,
            auth,
        )
        .unwrap();
        let issue = OutgoingIssue {
            summary: "Example".into(),
            ..Default::default()
        };
        let page = OutgoingPage {
            title: "Example".into(),
            space_id_or_key: "42".into(),
            ..Default::default()
        };
        for err in [
            client.create_issue(&issue).await.unwrap_err(),
            client
                .add_issue_comment("ATL-1", "example")
                .await
                .unwrap_err(),
            client.create_page(&page).await.unwrap_err(),
            client.add_page_comment("1", "example").await.unwrap_err(),
            client
                .post_json_empty(
                    &format!("{base}/rest/agile/1.0/sprint/1/issue"),
                    &json!({"issues": ["ATL-1"]}),
                )
                .await
                .unwrap_err(),
            client
                .post_multipart(
                    &format!("{base}/upload"),
                    "file",
                    "a.txt",
                    "text/plain",
                    vec![42],
                    None,
                )
                .await
                .unwrap_err(),
        ] {
            assert_eq!(http_status_code(&err), Some(status), "{err:#}");
        }
        assert_eq!(
            calls.load(Ordering::SeqCst),
            6,
            "replayed POST after {status}"
        );
    }
}

#[tokio::test]
async fn gateway_errors_do_not_replay_put_or_delete_mutations() {
    for status in [
        StatusCode::BAD_GATEWAY,
        StatusCode::SERVICE_UNAVAILABLE,
        StatusCode::GATEWAY_TIMEOUT,
    ] {
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let handler = any(move || {
            count.fetch_add(1, Ordering::SeqCst);
            async move { status }
        });
        let router = Router::new()
            .route("/wiki/api/v2/pages/1", handler.clone())
            .route("/rest/api/3/issue/ATL-1", handler.clone())
            .route("/wiki/rest/api/content/1/move/append/2", handler);
        let base = spawn_router(router).await;
        let auth = AuthManager::with_credentials(
            "test",
            StoredCredentials::BearerPat {
                site_url: base.clone(),
                token: "tok".into(),
                deployment: DeploymentKind::Cloud,
            },
        );
        let client = AtlassianClient::with_base_urls(
            &base,
            format!("{base}/wiki"),
            DeploymentKind::Cloud,
            auth,
        )
        .unwrap();
        let page = format!("{base}/wiki/api/v2/pages/1");
        let issue = format!("{base}/rest/api/3/issue/ATL-1");
        let move_url = format!("{base}/wiki/rest/api/content/1/move/append/2");
        // Four writes, each answered with a gateway error: one request apiece.
        for err in [
            client
                .put_json::<_, Value>(&page, &json!({}))
                .await
                .unwrap_err(),
            client.put_json_empty(&issue, &json!({})).await.unwrap_err(),
            client.delete_req(&issue).await.unwrap_err(),
            client.put_without_body(&move_url).await.unwrap_err(),
        ] {
            assert_eq!(http_status_code(&err), Some(status), "{err:#}");
        }
        assert_eq!(
            calls.load(Ordering::SeqCst),
            4,
            "replayed PUT/DELETE after {status}"
        );
    }
}

#[tokio::test]
async fn test_retry_on_429_with_retry_after_and_error_extraction() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let attempts_clone = attempts.clone();

    let app = Router::new()
        .route(
            "/rest/api/3/myself",
            get(move || {
                let attempts = attempts_clone.clone();
                async move {
                    let n = attempts.fetch_add(1, Ordering::SeqCst) + 1;
                    if n < 3 {
                        (
                            AxumStatus::TOO_MANY_REQUESTS,
                            [("Retry-After", "0")],
                            Json(serde_json::json!({
                                "errorMessages": ["Rate limit exceeded"]
                            })),
                        )
                    } else {
                        (
                            AxumStatus::OK,
                            [("Retry-After", "0")],
                            Json(serde_json::json!({
                                "accountId": "ok-after-retry",
                                "displayName": "Retry User",
                                "active": true
                            })),
                        )
                    }
                }
            }),
        )
        .route(
            "/rest/api/3/fail",
            get(|| async {
                (
                    AxumStatus::BAD_REQUEST,
                    Json(serde_json::json!({
                        "errorMessages": ["Invalid project key."],
                        "errors": { "summary": "Summary is required." }
                    })),
                )
            }),
        );

    let base_url = spawn_router(app).await;
    let auth = AuthManager::with_credentials(
        "test",
        StoredCredentials::BearerPat {
            site_url: base_url.clone(),
            token: "tok".into(),
            deployment: DeploymentKind::Cloud,
        },
    );
    let client =
        AtlassianClient::with_base_urls(&base_url, "", DeploymentKind::Cloud, auth).unwrap();

    let me = client.get_myself().await.unwrap();
    assert_eq!(me.id, "ok-after-retry");
    assert_eq!(attempts.load(Ordering::SeqCst), 3);

    let err = client
        .get_json::<Value>(&format!("{base_url}/rest/api/3/fail"))
        .await
        .unwrap_err();
    let msg = format!("{err:#}");
    assert!(msg.contains("400"));
    assert!(msg.contains("Invalid project key."));
    assert!(msg.contains("summary: Summary is required."));
}

#[tokio::test]
async fn test_oauth_gateway_routing_preserves_human_web_urls() {
    let app = Router::new()
        .route(
            "/ex/jira/cloud-abc/rest/api/3/myself",
            get(|headers: HeaderMap| async move {
                assert_eq!(
                    headers.get("authorization").unwrap().to_str().unwrap(),
                    "Bearer oauth-tok-1"
                );
                Json(serde_json::json!({
                    "accountId": "oauth-acc-1",
                    "displayName": "OAuth Alice",
                    "active": true
                }))
            }),
        )
        .route(
            "/ex/jira/cloud-abc/rest/api/3/search/jql",
            post(|| async {
                Json(serde_json::json!({
                    "issues": [{
                        "id": "1001",
                        "key": "ENG-42",
                        "fields": {
                            "summary": "OAuth Gateway Issue",
                            "status": { "id": "1", "name": "In Progress", "statusCategory": { "key": "indeterminate" } },
                            "issuetype": { "id": "1", "name": "Task", "subtask": false }
                        }
                    }]
                }))
            }),
        )
        .route(
            "/ex/confluence/cloud-abc/wiki/api/v2/spaces",
            get(|| async {
                Json(serde_json::json!({
                    "results": [{
                        "id": "sp-1",
                        "key": "ENG",
                        "name": "Engineering",
                        "type": "global",
                        "_links": { "webui": "/spaces/ENG" }
                    }]
                }))
            }),
        );
    let gateway_base = spawn_router(app).await;

    let site = SiteProfile {
        id: "acme".into(),
        name: "Acme Cloud".into(),
        site_url: "https://acme.atlassian.net".into(),
        confluence_url: String::new(),
        deployment: DeploymentKind::Cloud,
        cloud_id: Some("cloud-abc".into()),
        account_id: "oauth-main".into(),
        enabled: true,
        scopes: vec!["read:jira-work".into()],
        confluence_account_id: None,
    };
    let auth = AuthManager::with_credentials(
        "oauth-main",
        StoredCredentials::CloudOAuth {
            email: Some("alice@acme.com".into()),
            access_token: "oauth-tok-1".into(),
            refresh_token: Some("ref-1".into()),
            expires_at_epoch: now_epoch_secs() + 3600,
            client_id: "cid".into(),
            client_secret: Some("csec".into()),
            scopes: vec!["offline_access".into()],
        },
    );

    let client = AtlassianClient::for_site(&site, auth, Some(gateway_base.clone())).unwrap();
    assert_eq!(client.site_url(), "https://acme.atlassian.net");
    assert_eq!(
        client.jira_api_base_url(),
        format!("{gateway_base}/ex/jira/cloud-abc")
    );
    assert_eq!(
        client.confluence_api_base_url(),
        format!("{gateway_base}/ex/confluence/cloud-abc/wiki")
    );

    let me = client.get_myself().await.unwrap();
    assert_eq!(me.id, "oauth-acc-1");

    // Verify Jira search hits gateway while preserving human-facing web_url
    let page = client
        .search_issues_jql("project = ENG", 10, None, None)
        .await
        .unwrap();
    assert_eq!(page.issues.len(), 1);
    assert_eq!(
        page.issues[0].web_url,
        "https://acme.atlassian.net/browse/ENG-42"
    );

    // Verify Confluence spaces hit gateway while preserving human-facing web_url
    let spaces = client.list_spaces(10).await.unwrap();
    assert_eq!(spaces.len(), 1);
    assert_eq!(
        spaces[0].web_url,
        "https://acme.atlassian.net/wiki/spaces/ENG"
    );
}

#[tokio::test]
async fn test_site_client_pool_401_single_flight_auto_refresh() {
    let refresh_count = Arc::new(AtomicUsize::new(0));
    let refresh_clone = refresh_count.clone();

    let app = Router::new()
        .route(
            "/oauth/token",
            post(move |Json(body): Json<Value>| {
                let count = refresh_clone.clone();
                async move {
                    count.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(30)).await;
                    assert_eq!(body["grant_type"], "refresh_token");
                    assert_eq!(body["refresh_token"], "ref-stale");
                    Json(serde_json::json!({
                        "access_token": "tok-fresh-2",
                        "refresh_token": "ref-rotated-2",
                        "expires_in": 3600
                    }))
                }
            }),
        )
        .route(
            "/ex/jira/cloud-1/rest/api/3/myself",
            get(|headers: HeaderMap| async move {
                let auth = headers
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                if auth == "Bearer tok-fresh-2" {
                    (
                        AxumStatus::OK,
                        Json(serde_json::json!({
                            "accountId": "u-site1",
                            "displayName": "Site 1 User",
                            "active": true
                        })),
                    )
                } else {
                    (
                        AxumStatus::UNAUTHORIZED,
                        Json(serde_json::json!({ "message": "Token expired" })),
                    )
                }
            }),
        )
        .route(
            "/ex/jira/cloud-2/rest/api/3/myself",
            get(|headers: HeaderMap| async move {
                let auth = headers
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                if auth == "Bearer tok-fresh-2" {
                    (
                        AxumStatus::OK,
                        Json(serde_json::json!({
                            "accountId": "u-site2",
                            "displayName": "Site 2 User",
                            "active": true
                        })),
                    )
                } else {
                    (
                        AxumStatus::UNAUTHORIZED,
                        Json(serde_json::json!({ "message": "Token expired" })),
                    )
                }
            }),
        );

    let mock_base = spawn_router(app).await;

    let shared_oauth = AuthManager::with_credentials(
        "oauth-main",
        StoredCredentials::CloudOAuth {
            email: Some("dev@acme.com".into()),
            access_token: "tok-stale-1".into(),
            refresh_token: Some("ref-stale".into()),
            expires_at_epoch: now_epoch_secs() + 3600, // not locally expired yet -> triggers 401 path!
            client_id: "cid".into(),
            client_secret: Some("csec".into()),
            scopes: vec!["offline_access".into()],
        },
    );

    let sites = vec![
        SiteProfile {
            id: "site-1".into(),
            name: "Site One".into(),
            site_url: "https://one.atlassian.net".into(),
            confluence_url: String::new(),
            deployment: DeploymentKind::Cloud,
            cloud_id: Some("cloud-1".into()),
            account_id: "oauth-main".into(),
            enabled: true,
            scopes: Vec::new(),
            confluence_account_id: None,
        },
        SiteProfile {
            id: "site-2".into(),
            name: "Site Two".into(),
            site_url: "https://two.atlassian.net".into(),
            confluence_url: String::new(),
            deployment: DeploymentKind::Cloud,
            cloud_id: Some("cloud-2".into()),
            account_id: "oauth-main".into(),
            enabled: true,
            scopes: Vec::new(),
            confluence_account_id: None,
        },
        SiteProfile {
            id: "disabled-dc".into(),
            name: "Disabled DC".into(),
            site_url: "https://dc.local".into(),
            confluence_url: String::new(),
            deployment: DeploymentKind::DataCenter,
            cloud_id: None,
            account_id: "dc".into(),
            enabled: false,
            scopes: Vec::new(),
            confluence_account_id: None,
        },
    ];

    let pool = SiteClientPool::new(
        sites,
        |_site| shared_oauth.clone(),
        Some(mock_base.clone()),
        Some(mock_base.clone()),
    )
    .unwrap();

    assert_eq!(pool.all_clients().len(), 3);
    assert_eq!(pool.enabled_clients().len(), 2);
    assert!(pool.client_for("nonexistent").is_err());

    let c1 = pool.client_for("site-1").unwrap();
    let c2 = pool.client_for("site-2").unwrap();

    // Fire concurrent requests on two sites sharing the same OAuth account -> both get 401,
    // single-flight refresh executes ONLY ONCE, and both retry and succeed!
    let (r1, r2) = tokio::join!(c1.get_myself(), c2.get_myself());
    assert_eq!(r1.unwrap().id, "u-site1");
    assert_eq!(r2.unwrap().id, "u-site2");
    assert_eq!(refresh_count.load(Ordering::SeqCst), 1);

    // Verify rotated refresh token was saved back to AuthManager
    match shared_oauth.load_credentials().unwrap().unwrap() {
        StoredCredentials::CloudOAuth {
            access_token,
            refresh_token,
            ..
        } => {
            assert_eq!(access_token, "tok-fresh-2");
            assert_eq!(refresh_token.as_deref(), Some("ref-rotated-2"));
        }
        _ => panic!("expected CloudOAuth"),
    }
}

#[test]
fn offset_and_next_link_page_state() {
    assert_eq!(
        offset_page_state(&serde_json::json!({ "isLast": true }), 0, 50, 50),
        (Some(false), None)
    );
    assert_eq!(
        offset_page_state(&serde_json::json!({ "isLast": false }), 0, 50, 50),
        (Some(true), Some("50".to_string()))
    );
    assert_eq!(
        offset_page_state(&serde_json::json!({ "total": 120 }), 0, 100, 100),
        (Some(true), Some("100".to_string()))
    );
    assert_eq!(
        offset_page_state(&serde_json::json!({ "total": 120 }), 100, 20, 100),
        (Some(false), None)
    );
    assert_eq!(
        offset_page_state(&serde_json::json!({}), 0, 50, 50),
        (None, Some("50".to_string()))
    );
    assert_eq!(
        offset_page_state(&serde_json::json!({}), 0, 12, 50),
        (Some(false), None)
    );
    assert_eq!(
        offset_page_state(&serde_json::json!({ "isLast": false }), 0, 0, 50),
        (Some(false), None)
    );

    assert_eq!(
        next_link_page_state(
            &serde_json::json!({ "_links": { "next": "/wiki/api/v2/pages/100/children?limit=2&cursor=abc%3D" } }),
            true,
            0,
            2
        ),
        (Some(true), Some("abc=".to_string()))
    );
    assert_eq!(
        next_link_page_state(
            &serde_json::json!({ "_links": { "next": "/rest/api/content/100/child/page?limit=2&start=2" } }),
            false,
            0,
            2
        ),
        (Some(true), Some("2".to_string()))
    );
    assert_eq!(
        next_link_page_state(&serde_json::json!({ "_links": {} }), true, 0, 2),
        (Some(false), None)
    );
}

/// Two self-signed test roots (EC P-256, generated offline; not trusted by anything).
const TEST_ROOT_CA_BUNDLE: &str = "-----BEGIN CERTIFICATE-----\n\
MIIBnzCCAUWgAwIBAgIUBqsPDduJ62TWB9cnMPdS94mretIwCgYIKoZIzj0EAwIw\n\
JDEiMCAGA1UEAwwZYXRsYXNzaWFuLWNsaSB0ZXN0IHJvb3QgYTAgFw0yNjExMjMw\n\
NzMyNDBaGA8yMTI2MTAzMDA3MzI0MFowJDEiMCAGA1UEAwwZYXRsYXNzaWFuLWNs\n\
aSB0ZXN0IHJvb3QgYTBZMBMGByqGSM49AgEGCCqGSM49AwEHA0IABIgTZhTPsP4X\n\
Q1bsDndVMfOReC3bvMA82Uzpi+jqYBRMueTdLY9ev6oXH/50ZCO3TGe/l250Ednv\n\
7U/BDm9gY6CjUzBRMB0GA1UdDgQWBBSY6VjApxUeMeHqzt10Zm9tHMLJXTAfBgNV\n\
HSMEGDAWgBSY6VjApxUeMeHqzt10Zm9tHMLJXTAPBgNVHRMBAf8EBTADAQH/MAoG\n\
CCqGSM49BAMCA0gAMEUCIQCxU9Ru5mBL34Bi/OEf8qK69xsBWxmI0fg8LF5GMoei\n\
rAIgNhumCc0M8Hq6m+g6DZb0H4HpmfSjASfc2BPgHUEwTI0=\n\
-----END CERTIFICATE-----\n\
-----BEGIN CERTIFICATE-----\n\
MIIBnjCCAUWgAwIBAgIUI9q+MMnklGTAJLkxMrVD6DlGyHgwCgYIKoZIzj0EAwIw\n\
JDEiMCAGA1UEAwwZYXRsYXNzaWFuLWNsaSB0ZXN0IHJvb3QgYjAgFw0yNjExMjMw\n\
NzMyNDBaGA8yMTI2MTAzMDA3MzI0MFowJDEiMCAGA1UEAwwZYXRsYXNzaWFuLWNs\n\
aSB0ZXN0IHJvb3QgYjBZMBMGByqGSM49AgEGCCqGSM49AwEHA0IABJYjnZHEM4Vt\n\
68nfh26wEc4nLoIuRWfE996OkuCYhloaG2bye2L9G7kRWi60j13B5+r5Cv+qs5vz\n\
k4IA3lq5LG+jUzBRMB0GA1UdDgQWBBT01YUGSYigUsUINk1+KaaVhhVnTTAfBgNV\n\
HSMEGDAWgBT01YUGSYigUsUINk1+KaaVhhVnTTAPBgNVHRMBAf8EBTADAQH/MAoG\n\
CCqGSM49BAMCA0cAMEQCIEhCliJhSOr4D5Sy/jvBAmbUxk73UbD+oqhcxg6hMuP0\n\
AiA+cNCCx29pol4ocp9J/G0R/45YiLiv6VdSopzRWi3hcw==\n\
-----END CERTIFICATE-----\n\
";

fn env_lookup<'a>(pairs: &'a [(&'a str, String)]) -> impl Fn(&str) -> Option<String> + 'a {
    move |name| {
        pairs
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| value.clone())
    }
}

#[test]
fn extra_ca_reads_pem_bundle_from_env_path() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("corp-roots.pem");
    std::fs::write(&path, TEST_ROOT_CA_BUNDLE).unwrap();
    let path = path.display().to_string();

    let cfg = extra_ca_config();
    let pairs = [("ATLASSIAN_EXTRA_CA_PEM", path.clone())];
    let (builder, reports) =
        bitefoundry_runtime::tls::client_builder_with(&cfg, env_lookup(&pairs)).unwrap();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].loaded_certs, 2);
    assert!(reports[0].warnings.is_empty(), "{:?}", reports[0].warnings);
    builder.build().expect("client with extra roots");

    // Distinct files across all three variables are loaded in precedence order.
    let path2 = dir.path().join("ssl-roots.pem");
    let path3 = dir.path().join("node-roots.pem");
    std::fs::write(&path2, TEST_ROOT_CA_BUNDLE).unwrap();
    std::fs::write(&path3, TEST_ROOT_CA_BUNDLE).unwrap();
    let pairs = [
        ("ATLASSIAN_EXTRA_CA_PEM", path.clone()),
        ("SSL_CERT_FILE", path2.display().to_string()),
        ("NODE_EXTRA_CA_CERTS", path3.display().to_string()),
    ];
    let loaded = bitefoundry_runtime::tls::load_extra_cas_with(&cfg, env_lookup(&pairs)).unwrap();
    assert_eq!(loaded.cert_count(), 6);
    assert_eq!(
        loaded
            .reports
            .iter()
            .map(|r| r.env_var.as_str())
            .collect::<Vec<_>>(),
        vec![
            "ATLASSIAN_EXTRA_CA_PEM",
            "SSL_CERT_FILE",
            "NODE_EXTRA_CA_CERTS"
        ]
    );
    assert!(loaded
        .reports
        .iter()
        .all(|r| r.loaded_certs == 2 && r.warnings.is_empty()));
    loaded
        .apply_to_builder(base_http_client_builder())
        .unwrap()
        .build()
        .expect("client with extra roots");
}

#[test]
fn extra_ca_accepts_inline_pem() {
    let cfg = extra_ca_config();
    let pairs = [("ATLASSIAN_EXTRA_CA_PEM", TEST_ROOT_CA_BUNDLE.to_string())];
    let (builder, reports) =
        bitefoundry_runtime::tls::client_builder_with(&cfg, env_lookup(&pairs)).unwrap();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].loaded_certs, 2);
    assert_eq!(reports[0].source, "inline PEM");
    let mapped = ExtraCaSource::from(reports[0].clone());
    assert_eq!(mapped.path, "<inline PEM>");
    assert!(mapped.error.is_none());
    builder.build().unwrap();

    // Inline text is only accepted in ATLASSIAN_EXTRA_CA_PEM; the others are file paths.
    let pairs = [("SSL_CERT_FILE", TEST_ROOT_CA_BUNDLE.to_string())];
    let loaded = bitefoundry_runtime::tls::load_extra_cas_with(&cfg, env_lookup(&pairs)).unwrap();
    assert!(loaded.is_empty());
    assert_eq!(loaded.warnings.len(), 1);
}

#[test]
fn extra_ca_required_var_errors_while_shared_vars_warn_and_continue() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("does-not-exist.pem").display().to_string();
    let garbage = dir.path().join("garbage.pem");
    std::fs::write(&garbage, "this is not a certificate").unwrap();
    let cfg = extra_ca_config();

    // Explicit ATLASSIAN_EXTRA_CA_PEM errors loudly naming the variable and path.
    let pairs = [("ATLASSIAN_EXTRA_CA_PEM", missing.clone())];
    let err = bitefoundry_runtime::tls::load_extra_cas_with(&cfg, env_lookup(&pairs)).unwrap_err();
    let msg = format!("{err:#}");
    assert!(
        msg.contains("ATLASSIAN_EXTRA_CA_PEM") && msg.contains(&missing),
        "{msg}"
    );

    // Shared ambient variables warn and do not fail client construction.
    let pairs = [("NODE_EXTRA_CA_CERTS", garbage.display().to_string())];
    let loaded = bitefoundry_runtime::tls::load_extra_cas_with(&cfg, env_lookup(&pairs)).unwrap();
    assert!(loaded.is_empty());
    assert_eq!(loaded.warnings.len(), 1);

    // Unset or blank variables are not sources at all.
    let pairs = [("SSL_CERT_FILE", "   ".to_string())];
    let loaded = bitefoundry_runtime::tls::load_extra_cas_with(&cfg, env_lookup(&pairs)).unwrap();
    assert!(loaded.is_empty() && loaded.reports.is_empty());

    build_http_client(|builder| builder).expect("client still builds");
}

#[test]
fn tls_trust_hint_matches_unknown_issuer_only() {
    let tls_err = rustls::Error::InvalidCertificate(rustls::CertificateError::UnknownIssuer);
    let io_err = std::io::Error::new(std::io::ErrorKind::InvalidData, tls_err);
    let hint = tls_trust_hint(&io_err).expect("unknown issuer gets hint");
    assert!(hint.starts_with(bitefoundry_runtime::tls::TLS_UNTRUSTED_MARKER));
    assert!(hint.contains("ATLASSIAN_EXTRA_CA_PEM"));
    assert!(hint.contains("SSL_CERT_FILE"));
    assert!(hint.contains("NODE_EXTRA_CA_CERTS"));

    let expired = std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        rustls::Error::InvalidCertificate(rustls::CertificateError::Expired),
    );
    assert!(tls_trust_hint(&expired).is_none());
    let refused = std::io::Error::from(std::io::ErrorKind::ConnectionRefused);
    assert!(tls_trust_hint(&refused).is_none());
}

fn dc_site(id: &str, site_url: &str, confluence_url: &str) -> SiteProfile {
    SiteProfile {
        id: id.into(),
        name: id.into(),
        site_url: site_url.into(),
        confluence_url: confluence_url.into(),
        deployment: DeploymentKind::DataCenter,
        account_id: id.into(),
        ..SiteProfile::default()
    }
}

fn pat(token: &str, site_url: &str) -> StoredCredentials {
    StoredCredentials::BearerPat {
        site_url: site_url.into(),
        token: token.into(),
        deployment: DeploymentKind::DataCenter,
    }
}

#[test]
fn pool_clients_inherit_workspace_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = AppConfig {
        default_space_key: Some("DOCS".into()),
        default_board_id: Some(42),
        default_project: Some("ENG".into()),
        sync_interval_secs: 90,
        default_site: Some("corp".into()),
        sites: vec![dc_site("corp", "https://jira.corp.example/", "")],
        ..AppConfig::default()
    };

    let pool = SiteClientPool::from_config_with_options(
        &cfg,
        Some(dir.path().join("credentials.json")),
        None,
        None,
    )
    .unwrap();
    let client = pool.client_for("corp").unwrap();
    assert_eq!(client.config().default_space_key.as_deref(), Some("DOCS"));
    assert_eq!(client.config().default_board_id, Some(42));
    assert_eq!(client.config().default_project.as_deref(), Some("ENG"));
    assert_eq!(client.config().sync_interval_secs, 90);
    // Site identity is still the site's own, and site lists are not copied in.
    assert_eq!(client.site_url(), "https://jira.corp.example");
    assert_eq!(client.deployment(), DeploymentKind::DataCenter);
    assert!(client.config().sites.is_empty());
    assert!(client.config().default_site.is_none());
}

#[test]
fn auth_for_url_routes_confluence_root_to_confluence_auth() {
    let site = dc_site(
        "corp",
        "https://jira.corp.example",
        "https://wiki.corp.example/confluence",
    );
    let jira_auth =
        AuthManager::with_credentials("corp", pat("PAT-J", "https://jira.corp.example"));
    let conf_auth = AuthManager::with_credentials(
        "corp-confluence",
        pat("PAT-C", "https://wiki.corp.example/confluence"),
    );
    let plain = AtlassianClient::for_site(&site, jira_auth.clone(), None).unwrap();
    // Without a separate credential everything uses the site credential.
    assert_eq!(
        plain
            .auth_for_url("https://wiki.corp.example/confluence/rest/api/space")
            .account_id(),
        "corp"
    );
    assert_eq!(plain.confluence_auth().account_id(), "corp");
    assert_eq!(plain.confluence_credential_account(), None);

    let split = plain.clone().with_confluence_auth(conf_auth);
    assert_eq!(
        split.confluence_credential_account(),
        Some("corp-confluence")
    );
    for url in [
        "https://wiki.corp.example/confluence",
        "https://wiki.corp.example/confluence/rest/api/space?limit=250",
        "https://wiki.corp.example/confluence?x=1",
    ] {
        assert_eq!(
            split.auth_for_url(url).account_id(),
            "corp-confluence",
            "{url}"
        );
    }
    for url in [
        "https://jira.corp.example/rest/api/2/myself",
        "https://jira.corp.example/rest/agile/1.0/board",
        "https://cdn.example.net/confluence/file.png",
    ] {
        assert_eq!(split.auth_for_url(url).account_id(), "corp", "{url}");
    }
    assert_eq!(
        split
            .auth_for_url("https://jira.corp.example/rest/api/2/myself")
            .authorization_header()
            .unwrap(),
        "Bearer PAT-J"
    );
    assert_eq!(
        split
            .auth_for_url("https://wiki.corp.example/confluence/rest/api/space")
            .authorization_header()
            .unwrap(),
        "Bearer PAT-C"
    );
}

#[test]
fn auth_for_url_requires_segment_boundary() {
    let site = dc_site(
        "corp",
        "https://corp.example/jira",
        "https://wiki.corp/confluence",
    );
    let client = AtlassianClient::for_site(
        &site,
        AuthManager::with_credentials("corp", pat("PAT-J", "https://corp.example/jira")),
        None,
    )
    .unwrap()
    .with_confluence_auth(AuthManager::with_credentials(
        "corp-confluence",
        pat("PAT-C", "https://wiki.corp/confluence"),
    ));
    assert_eq!(
        client
            .auth_for_url("https://wiki.corp/confluence2/rest/api/space")
            .account_id(),
        "corp"
    );
    assert_eq!(
        client
            .auth_for_url("https://wiki.corp/confluence.evil/rest/api/space")
            .account_id(),
        "corp"
    );
    assert_eq!(
        client
            .auth_for_url("https://wiki.corp/confluence/rest/api/space")
            .account_id(),
        "corp-confluence"
    );

    // A Confluence root identical to the Jira root cannot be separated by URL: the
    // Confluence credential is then never substituted for the site credential.
    let same_root = dc_site("one", "https://corp.example", "https://corp.example");
    let client = AtlassianClient::for_site(
        &same_root,
        AuthManager::with_credentials("one", pat("PAT-J", "https://corp.example")),
        None,
    )
    .unwrap()
    .with_confluence_auth(AuthManager::with_credentials(
        "one-confluence",
        pat("PAT-C", "https://corp.example"),
    ));
    assert_eq!(
        client
            .auth_for_url("https://corp.example/rest/api/space")
            .account_id(),
        "one"
    );
}

#[test]
fn multi_site_env_pat_applies_only_to_matching_site_url() {
    let dir = tempfile::tempdir().unwrap();
    let cred_path = dir.path().join("credentials.json");
    let env = PoolEnv {
        credentials_site_url: Some("https://jira.b.example/".into()),
        confluence_pat: Some("PAT-C".into()),
        confluence_url: None,
    };

    let cfg = AppConfig {
        sites: vec![
            dc_site("a", "https://jira.a.example", "https://wiki.a.example"),
            dc_site("b", "https://jira.b.example", "https://wiki.b.example"),
        ],
        ..AppConfig::default()
    };
    let pool =
        SiteClientPool::from_config_with_env(&cfg, Some(cred_path.clone()), None, None, &env)
            .unwrap();
    let a = pool.client_for("a").unwrap();
    let b = pool.client_for("b").unwrap();
    assert_eq!(a.auth().env_policy(), EnvCredentialPolicy::FallbackOnly);
    assert_eq!(b.auth().env_policy(), EnvCredentialPolicy::Primary);
    assert_eq!(
        env.credentials_site_id(&cfg.effective_sites()).as_deref(),
        Some("b")
    );
    // The Confluence PAT follows the same scoping and is only ever built for site b.
    assert_eq!(a.confluence_credential_account(), None);
    assert_eq!(b.confluence_credential_account(), Some("b#confluence"));
    assert_eq!(
        b.auth_for_url("https://wiki.b.example/rest/api/space")
            .authorization_header()
            .unwrap(),
        "Bearer PAT-C"
    );

    // A single-site configuration keeps today's behaviour: environment first.
    let single = AppConfig {
        sites: vec![dc_site(
            "a",
            "https://jira.a.example",
            "https://wiki.a.example",
        )],
        ..AppConfig::default()
    };
    let pool =
        SiteClientPool::from_config_with_env(&single, Some(cred_path.clone()), None, None, &env)
            .unwrap();
    let only = pool.client_for("a").unwrap();
    assert_eq!(only.auth().env_policy(), EnvCredentialPolicy::Primary);
    assert_eq!(only.confluence_credential_account(), Some("a#confluence"));

    // An account shared by both sites gets the strongest policy of its sites.
    let mut shared = cfg.clone();
    for site in &mut shared.sites {
        site.account_id = "shared".into();
    }
    let pool =
        SiteClientPool::from_config_with_env(&shared, Some(cred_path.clone()), None, None, &env)
            .unwrap();
    assert_eq!(
        pool.client_for("a").unwrap().auth().env_policy(),
        EnvCredentialPolicy::Primary
    );

    // No environment credentials: nothing is primary, and Cloud sites never get a
    // separate Confluence credential.
    let mut mixed = cfg.clone();
    mixed.sites[0].deployment = DeploymentKind::Cloud;
    mixed.sites[0].confluence_account_id = Some("ignored-on-cloud".into());
    mixed.sites[1].confluence_account_id = Some("b-wiki".into());
    let pool = SiteClientPool::from_config_with_env(
        &mixed,
        Some(cred_path),
        None,
        None,
        &PoolEnv::default(),
    )
    .unwrap();
    assert_eq!(
        PoolEnv::default().credentials_site_id(&mixed.effective_sites()),
        None
    );
    assert_eq!(
        pool.client_for("a")
            .unwrap()
            .confluence_credential_account(),
        None
    );
    let b = pool.client_for("b").unwrap();
    assert_eq!(b.confluence_credential_account(), Some("b-wiki"));
    // The stored Confluence account can never pick up a stray ATLASSIAN_PAT.
    assert_eq!(b.confluence_auth().env_policy(), EnvCredentialPolicy::Never);
}

#[tokio::test]
async fn probe_identity_queries_jira_and_confluence_concurrently() {
    use axum::{routing::get, Json, Router};
    use tokio::{net::TcpListener, sync::Barrier};

    let barrier = Arc::new(Barrier::new(2));
    let b1 = barrier.clone();
    let b2 = barrier.clone();
    let app = Router::new()
        .route(
            "/rest/api/3/myself",
            get(move || {
                let b = b1.clone();
                async move {
                    b.wait().await;
                    Json(json!({ "accountId": "acc-1", "displayName": "Alice" }))
                }
            }),
        )
        .route(
            "/wiki/rest/api/user/current",
            get(move || {
                let b = b2.clone();
                async move {
                    b.wait().await;
                    Json(json!({ "accountId": "acc-1", "displayName": "Alice" }))
                }
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let auth = AuthManager::with_credentials(
        "probe-par",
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

    let probe = tokio::time::timeout(Duration::from_secs(3), client.probe_identity())
        .await
        .expect("probe_identity must overlap Jira and Confluence requests");
    assert_eq!(probe.jira.unwrap().unwrap().id, "acc-1");
    assert_eq!(probe.confluence.unwrap().unwrap().id, "acc-1");
    srv.abort();
}

#[tokio::test]
async fn get_myself_cached_reuses_verified_identity_across_calls() {
    use axum::{routing::get, Json, Router};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::net::TcpListener;

    let hits = Arc::new(AtomicUsize::new(0));
    let h = hits.clone();
    let app = Router::new().route(
        "/rest/api/3/myself",
        get(move || {
            let h = h.clone();
            async move {
                h.fetch_add(1, Ordering::SeqCst);
                Json(json!({ "accountId": "acc-cached", "displayName": "Cached User" }))
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let auth = AuthManager::with_credentials(
        "me-cache",
        StoredCredentials::ApiToken {
            site_url: base_url.clone(),
            email: "alice@example.com".into(),
            api_token: "tok".into(),
            deployment: DeploymentKind::Cloud,
        },
    );
    let client =
        AtlassianClient::with_base_urls(&base_url, "", DeploymentKind::Cloud, auth).unwrap();
    let cloned = client.clone();

    let first = client.get_myself_cached().await.unwrap();
    let second = cloned.get_myself_cached().await.unwrap();
    assert_eq!(first.id, "acc-cached");
    assert_eq!(second.id, "acc-cached");
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    srv.abort();
}
