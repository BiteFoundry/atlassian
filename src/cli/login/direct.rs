//! Direct API-token / Personal Access Token login flow (`atlassian login`).

use std::io::{self, IsTerminal};

use anyhow::{bail, Result};
use serde_json::json;

use crate::{
    atlassian::{
        client::{CodedError, IdentityProbe},
        AtlassianClient,
    },
    auth::{AuthManager, EnvCredentialPolicy, StoredCredentials},
    config::{self, AppConfig, DeploymentKind, Persona, SiteProfile},
    models::UserSummary,
};

fn require_interactive_login_tty(requirement: &str) -> Result<()> {
    if !io::stdin().is_terminal() {
        return Err(CodedError::not_authenticated(format!(
            "Non-interactive terminal: {requirement}"
        ))
        .into());
    }
    Ok(())
}

use super::super::format::prompt_line;
use super::{
    confluence_login_warning, decide_login_identity, identity_json, login_failure_help,
    oauth::{cmd_login_cloud_account, cmd_login_oauth},
    with_login_help, LoginParams,
};

struct ResolvedLoginTarget {
    target_site: Option<SiteProfile>,
    matched_site: Option<SiteProfile>,
    site_url: String,
    deployment: DeploymentKind,
    confluence_url: String,
}

struct VerifiedLogin {
    probe_client: AtlassianClient,
    probe: IdentityProbe,
    me: UserSummary,
    new_confluence_credential: Option<(String, StoredCredentials)>,
    confluence_warning: Option<String>,
}

pub(in crate::cli) async fn cmd_login(
    cfg: &mut AppConfig,
    site_override: Option<&str>,
    params: LoginParams,
    json_out: bool,
) -> Result<()> {
    if params.oauth {
        return cmd_login_oauth(cfg, params, json_out).await;
    }
    if params.cloud_account {
        return cmd_login_cloud_account(cfg, params, json_out).await;
    }

    let persona = Persona::detect();
    let confluence_pat = params
        .confluence_pat
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    // "login --site <id> --confluence-pat <PAT>" only adds the Confluence credential: the
    // site's stored primary credential is reused instead of being asked for again.
    let reuse_primary_credential = confluence_pat.is_some()
        && params.pat.is_none()
        && params.token.is_none()
        && params.email.is_none()
        && params.account.is_none();

    let target = resolve_login_target(
        cfg,
        site_override,
        &params,
        confluence_pat.is_some(),
        reuse_primary_credential,
    )?;

    if confluence_pat.is_some() && target.deployment != DeploymentKind::DataCenter {
        bail!("`--confluence-pat` applies to Data Center sites only; Atlassian Cloud uses one credential for Jira and Confluence.");
    }
    let help = login_failure_help(persona, &target.site_url, target.deployment);
    let (creds, primary_is_reused) =
        resolve_login_credentials(&params, &target, reuse_primary_credential, &help)?;
    let (candidate_profile, use_multi_site) =
        build_candidate_profile(cfg, &params, &target, confluence_pat.is_some())?;
    let verified = probe_and_verify_login(
        &candidate_profile,
        &creds,
        confluence_pat.as_deref(),
        persona,
        &help,
    )
    .await?;

    let previous_default = cfg.default_site_profile().map(|site| site.id);
    // --no-activate keeps an existing default; without one the new site is the target anyway.
    let keep_default = previous_default.clone().filter(|_| params.no_activate);
    persist_login(
        cfg,
        &target,
        &candidate_profile,
        use_multi_site,
        keep_default,
        (!primary_is_reused).then_some(&creds),
        verified.new_confluence_credential.as_ref(),
    )?;
    let default_site = cfg.default_site_profile().map(|site| site.id);
    if let (Some(previous), Some(current)) = (&previous_default, &default_site) {
        if !previous.eq_ignore_ascii_case(current) {
            // stderr, so --json output stays a single JSON document.
            eprintln!(
                "Default site switched from '{previous}' to '{current}'. Pass --no-activate to log in without switching."
            );
        }
    }
    print_login_result(
        &candidate_profile,
        &verified,
        default_site.as_deref(),
        json_out,
    )
}

