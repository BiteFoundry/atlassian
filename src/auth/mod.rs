//! Atlassian authentication manager: Cloud (`OAuth 2.0 3LO`, shared `CloudAccountToken`,
//! `Basic base64(email:api_token)`) + Data Center (`Bearer PAT` or `Basic`) backed by
//! `bitefoundry-auth` (`KeyringTokenStore`, `MemoryTokenStore`, `write_atomic_0600`).

mod oauth;
#[cfg(test)]
mod tests;

use std::{
    collections::{BTreeMap, HashMap},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{anyhow, Context, Result};
use base64::{engine::general_purpose::STANDARD as BASE64_STANDARD, Engine as _};
use bitefoundry_auth::{
    write_atomic_0600, KeyringStoreConfig, KeyringTokenStore, MemoryTokenStore, TokenBackend,
    TokenStore, WINDOWS_CRED_MAX_BYTES,
};
use serde::{Deserialize, Serialize};

use crate::config::{
    credentials_fallback_path, normalize_base_url, slugify_site_id, AppConfig, DeploymentKind,
    SiteProfile,
};

pub use oauth::{
    build_oauth_authorize_url, exchange_oauth_code, fetch_accessible_resources,
    refresh_oauth_token, run_oauth_loopback_login, start_oauth_loopback_session,
    OAuthLoopbackOptions, OAuthLoopbackSession, DEFAULT_OAUTH_API_BASE, DEFAULT_OAUTH_AUTH_BASE,
    DEFAULT_OAUTH_SCOPES,
};

const KEYRING_SERVICE: &str = "atlassian-cli";

pub const OAUTH_REFRESH_MARGIN_SECS: u64 = 60;

/// An Atlassian Cloud site returned by `GET /oauth/token/accessible-resources`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessibleResource {
    /// Atlassian Cloud `cloudId` used in `https://api.atlassian.com/ex/{jira,confluence}/{id}`.
    pub id: String,
    /// Human-facing Cloud site URL (e.g. `https://acme.atlassian.net`).
    pub url: String,
    /// Site display name.
    pub name: String,
    #[serde(default)]
    pub scopes: Vec<String>,
    #[serde(default, rename = "avatarUrl", alias = "avatar_url")]
    pub avatar_url: Option<String>,
}

impl AccessibleResource {
    /// Converts this discovered Cloud resource into a [`SiteProfile`] linked to `account_id`.
    pub fn to_site_profile(&self, account_id: impl Into<String>) -> SiteProfile {
        let normalized_url = normalize_base_url(&self.url);
        let id = slugify_site_id(if !normalized_url.is_empty() {
            &normalized_url
        } else {
            &self.name
        });
        let display_name = if self.name.trim().is_empty() {
            id.clone()
        } else {
            self.name.trim().to_string()
        };
        SiteProfile {
            id,
            name: display_name,
            site_url: normalized_url,
            confluence_url: String::new(),
            deployment: DeploymentKind::Cloud,
            cloud_id: Some(self.id.trim().to_string()),
            account_id: account_id.into(),
            enabled: true,
            scopes: self.scopes.clone(),
            confluence_account_id: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "auth_kind", rename_all = "snake_case")]
pub enum StoredCredentials {
    /// Atlassian Cloud (`email` + API Token -> `Authorization: Basic base64(email:token)`)
    /// or Data Center Basic auth.
    ApiToken {
        site_url: String,
        email: String,
        api_token: String,
        deployment: DeploymentKind,
    },
    /// Personal Access Token or Bearer token (`Authorization: Bearer <token>`).
    BearerPat {
        site_url: String,
        token: String,
        deployment: DeploymentKind,
    },
    /// Atlassian Cloud OAuth 2.0 (3LO) credentials with automatic refresh token rotation.
    CloudOAuth {
        #[serde(default)]
        email: Option<String>,
        access_token: String,
        #[serde(default)]
        refresh_token: Option<String>,
        #[serde(default)]
        expires_at_epoch: u64,
        client_id: String,
        #[serde(default)]
        client_secret: Option<String>,
        #[serde(default)]
        scopes: Vec<String>,
    },
    /// Account-level Atlassian Cloud API Token shared across unlimited `*.atlassian.net` sites.
    CloudAccountToken { email: String, api_token: String },
}

impl StoredCredentials {
    pub fn site_url(&self) -> &str {
        match self {
            Self::ApiToken { site_url, .. } | Self::BearerPat { site_url, .. } => site_url,
            Self::CloudOAuth { .. } | Self::CloudAccountToken { .. } => "",
        }
    }

