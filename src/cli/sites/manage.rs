//! Multi-site registry management (`sites list|add|discover|default|enable|disable|remove`).

use anyhow::{bail, Context, Result};
use serde_json::json;

use crate::{
    auth::{
        fetch_accessible_resources, run_oauth_loopback_login, AuthManager, OAuthLoopbackOptions,
        StoredCredentials, DEFAULT_OAUTH_API_BASE, DEFAULT_OAUTH_AUTH_BASE,
    },
    config::{self, AppConfig, DeploymentKind, SiteProfile},
    storage::{SiteRecord, Storage},
};

use super::super::{
    args::{SiteAddArgs, SitesCommand},
    format::{delete_gate, prompt_line},
};

pub(in crate::cli) async fn cmd_sites(cfg: &mut AppConfig, action: SitesCommand) -> Result<()> {
    let storage = Storage::open(&config::cache_db_path(&cfg.profile))?;
    match action {
        SitesCommand::List { json } => cmd_sites_list(cfg, &storage, json),
        SitesCommand::Add(args) => cmd_sites_add(cfg, &storage, *args),
        SitesCommand::Discover {
            account,
            client_id,
            client_secret,
            json,
        } => cmd_sites_discover(cfg, &storage, account, client_id, client_secret, json).await,
        SitesCommand::Default { id, json } => cmd_sites_default(cfg, &id, json),
        SitesCommand::Enable { id, json } => cmd_sites_set_enabled(cfg, &storage, &id, true, json),
        SitesCommand::Disable { id, json } => {
            cmd_sites_set_enabled(cfg, &storage, &id, false, json)
        }
        SitesCommand::Remove { id, yes, json } => cmd_sites_remove(cfg, &storage, &id, yes, json),
    }
}

fn cmd_sites_list(cfg: &AppConfig, storage: &Storage, json: bool) -> Result<()> {
    let sites = cfg.effective_sites();
    let mut rows = Vec::with_capacity(sites.len());
    for site in &sites {
        let (issue_count, page_count) = storage
            .issue_and_page_counts_for_site(&site.id)
            .unwrap_or_default();
        let db_rec = storage.get_site(&site.id).ok().flatten();
        let auth_kind = AuthManager::for_account(&site.account_id)
            .load_credentials()
            .ok()
            .flatten()
            .map(|c| c.auth_kind_label().to_string())
            .unwrap_or_else(|| "none".to_string());
        let is_default = cfg
            .default_site
            .as_deref()
            .is_some_and(|d| d.eq_ignore_ascii_case(&site.id));
        rows.push(json!({
            "id": site.id,
            "name": site.display_name(),
            "site_url": site.site_url,
            "confluence_url": site.effective_confluence_root(),
            "deployment": site.deployment.as_str(),
            "cloud_id": site.cloud_id,
            "account_id": site.account_id,
            "auth_kind": auth_kind,
            "enabled": site.enabled,
            "is_default": is_default,
            "issue_count": issue_count,
            "page_count": page_count,
            "last_synced_at": db_rec.as_ref().and_then(|r| r.last_synced_at.clone()),
            "last_error": db_rec.as_ref().and_then(|r| r.last_error.clone()),
        }));
    }
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "active_site": cfg.active_site,
                "default_site": cfg.default_site,
                "sites": rows,
            }))?
        );
    } else if sites.is_empty() {
        println!("No Atlassian sites registered. Run `atlassian login --oauth` or `atlassian sites add <URL>`.");
    } else {
        println!(
            "{:<16} {:<18} {:<12} {:<10} {:<8} {:<8} URL",
            "ID", "NAME", "DEPLOYMENT", "ENABLED", "ISSUES", "PAGES"
        );
        for (site, row) in sites.iter().zip(rows.iter()) {
            let mark = if row["is_default"].as_bool().unwrap_or(false) {
                "*"
            } else {
                " "
            };
            println!(
                "{mark}{:<15} {:<18} {:<12} {:<10} {:<8} {:<8} {}",
                site.id,
                site.display_name(),
                site.deployment.as_str(),
                if site.enabled { "yes" } else { "no" },
                row["issue_count"].as_u64().unwrap_or(0),
                row["page_count"].as_u64().unwrap_or(0),
                site.site_url,
            );
        }
    }
    Ok(())
}

