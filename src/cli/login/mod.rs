//! Authentication commands: `login` (OAuth 3LO / Cloud Account / API Token / PAT), `logout`, `whoami`.

mod direct;
mod oauth;

use anyhow::Result;
use serde_json::{json, Value};

use crate::{
    atlassian::client::{HttpStatusError, IdentityProbe},
    auth::AuthManager,
    config::{AppConfig, DeploymentKind, Persona},
};

use super::runtime::open_runtime;

pub(super) use direct::cmd_login;

pub(super) struct LoginParams {
    pub(super) url: Option<String>,
    pub(super) confluence_url: Option<String>,
    pub(super) email: Option<String>,
    pub(super) token: Option<String>,
    pub(super) pat: Option<String>,
    pub(super) confluence_pat: Option<String>,
    pub(super) confluence_account: Option<String>,
    pub(super) deployment: Option<DeploymentKind>,
    pub(super) oauth: bool,
    pub(super) cloud_account: bool,
    pub(super) client_id: Option<String>,
    pub(super) client_secret: Option<String>,
    pub(super) account: Option<String>,
    pub(super) name: Option<String>,
    pub(super) no_activate: bool,
}

/// Picks the user a login belongs to from the per-product probe (see
/// [IdentityProbe::login_user]).
pub(super) fn decide_login_identity(
    persona: Persona,
    probe: &IdentityProbe,
) -> Result<crate::models::UserSummary> {
    probe.login_user(persona)
}

/// Warning for a Data Center login whose Jira credential Confluence did not accept.
pub(super) fn confluence_login_warning(
    probe: &IdentityProbe,
    deployment: DeploymentKind,
    site_id: &str,
    persona: Persona,
) -> Option<String> {
    if deployment != DeploymentKind::DataCenter || probe.jira_user().is_none() {
        return None;
    }
    match &probe.confluence {
        Some(Err(failure)) if failure.is_unauthorized() => Some(format!(
            "Warning: Confluence did not accept this credential ({}). Data Center PATs are per application — a Jira PAT does not work on Confluence. Run \"{} login --site {site_id} --confluence-pat <PAT>\" or set ATLASSIAN_CONFLUENCE_PAT.",
            failure.label(),
            persona.command_name()
        )),
        _ => None,
    }
}

/// {"jira": "ok|anonymous|unauthorized|not_found|error|skipped", "confluence": "..."}.
pub(super) fn identity_json(probe: &IdentityProbe) -> Value {
    let (jira, confluence) = probe.status_labels();
    json!({ "jira": jira, "confluence": confluence })
}

/// Next steps appended to a login failure (credential rejected, or the hidden prompt
/// returned nothing — common when pasting into Windows consoles).
pub(super) fn login_failure_help(
    persona: Persona,
    site_url: &str,
    deployment: DeploymentKind,
) -> String {
    let cmd = persona.command_name();
    let url = if site_url.trim().is_empty() {
        "<URL>"
    } else {
        site_url.trim()
    };
    let direct = match deployment {
        DeploymentKind::DataCenter => {
            format!("{cmd} login --url {url} --pat <PAT>        or set ATLASSIAN_PAT=<PAT>")
        }
        DeploymentKind::Cloud => {
            format!("{cmd} login --url {url} --email <EMAIL> --token <API_TOKEN>")
        }
    };
    format!(
        "Could not verify the credential.\n  - If pasting into the hidden prompt fails in your terminal (common in Windows consoles), pass it directly:\n      {direct}\n  - Check paths, TLS roots and credentials with:  {cmd} doctor --probe"
    )
}

/// Appends "help" to an error while keeping its HTTP status (and so its JSON error code).
pub(super) fn with_login_help(err: anyhow::Error, help: &str) -> anyhow::Error {
    let text = format!("{err:#}\n{help}");
    match err.downcast_ref::<HttpStatusError>() {
        Some(http) => HttpStatusError {
            status: http.status,
            message: text,
            body: http.body.clone(),
        }
        .into(),
        None => anyhow::anyhow!(text),
    }
}

pub(super) fn cmd_logout(cfg: &AppConfig, json_out: bool) -> Result<()> {
    let account_id = cfg
        .resolved_site_profile()
        .map(|s| s.account_id)
        .unwrap_or_else(|| cfg.profile.clone());
    let auth = AuthManager::for_account(&account_id);
    auth.delete_credentials()?;
    if json_out {
        println!("{}", serde_json::to_string_pretty(&json!({ "ok": true }))?);
    } else {
        println!("Logged out. Removed stored credentials.");
    }
    Ok(())
}

pub(super) async fn cmd_whoami(cfg: &AppConfig, persona: Persona, json_out: bool) -> Result<()> {
    let (auth, client, storage) = open_runtime(cfg, true)?;
    let probe = client.probe_identity().await;
    // Issue assignees are Jira users, so only the Jira identity serves `issues --offline --mine`.
    if let Some(user) = probe.jira_user() {
        let _ = storage.save_identity_for_site(client.site_id(), user);
    }
    // Non-zero exit only when no product accepts the credential.
    let me = match probe.jira_user().or(probe.confluence_user()) {
        Some(user) => user.clone(),
        None => {
            return Err(decide_login_identity(persona, &probe)
                .err()
                .unwrap_or_else(|| {
                    anyhow::anyhow!("Neither Jira nor Confluence accepted the credential.")
                }))
        }
    };
    let effective_site_url = client.site_url();
    let effective_conf_url = client.confluence_root_url();
    let effective_deployment = client.deployment().as_str();
    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "persona": persona.as_str(),
                "site_id": client.site_id(),
                "credential_account": auth.profile(),
                "confluence_credential_account": client.confluence_credential_account(),
                "deployment": effective_deployment,
                "site_url": effective_site_url,
                "confluence_url": effective_conf_url,
                "auth_status": auth.status_summary(),
                "user": me,
                "confluence_user": probe.confluence_user(),
                "identity": identity_json(&probe),
            }))?
        );
    } else {
        println!("persona: {}", persona.as_str());
        println!(
            "User: {} ({})",
            me.display_name,
            me.email.as_deref().unwrap_or("-")
        );
        println!("id: {}", me.id);
        match &probe.confluence {
            Some(Ok(user)) => println!(
                "Confluence user: {} ({}) [id={}]",
                user.display_name,
                user.email.as_deref().unwrap_or("-"),
                user.id
            ),
            Some(Err(failure)) => println!("Confluence user: ({})", failure.label()),
            None => {}
        }
        if let Some(Err(failure)) = &probe.jira {
            println!("Jira user: ({})", failure.label());
        }
        println!("Deployment: {effective_deployment}");
        println!("Jira URL: {effective_site_url}");
        println!("Confluence URL: {effective_conf_url}");
        println!("Auth: {}", auth.status_summary());
    }
    Ok(())
}
