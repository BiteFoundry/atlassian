use std::{collections::HashMap, path::PathBuf};

use anyhow::{anyhow, Result};

use crate::{
    auth::{AuthManager, EnvCredentialPolicy, StoredCredentials},
    config::{normalize_url_for_match, AppConfig, DeploymentKind, SiteProfile},
};

use super::{tls::build_shared_http_client, AtlassianClient};

/// Manages per-site [`AtlassianClient`] instances sharing a single `reqwest::Client` connection pool.
#[derive(Clone)]
pub struct SiteClientPool {
    http: reqwest::Client,
    entries: Vec<(SiteProfile, AtlassianClient)>,
}

impl SiteClientPool {
    /// Builds a pool from all effective sites in `config`, sharing one `reqwest::Client`
    /// and deduplicating `AuthManager` instances per `account_id`.
    pub fn from_config(config: &AppConfig) -> Result<Self> {
        Self::from_config_with_options(config, None, None, None)
    }

    /// Builds a pool from `config` with optional credentials fallback path and OAuth/gateway overrides.
    pub fn from_config_with_options(
        config: &AppConfig,
        fallback_path: Option<PathBuf>,
        api_gateway_base: Option<String>,
        oauth_auth_base: Option<String>,
    ) -> Result<Self> {
        // An isolated fallback file (tests, DI) never consults the process environment.
        let env = if fallback_path.is_none() {
            PoolEnv::from_process_env()
        } else {
            PoolEnv::default()
        };
        Self::from_config_with_env(
            config,
            fallback_path,
            api_gateway_base,
            oauth_auth_base,
            &env,
        )
    }

    pub(crate) fn from_config_with_env(
        config: &AppConfig,
        fallback_path: Option<PathBuf>,
        api_gateway_base: Option<String>,
        oauth_auth_base: Option<String>,
        env: &PoolEnv,
    ) -> Result<Self> {
        let sites = config.effective_sites();
        let http = build_shared_http_client()?;
        let mut entries = Vec::with_capacity(sites.len());

        let account_key = |site: &SiteProfile| {
            if site.account_id.trim().is_empty() {
                config.profile.clone()
            } else {
                site.account_id.trim().to_string()
            }
        };

        // Accounts are shared between sites, so an account gets the strongest policy of
        // the sites using it.
        let mut policies: HashMap<String, EnvCredentialPolicy> = HashMap::new();
        for site in &sites {
            let policy = env.policy_for_site(site, sites.len());
            policies
                .entry(account_key(site))
                .and_modify(|p| *p = p.strongest(policy))
                .or_insert(policy);
        }

        let site_count = sites.len();
        let mut accounts: HashMap<String, AuthManager> = HashMap::new();
        for site in sites {
            let acct_key = account_key(&site);
            let policy = policies
                .get(&acct_key)
                .copied()
                .unwrap_or(EnvCredentialPolicy::Primary);
            let auth = accounts
                .entry(acct_key.clone())
                .or_insert_with(|| {
                    let mut mgr = AuthManager::for_account(acct_key).with_env_policy(policy);
                    if let Some(ref p) = fallback_path {
                        mgr = mgr.with_fallback_path(p.clone());
                    }
                    mgr
                })
                .clone();

            let mut client = AtlassianClient::for_site_with_http(
                &site,
                auth,
                http.clone(),
                api_gateway_base.clone(),
            )
            .with_workspace_defaults(config);
            if let Some(ref auth_base) = oauth_auth_base {
                client = client.with_oauth_auth_base(auth_base.clone());
            }
            if let Some(conf_auth) =
                confluence_auth_for_site(&site, site_count, env, fallback_path.as_ref())
            {
                client = client.with_confluence_auth(conf_auth);
            }
            entries.push((site, client));
        }

        Ok(Self { http, entries })
    }

    /// Builds a pool with a custom `AuthManager` resolver per site (useful for tests or DI).
    pub fn new(
        sites: Vec<SiteProfile>,
        auth_resolver: impl Fn(&SiteProfile) -> AuthManager,
        api_gateway_base: Option<String>,
        oauth_auth_base: Option<String>,
    ) -> Result<Self> {
        let http = build_shared_http_client()?;
        let mut entries = Vec::with_capacity(sites.len());
        for site in sites {
            let auth = auth_resolver(&site);
            let mut client = AtlassianClient::for_site_with_http(
                &site,
                auth,
                http.clone(),
                api_gateway_base.clone(),
            );
            if let Some(ref auth_base) = oauth_auth_base {
                client = client.with_oauth_auth_base(auth_base.clone());
            }
            entries.push((site, client));
        }
        Ok(Self { http, entries })
    }

    /// Returns a cloned [`AtlassianClient`] for `site_id` (case-insensitive match on site ID).
    pub fn client_for(&self, site_id: &str) -> Result<AtlassianClient> {
        let target = site_id.trim();
        self.entries
            .iter()
            .find(|(s, _)| s.id.eq_ignore_ascii_case(target))
            .map(|(_, c)| c.clone())
            .ok_or_else(|| anyhow!("Unknown site ID: '{target}'"))
    }

