//! Atlassian Cloud OAuth 2.0 (3LO) authorization, loopback callback, token exchange/refresh,
//! and accessible Cloud resource discovery.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{anyhow, bail, Context, Result};
use axum::{
    extract::{Query, State},
    http::StatusCode,
    response::Html,
    routing::get,
    Router,
};
use bitefoundry_auth::{generate_oauth_state, open_browser_if_allowed, verify_oauth_state};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::{net::TcpListener, sync::oneshot};
use url::Url;

use crate::config::normalize_base_url;

use super::{now_epoch_secs, AccessibleResource, StoredCredentials};

pub const DEFAULT_OAUTH_AUTH_BASE: &str = "https://auth.atlassian.com";
pub const DEFAULT_OAUTH_API_BASE: &str = "https://api.atlassian.com";

/// Default Atlassian Cloud OAuth 2.0 (3LO) scopes covering offline refresh, user profile,
/// Jira Work / Agile, and Confluence Spaces / Pages / Search.
pub const DEFAULT_OAUTH_SCOPES: &[&str] = &[
    "offline_access",
    "read:me",
    "read:jira-user",
    "read:jira-work",
    "write:jira-work",
    "read:board-scope:jira-software",
    "read:sprint:jira-software",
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
    "search:confluence",
];

/// Configuration for [`run_oauth_loopback_login`] and [`start_oauth_loopback_session`].
#[derive(Debug, Clone)]
pub struct OAuthLoopbackOptions {
    pub auth_base: String,
    pub api_base: String,
    pub client_id: String,
    pub client_secret: Option<String>,
    pub scopes: Vec<String>,
    /// Local callback bind port (`0` selects an ephemeral OS port).
    pub callback_port: u16,
    /// Callback path (default `"/callback"`).
    pub callback_path: String,
    /// Maximum time to wait for browser redirect callback.
    pub timeout: Duration,
    /// Whether to open the authorization URL automatically in the default browser.
    pub open_browser: bool,
}

impl Default for OAuthLoopbackOptions {
    fn default() -> Self {
        Self {
            auth_base: DEFAULT_OAUTH_AUTH_BASE.to_string(),
            api_base: DEFAULT_OAUTH_API_BASE.to_string(),
            client_id: String::new(),
            client_secret: None,
            scopes: DEFAULT_OAUTH_SCOPES
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            callback_port: 0,
            callback_path: "/callback".to_string(),
            timeout: Duration::from_secs(180),
            open_browser: true,
        }
    }
}

/// Active local loopback listener session returned by [`start_oauth_loopback_session`].
pub struct OAuthLoopbackSession {
    pub authorize_url: String,
    pub redirect_uri: String,
    pub state: String,
    callback_rx: oneshot::Receiver<Result<String>>,
    shutdown_tx: Option<oneshot::Sender<()>>,
}

impl OAuthLoopbackSession {
    /// Waits for the browser callback, verifies `state`, exchanges the authorization code for tokens,
    /// fetches accessible Cloud resources, and enriches `email` from `/me` on a best-effort basis.
    pub async fn finish(
        mut self,
        http: &reqwest::Client,
        opts: &OAuthLoopbackOptions,
    ) -> Result<(StoredCredentials, Vec<AccessibleResource>)> {
        let code_res = tokio::time::timeout(opts.timeout, &mut self.callback_rx).await;
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        let code = match code_res {
            Ok(Ok(Ok(code))) => code,
            Ok(Ok(Err(err))) => return Err(err),
            Ok(Err(_)) => bail!("OAuth loopback callback channel closed unexpectedly"),
            Err(_) => bail!(
                "Timed out after {}s waiting for Atlassian OAuth browser callback",
                opts.timeout.as_secs()
            ),
        };

        let mut creds = exchange_oauth_code(
            http,
            &opts.auth_base,
            &opts.client_id,
            opts.client_secret.as_deref(),
            &code,
            &self.redirect_uri,
        )
        .await?;

        let access_token = creds.oauth_access_token().unwrap_or_default().to_string();

        if let Ok(Some(email)) = fetch_oauth_me_email(http, &opts.api_base, &access_token).await {
            if let StoredCredentials::CloudOAuth {
                email: ref mut slot,
                ..
            } = creds
            {
                *slot = Some(email);
            }
        }

        let resources = fetch_accessible_resources(http, &opts.api_base, &access_token).await?;
        Ok((creds, resources))
    }
}

