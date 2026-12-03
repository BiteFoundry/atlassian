use std::{
    collections::HashMap,
    path::Path,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};

use axum::{
    http::{HeaderMap, StatusCode},
    routing::{get, post},
    Json, Router,
};
use base64::{engine::general_purpose::STANDARD as BASE64_STANDARD, Engine as _};
use serde_json::{json, Value};
use tempfile::tempdir;
use tokio::net::TcpListener;
use url::Url;

use super::*;
use crate::config::TEST_ENV_LOCK as ENV_LOCK;

struct EnvGuard {
    saved: Vec<(&'static str, Option<String>)>,
}

impl EnvGuard {
    fn clear(keys: &[&'static str]) -> Self {
        let mut saved = Vec::with_capacity(keys.len());
        for &k in keys {
            saved.push((k, std::env::var(k).ok()));
            std::env::remove_var(k);
        }
        Self { saved }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (k, v) in self.saved.drain(..) {
            match v {
                Some(val) => std::env::set_var(k, val),
                None => std::env::remove_var(k),
            }
        }
    }
}

const ALL_AUTH_ENVS: &[&str] = &[
    "ATLASSIAN_PAT",
    "JIRA_PAT",
    "ATLASSIAN_API_TOKEN",
    "JIRA_API_TOKEN",
    "ATLASSIAN_EMAIL",
    "JIRA_EMAIL",
    "ATLASSIAN_SITE_URL",
    "JIRA_URL",
    "ATLASSIAN_DEPLOYMENT",
    "ATLASSIAN_DISABLE_KEYRING",
    "ATLASSIAN_CONFIG_DIR",
];

async fn spawn_mock_router(app: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}")
}

#[test]
fn test_cloud_basic_auth_and_status_summary() {
    let creds = StoredCredentials::ApiToken {
        site_url: "https://acme.atlassian.net".into(),
        email: "user@acme.com".into(),
        api_token: "super-secret-token".into(),
        deployment: DeploymentKind::Cloud,
    };
    let mgr = AuthManager::with_credentials("default", creds);
    assert!(mgr.is_logged_in());

    let header = mgr.authorization_header().unwrap();
    let expected = format!(
        "Basic {}",
        BASE64_STANDARD.encode("user@acme.com:super-secret-token")
    );
    assert_eq!(header, expected);

    let summary = mgr.status_summary();
    assert_eq!(summary, "Signed in (Cloud API Token: user@acme.com)");
    assert!(!summary.contains("super-secret-token"));
}

#[test]
fn test_datacenter_bearer_pat_and_status_summary() {
    let creds = StoredCredentials::BearerPat {
        site_url: "https://jira.company.com".into(),
        token: "  pat-secret-xyz  ".into(),
        deployment: DeploymentKind::DataCenter,
    };
    let mgr = AuthManager::with_credentials("work", creds);
    assert_eq!(mgr.authorization_header().unwrap(), "Bearer pat-secret-xyz");
    let summary = mgr.status_summary();
    assert_eq!(summary, "Signed in (Data Center PAT)");
    assert!(!summary.contains("pat-secret-xyz"));
}

#[test]
fn test_cloud_oauth_and_shared_account_token_variants() {
    let shared = StoredCredentials::CloudAccountToken {
        email: "dev@acme.com".into(),
        api_token: "shared-tok".into(),
    };
    assert_eq!(shared.deployment(), DeploymentKind::Cloud);
    assert_eq!(
        shared.authorization_header(),
        format!(
            "Basic {}",
            BASE64_STANDARD.encode("dev@acme.com:shared-tok")
        )
    );
    assert_eq!(
        shared.status_summary(),
        "Signed in (Cloud Shared API Token: dev@acme.com)"
    );

    let oauth = StoredCredentials::CloudOAuth {
        email: Some("alice@acme.com".into()),
        access_token: "oauth-access-1".into(),
        refresh_token: Some("oauth-refresh-1".into()),
        expires_at_epoch: now_epoch_secs() + 3600,
        client_id: "cid".into(),
        client_secret: Some("csec".into()),
        scopes: vec!["offline_access".into(), "read:jira-work".into()],
    };
    assert!(oauth.is_oauth());
    assert!(!oauth.is_expired_within(60));
    assert_eq!(oauth.authorization_header(), "Bearer oauth-access-1");
    assert_eq!(
        oauth.status_summary(),
        "Signed in (Cloud OAuth 2.0: alice@acme.com)"
    );

    let json = serde_json::to_string(&oauth).unwrap();
    let decoded: StoredCredentials = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded, oauth);
}

