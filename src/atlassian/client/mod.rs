//! Core HTTP client with Cloud/DataCenter routing, OAuth 2.0 (3LO) gateway routing,
//! `401` single-flight OAuth refresh, `429 Retry-After` backoff, and `SiteClientPool`.

mod error;
mod parse;
mod pool;
#[cfg(test)]
mod tests;
mod tls;
mod transport;

use std::{
    collections::HashMap,
    sync::{atomic::AtomicBool, Arc, OnceLock, RwLock},
};

use anyhow::{bail, Result};
use reqwest::{
    header::{CONTENT_LENGTH, CONTENT_TYPE},
    StatusCode,
};
use serde_json::{json, Value};
use url::Url;

use crate::{
    auth::{AuthManager, DEFAULT_OAUTH_API_BASE, DEFAULT_OAUTH_AUTH_BASE},
    config::{normalize_base_url, AppConfig, DeploymentKind, SiteProfile},
    models::UserSummary,
};

#[cfg(test)]
use error::is_anonymous_error;
pub(crate) use error::{
    detect_anonymous_response, error_payload, http_status_code, is_not_found_error,
    AnonymousSignal, CodedError, HttpStatusError,
};
pub use error::{IdentityProbe, ProbeFailure};
pub(crate) use parse::{
    first_nonempty_str, join_url, json_id_to_string, next_link_page_state, offset_page_state,
    parse_attachment_item, parse_user_summary,
};
pub(crate) use pool::PoolEnv;
pub use pool::SiteClientPool;
#[cfg(test)]
use tls::tls_trust_hint;
pub(crate) use tls::{
    build_http_client, extra_ca_config, extra_ca_sources, ExtraCaSource, EXTRA_CA_ENV,
};

use error::is_json_rest_path;
use tls::build_shared_http_client;

#[derive(Clone)]
pub struct AtlassianClient {
    pub(crate) http: reqwest::Client,
    /// Lazily built no-redirect client for attachment downloads (shared by clones).
    pub(crate) download_http: Arc<OnceLock<reqwest::Client>>,
    pub(crate) config: AppConfig,
    pub(crate) auth: AuthManager,
    /// Separate credential for requests under the Confluence root (Data Center PATs are
    /// per application). "None" means every request uses "auth".
    pub(crate) confluence_auth: Option<AuthManager>,
    pub(crate) me_cache: Arc<RwLock<Option<UserSummary>>>,
    pub(crate) space_id_cache: Arc<RwLock<HashMap<String, (String, String)>>>,
    /// Remembers per client when Cloud `/rest/api/3/project/search` returned 404/405/400 so
    /// subsequent `list_projects` calls go straight to `/rest/api/3/project`.
    pub(crate) project_search_fallback: Arc<AtomicBool>,
    pub(crate) site_id: String,
    pub(crate) cloud_id: Option<String>,
    pub(crate) api_gateway_base: String,
    pub(crate) oauth_auth_base: String,
}