impl Drop for OAuthLoopbackSession {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }
}

/// Builds the Atlassian Cloud OAuth 2.0 (3LO) authorization URL.
///
/// Always includes `audience=api.atlassian.com`, `response_type=code`, `prompt=consent`,
/// and ensures `offline_access` plus Jira/Confluence scopes are requested.
pub fn build_oauth_authorize_url<S: AsRef<str>>(
    auth_base: &str,
    client_id: &str,
    redirect_uri: &str,
    state: &str,
    scopes: &[S],
) -> String {
    let base = effective_auth_base(auth_base);
    let scope_list: Vec<String> = if scopes.is_empty() {
        DEFAULT_OAUTH_SCOPES
            .iter()
            .map(|s| (*s).to_string())
            .collect()
    } else {
        let mut collected: Vec<String> = scopes
            .iter()
            .map(|s| s.as_ref().trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        if !collected.iter().any(|s| s == "offline_access") {
            collected.insert(0, "offline_access".to_string());
        }
        collected
    };
    let scope_str = scope_list.join(" ");

    let mut url = Url::parse(&format!("{base}/authorize")).unwrap_or_else(|_| {
        Url::parse("https://auth.atlassian.com/authorize")
            .expect("valid static Atlassian authorize URL")
    });
    url.query_pairs_mut()
        .append_pair("audience", "api.atlassian.com")
        .append_pair("client_id", client_id.trim())
        .append_pair("scope", &scope_str)
        .append_pair("redirect_uri", redirect_uri.trim())
        .append_pair("state", state.trim())
        .append_pair("response_type", "code")
        .append_pair("prompt", "consent");
    url.to_string()
}

/// Exchanges an OAuth 2.0 authorization code at `{auth_base}/oauth/token`.
pub async fn exchange_oauth_code(
    http: &reqwest::Client,
    auth_base: &str,
    client_id: &str,
    client_secret: Option<&str>,
    code: &str,
    redirect_uri: &str,
) -> Result<StoredCredentials> {
    let client_id = client_id.trim();
    if client_id.is_empty() {
        bail!("OAuth client_id is required");
    }
    let code = code.trim();
    if code.is_empty() {
        bail!("OAuth authorization code is empty");
    }

    let token_url = format!("{}/oauth/token", effective_auth_base(auth_base));
    let mut payload = json!({
        "grant_type": "authorization_code",
        "client_id": client_id,
        "code": code,
        "redirect_uri": redirect_uri.trim(),
    });
    let secret_opt = client_secret
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if let Some(ref secret) = secret_opt {
        payload["client_secret"] = Value::String(secret.clone());
    }

    let resp = http
        .post(&token_url)
        .header(reqwest::header::ACCEPT, "application/json")
        .json(&payload)
        .send()
        .await
        .with_context(|| format!("Failed to send OAuth token exchange request to {token_url}"))?;

    let token_resp = parse_oauth_token_response(resp, "OAuth code exchange").await?;
    let expires_at_epoch = now_epoch_secs().saturating_add(token_resp.expires_in.unwrap_or(3600));
    let scopes = split_oauth_scopes(token_resp.scope.as_deref());

    Ok(StoredCredentials::CloudOAuth {
        email: None,
        access_token: token_resp.access_token,
        refresh_token: token_resp.refresh_token.filter(|s| !s.trim().is_empty()),
        expires_at_epoch,
        client_id: client_id.to_string(),
        client_secret: secret_opt,
        scopes,
    })
}

/// Refreshes an expired or expiring `StoredCredentials::CloudOAuth` token via `{auth_base}/oauth/token`,
/// properly persisting rotated refresh tokens when Atlassian issues a new `refresh_token`.
pub async fn refresh_oauth_token(
    http: &reqwest::Client,
    auth_base: &str,
    creds: &StoredCredentials,
) -> Result<StoredCredentials> {
    let StoredCredentials::CloudOAuth {
        email,
        refresh_token,
        client_id,
        client_secret,
        scopes: existing_scopes,
        ..
    } = creds
    else {
        bail!("Cannot refresh non-OAuth credentials");
    };

    let current_refresh = refresh_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            anyhow!("OAuth refresh token is missing; please sign in again with OAuth 2.0")
        })?;

    let token_url = format!("{}/oauth/token", effective_auth_base(auth_base));
    let mut payload = json!({
        "grant_type": "refresh_token",
        "client_id": client_id.trim(),
        "refresh_token": current_refresh,
    });
    if let Some(secret) = client_secret
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        payload["client_secret"] = Value::String(secret.to_string());
    }

    let resp = http
        .post(&token_url)
        .header(reqwest::header::ACCEPT, "application/json")
        .json(&payload)
        .send()
        .await
        .with_context(|| format!("Failed to send OAuth token refresh request to {token_url}"))?;

    let token_resp = parse_oauth_token_response(resp, "OAuth token refresh").await?;
    let expires_at_epoch = now_epoch_secs().saturating_add(token_resp.expires_in.unwrap_or(3600));
    let rotated_refresh = token_resp
        .refresh_token
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| Some(current_refresh.to_string()));
    let new_scopes = split_oauth_scopes(token_resp.scope.as_deref());
    let scopes = if new_scopes.is_empty() {
        existing_scopes.clone()
    } else {
        new_scopes
    };

    Ok(StoredCredentials::CloudOAuth {
        email: email.clone(),
        access_token: token_resp.access_token,
        refresh_token: rotated_refresh,
        expires_at_epoch,
        client_id: client_id.clone(),
        client_secret: client_secret.clone(),
        scopes,
    })
}

