//! Shared leaf CLI runtime helpers (`apply_site_override`, `open_runtime`, `open_client`, and
//! `JsonReported`).
//!
//! Kept free of `super::*` imports so `login`, `sites`, `jira`, `confluence`, `ops`, and `mod`
//! form a strict DAG with zero reverse edges.

use anyhow::{bail, Result};

use crate::{
    atlassian::{client::CodedError, AtlassianClient, SiteClientPool},
    auth::AuthManager,
    config::{self, AppConfig, Persona},
    storage::Storage,
};

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub(super) struct JsonReported(pub(super) String);

pub(super) fn apply_site_override(
    cfg: &AppConfig,
    site_override: Option<&str>,
) -> Result<AppConfig> {
    let Some(raw) = site_override.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(cfg.clone());
    };
    let mut scoped = cfg.clone();
    if raw.eq_ignore_ascii_case("all") {
        scoped.active_site = None;
        return Ok(scoped);
    }
    let Some(found) = cfg.find_effective_site(raw) else {
        let available: Vec<String> = cfg.effective_sites().into_iter().map(|s| s.id).collect();
        if available.is_empty() {
            bail!(
                "Site '{raw}' not found (no sites configured). Run `atlassian sites add <URL>` or `atlassian login --oauth` first."
            );
        }
        bail!(
            "Site '{raw}' not found. Available sites: {}.",
            available.join(", ")
        );
    };
    scoped.active_site = Some(found.id.clone());
    scoped.default_site = Some(found.id.clone());
    scoped.site_url = found.site_url.clone();
    scoped.confluence_url = found.confluence_url.clone();
    scoped.deployment = found.deployment;
    Ok(scoped)
}

pub(super) fn open_runtime(
    cfg: &AppConfig,
    require_login: bool,
) -> Result<(AuthManager, AtlassianClient, Storage)> {
    let storage = Storage::open(&config::cache_db_path(&cfg.profile))?;
    let (auth, client) = open_client(cfg, require_login)?;
    Ok((auth, client, storage))
}

pub(super) fn open_client(
    cfg: &AppConfig,
    require_login: bool,
) -> Result<(AuthManager, AtlassianClient)> {
    if let Ok(pool) = SiteClientPool::from_config(cfg) {
        if let Some(target_site) = cfg.resolved_site_profile() {
            if let Ok(client) = pool.client_for(&target_site.id) {
                let auth = client.auth().clone();
                if require_login && !auth.is_logged_in() {
                    return Err(CodedError::not_authenticated(format!(
                        "Authentication required for site '{}' (account '{}'). Run `{} login --oauth` or `{} login --url {} --email <email>`.",
                        target_site.id,
                        target_site.account_id,
                        Persona::detect().command_name(),
                        Persona::detect().command_name(),
                        target_site.site_url,
                    ))
                    .into());
                }
                return Ok((auth, client));
            }
        }
    }

    let auth = AuthManager::new(&cfg.profile);
    if require_login && !auth.is_logged_in() {
        return Err(CodedError::not_authenticated(format!(
            "Login required. Run `{} login --url https://<site>.atlassian.net --email <email>` first.",
            Persona::detect().command_name()
        ))
        .into());
    }
    let client = AtlassianClient::new(cfg.clone(), auth.clone())?;
    Ok((auth, client))
}