fn resolve_login_target(
    cfg: &AppConfig,
    site_override: Option<&str>,
    params: &LoginParams,
    has_confluence_pat: bool,
    reuse_primary_credential: bool,
) -> Result<ResolvedLoginTarget> {
    let explicit_site_ref = site_override
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("all"));
    let target_site = if let Some(raw) = explicit_site_ref {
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
        Some(found)
    } else {
        None
    };

    let default_url_hint = target_site
        .as_ref()
        .map(|s| s.site_url.clone())
        .or_else(|| cfg.resolved_site_profile().map(|s| s.site_url))
        .unwrap_or_else(|| cfg.site_url.clone());

    let raw_url = match params
        .url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(u) => u.to_string(),
        None => {
            if !default_url_hint.trim().is_empty()
                && (params.pat.is_some()
                    || (params.email.is_some() && params.token.is_some())
                    || reuse_primary_credential)
            {
                default_url_hint.clone()
            } else {
                require_interactive_login_tty(
                    "site URL is required. Pass `--url https://<site>.atlassian.net`.",
                )?;
                let default_hint = if default_url_hint.trim().is_empty() {
                    String::new()
                } else {
                    format!(" [{default_url_hint}]")
                };
                let entered = prompt_line(&format!(
                    "Atlassian site URL{default_hint} (e.g. https://acme.atlassian.net): "
                ))?;
                if entered.is_empty() && !default_url_hint.trim().is_empty() {
                    default_url_hint.clone()
                } else {
                    entered
                }
            }
        }
    };
    let site_url = config::normalize_base_url(&raw_url);
    if site_url.is_empty() {
        bail!("Site URL is empty. Specify `--url https://<site>.atlassian.net`.");
    }

    let matched_site: Option<SiteProfile> = if let Some(ref target) = target_site {
        Some(target.clone())
    } else {
        // A split Confluence credential lives on a site entry, so a legacy single-site
        // config is matched (and then stored) as its "default" site.
        let known_sites = if cfg.sites.is_empty() && has_confluence_pat {
            cfg.effective_sites()
        } else {
            cfg.sites.clone()
        };
        let norm_target = config::normalize_url_for_match(&site_url);
        known_sites.into_iter().find(|s| {
            let norm = config::normalize_url_for_match(&s.site_url);
            !norm.is_empty() && norm == norm_target
        })
    };

    let deployment = params.deployment.unwrap_or_else(|| {
        if params.url.is_none() {
            if let Some(ref matched) = matched_site {
                return matched.deployment;
            }
        }
        DeploymentKind::infer_from_url(&site_url)
    });

    let confluence_url = if let Some(ref cu) = params.confluence_url {
        config::normalize_base_url(cu)
    } else if deployment == DeploymentKind::DataCenter
        && params.pat.is_none()
        && params.token.is_none()
        && !has_confluence_pat
    {
        require_interactive_login_tty(
            "credentials are required. Pass `--pat <PAT>` or `--email <email> --token <token>`.",
        )?;
        let entered = prompt_line("Separate Confluence URL (press Enter for same host): ")?;
        config::normalize_base_url(&entered)
    } else if let Some(ref matched) = matched_site {
        matched.confluence_url.clone()
    } else if cfg.sites.is_empty()
        && !cfg.site_url.trim().is_empty()
        && config::normalize_url_for_match(&cfg.site_url)
            == config::normalize_url_for_match(&site_url)
    {
        cfg.confluence_url.clone()
    } else {
        String::new()
    };

    Ok(ResolvedLoginTarget {
        target_site,
        matched_site,
        site_url,
        deployment,
        confluence_url,
    })
}