fn cmd_sites_add(cfg: &mut AppConfig, storage: &Storage, args: SiteAddArgs) -> Result<()> {
    let site_url = config::normalize_base_url(&args.url);
    if site_url.is_empty() {
        bail!("Site URL cannot be empty.");
    }
    let deployment = args
        .deployment
        .map(Into::into)
        .unwrap_or_else(|| DeploymentKind::infer_from_url(&site_url));
    let site_id = args
        .id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| config::slugify_site_id(&site_url));
    let name = args
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| site_id.clone());
    let has_inline_creds = args.pat.is_some() || args.token.is_some();
    let account_id = args
        .account
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            if has_inline_creds {
                site_id.clone()
            } else {
                cfg.profile.clone()
            }
        });

    if let Some(pat) = args.pat.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let auth = AuthManager::for_account(&account_id);
        auth.save_credentials(&StoredCredentials::BearerPat {
            site_url: site_url.clone(),
            token: pat.to_string(),
            deployment,
        })?;
    } else if let Some(token) = args
        .token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let email = args
            .email
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow::anyhow!("`--email` is required when passing `--token`."))?;
        let auth = AuthManager::for_account(&account_id);
        auth.save_credentials(&StoredCredentials::ApiToken {
            site_url: site_url.clone(),
            email: email.to_string(),
            api_token: token.to_string(),
            deployment,
        })?;
    }

    cfg.materialize_legacy_site();

    let profile = SiteProfile {
        id: site_id.clone(),
        name,
        site_url: site_url.clone(),
        confluence_url: args
            .confluence_url
            .as_deref()
            .map(config::normalize_base_url)
            .unwrap_or_default(),
        deployment,
        cloud_id: None,
        account_id,
        enabled: true,
        scopes: Vec::new(),
        confluence_account_id: None,
    };
    storage.upsert_site(&SiteRecord {
        site_id: profile.id.clone(),
        name: profile.display_name().to_string(),
        site_url: profile.site_url.clone(),
        deployment: profile.deployment.as_str().to_string(),
        enabled: true,
        last_synced_at: None,
        last_error: None,
    })?;
    cfg.upsert_site(profile.clone());
    if cfg.default_site.is_none() {
        cfg.default_site = Some(site_id);
    }
    if cfg.site_url.trim().is_empty() {
        cfg.site_url = site_url;
        cfg.deployment = deployment;
    }
    cfg.save()?;

    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({ "ok": true, "site": profile }))?
        );
    } else {
        println!(
            "Added site '{}' ({}) [deployment={}, account={}]",
            profile.id,
            profile.site_url,
            profile.deployment.as_str(),
            profile.account_id
        );
    }
    Ok(())
}