#[test]
fn test_isolated_file_fallback_multi_profile_roundtrip_and_delete() {
    let _lock = ENV_LOCK.lock().unwrap();
    let _guard = EnvGuard::clear(ALL_AUTH_ENVS);

    let dir = tempdir().unwrap();
    let cred_path = dir.path().join("credentials.json");

    let default_mgr = AuthManager::new("default").with_fallback_path(cred_path.clone());
    let dc_mgr = AuthManager::for_account("dc").with_fallback_path(cred_path.clone());

    assert!(!default_mgr.is_logged_in());
    assert_eq!(default_mgr.status_summary(), "Not signed in");
    assert!(default_mgr.authorization_header().is_err());

    let cloud_creds = StoredCredentials::ApiToken {
        site_url: "https://acme.atlassian.net".into(),
        email: "alice@acme.com".into(),
        api_token: "tok-1".into(),
        deployment: DeploymentKind::Cloud,
    };
    let dc_creds = StoredCredentials::BearerPat {
        site_url: "https://jira.internal".into(),
        token: "pat-2".into(),
        deployment: DeploymentKind::DataCenter,
    };

    default_mgr.save_credentials(&cloud_creds).unwrap();
    dc_mgr.save_credentials(&dc_creds).unwrap();

    let accounts = default_mgr.list_accounts().unwrap();
    assert_eq!(accounts.len(), 2);
    assert_eq!(accounts[0].0, "dc");
    assert_eq!(accounts[1].0, "default");

    assert_eq!(
        default_mgr.load_credentials().unwrap().as_ref(),
        Some(&cloud_creds)
    );
    assert_eq!(dc_mgr.load_credentials().unwrap().as_ref(), Some(&dc_creds));

    default_mgr.delete_credentials().unwrap();
    assert!(default_mgr.load_credentials().unwrap().is_none());
    assert_eq!(dc_mgr.load_credentials().unwrap().as_ref(), Some(&dc_creds));

    dc_mgr.delete_credentials().unwrap();
    assert!(!cred_path.exists());
}

#[test]
fn test_env_var_overrides_pat_and_api_token() {
    let _lock = ENV_LOCK.lock().unwrap();
    let _guard = EnvGuard::clear(ALL_AUTH_ENVS);
    let dir = tempdir().unwrap();
    std::env::set_var("ATLASSIAN_CONFIG_DIR", dir.path());
    std::env::set_var("ATLASSIAN_DISABLE_KEYRING", "1");

    std::env::set_var("ATLASSIAN_SITE_URL", "https://acme.atlassian.net/");
    std::env::set_var("ATLASSIAN_EMAIL", "bob@acme.com");
    std::env::set_var("ATLASSIAN_API_TOKEN", "api-123");

    let mgr = AuthManager::new("default");
    let loaded = mgr.load_credentials().unwrap().unwrap();
    assert_eq!(
        loaded,
        StoredCredentials::ApiToken {
            site_url: "https://acme.atlassian.net".into(),
            email: "bob@acme.com".into(),
            api_token: "api-123".into(),
            deployment: DeploymentKind::Cloud,
        }
    );

    std::env::set_var("JIRA_PAT", "dc-pat-999");
    std::env::set_var("JIRA_URL", "https://jira.corp.local");
    std::env::remove_var("ATLASSIAN_SITE_URL");

    let loaded_pat = mgr.load_credentials().unwrap().unwrap();
    assert_eq!(
        loaded_pat,
        StoredCredentials::BearerPat {
            site_url: "https://jira.corp.local".into(),
            token: "dc-pat-999".into(),
            deployment: DeploymentKind::DataCenter,
        }
    );
}