fn resolve_login_credentials(
    params: &LoginParams,
    target: &ResolvedLoginTarget,
    reuse_primary_credential: bool,
    help: &str,
) -> Result<(StoredCredentials, bool)> {
    let stored_primary = if reuse_primary_credential {
        target.matched_site.as_ref().and_then(|site| {
            AuthManager::for_account(&site.account_id)
                .load_credentials()
                .ok()
                .flatten()
        })
    } else {
        None
    };
    let primary_is_reused = stored_primary.is_some();
    let deployment = target.deployment;
    let site_url = &target.site_url;

    let creds = if let Some(stored) = stored_primary {
        stored
    } else if let Some(pat) = params.pat.as_deref().filter(|s| !s.trim().is_empty()) {
        StoredCredentials::BearerPat {
            site_url: site_url.clone(),
            token: pat.trim().to_string(),
            deployment,
        }
    } else if let Some(token) = params.token.as_deref().filter(|s| !s.trim().is_empty()) {
        let email = match params.email.as_deref().filter(|s| !s.trim().is_empty()) {
            Some(e) => e.trim().to_string(),
            None => {
                require_interactive_login_tty(
                    "email is required with `--token`. Pass `--email <email>` or use `--pat <PAT>`.",
                )?;
                prompt_line("Email (or Data Center username): ")?
            }
        };
        if email.trim().is_empty() {
            bail!("Email is empty. Use `--email <email>` or `--pat <PAT>`.");
        }
        StoredCredentials::ApiToken {
            site_url: site_url.clone(),
            email,
            api_token: token.trim().to_string(),
            deployment,
        }
    } else if deployment == DeploymentKind::DataCenter {
        require_interactive_login_tty(
            "credentials are required. Pass `--pat <PAT>` or `--email <email> --token <token>`.",
        )?;
        let email = if let Some(e) = params.email.as_deref().filter(|s| !s.trim().is_empty()) {
            e.trim().to_string()
        } else {
            prompt_line("Data Center username/email (leave empty and press Enter for PAT auth): ")?
        };
        if email.trim().is_empty() {
            let pat = rpassword::prompt_password("Personal Access Token (PAT): ")
                .map_err(|err| anyhow::anyhow!("Failed to read PAT: {err}\n{help}"))?;
            if pat.trim().is_empty() {
                bail!("PAT is empty.\n{help}");
            }
            StoredCredentials::BearerPat {
                site_url: site_url.clone(),
                token: pat.trim().to_string(),
                deployment,
            }
        } else {
            let token = rpassword::prompt_password("Password or API token: ")
                .map_err(|err| anyhow::anyhow!("Failed to read token: {err}\n{help}"))?;
            if token.trim().is_empty() {
                bail!("Password/token is empty.\n{help}");
            }
            StoredCredentials::ApiToken {
                site_url: site_url.clone(),
                email,
                api_token: token.trim().to_string(),
                deployment,
            }
        }
    } else {
        require_interactive_login_tty(
            "credentials are required. Pass `--email <email> --token <API_TOKEN>`.",
        )?;
        let email = match params.email.as_deref().filter(|s| !s.trim().is_empty()) {
            Some(e) => e.trim().to_string(),
            None => prompt_line("Atlassian account email: ")?,
        };
        if email.trim().is_empty() {
            bail!("Email is empty.");
        }
        let token = rpassword::prompt_password("Atlassian API token: ")
            .map_err(|err| anyhow::anyhow!("Failed to read API token: {err}\n{help}"))?;
        if token.trim().is_empty() {
            bail!("API token is empty.\n{help}");
        }
        StoredCredentials::ApiToken {
            site_url: site_url.clone(),
            email,
            api_token: token.trim().to_string(),
            deployment,
        }
    };

    Ok((creds, primary_is_reused))
}