/// Discovers all consented Atlassian Cloud sites for an OAuth access token via
/// `GET {api_base}/oauth/token/accessible-resources`.
pub async fn fetch_accessible_resources(
    http: &reqwest::Client,
    api_base: &str,
    access_token: &str,
) -> Result<Vec<AccessibleResource>> {
    let token = access_token.trim();
    if token.is_empty() {
        bail!("OAuth access token is empty");
    }
    let url = format!(
        "{}/oauth/token/accessible-resources",
        effective_api_base(api_base)
    );
    let resp = http
        .get(&url)
        .header(reqwest::header::AUTHORIZATION, format!("Bearer {token}"))
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .await
        .with_context(|| format!("Failed to fetch accessible resources from {url}"))?;

    let status = resp.status();
    let text = resp
        .text()
        .await
        .with_context(|| format!("Failed to read accessible resources response from {url}"))?;
    if !status.is_success() {
        bail!(
            "Failed to fetch accessible Atlassian Cloud resources (HTTP {status}): {}",
            extract_oauth_error(&text)
        );
    }

    let mut resources: Vec<AccessibleResource> = serde_json::from_str(&text)
        .with_context(|| format!("Failed to parse accessible resources JSON from {url}"))?;
    for res in &mut resources {
        res.url = normalize_base_url(&res.url);
    }
    Ok(resources)
}