    pub fn deployment(&self) -> DeploymentKind {
        match self {
            Self::ApiToken { deployment, .. } | Self::BearerPat { deployment, .. } => *deployment,
            Self::CloudOAuth { .. } | Self::CloudAccountToken { .. } => DeploymentKind::Cloud,
        }
    }

    pub fn auth_kind_label(&self) -> &'static str {
        match self {
            Self::ApiToken { deployment, .. } => match deployment {
                DeploymentKind::Cloud => "cloud_api_token",
                DeploymentKind::DataCenter => "datacenter_basic",
            },
            Self::BearerPat { deployment, .. } => match deployment {
                DeploymentKind::Cloud => "cloud_pat",
                DeploymentKind::DataCenter => "datacenter_pat",
            },
            Self::CloudOAuth { .. } => "cloud_oauth",
            Self::CloudAccountToken { .. } => "cloud_account_token",
        }
    }

    pub fn is_oauth(&self) -> bool {
        matches!(self, Self::CloudOAuth { .. })
    }

    pub fn oauth_access_token(&self) -> Option<&str> {
        match self {
            Self::CloudOAuth { access_token, .. } => Some(access_token.trim()),
            _ => None,
        }
    }

    /// Returns `true` if this is a `CloudOAuth` credential whose token expires within `margin_secs`.
    pub fn is_expired_within(&self, margin_secs: u64) -> bool {
        match self {
            Self::CloudOAuth {
                expires_at_epoch, ..
            } => {
                if *expires_at_epoch == 0 {
                    false
                } else {
                    now_epoch_secs().saturating_add(margin_secs) >= *expires_at_epoch
                }
            }
            _ => false,
        }
    }

    pub fn authorization_header(&self) -> String {
        match self {
            Self::ApiToken {
                email, api_token, ..
            }
            | Self::CloudAccountToken { email, api_token } => {
                let raw = format!("{}:{}", email.trim(), api_token.trim());
                format!("Basic {}", BASE64_STANDARD.encode(raw.as_bytes()))
            }
            Self::BearerPat { token, .. } => format!("Bearer {}", token.trim()),
            Self::CloudOAuth { access_token, .. } => format!("Bearer {}", access_token.trim()),
        }
    }

    pub fn status_summary(&self) -> String {
        match self {
            Self::ApiToken {
                email, deployment, ..
            } => match deployment {
                DeploymentKind::Cloud => format!("Signed in (Cloud API Token: {email})"),
                DeploymentKind::DataCenter => format!("Signed in (Data Center Basic: {email})"),
            },
            Self::BearerPat { deployment, .. } => match deployment {
                DeploymentKind::Cloud => "Signed in (Cloud Bearer PAT)".to_string(),
                DeploymentKind::DataCenter => "Signed in (Data Center PAT)".to_string(),
            },
            Self::CloudOAuth { email, .. } => {
                match email.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    Some(e) => format!("Signed in (Cloud OAuth 2.0: {e})"),
                    None => "Signed in (Cloud OAuth 2.0)".to_string(),
                }
            }
            Self::CloudAccountToken { email, .. } => {
                format!("Signed in (Cloud Shared API Token: {email})")
            }
        }
    }
}

pub(crate) fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn global_refresh_mutex(key: &str) -> Arc<tokio::sync::Mutex<()>> {
    static LOCKS: OnceLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> = OnceLock::new();
    let map = LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
    guard
        .entry(key.to_string())
        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
        .clone()
}