fn build_candidate_profile(
    cfg: &AppConfig,
    params: &LoginParams,
    target: &ResolvedLoginTarget,
    has_confluence_pat: bool,
) -> Result<(SiteProfile, bool)> {
    let explicit_account = params
        .account
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let explicit_name = params
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let has_legacy_other_url = cfg.sites.is_empty()
        && !cfg.site_url.trim().is_empty()
        && config::normalize_url_for_match(&cfg.site_url)
            != config::normalize_url_for_match(&target.site_url);
    let use_multi_site = target.target_site.is_some()
        || !cfg.sites.is_empty()
        || explicit_name.is_some()
        || explicit_account.is_some()
        || has_legacy_other_url
        || has_confluence_pat;

    let (resolved_site_id, account_id, display_name) = if use_multi_site {
        if let Some(ref existing) = target.matched_site {
            let sid = existing.id.clone();
            let acct = explicit_account.unwrap_or_else(|| existing.account_id.clone());
            let name = explicit_name.unwrap_or_else(|| existing.name.clone());
            (sid, acct, name)
        } else {
            let base_id = config::slugify_site_id(&target.site_url);
            let existing_ids: Vec<String> =
                cfg.effective_sites().into_iter().map(|s| s.id).collect();
            let mut sid = base_id.clone();
            let mut suffix = 2usize;
            while existing_ids.iter().any(|id| id.eq_ignore_ascii_case(&sid)) {
                sid = format!("{base_id}-{suffix}");
                suffix += 1;
            }
            let acct = explicit_account.unwrap_or_else(|| sid.clone());
            let name = explicit_name.unwrap_or_else(|| sid.clone());
            (sid, acct, name)
        }
    } else {
        let acct = explicit_account.unwrap_or_else(|| cfg.profile.clone());
        ("default".to_string(), acct, "default".to_string())
    };

    let confluence_account_id: Option<String> = if has_confluence_pat {
        let chosen = params
            .confluence_account
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                target
                    .matched_site
                    .as_ref()
                    .and_then(|s| s.confluence_account_id.clone())
                    .filter(|id| !id.trim().is_empty())
            })
            .unwrap_or_else(|| format!("{account_id}-confluence"));
        if chosen.eq_ignore_ascii_case(&account_id) {
            bail!(
                "`--confluence-account` must differ from the site's credential account '{account_id}', or the Confluence PAT would overwrite the Jira credential."
            );
        }
        Some(chosen)
    } else if target.deployment == DeploymentKind::DataCenter {
        // Logging in again keeps an existing split Confluence credential.
        target
            .matched_site
            .as_ref()
            .and_then(|s| s.confluence_account_id.clone())
            .filter(|id| !id.trim().is_empty())
    } else {
        None
    };

    let profile = SiteProfile {
        id: resolved_site_id,
        name: display_name,
        site_url: target.site_url.clone(),
        confluence_url: target.confluence_url.clone(),
        deployment: target.deployment,
        cloud_id: target
            .matched_site
            .as_ref()
            .and_then(|s| s.cloud_id.clone()),
        account_id,
        enabled: true,
        scopes: target
            .matched_site
            .as_ref()
            .map(|s| s.scopes.clone())
            .unwrap_or_default(),
        confluence_account_id,
    };
    Ok((profile, use_multi_site))
}

async fn probe_and_verify_login(
    candidate_profile: &SiteProfile,
    creds: &StoredCredentials,
    confluence_pat: Option<&str>,
    persona: Persona,
    help: &str,
) -> Result<VerifiedLogin> {
    // Validate credentials against the target site BEFORE persisting config or credentials.
    let probe_auth = AuthManager::with_credentials(&candidate_profile.account_id, creds.clone());
    let mut probe_client = AtlassianClient::for_site(candidate_profile, probe_auth, None)?;
    let new_confluence_credential = match (confluence_pat, &candidate_profile.confluence_account_id)
    {
        (Some(token), Some(conf_account)) => {
            let conf_creds = StoredCredentials::BearerPat {
                site_url: candidate_profile.effective_confluence_root(),
                token: token.to_string(),
                deployment: candidate_profile.deployment,
            };
            probe_client = probe_client.with_confluence_auth(AuthManager::with_credentials(
                conf_account,
                conf_creds.clone(),
            ));
            Some((conf_account.clone(), conf_creds))
        }
        (None, Some(conf_account)) => {
            // The site already has a separate Confluence credential: probe with that one.
            probe_client = probe_client.with_confluence_auth(
                AuthManager::for_account(conf_account).with_env_policy(EnvCredentialPolicy::Never),
            );
            None
        }
        _ => None,
    };
    let probe = probe_client.probe_identity().await;
    let me = decide_login_identity(persona, &probe).map_err(|err| with_login_help(err, help))?;
    if new_confluence_credential.is_some() {
        if let Some(Err(failure)) = &probe.confluence {
            // No generic login help here: it describes the Jira credential, and the
            // failure already says what Confluence expects.
            return Err(failure
                .to_error()
                .context("Confluence did not accept the `--confluence-pat` credential"));
        }
    }
    let confluence_warning = if new_confluence_credential.is_some() {
        None
    } else {
        confluence_login_warning(
            &probe,
            candidate_profile.deployment,
            &candidate_profile.id,
            persona,
        )
    };
    Ok(VerifiedLogin {
        probe_client,
        probe,
        me,
        new_confluence_credential,
        confluence_warning,
    })
}