impl AtlassianClient {
    pub fn new(config: AppConfig, auth: AuthManager) -> Result<Self> {
        let http = build_shared_http_client()?;
        let site_id = config
            .default_site_profile()
            .map(|s| s.id)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "default".to_string());
        Ok(Self {
            http,
            download_http: Arc::new(OnceLock::new()),
            config,
            auth,
            confluence_auth: None,
            me_cache: Arc::new(RwLock::new(None)),
            space_id_cache: Arc::new(RwLock::new(HashMap::new())),
            project_search_fallback: Arc::new(AtomicBool::new(false)),
            site_id,
            cloud_id: None,
            api_gateway_base: DEFAULT_OAUTH_API_BASE.to_string(),
            oauth_auth_base: DEFAULT_OAUTH_AUTH_BASE.to_string(),
        })
    }

    pub fn with_site_id(mut self, site_id: impl Into<String>) -> Self {
        let trimmed = site_id.into().trim().to_string();
        if !trimmed.is_empty() {
            self.site_id = trimmed;
        }
        self
    }

    /// Creates a site-scoped client supporting OAuth 3LO gateway routing when `site.cloud_id` is `Some`.
    pub fn for_site(
        site: &SiteProfile,
        auth: AuthManager,
        api_gateway_base: Option<String>,
    ) -> Result<Self> {
        let http = build_shared_http_client()?;
        Ok(Self::for_site_with_http(site, auth, http, api_gateway_base))
    }

    /// Creates a site-scoped client sharing an existing `reqwest::Client` connection pool.
    pub fn for_site_with_http(
        site: &SiteProfile,
        auth: AuthManager,
        http: reqwest::Client,
        api_gateway_base: Option<String>,
    ) -> Self {
        let config = AppConfig {
            site_url: normalize_base_url(&site.site_url),
            confluence_url: normalize_base_url(&site.confluence_url),
            deployment: site.deployment,
            profile: site.account_id.clone(),
            ..AppConfig::default()
        };

        let gateway = api_gateway_base
            .as_deref()
            .map(normalize_base_url)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_OAUTH_API_BASE.to_string());
        let cloud_id = site
            .cloud_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        Self {
            http,
            download_http: Arc::new(OnceLock::new()),
            config,
            auth,
            confluence_auth: None,
            me_cache: Arc::new(RwLock::new(None)),
            space_id_cache: Arc::new(RwLock::new(HashMap::new())),
            project_search_fallback: Arc::new(AtomicBool::new(false)),
            site_id: if site.id.trim().is_empty() {
                "default".to_string()
            } else {
                site.id.trim().to_string()
            },
            cloud_id,
            api_gateway_base: gateway,
            oauth_auth_base: DEFAULT_OAUTH_AUTH_BASE.to_string(),
        }
    }

    /// Overrides the OAuth token endpoint base URL (defaults to `https://auth.atlassian.com`).
    pub fn with_oauth_auth_base(mut self, auth_base: impl Into<String>) -> Self {
        let normalized = normalize_base_url(&auth_base.into());
        if !normalized.is_empty() {
            self.oauth_auth_base = normalized;
        }
        self
    }

    /// Convenience constructor for tests and programmatic callers with explicit base URLs.
    pub fn with_base_urls(
        site_url: impl Into<String>,
        confluence_url: impl Into<String>,
        deployment: DeploymentKind,
        auth: AuthManager,
    ) -> Result<Self> {
        let config = AppConfig {
            site_url: normalize_base_url(&site_url.into()),
            confluence_url: normalize_base_url(&confluence_url.into()),
            deployment,
            ..AppConfig::default()
        };
        Self::new(config, auth)
    }

    /// Copies workspace-wide defaults (default project/board/space, download directory,
    /// sync interval, OAuth client) from the loaded configuration into this site client.
    /// Site identity (URLs, deployment, profile, site lists) is left untouched.
    pub fn with_workspace_defaults(mut self, base: &AppConfig) -> Self {
        self.config.default_project = base.default_project.clone();
        self.config.default_board_id = base.default_board_id;
        self.config.default_space_key = base.default_space_key.clone();
        self.config.download_dir = base.download_dir.clone();
        self.config.sync_interval_secs = base.sync_interval_secs;
        self.config.oauth_client_id = base.oauth_client_id.clone();
        self.config.oauth_client_secret = base.oauth_client_secret.clone();
        self
    }

    /// Uses "auth" for every request under the Confluence root instead of the site credential.
    pub fn with_confluence_auth(mut self, auth: AuthManager) -> Self {
        self.confluence_auth = Some(auth);
        self
    }

    pub fn config(&self) -> &AppConfig {
        &self.config
    }

    pub fn auth(&self) -> &AuthManager {
        &self.auth
    }

    /// Credential used for Confluence requests (the site credential unless a separate one is set).
    pub fn confluence_auth(&self) -> &AuthManager {
        self.confluence_auth.as_ref().unwrap_or(&self.auth)
    }

    /// Account id of the separate Confluence credential, when one is configured.
    pub fn confluence_credential_account(&self) -> Option<&str> {
        self.confluence_auth.as_ref().map(|a| a.account_id())
    }

    /// True when "target_url" lies under this client's Confluence root at a path-segment
    /// boundary ("https://wiki.corp/confluence2" is not under "https://wiki.corp/confluence").
    pub(crate) fn is_confluence_url(&self, target_url: &str) -> bool {
        let site_root = normalize_base_url(self.site_url());
        [self.confluence_root_url(), self.confluence_api_base_url()]
            .iter()
            .map(|root| normalize_base_url(root))
            // A Confluence root identical to the Jira root cannot be told apart by URL.
            .filter(|root| !root.is_empty() && *root != site_root)
            .any(|root| strip_url_prefix(target_url, &root).is_some())
    }

    /// Selects the credential for "target_url": the Confluence credential only for URLs
    /// under the Confluence root, the site credential for everything else.
    pub(crate) fn auth_for_url(&self, target_url: &str) -> &AuthManager {
        match &self.confluence_auth {
            Some(conf) if self.is_confluence_url(target_url) => conf,
            _ => &self.auth,
        }
    }

    pub fn site_id(&self) -> &str {
        &self.site_id
    }

    pub fn cloud_id(&self) -> Option<&str> {
        self.cloud_id.as_deref()
    }

    pub fn deployment(&self) -> DeploymentKind {
        self.config.deployment
    }

    /// Human-facing Atlassian site URL (always preserved for browser `web_url` links).
    pub fn site_url(&self) -> &str {
        &self.config.site_url
    }

    /// Human-facing Confluence root URL (always preserved for browser `web_url` links).
    pub fn confluence_root_url(&self) -> String {
        self.config.effective_confluence_root()
    }

    /// Effective Jira REST / Agile API base URL:
    /// - OAuth 3LO Cloud (`cloud_id` present): `{api_gateway_base}/ex/jira/{cloud_id}`
    /// - Direct Cloud / Data Center: `{site_url}`
    pub fn jira_api_base_url(&self) -> String {
        if let Some(cid) = self
            .cloud_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            format!(
                "{}/ex/jira/{}",
                normalize_base_url(&self.api_gateway_base),
                urlencoding::encode(cid)
            )
        } else {
            normalize_base_url(&self.config.site_url)
        }
    }

    /// Effective Confluence REST API base URL:
    /// - OAuth 3LO Cloud (`cloud_id` present): `{api_gateway_base}/ex/confluence/{cloud_id}/wiki`
    /// - Direct Cloud / Data Center: `{effective_confluence_root}`
    pub fn confluence_api_base_url(&self) -> String {
        if let Some(cid) = self
            .cloud_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            format!(
                "{}/ex/confluence/{}/wiki",
                normalize_base_url(&self.api_gateway_base),
                urlencoding::encode(cid)
            )
        } else {
            self.config.effective_confluence_root()
        }
    }

    /// Translates human-facing site / Confluence URLs into Atlassian OAuth 3LO Gateway URLs
    /// when `cloud_id` is configured, while leaving non-OAuth or already-routed URLs intact.
    pub(crate) fn resolve_api_url(&self, url: &str) -> String {
        let Some(cid) = self
            .cloud_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return url.to_string();
        };

        let gateway = normalize_base_url(&self.api_gateway_base);
        let gateway_ex_prefix = format!("{gateway}/ex/");
        if url.starts_with(&gateway_ex_prefix) {
            return url.to_string();
        }

        // Match Confluence root first because `{site_url}/wiki` is a prefix extension of `{site_url}`.
        let conf_root = self.confluence_root_url();
        if !conf_root.is_empty() {
            if let Some(rest) = strip_url_prefix(url, &conf_root) {
                return format!(
                    "{}/ex/confluence/{}/wiki{rest}",
                    gateway,
                    urlencoding::encode(cid)
                );
            }
        }

        let site_root = normalize_base_url(self.site_url());
        if !site_root.is_empty() {
            if let Some(rest) = strip_url_prefix(url, &site_root) {
                return format!("{}/ex/jira/{}{rest}", gateway, urlencoding::encode(cid));
            }
        }

        url.to_string()
    }

    pub fn cached_me(&self) -> Option<UserSummary> {
        self.me_cache.read().ok().and_then(|g| g.clone())
    }

    pub fn set_cached_me(&self, me: UserSummary) {
        if let Ok(mut g) = self.me_cache.write() {
            *g = Some(me);
        }
    }

    pub(crate) fn require_site_url(&self) -> Result<String> {
        let url = normalize_base_url(self.site_url());
        if !url.is_empty() {
            return Ok(url);
        }
        let api_base = self.jira_api_base_url();
        if !api_base.is_empty() {
            return Ok(api_base);
        }
        bail!("Atlassian site URL is not configured. Run `atlassian login --url <URL>` or set ATLASSIAN_SITE_URL.");
    }

    pub(crate) fn require_confluence_root(&self) -> Result<String> {
        let url = self.confluence_root_url();
        if !url.trim().is_empty() {
            return Ok(url);
        }
        let api_base = self.confluence_api_base_url();
        if !api_base.trim().is_empty() {
            return Ok(api_base);
        }
        bail!("Confluence URL is not configured. Run `confluence login --url <URL>` or set ATLASSIAN_CONFLUENCE_URL.");
    }

    pub async fn get_myself(&self) -> Result<UserSummary> {
        let base = self.require_site_url()?;
        let url = match self.deployment() {
            DeploymentKind::Cloud => format!("{base}/rest/api/3/myself"),
            DeploymentKind::DataCenter => format!("{base}/rest/api/2/myself"),
        };
        let val: Value = self.get_json(&url).await?;
        let me = parse_user_summary(&val, self.deployment());
        // An empty identity ("{}") is an anonymous answer, not a user: never cache it.
        if me.id.trim().is_empty() {
            return Err(self.anonymous_error(
                &self.resolve_api_url(&url),
                &AnonymousSignal::AnonymousPayload,
            ));
        }
        self.set_cached_me(me.clone());
        Ok(me)
    }

    /// Returns the cached signed-in Jira user for this client if already fetched, otherwise
    /// queries `/myself` and caches the verified identity.
    pub async fn get_myself_cached(&self) -> Result<UserSummary> {
        if let Some(me) = self.cached_me().filter(|u| !u.id.trim().is_empty()) {
            return Ok(me);
        }
        self.get_myself().await
    }

    /// "Confluence" or "Jira", for messages about "target_url".
    fn product_for_url(&self, target_url: &str) -> &'static str {
        let path = Url::parse(target_url)
            .map(|u| u.path().to_string())
            .unwrap_or_default();
        let jira_path = [
            "/rest/api/2/",
            "/rest/api/3/",
            "/rest/agile/",
            "/rest/greenhopper/",
        ]
        .iter()
        .any(|p| path.contains(p));
        let under_confluence = [self.confluence_root_url(), self.confluence_api_base_url()]
            .iter()
            .map(|root| normalize_base_url(root))
            .filter(|root| !root.is_empty())
            .any(|root| strip_url_prefix(target_url, &root).is_some());
        if self.is_confluence_url(target_url) || (under_confluence && !jira_path) {
            "Confluence"
        } else {
            "Jira"
        }
    }

    /// Builds the 401-style error for a 200-but-anonymous response, so the existing 401
    /// handling (auth pause, error formatting) applies. Never includes the credential.
    pub(crate) fn anonymous_error(
        &self,
        target_url: &str,
        signal: &AnonymousSignal,
    ) -> anyhow::Error {
        let host = Url::parse(target_url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_string))
            .unwrap_or_else(|| "the server".to_string());
        let product = self.product_for_url(target_url);
        let hint = if product == "Confluence" && self.deployment() == DeploymentKind::DataCenter {
            format!(
                "Data Center PATs are per application — a Jira PAT does not work on Confluence. Set ATLASSIAN_CONFLUENCE_PAT or run \"atlassian login --site {} --confluence-pat <PAT>\" (stored under confluence_account_id), then \"atlassian doctor --probe\".",
                self.site_id()
            )
        } else if self.deployment() == DeploymentKind::DataCenter {
            "Check the PAT and run \"atlassian login --url <URL> --pat <PAT>\" again, then \"atlassian doctor --probe\".".to_string()
        } else {
            "Run \"atlassian login\" again, then \"atlassian doctor --probe\".".to_string()
        };
        let message = format!(
            "{product} at {host} answered HTTP 200 as an anonymous user ({}): the credential was not accepted. {hint}",
            signal.evidence()
        );
        let kind = match signal {
            AnonymousSignal::HeaderAnonymous => "x-ausername",
            AnonymousSignal::SeraphLoginFailed(_) => "x-seraph-loginreason",
            AnonymousSignal::HtmlLoginPage => "html-login-page",
            AnonymousSignal::AnonymousPayload => "anonymous-payload",
        };
        HttpStatusError {
            status: StatusCode::UNAUTHORIZED,
            message,
            body: json!({ "anonymous_signal": kind }).to_string(),
        }
        .into()
    }

    /// Checks a successful JSON-API response for signs that it was served anonymously.
    pub(super) fn anonymous_signal_for(
        &self,
        target_url: &str,
        resp: &reqwest::Response,
    ) -> Option<AnonymousSignal> {
        let headers = resp.headers();
        let has_body = headers
            .get(CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<u64>().ok())
            .is_none_or(|len| len > 0);
        let content_type =
            if resp.status() == StatusCode::OK && has_body && is_json_rest_path(target_url) {
                headers.get(CONTENT_TYPE).and_then(|v| v.to_str().ok())
            } else {
                None
            };
        detect_anonymous_response(headers, content_type)
    }
}

fn strip_url_prefix<'a>(url: &'a str, prefix: &str) -> Option<&'a str> {
    let rest = url.strip_prefix(prefix)?;
    if rest.is_empty() || rest.starts_with('/') || rest.starts_with('?') {
        Some(rest)
    } else {
        None
    }
}