#[test]
fn test_build_oauth_authorize_url_params_and_defaults() {
    let url_str = build_oauth_authorize_url(
        "",
        "my-client-id",
        "http://127.0.0.1:18791/callback",
        "state-xyz",
        &["read:jira-work", "read:confluence-content.all"],
    );
    let parsed = Url::parse(&url_str).unwrap();
    assert_eq!(parsed.scheme(), "https");
    assert_eq!(parsed.host_str(), Some("auth.atlassian.com"));
    assert_eq!(parsed.path(), "/authorize");
    let params: HashMap<String, String> = parsed.query_pairs().into_owned().collect();
    assert_eq!(
        params.get("audience").map(String::as_str),
        Some("api.atlassian.com")
    );
    assert_eq!(
        params.get("client_id").map(String::as_str),
        Some("my-client-id")
    );
    assert_eq!(
        params.get("response_type").map(String::as_str),
        Some("code")
    );
    assert_eq!(params.get("prompt").map(String::as_str), Some("consent"));
    assert_eq!(params.get("state").map(String::as_str), Some("state-xyz"));
    assert_eq!(
        params.get("redirect_uri").map(String::as_str),
        Some("http://127.0.0.1:18791/callback")
    );
    let scope = params.get("scope").unwrap();
    assert!(scope.contains("offline_access"));
    assert!(scope.contains("read:jira-work"));
    assert!(scope.contains("read:confluence-content.all"));

    let default_url = build_oauth_authorize_url::<&str>(
        "http://127.0.0.1:9999/",
        "cid",
        "http://127.0.0.1:1000/cb",
        "st",
        &[],
    );
    assert!(default_url.starts_with("http://127.0.0.1:9999/authorize?"));
    let default_params: HashMap<String, String> = Url::parse(&default_url)
        .unwrap()
        .query_pairs()
        .into_owned()
        .collect();
    let scopes: Vec<_> = default_params["scope"].split_whitespace().collect();
    for required in [
        "read:jira-work",
        "search:confluence",
        "write:sprint:jira-software",
        "read:space:confluence",
        "read:page:confluence",
        "write:page:confluence",
        "delete:page:confluence",
        "read:comment:confluence",
        "write:comment:confluence",
        "read:label:confluence",
        "write:label:confluence",
        "read:attachment:confluence",
        "write:attachment:confluence",
        "read:content-details:confluence",
        "read:content.metadata:confluence",
        "read:folder:confluence",
        "read:whiteboard:confluence",
        "read:database:confluence",
        "read:embed:confluence",
    ] {
        assert!(scopes.contains(&required), "missing {required}");
    }
}

#[tokio::test]
async fn test_oauth_exchange_refresh_rotation_and_accessible_resources() {
    let app = Router::new()
        .route(
            "/oauth/token",
            post(|Json(body): Json<Value>| async move {
                let grant = body
                    .get("grant_type")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if grant == "authorization_code" {
                    assert_eq!(body["client_id"], "cid-1");
                    assert_eq!(body["client_secret"], "csec-1");
                    assert_eq!(body["code"], "auth-code-123");
                    assert_eq!(body["redirect_uri"], "http://127.0.0.1:1234/callback");
                    Json(json!({
                        "access_token": "acc-v1",
                        "refresh_token": "ref-v1",
                        "expires_in": 3600,
                        "scope": "offline_access read:jira-work read:confluence-content.all"
                    }))
                } else if grant == "refresh_token" {
                    assert_eq!(body["refresh_token"], "ref-v1");
                    Json(json!({
                        "access_token": "acc-v2",
                        "refresh_token": "ref-v2-rotated",
                        "expires_in": 7200,
                        "scope": "offline_access read:jira-work"
                    }))
                } else {
                    panic!("unexpected grant_type: {grant}");
                }
            }),
        )
        .route(
            "/oauth/token/accessible-resources",
            get(|headers: HeaderMap| async move {
                assert_eq!(
                    headers.get("authorization").unwrap().to_str().unwrap(),
                    "Bearer acc-v2"
                );
                Json(json!([
                    {
                        "id": "cloud-id-1",
                        "url": "https://acme.atlassian.net/",
                        "name": "Acme Cloud",
                        "scopes": ["read:jira-work", "write:jira-work"],
                        "avatarUrl": "https://cdn.example.com/acme.png"
                    },
                    {
                        "id": "cloud-id-2",
                        "url": "https://side.atlassian.net",
                        "name": "Side Project",
                        "scopes": ["read:confluence-content.all"]
                    }
                ]))
            }),
        );

    let base = spawn_mock_router(app).await;
    let http = reqwest::Client::new();

    let creds_v1 = exchange_oauth_code(
        &http,
        &base,
        "cid-1",
        Some("csec-1"),
        "auth-code-123",
        "http://127.0.0.1:1234/callback",
    )
    .await
    .unwrap();

    match &creds_v1 {
        StoredCredentials::CloudOAuth {
            access_token,
            refresh_token,
            scopes,
            ..
        } => {
            assert_eq!(access_token, "acc-v1");
            assert_eq!(refresh_token.as_deref(), Some("ref-v1"));
            assert_eq!(scopes.len(), 3);
        }
        _ => panic!("expected CloudOAuth"),
    }

    let creds_v2 = refresh_oauth_token(&http, &base, &creds_v1).await.unwrap();
    match &creds_v2 {
        StoredCredentials::CloudOAuth {
            access_token,
            refresh_token,
            ..
        } => {
            assert_eq!(access_token, "acc-v2");
            assert_eq!(refresh_token.as_deref(), Some("ref-v2-rotated"));
        }
        _ => panic!("expected CloudOAuth"),
    }

    let resources = fetch_accessible_resources(&http, &base, "acc-v2")
        .await
        .unwrap();
    assert_eq!(resources.len(), 2);
    assert_eq!(resources[0].id, "cloud-id-1");
    assert_eq!(resources[0].url, "https://acme.atlassian.net");
    assert_eq!(
        resources[0].avatar_url.as_deref(),
        Some("https://cdn.example.com/acme.png")
    );
    let profile = resources[0].to_site_profile("oauth-main");
    assert_eq!(profile.id, "acme");
    assert_eq!(profile.cloud_id.as_deref(), Some("cloud-id-1"));
    assert_eq!(profile.account_id, "oauth-main");
}