async fn cmd_sites_discover(
    cfg: &mut AppConfig,
    storage: &Storage,
    account: Option<String>,
    client_id: Option<String>,
    client_secret: Option<String>,
    json: bool,
) -> Result<()> {
    let http = crate::atlassian::client::build_http_client(|builder| builder)?;
    let candidate_account = account
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            cfg.effective_sites()
                .into_iter()
                .find(|s| s.is_oauth_cloud())
                .map(|s| s.account_id)
        })
        .unwrap_or_else(|| "cloud-oauth".to_string());

    let auth = AuthManager::for_account(&candidate_account);
    let existing_oauth = matches!(
        auth.load_credentials().ok().flatten(),
        Some(StoredCredentials::CloudOAuth { .. })
    );

    let resources = if existing_oauth {
        let fresh = auth
            .ensure_fresh_credentials(&http, DEFAULT_OAUTH_AUTH_BASE)
            .await?;
        let token = fresh
            .oauth_access_token()
            .ok_or_else(|| anyhow::anyhow!("OAuth access token missing"))?;
        fetch_accessible_resources(&http, DEFAULT_OAUTH_API_BASE, token).await?
    } else {
        let resolved_client_id = client_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| cfg.effective_oauth_client_id())
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "No OAuth credentials found for account '{candidate_account}'. Run `atlassian login --oauth --client-id <ID>` first."
                )
            })?;
        let resolved_secret = client_secret
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| cfg.effective_oauth_client_secret());
        let opts = OAuthLoopbackOptions {
            client_id: resolved_client_id,
            client_secret: resolved_secret,
            ..Default::default()
        };
        let (creds, resources) = run_oauth_loopback_login(&http, &opts).await?;
        auth.save_credentials(&creds)?;
        resources
    };

    cfg.materialize_legacy_site();
    let mut discovered = Vec::with_capacity(resources.len());
    for res in &resources {
        let profile = res.to_site_profile(&candidate_account);
        let _ = storage.upsert_site(&SiteRecord {
            site_id: profile.id.clone(),
            name: profile.display_name().to_string(),
            site_url: profile.site_url.clone(),
            deployment: profile.deployment.as_str().to_string(),
            enabled: true,
            last_synced_at: None,
            last_error: None,
        });
        cfg.upsert_site(profile.clone());
        discovered.push(profile);
    }
    if cfg.default_site.is_none() {
        if let Some(first) = discovered.first() {
            cfg.default_site = Some(first.id.clone());
        }
    }
    cfg.save()?;

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "ok": true,
                "account_id": candidate_account,
                "discovered": discovered,
            }))?
        );
    } else {
        println!(
            "Discovered {} Atlassian Cloud site(s) for account '{candidate_account}':",
            discovered.len()
        );
        for site in &discovered {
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

fn cmd_sites_default(cfg: &mut AppConfig, id: &str, json: bool) -> Result<()> {
    // "cfg" here is the configuration as loaded from disk (no --site override), so a
    // cleared active_site is the persisted TUI selection.
    let cleared_active_site = cfg.set_default_site(id)?;
    let found = cfg
        .default_site_profile()
        .context("default site vanished after it was set")?;
    cfg.save()?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "ok": true,
                "default_site": found.id,
                "cleared_active_site": cleared_active_site,
            }))?
        );
    } else {
        println!("Default site set to '{}' ({}).", found.id, found.site_url);
        if let Some(previous) = cleared_active_site {
            println!("Cleared the site selected in the TUI ('{previous}'), which took precedence over the default.");
        }
    }
    Ok(())
}

fn cmd_sites_set_enabled(
    cfg: &mut AppConfig,
    storage: &Storage,
    id: &str,
    enabled: bool,
    json: bool,
) -> Result<()> {
    if cfg.sites.is_empty() {
        cfg.sites = cfg.effective_sites();
    }
    let Some(site) = cfg
        .sites
        .iter_mut()
        .find(|s| s.id.eq_ignore_ascii_case(id.trim()))
    else {
        bail!("Site '{id}' not found.");
    };
    site.enabled = enabled;
    let rec = SiteRecord {
        site_id: site.id.clone(),
        name: site.display_name().to_string(),
        site_url: site.site_url.clone(),
        deployment: site.deployment.as_str().to_string(),
        enabled,
        last_synced_at: None,
        last_error: None,
    };
    let site_id = site.id.clone();
    let _ = storage.upsert_site(&rec);
    cfg.save()?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "ok": true,
                "site_id": site_id,
                "enabled": enabled,
            }))?
        );
    } else if enabled {
        println!("Enabled site '{site_id}'.");
    } else {
        println!("Disabled site '{site_id}'.");
    }
    Ok(())
}

fn cmd_sites_remove(
    cfg: &mut AppConfig,
    storage: &Storage,
    id: &str,
    yes: bool,
    json: bool,
) -> Result<()> {
    let answer = if !yes && !json {
        Some(prompt_line(&format!(
            "Remove site '{id}' and delete its local cache? [y/N]: "
        ))?)
    } else {
        None
    };
    delete_gate(yes, json, answer.as_deref())?;
    let Some(removed) = cfg.remove_effective_site(id) else {
        bail!("Site '{id}' not found.");
    };
    // The cache is keyed by the canonical id, whatever spelling the user typed.
    let _ = storage.delete_site_data(&removed.id);
    cfg.save()?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "ok": true,
                "removed": removed.id,
            }))?
        );
    } else {
        println!("Removed site '{}' and purged its cached data.", removed.id);
    }
    Ok(())
}