fn persist_login(
    cfg: &mut AppConfig,
    target: &ResolvedLoginTarget,
    candidate_profile: &SiteProfile,
    use_multi_site: bool,
    keep_default: Option<String>,
    primary_creds_to_save: Option<&StoredCredentials>,
    new_confluence_credential: Option<&(String, StoredCredentials)>,
) -> Result<()> {
    if let Some(creds) = primary_creds_to_save {
        let auth = AuthManager::for_account(&candidate_profile.account_id);
        auth.save_credentials(creds)?;
    }
    if let Some((conf_account, conf_creds)) = new_confluence_credential {
        AuthManager::for_account(conf_account).save_credentials(conf_creds)?;
    }

    if use_multi_site {
        cfg.materialize_legacy_site();
        cfg.upsert_site(candidate_profile.clone());
        if let Some(keep) = keep_default {
            cfg.default_site = Some(keep);
        } else if target.target_site.is_none() {
            cfg.default_site = Some(candidate_profile.id.clone());
        }
        if cfg
            .default_site
            .as_deref()
            .is_some_and(|d| d.eq_ignore_ascii_case(&candidate_profile.id))
        {
            cfg.site_url = target.site_url.clone();
            cfg.confluence_url = target.confluence_url.clone();
            cfg.deployment = target.deployment;
        }
    } else {
        cfg.site_url = target.site_url.clone();
        cfg.confluence_url = target.confluence_url.clone();
        cfg.deployment = target.deployment;
    }
    cfg.save()
}

fn print_login_result(
    candidate_profile: &SiteProfile,
    verified: &VerifiedLogin,
    default_site: Option<&str>,
    json_out: bool,
) -> Result<()> {
    let effective_site_url = verified.probe_client.site_url();
    let effective_conf_url = verified.probe_client.confluence_root_url();
    let effective_deployment = verified.probe_client.deployment().as_str();

    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "ok": true,
                "site_id": candidate_profile.id,
                "default_site": default_site,
                "deployment": effective_deployment,
                "site_url": effective_site_url,
                "confluence_url": effective_conf_url,
                "credential_account": candidate_profile.account_id,
                "confluence_credential_account": candidate_profile.confluence_account_id,
                "user": verified.me,
                "confluence_user": verified.probe.confluence_user(),
                "identity": identity_json(&verified.probe),
            }))?
        );
    } else {
        println!(
            "Logged in: {} ({}) [id={}]",
            verified.me.display_name,
            verified.me.email.as_deref().unwrap_or("-"),
            verified.me.id
        );
        println!(
            "Deployment: {} · Jira={} · Confluence={} · Account={}",
            effective_deployment,
            effective_site_url,
            effective_conf_url,
            candidate_profile.account_id
        );
        if let Some(conf_account) = &candidate_profile.confluence_account_id {
            println!("Confluence credential: separate account '{conf_account}'");
        }
    }
    // stderr only, so --json output stays a single JSON document.
    if let Some(warning) = &verified.confluence_warning {
        eprintln!("{warning}");
    }
    Ok(())
}