/// How credentials supplied through environment variables (`ATLASSIAN_PAT`,
/// `ATLASSIAN_API_TOKEN` + `ATLASSIAN_EMAIL`, ...) rank against stored credentials.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EnvCredentialPolicy {
    /// Environment credentials win over stored ones (single-site behaviour).
    #[default]
    Primary,
    /// Stored credentials win; the environment is used only when nothing is stored.
    FallbackOnly,
    /// Environment credentials are never used for this account.
    Never,
}

impl EnvCredentialPolicy {
    fn strength(self) -> u8 {
        match self {
            Self::Primary => 2,
            Self::FallbackOnly => 1,
            Self::Never => 0,
        }
    }

    /// The policy that lets the environment apply more often.
    pub fn strongest(self, other: Self) -> Self {
        if other.strength() > self.strength() {
            other
        } else {
            self
        }
    }
}

#[derive(Debug, Clone)]
pub struct AuthManager {
    profile: String,
    direct_store: Option<MemoryTokenStore<StoredCredentials>>,
    fallback_path_override: Option<PathBuf>,
    refresh_lock: Arc<tokio::sync::Mutex<()>>,
    env_policy: EnvCredentialPolicy,
}

impl AuthManager {
    pub fn new(profile: impl Into<String>) -> Self {
        let profile = profile.into();
        let profile = if profile.trim().is_empty() {
            "default".to_string()
        } else {
            profile.trim().to_string()
        };
        let lock_key = format!("default::{}", profile);
        Self {
            profile,
            direct_store: None,
            fallback_path_override: None,
            refresh_lock: global_refresh_mutex(&lock_key),
            env_policy: EnvCredentialPolicy::Primary,
        }
    }

    /// Creates an `AuthManager` bound to a specific multi-site `account_id`.
    pub fn for_account(account_id: impl Into<String>) -> Self {
        Self::new(account_id)
    }

    /// Derives an `AuthManager` for `account_id` preserving this manager's fallback file path override.
    pub fn with_account(&self, account_id: impl Into<String>) -> Self {
        let mut mgr = Self::for_account(account_id);
        if let Some(ref path) = self.fallback_path_override {
            mgr = mgr.with_fallback_path(path.clone());
        }
        mgr
    }

    /// Creates an in-memory `AuthManager` with fixed credentials (never touches OS keyring or disk).
    pub fn with_credentials(profile: impl Into<String>, creds: StoredCredentials) -> Self {
        let profile = profile.into();
        let profile = if profile.trim().is_empty() {
            "default".to_string()
        } else {
            profile.trim().to_string()
        };
        Self {
            profile,
            direct_store: Some(MemoryTokenStore::with_value(creds)),
            fallback_path_override: None,
            refresh_lock: Arc::new(tokio::sync::Mutex::new(())),
            env_policy: EnvCredentialPolicy::Primary,
        }
    }

    /// Alias kept for convenience when constructing static credentials in tests or callers.
    pub fn from_static(profile: impl Into<String>, creds: StoredCredentials) -> Self {
        Self::with_credentials(profile, creds)
    }

    /// Overrides the fallback credentials file path (and bypasses OS keyring) for isolated testing.
    pub fn with_fallback_path(mut self, path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let lock_key = format!("file:{}::{}", path.display(), self.profile);
        self.refresh_lock = global_refresh_mutex(&lock_key);
        self.fallback_path_override = Some(path);
        self
    }

    /// Sets how environment credentials rank against this account's stored credentials.
    pub fn with_env_policy(mut self, policy: EnvCredentialPolicy) -> Self {
        self.env_policy = policy;
        self
    }

    pub fn env_policy(&self) -> EnvCredentialPolicy {
        self.env_policy
    }

    pub fn profile(&self) -> &str {
        &self.profile
    }

    pub fn account_id(&self) -> &str {
        &self.profile
    }