/// Starts a local `127.0.0.1` loopback HTTP listener for OAuth 2.0 (3LO) authorization callbacks.
pub async fn start_oauth_loopback_session(
    opts: &OAuthLoopbackOptions,
) -> Result<OAuthLoopbackSession> {
    if opts.client_id.trim().is_empty() {
        bail!("OAuth client_id is required to start loopback login");
    }

    let listener = TcpListener::bind(("127.0.0.1", opts.callback_port))
        .await
        .with_context(|| {
            format!(
                "Failed to bind local OAuth callback listener on 127.0.0.1:{}",
                opts.callback_port
            )
        })?;
    let addr = listener
        .local_addr()
        .context("Failed to read bound OAuth callback listener address")?;

    let normalized_path = {
        let p = opts.callback_path.trim();
        if p.is_empty() {
            "/callback".to_string()
        } else if p.starts_with('/') {
            p.to_string()
        } else {
            format!("/{p}")
        }
    };

    let redirect_uri = format!("http://127.0.0.1:{}{}", addr.port(), normalized_path);
    let state = generate_oauth_state();
    let authorize_url = build_oauth_authorize_url(
        &opts.auth_base,
        &opts.client_id,
        &redirect_uri,
        &state,
        &opts.scopes,
    );

    let (callback_tx, callback_rx) = oneshot::channel::<Result<String>>();
    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();

    #[derive(Clone)]
    struct CallbackState {
        expected_state: String,
        tx: Arc<Mutex<Option<oneshot::Sender<Result<String>>>>>,
    }

    #[derive(Deserialize)]
    struct CallbackQuery {
        code: Option<String>,
        state: Option<String>,
        error: Option<String>,
        error_description: Option<String>,
    }

    let cb_state = CallbackState {
        expected_state: state.clone(),
        tx: Arc::new(Mutex::new(Some(callback_tx))),
    };

    let router = Router::new()
        .route(
            &normalized_path,
            get(
                |State(st): State<CallbackState>, Query(q): Query<CallbackQuery>| async move {
                    if let Some(err) = q.error.filter(|s| !s.trim().is_empty()) {
                        let desc = q.error_description.unwrap_or_default();
                        let msg = if desc.trim().is_empty() {
                            format!("Atlassian OAuth authorization failed: {err}")
                        } else {
                            format!("Atlassian OAuth authorization failed: {err} ({desc})")
                        };
                        if let Some(sender) = st.tx.lock().ok().and_then(|mut g| g.take()) {
                            let _ = sender.send(Err(anyhow!(msg.clone())));
                        }
                        return (
                            StatusCode::BAD_REQUEST,
                            Html(format!(
                                "<html><body><h2>Atlassian Sign-In Failed</h2><p>{}</p></body></html>",
                                html_escape(&msg)
                            )),
                        );
                    }

                    let received_state = q.state.as_deref().unwrap_or("").trim();
                    if !verify_oauth_state(&st.expected_state, received_state) {
                        let msg = "OAuth state mismatch (possible CSRF); please retry login.";
                        if let Some(sender) = st.tx.lock().ok().and_then(|mut g| g.take()) {
                            let _ = sender.send(Err(anyhow!(msg)));
                        }
                        return (
                            StatusCode::BAD_REQUEST,
                            Html(
                                "<html><body><h2>Authentication Error</h2><p>Invalid OAuth state parameter. Please retry from the terminal.</p></body></html>"
                                    .to_string(),
                            ),
                        );
                    }

                    match q.code.map(|c| c.trim().to_string()).filter(|c| !c.is_empty()) {
                        Some(code) => {
                            if let Some(sender) = st.tx.lock().ok().and_then(|mut g| g.take()) {
                                let _ = sender.send(Ok(code));
                            }
                            (
                                StatusCode::OK,
                                Html(
                                    "<html><body><h2>Atlassian Sign-In Complete</h2><p>You can close this browser tab and return to your terminal.</p></body></html>"
                                        .to_string(),
                                ),
                            )
                        }
                        None => {
                            let msg = "OAuth callback did not contain an authorization code.";
                            if let Some(sender) = st.tx.lock().ok().and_then(|mut g| g.take()) {
                                let _ = sender.send(Err(anyhow!(msg)));
                            }
                            (
                                StatusCode::BAD_REQUEST,
                                Html(
                                    "<html><body><h2>Authentication Error</h2><p>Missing authorization code.</p></body></html>"
                                        .to_string(),
                                ),
                            )
                        }
                    }
                },
            ),
        )
        .with_state(cb_state);

    tokio::spawn(async move {
        let _ = axum::serve(listener, router)
            .with_graceful_shutdown(async move {
                let _ = shutdown_rx.await;
            })
            .await;
    });

    Ok(OAuthLoopbackSession {
        authorize_url,
        redirect_uri,
        state,
        callback_rx,
        shutdown_tx: Some(shutdown_tx),
    })
}