#[tokio::test]
async fn test_oauth_loopback_session_happy_path_and_state_mismatch() {
    let app = Router::new()
        .route(
            "/oauth/token",
            post(|Json(body): Json<Value>| async move {
                assert_eq!(body["code"], "good-code-777");
                Json(json!({
                    "access_token": "loopback-acc",
                    "refresh_token": "loopback-ref",
                    "expires_in": 3600,
                    "scope": "offline_access read:me read:jira-work"
                }))
            }),
        )
        .route(
            "/me",
            get(|| async { Json(json!({ "email": "oauth-user@acme.com", "name": "OAuth User" })) }),
        )
        .route(
            "/oauth/token/accessible-resources",
            get(|| async {
                Json(json!([{
                    "id": "cid-loopback",
                    "url": "https://loopback.atlassian.net",
                    "name": "Loopback Site",
                    "scopes": ["read:jira-work"]
                }]))
            }),
        );
    let mock_base = spawn_mock_router(app).await;
    let http = reqwest::Client::new();

    let opts = OAuthLoopbackOptions {
        auth_base: mock_base.clone(),
        api_base: mock_base.clone(),
        client_id: "cid-loop".into(),
        client_secret: Some("csec-loop".into()),
        open_browser: false,
        timeout: Duration::from_secs(5),
        ..Default::default()
    };

    let session = start_oauth_loopback_session(&opts).await.unwrap();
    let cb_url = format!(
        "{}?code=good-code-777&state={}",
        session.redirect_uri, session.state
    );
    let browser_http = http.clone();
    tokio::spawn(async move {
        let resp = browser_http.get(&cb_url).send().await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    });
    let (creds, resources) = session.finish(&http, &opts).await.unwrap();
    assert_eq!(creds.oauth_access_token(), Some("loopback-acc"));
    assert_eq!(
        creds.status_summary(),
        "Signed in (Cloud OAuth 2.0: oauth-user@acme.com)"
    );
    assert_eq!(resources.len(), 1);
    assert_eq!(resources[0].id, "cid-loopback");

    let bad_session = start_oauth_loopback_session(&opts).await.unwrap();
    let bad_cb_url = format!("{}?code=evil&state=wrong-state", bad_session.redirect_uri);
    let browser_http2 = http.clone();
    tokio::spawn(async move {
        let resp = browser_http2.get(&bad_cb_url).send().await.unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    });
    let err = bad_session.finish(&http, &opts).await.unwrap_err();
    assert!(format!("{err:#}").contains("state mismatch"));
}

#[tokio::test]
async fn test_single_flight_oauth_refresh_prevents_stampede() {
    let refresh_hits = Arc::new(AtomicUsize::new(0));
    let hits_clone = refresh_hits.clone();

    let app = Router::new().route(
        "/oauth/token",
        post(move |Json(body): Json<Value>| {
            let hits = hits_clone.clone();
            async move {
                hits.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(40)).await;
                assert_eq!(body["refresh_token"], "initial-ref");
                Json(json!({
                    "access_token": "fresh-access-token",
                    "refresh_token": "rotated-ref-token",
                    "expires_in": 3600
                }))
            }
        }),
    );
    let auth_base = spawn_mock_router(app).await;
    let http = reqwest::Client::new();

    let expired_creds = StoredCredentials::CloudOAuth {
        email: Some("team@acme.com".into()),
        access_token: "expired-access".into(),
        refresh_token: Some("initial-ref".into()),
        expires_at_epoch: 1,
        client_id: "cid".into(),
        client_secret: Some("csec".into()),
        scopes: vec!["offline_access".into()],
    };
    let auth = AuthManager::with_credentials("oauth-shared", expired_creds);

    let mut handles = Vec::new();
    for _ in 0..8 {
        let a = auth.clone();
        let c = http.clone();
        let base = auth_base.clone();
        handles.push(tokio::spawn(async move {
            a.ensure_fresh_credentials(&c, &base).await.unwrap()
        }));
    }

    for h in handles {
        let creds = h.await.unwrap();
        assert_eq!(creds.oauth_access_token(), Some("fresh-access-token"));
    }
    assert_eq!(refresh_hits.load(Ordering::SeqCst), 1);
}