    fn effective_fallback_path(&self) -> PathBuf {
        self.fallback_path_override
            .clone()
            .unwrap_or_else(credentials_fallback_path)
    }

    fn keyring_store(&self) -> KeyringTokenStore<StoredCredentials> {
        let scratch = self
            .effective_fallback_path()
            .with_extension("keyring-scratch.tmp");
        let cfg = KeyringStoreConfig::new(KEYRING_SERVICE, scratch)
            .with_account(&self.profile)
            .with_disable_keyring_env("ATLASSIAN_DISABLE_KEYRING");
        KeyringTokenStore::new(cfg)
    }

    pub fn load_credentials(&self) -> Result<Option<StoredCredentials>> {
        // An isolated fallback file (tests, DI) never consults the process environment.
        self.load_credentials_with_env(self.fallback_path_override.is_none())
    }

    /// Resolution order by [`EnvCredentialPolicy`]:
    /// Primary = direct, env, keyring, file; FallbackOnly = direct, keyring, file, env;
    /// Never = direct, keyring, file.
    fn load_credentials_with_env(&self, env_enabled: bool) -> Result<Option<StoredCredentials>> {
        if let Some(ref store) = self.direct_store {
            return store.load();
        }

        let env_enabled = env_enabled && self.env_policy != EnvCredentialPolicy::Never;
        if env_enabled && self.env_policy == EnvCredentialPolicy::Primary {
            if let Some(env_creds) = load_credentials_from_env() {
                return Ok(Some(env_creds));
            }
        }

        if self.fallback_path_override.is_none() {
            if let Some(parsed) = self.keyring_store().load_keyring() {
                return Ok(Some(parsed));
            }
        }

        let fallback = self.effective_fallback_path();
        let stored = load_profile_from_file(&fallback, &self.profile)?;
        if stored.is_some() {
            return Ok(stored);
        }
        if env_enabled && self.env_policy == EnvCredentialPolicy::FallbackOnly {
            return Ok(load_credentials_from_env());
        }
        Ok(None)
    }

    pub fn save_credentials(&self, creds: &StoredCredentials) -> Result<()> {
        if let Some(ref store) = self.direct_store {
            return store.save(creds);
        }

        let fallback = self.effective_fallback_path();
        if self.fallback_path_override.is_none() {
            let kr = self.keyring_store();
            if kr.should_use_keyring() {
                let payload_len = serde_json::to_string_pretty(creds)
                    .context("Failed to serialize credentials")?
                    .len();
                if !(cfg!(target_os = "windows") && payload_len > WINDOWS_CRED_MAX_BYTES) {
                    if let Ok(TokenBackend::FileFallback) = kr.save_with_backend(creds) {
                        let _ = fs::remove_file(&kr.config().fallback_path);
                    }
                }
            }
        }

        // Mirror to multi-profile fallback file for consistency across headless/CLI sessions.
        save_profile_to_file(&fallback, &self.profile, creds)
    }

    pub fn delete_credentials(&self) -> Result<()> {
        if let Some(ref store) = self.direct_store {
            return store.clear();
        }

        if self.fallback_path_override.is_none() {
            let _ = self.keyring_store().clear();
        }
        let fallback = self.effective_fallback_path();
        delete_profile_from_file(&fallback, &self.profile)
    }

    /// Lists all stored accounts from the fallback credentials file (and includes this manager's
    /// in-memory or keyring account if not already present).
    pub fn list_accounts(&self) -> Result<Vec<(String, StoredCredentials)>> {
        let mut map = if self.direct_store.is_some() {
            BTreeMap::new()
        } else {
            load_credentials_map(&self.effective_fallback_path())?
        };
        if let Ok(Some(current)) = self.load_credentials() {
            map.entry(self.profile.clone()).or_insert(current);
        }
        Ok(map.into_iter().collect())
    }

