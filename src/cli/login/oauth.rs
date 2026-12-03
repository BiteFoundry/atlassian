//! OAuth 2.0 (3LO) and shared Cloud account token login flows.

use std::io::{self, IsTerminal};

use anyhow::{bail, Result};
use serde_json::json;

use crate::{
    atlassian::client::CodedError,
    auth::{run_oauth_loopback_login, AuthManager, OAuthLoopbackOptions, StoredCredentials},
    config::{self, AppConfig, DeploymentKind, Persona, SiteProfile},
    storage::{SiteRecord, Storage},
};

use super::super::format::prompt_line;
use super::{login_failure_help, LoginParams};

pub(super) async fn cmd_login_oauth(
    cfg: &mut AppConfig,
    params: LoginParams,
    json_out: bool,
) -> Result<()> {
    let client_id = match params
        .client_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| cfg.effective_oauth_client_id())
    {
        Some(id) => id,
        None => {
            if !io::stdin().is_terminal() {
                return Err(CodedError::not_authenticated(
                    "OAuth client ID is required. Pass `--client-id <ID>` or set ATLASSIAN_OAUTH_CLIENT_ID.",
                )
                .into());
            }
            let entered = prompt_line("Atlassian OAuth 2.0 (3LO) Client ID: ")?;
            if entered.trim().is_empty() {
                bail!("OAuth client ID cannot be empty.");
            }
            entered.trim().to_string()
        }
    };
    let client_secret = params
        .client_secret
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| cfg.effective_oauth_client_secret());

    cfg.oauth_client_id = Some(client_id.clone());
    if let Some(ref secret) = client_secret {
        cfg.oauth_client_secret = Some(secret.clone());
    }

    let account_id = params
        .account
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| "cloud-oauth".to_string());

    let http = crate::atlassian::client::build_http_client(|builder| builder)?;
    let opts = OAuthLoopbackOptions {
        client_id,
        client_secret,
        ..Default::default()
    };
    if !json_out {
        println!("Opening Atlassian Cloud OAuth 2.0 (3LO) consent flow in your browser…");
    }
    let (creds, resources) = run_oauth_loopback_login(&http, &opts).await?;
    let auth = AuthManager::for_account(&account_id);
    auth.save_credentials(&creds)?;

    let storage = Storage::open(&config::cache_db_path(&cfg.profile))?;
    // Keep a site configured the legacy way (top-level site_url) next to the new ones.
    cfg.materialize_legacy_site();
    let mut registered = Vec::with_capacity(resources.len());
    for res in &resources {
        let profile = res.to_site_profile(&account_id);
        let _ = storage.upsert_site(&SiteRecord {
            site_id: profile.id.clone(),
            name: profile.display_name().to_string(),
            site_url: profile.site_url.clone(),
            deployment: profile.deployment.as_str().to_string(),
            enabled: profile.enabled,
            last_synced_at: None,
            last_error: None,
        });
        cfg.upsert_site(profile.clone());
        registered.push(profile);
    }

    if let Some(first) = registered.first() {
        if cfg.default_site.is_none() {
            cfg.default_site = Some(first.id.clone());
        }
        if cfg.site_url.trim().is_empty() {
            cfg.site_url = first.site_url.clone();
            cfg.deployment = DeploymentKind::Cloud;
        }
    }
    cfg.save()?;

    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "ok": true,
                "auth_kind": "cloud_oauth",
                "account_id": account_id,
                "sites_discovered": registered.len(),
                "sites": registered,
            }))?
        );
    } else {
        println!(
            "Cloud OAuth 2.0 sign-in complete (account='{account_id}'). Registered {} site(s):",
            registered.len()
        );
        for site in &registered {
            println!(
                "  - {} ({}) [cloudId={}]",
                site.id,
                site.site_url,
                site.cloud_id.as_deref().unwrap_or("-")
            );
        }
    }
    Ok(())
}

pub(super) async fn cmd_login_cloud_account(
    cfg: &mut AppConfig,
    params: LoginParams,
    json_out: bool,
) -> Result<()> {
    let email = match params
        .email
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(e) => e.to_string(),
        None => {
            if !io::stdin().is_terminal() {
                return Err(CodedError::not_authenticated(
                    "Email is required for `--cloud-account`. Pass `--email <email>`.",
                )
                .into());
            }
            let entered = prompt_line("Atlassian Cloud Account Email: ")?;
            if entered.trim().is_empty() {
                bail!("Email cannot be empty.");
            }
            entered.trim().to_string()
        }
    };
    let api_token = match params
        .token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(t) => t.to_string(),
        None => {
            if !io::stdin().is_terminal() {
                return Err(CodedError::not_authenticated(
                    "API token is required for `--cloud-account`. Pass `--token <TOKEN>`.",
                )
                .into());
            }
            let help = login_failure_help(Persona::detect(), "", DeploymentKind::Cloud);
            let entered = rpassword::prompt_password("Atlassian Cloud API Token: ")
                .map_err(|err| anyhow::anyhow!("Failed to read API token: {err}\n{help}"))?;
            if entered.trim().is_empty() {
                bail!("API token cannot be empty.\n{help}");
            }
            entered.trim().to_string()
        }
    };

    let account_id = params
        .account
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| "cloud-account".to_string());

    let creds = StoredCredentials::CloudAccountToken {
        email: email.clone(),
        api_token,
    };
    let auth = AuthManager::for_account(&account_id);
    auth.save_credentials(&creds)?;

    let mut added_site: Option<SiteProfile> = None;
    if let Some(raw_url) = params
        .url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let site_url = config::normalize_base_url(raw_url);
        let site_id = config::slugify_site_id(&site_url);
        let name = params
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| site_id.clone());
        let profile = SiteProfile {
            id: site_id.clone(),
            name,
            site_url: site_url.clone(),
            confluence_url: params
                .confluence_url
                .as_deref()
                .map(config::normalize_base_url)
                .unwrap_or_default(),
            deployment: DeploymentKind::Cloud,
            cloud_id: None,
            account_id: account_id.clone(),
            enabled: true,
            scopes: Vec::new(),
            confluence_account_id: None,
        };
        let storage = Storage::open(&config::cache_db_path(&cfg.profile))?;
        let _ = storage.upsert_site(&SiteRecord {
            site_id: profile.id.clone(),
            name: profile.display_name().to_string(),
            site_url: profile.site_url.clone(),
            deployment: profile.deployment.as_str().to_string(),
            enabled: true,
            last_synced_at: None,
            last_error: None,
        });
        cfg.materialize_legacy_site();
        cfg.upsert_site(profile.clone());
        if cfg.default_site.is_none() {
            cfg.default_site = Some(site_id);
        }
        if cfg.site_url.trim().is_empty() {
            cfg.site_url = site_url;
            cfg.deployment = DeploymentKind::Cloud;
        }
        cfg.save()?;
        added_site = Some(profile);
    }

    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "ok": true,
                "auth_kind": "cloud_account_token",
                "account_id": account_id,
                "email": email,
                "site": added_site,
            }))?
        );
    } else {
        println!("Saved shared Cloud account token '{account_id}' ({email}).");
        if let Some(site) = added_site {
            println!(
                "Registered site '{}' ({}) using account '{account_id}'.",
                site.id, site.site_url
            );
        } else {
            println!(
                "Attach any Cloud site with: atlassian sites add https://<site>.atlassian.net --account {account_id}"
            );
        }
    }
    Ok(())
}