fn stored_api_token() -> StoredCredentials {
    StoredCredentials::ApiToken {
        site_url: "https://acme.atlassian.net".into(),
        email: "alice@acme.com".into(),
        api_token: "stored-token".into(),
        deployment: DeploymentKind::Cloud,
    }
}

fn manager_with_env_pat(dir: &Path, policy: EnvCredentialPolicy) -> AuthManager {
    std::env::set_var("ATLASSIAN_CONFIG_DIR", dir);
    std::env::set_var("ATLASSIAN_DISABLE_KEYRING", "1");
    std::env::set_var("ATLASSIAN_PAT", "env-pat");
    std::env::set_var("ATLASSIAN_SITE_URL", "https://jira.corp.example");
    AuthManager::for_account("acct")
        .with_fallback_path(dir.join("credentials.json"))
        .with_env_policy(policy)
}

fn env_pat() -> StoredCredentials {
    StoredCredentials::BearerPat {
        site_url: "https://jira.corp.example".into(),
        token: "env-pat".into(),
        deployment: DeploymentKind::DataCenter,
    }
}

#[test]
fn env_pat_primary_for_single_site() {
    let _lock = ENV_LOCK.lock().unwrap();
    let _guard = EnvGuard::clear(ALL_AUTH_ENVS);
    let dir = tempdir().unwrap();
    let mgr = manager_with_env_pat(dir.path(), EnvCredentialPolicy::Primary);
    assert_eq!(mgr.env_policy(), EnvCredentialPolicy::Primary);
    assert_eq!(
        AuthManager::new("x").env_policy(),
        EnvCredentialPolicy::Primary
    );
    mgr.save_credentials(&stored_api_token()).unwrap();
    assert_eq!(
        mgr.load_credentials_with_env(true).unwrap(),
        Some(env_pat())
    );
}

#[test]
fn env_pat_fallback_only_does_not_override_stored_credentials() {
    let _lock = ENV_LOCK.lock().unwrap();
    let _guard = EnvGuard::clear(ALL_AUTH_ENVS);
    let dir = tempdir().unwrap();
    let mgr = manager_with_env_pat(dir.path(), EnvCredentialPolicy::FallbackOnly);
    mgr.save_credentials(&stored_api_token()).unwrap();
    assert_eq!(
        mgr.load_credentials_with_env(true).unwrap(),
        Some(stored_api_token())
    );
}

#[test]
fn env_pat_used_when_no_stored_credentials_under_fallback_only() {
    let _lock = ENV_LOCK.lock().unwrap();
    let _guard = EnvGuard::clear(ALL_AUTH_ENVS);
    let dir = tempdir().unwrap();
    let mgr = manager_with_env_pat(dir.path(), EnvCredentialPolicy::FallbackOnly);
    assert_eq!(
        mgr.load_credentials_with_env(true).unwrap(),
        Some(env_pat())
    );
}

#[test]
fn env_policy_never_ignores_env() {
    let _lock = ENV_LOCK.lock().unwrap();
    let _guard = EnvGuard::clear(ALL_AUTH_ENVS);
    let dir = tempdir().unwrap();
    let mgr = manager_with_env_pat(dir.path(), EnvCredentialPolicy::Never);
    assert_eq!(mgr.load_credentials_with_env(true).unwrap(), None);
    mgr.save_credentials(&stored_api_token()).unwrap();
    assert_eq!(
        mgr.load_credentials_with_env(true).unwrap(),
        Some(stored_api_token())
    );
    let isolated = manager_with_env_pat(dir.path(), EnvCredentialPolicy::Primary);
    assert_eq!(
        isolated.load_credentials().unwrap(),
        Some(stored_api_token())
    );
}

#[test]
fn env_credential_policy_strongest_orders_primary_first() {
    use EnvCredentialPolicy::*;
    assert_eq!(FallbackOnly.strongest(Primary), Primary);
    assert_eq!(Primary.strongest(Never), Primary);
    assert_eq!(Never.strongest(FallbackOnly), FallbackOnly);
    assert_eq!(Never.strongest(Never), Never);
}