/// Runs the full Atlassian Cloud OAuth 2.0 (3LO) loopback flow:
/// starts a local HTTP listener, opens the consent URL in the default browser (when
/// `opts.open_browser` is `true` and allowed), verifies the returned `state` and `code`,
/// exchanges the code for tokens, and discovers all accessible Cloud sites.
pub async fn run_oauth_loopback_login(
    http: &reqwest::Client,
    opts: &OAuthLoopbackOptions,
) -> Result<(StoredCredentials, Vec<AccessibleResource>)> {
    let session = start_oauth_loopback_session(opts).await?;
    if opts.open_browser
        && !open_browser_if_allowed(&session.authorize_url, Some("ATLASSIAN_NO_BROWSER"))
    {
        eprintln!(
            "Could not open browser automatically. Open this URL manually:\n{}",
            session.authorize_url
        );
    }
    session.finish(http, opts).await
}

async fn fetch_oauth_me_email(
    http: &reqwest::Client,
    api_base: &str,
    access_token: &str,
) -> Result<Option<String>> {
    if access_token.trim().is_empty() {
        return Ok(None);
    }
    let url = format!("{}/me", effective_api_base(api_base));
    let resp = http
        .get(&url)
        .header(
            reqwest::header::AUTHORIZATION,
            format!("Bearer {}", access_token.trim()),
        )
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .await?;
    if !resp.status().is_success() {
        return Ok(None);
    }
    let val: Value = resp.json().await?;
    Ok(val
        .get("email")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string))
}

#[derive(Deserialize)]
struct OAuthTokenResponse {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    expires_in: Option<u64>,
    #[serde(default)]
    scope: Option<String>,
}

async fn parse_oauth_token_response(
    resp: reqwest::Response,
    op_label: &str,
) -> Result<OAuthTokenResponse> {
    let status = resp.status();
    let text = resp
        .text()
        .await
        .with_context(|| format!("Failed to read {op_label} response body"))?;
    if !status.is_success() {
        bail!(
            "{op_label} failed (HTTP {status}): {}",
            extract_oauth_error(&text)
        );
    }
    let parsed: OAuthTokenResponse = serde_json::from_str(&text)
        .with_context(|| format!("Failed to parse {op_label} JSON response"))?;
    if parsed.access_token.trim().is_empty() {
        bail!("{op_label} returned an empty access_token");
    }
    Ok(parsed)
}

fn extract_oauth_error(body: &str) -> String {
    if let Ok(val) = serde_json::from_str::<Value>(body) {
        let err = val
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        let desc = val
            .get("error_description")
            .or_else(|| val.get("message"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        match (err, desc) {
            ("", "") => {}
            (e, "") => return e.to_string(),
            ("", d) => return d.to_string(),
            (e, d) => return format!("{e}: {d}"),
        }
    }
    let trimmed = body.trim();
    if trimmed.is_empty() {
        "empty error response".to_string()
    } else {
        trimmed.chars().take(240).collect()
    }
}

fn split_oauth_scopes(raw: Option<&str>) -> Vec<String> {
    raw.unwrap_or("")
        .split_whitespace()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

fn effective_auth_base(auth_base: &str) -> String {
    let normalized = normalize_base_url(auth_base);
    if normalized.is_empty() {
        DEFAULT_OAUTH_AUTH_BASE.to_string()
    } else {
        normalized
    }
}

fn effective_api_base(api_base: &str) -> String {
    let normalized = normalize_base_url(api_base);
    if normalized.is_empty() {
        DEFAULT_OAUTH_API_BASE.to_string()
    } else {
        normalized
    }
}

fn html_escape(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