    /// Ensures stored credentials are fresh. For `CloudOAuth` credentials expiring within
    /// [`OAUTH_REFRESH_MARGIN_SECS`], acquires a single-flight `tokio::sync::Mutex` so concurrent
    /// callers do not stampede token refresh (and rotate refresh tokens safely).
    pub async fn ensure_fresh_credentials(
        &self,
        http: &reqwest::Client,
        auth_base: &str,
    ) -> Result<StoredCredentials> {
        let creds = self.load_credentials()?.ok_or_else(|| {
            anyhow!("Not signed in. Run `atlassian login` or `confluence login` first.")
        })?;
        if !creds.is_expired_within(OAUTH_REFRESH_MARGIN_SECS) {
            return Ok(creds);
        }

        let _guard = self.refresh_lock.lock().await;
        let current = self.load_credentials()?.ok_or_else(|| {
            anyhow!("Not signed in. Run `atlassian login` or `confluence login` first.")
        })?;
        if !current.is_expired_within(OAUTH_REFRESH_MARGIN_SECS) {
            return Ok(current);
        }

        let refreshed = refresh_oauth_token(http, auth_base, &current).await?;
        self.save_credentials(&refreshed)?;
        Ok(refreshed)
    }

    /// Forces a single-flight OAuth token refresh (used on HTTP `401`). If another concurrent
    /// task has already refreshed past `stale_access_token`, reuses the newly saved token without
    /// issuing a duplicate refresh call.
    pub async fn force_refresh_credentials(
        &self,
        http: &reqwest::Client,
        auth_base: &str,
        stale_access_token: Option<&str>,
    ) -> Result<StoredCredentials> {
        let _guard = self.refresh_lock.lock().await;
        let current = self.load_credentials()?.ok_or_else(|| {
            anyhow!("Not signed in. Run `atlassian login` or `confluence login` first.")
        })?;
        if !current.is_oauth() {
            return Ok(current);
        }

        if let (Some(stale), Some(cur_token)) = (stale_access_token, current.oauth_access_token()) {
            if !stale.is_empty()
                && cur_token != stale
                && !current.is_expired_within(OAUTH_REFRESH_MARGIN_SECS)
            {
                return Ok(current);
            }
        }

        let refreshed = refresh_oauth_token(http, auth_base, &current).await?;
        self.save_credentials(&refreshed)?;
        Ok(refreshed)
    }

    pub fn authorization_header(&self) -> Result<String> {
        let creds = self.load_credentials()?.ok_or_else(|| {
            anyhow!("Not signed in. Run `atlassian login` or `confluence login` first.")
        })?;
        Ok(creds.authorization_header())
    }

    pub fn is_logged_in(&self) -> bool {
        self.load_credentials().ok().flatten().is_some()
    }

    pub fn status_summary(&self) -> String {
        match self.load_credentials() {
            Ok(Some(creds)) => creds.status_summary(),
            _ => "Not signed in".to_string(),
        }
    }
}

fn load_credentials_from_env() -> Option<StoredCredentials> {
    if let Some(pat) = first_nonempty_env(&["ATLASSIAN_PAT", "JIRA_PAT"]) {
        let (site_url, deployment) = resolve_env_site_and_deployment(DeploymentKind::DataCenter);
        return Some(StoredCredentials::BearerPat {
            site_url,
            token: pat,
            deployment,
        });
    }

    let api_token = first_nonempty_env(&["ATLASSIAN_API_TOKEN", "JIRA_API_TOKEN"]);
    let email = first_nonempty_env(&["ATLASSIAN_EMAIL", "JIRA_EMAIL"]);
    if let (Some(api_token), Some(email)) = (api_token, email) {
        let (site_url, deployment) = resolve_env_site_and_deployment(DeploymentKind::Cloud);
        return Some(StoredCredentials::ApiToken {
            site_url,
            email,
            api_token,
            deployment,
        });
    }

    None
}

/// Site URL the environment credentials belong to, or `None` when the environment
/// carries no credentials. Used to scope them to one site in multi-site configurations.
pub(crate) fn env_credentials_site_url() -> Option<String> {
    load_credentials_from_env().map(|creds| normalize_base_url(creds.site_url()))
}