    /// Returns the [`SiteProfile`] metadata for `site_id` if present in this pool.
    pub fn site_for(&self, site_id: &str) -> Option<&SiteProfile> {
        let target = site_id.trim();
        self.entries
            .iter()
            .find(|(s, _)| s.id.eq_ignore_ascii_case(target))
            .map(|(s, _)| s)
    }

    /// Returns all registered `(SiteProfile, AtlassianClient)` entries in pool order.
    pub fn all_clients(&self) -> Vec<(SiteProfile, AtlassianClient)> {
        self.entries.clone()
    }

    /// Returns only enabled `(SiteProfile, AtlassianClient)` entries in pool order.
    pub fn enabled_clients(&self) -> Vec<(SiteProfile, AtlassianClient)> {
        self.entries
            .iter()
            .filter(|(s, _)| s.enabled)
            .cloned()
            .collect()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn http_client(&self) -> &reqwest::Client {
        &self.http
    }
}

/// Environment inputs that scope credentials to sites when a pool is built.
#[derive(Debug, Clone, Default)]
pub(crate) struct PoolEnv {
    /// Site URL of the environment credentials ("None" when the environment has none).
    pub credentials_site_url: Option<String>,
    /// ATLASSIAN_CONFLUENCE_PAT / CONFLUENCE_PAT.
    pub confluence_pat: Option<String>,
    /// ATLASSIAN_CONFLUENCE_URL / CONFLUENCE_URL (normalized).
    pub confluence_url: Option<String>,
}

impl PoolEnv {
    pub(crate) fn from_process_env() -> Self {
        Self {
            credentials_site_url: crate::auth::env_credentials_site_url(),
            confluence_pat: crate::auth::env_confluence_pat(),
            confluence_url: crate::auth::env_confluence_url(),
        }
    }

    /// True when the environment values are meant for "site": always for a single-site
    /// configuration, otherwise only for the site whose URL they name.
    fn applies_to_site(&self, site: &SiteProfile, site_count: usize) -> bool {
        if site_count <= 1 {
            return true;
        }
        let site_url = normalize_url_for_match(&site.site_url);
        let matches_site = self
            .credentials_site_url
            .as_deref()
            .map(normalize_url_for_match)
            .is_some_and(|env_url| !env_url.is_empty() && env_url == site_url);
        let conf_root = normalize_url_for_match(&site.effective_confluence_root());
        let matches_confluence = self
            .confluence_url
            .as_deref()
            .map(normalize_url_for_match)
            .is_some_and(|env_url| !env_url.is_empty() && env_url == conf_root);
        matches_site || matches_confluence
    }

    /// Unscoped environment credentials must not override every account: with several
    /// sites they stay primary only for the site whose URL they name.
    pub(crate) fn policy_for_site(
        &self,
        site: &SiteProfile,
        site_count: usize,
    ) -> EnvCredentialPolicy {
        if site_count <= 1 {
            return EnvCredentialPolicy::Primary;
        }
        let site_url = normalize_url_for_match(&site.site_url);
        let matches = self
            .credentials_site_url
            .as_deref()
            .map(normalize_url_for_match)
            .is_some_and(|env_url| !env_url.is_empty() && env_url == site_url);
        if matches {
            EnvCredentialPolicy::Primary
        } else {
            EnvCredentialPolicy::FallbackOnly
        }
    }

    /// Id of the site the environment credentials apply to as primary, if any.
    pub(crate) fn credentials_site_id(&self, sites: &[SiteProfile]) -> Option<String> {
        self.credentials_site_url.as_ref()?;
        sites
            .iter()
            .find(|site| self.policy_for_site(site, sites.len()) == EnvCredentialPolicy::Primary)
            .map(|site| site.id.clone())
    }
}

/// Separate Confluence credential for a Data Center site, in priority order:
/// ATLASSIAN_CONFLUENCE_PAT (scoped like other environment credentials), then the
/// site's "confluence_account_id". Cloud sites never get one.
fn confluence_auth_for_site(
    site: &SiteProfile,
    site_count: usize,
    env: &PoolEnv,
    fallback_path: Option<&PathBuf>,
) -> Option<AuthManager> {
    if site.deployment != DeploymentKind::DataCenter {
        return None;
    }
    let conf_root = site.effective_confluence_root();
    if conf_root.is_empty() {
        return None;
    }
    if let Some(token) = env
        .confluence_pat
        .as_deref()
        .filter(|t| !t.trim().is_empty())
    {
        if env.applies_to_site(site, site_count) {
            return Some(AuthManager::with_credentials(
                format!("{}#confluence", site.account_id.trim()),
                StoredCredentials::BearerPat {
                    site_url: conf_root,
                    token: token.trim().to_string(),
                    deployment: DeploymentKind::DataCenter,
                },
            ));
        }
    }
    let account = site
        .confluence_account_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())?;
    // A stray ATLASSIAN_PAT (a Jira PAT) must never be sent to Confluence through this account.
    let mut mgr = AuthManager::for_account(account).with_env_policy(EnvCredentialPolicy::Never);
    if let Some(path) = fallback_path {
        mgr = mgr.with_fallback_path(path.clone());
    }
    Some(mgr)
}