/// Confluence-only Data Center PAT from `ATLASSIAN_CONFLUENCE_PAT` (alias `CONFLUENCE_PAT`).
pub(crate) fn env_confluence_pat() -> Option<String> {
    first_nonempty_env(&["ATLASSIAN_CONFLUENCE_PAT", "CONFLUENCE_PAT"])
}

/// Confluence root named by `ATLASSIAN_CONFLUENCE_URL` (alias `CONFLUENCE_URL`), normalized.
pub(crate) fn env_confluence_url() -> Option<String> {
    first_nonempty_env(&["ATLASSIAN_CONFLUENCE_URL", "CONFLUENCE_URL"])
        .map(|u| normalize_base_url(&u))
        .filter(|u| !u.is_empty())
}

fn resolve_env_site_and_deployment(default_deployment: DeploymentKind) -> (String, DeploymentKind) {
    let cfg = AppConfig::load().ok();
    let env_url =
        first_nonempty_env(&["ATLASSIAN_SITE_URL", "JIRA_URL"]).map(|u| normalize_base_url(&u));
    let site_url = env_url
        .clone()
        .or_else(|| {
            cfg.as_ref()
                .map(|c| c.site_url.clone())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_default();

    let deployment = if let Some(dep) = first_nonempty_env(&["ATLASSIAN_DEPLOYMENT"]) {
        match dep.to_ascii_lowercase().as_str() {
            "cloud" => DeploymentKind::Cloud,
            "datacenter" | "dc" | "server" => DeploymentKind::DataCenter,
            _ => cfg
                .as_ref()
                .map(|c| c.deployment)
                .unwrap_or(default_deployment),
        }
    } else if let Some(ref u) = env_url {
        DeploymentKind::infer_from_url(u)
    } else if let Some(ref c) = cfg {
        if !c.site_url.is_empty() {
            c.deployment
        } else {
            default_deployment
        }
    } else {
        default_deployment
    };

    (site_url, deployment)
}

fn first_nonempty_env(names: &[&str]) -> Option<String> {
    for name in names {
        if let Ok(val) = std::env::var(name) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

type CredentialsMap = BTreeMap<String, StoredCredentials>;

fn load_credentials_map(path: &Path) -> Result<CredentialsMap> {
    if !path.exists() {
        return Ok(BTreeMap::new());
    }
    let raw = fs::read_to_string(path)
        .with_context(|| format!("Failed to read credentials file: {}", path.display()))?;
    if raw.trim().is_empty() {
        return Ok(BTreeMap::new());
    }
    serde_json::from_str::<CredentialsMap>(&raw)
        .with_context(|| format!("Failed to parse credentials file: {}", path.display()))
}

fn load_profile_from_file(path: &Path, profile: &str) -> Result<Option<StoredCredentials>> {
    let map = load_credentials_map(path)?;
    Ok(map.get(profile).cloned())
}

fn save_profile_to_file(path: &Path, profile: &str, creds: &StoredCredentials) -> Result<()> {
    let mut map = load_credentials_map(path).unwrap_or_default();
    map.insert(profile.to_string(), creds.clone());
    let json = serde_json::to_vec_pretty(&map).context("Failed to serialize credentials map")?;
    write_atomic_0600(path, &json)
}

fn delete_profile_from_file(path: &Path, profile: &str) -> Result<()> {
    if !path.exists() {
        return Ok(());
    }
    let mut map = load_credentials_map(path).unwrap_or_default();
    if map.remove(profile).is_none() {
        return Ok(());
    }
    if map.is_empty() {
        fs::remove_file(path)
            .with_context(|| format!("Failed to delete credentials file: {}", path.display()))?;
        return Ok(());
    }
    let json = serde_json::to_vec_pretty(&map).context("Failed to serialize credentials map")?;
    write_atomic_0600(path, &json)
}
