//! Environment and connectivity diagnostics (`doctor`).

use std::path::Path;

use anyhow::Result;
use serde_json::{json, Value};

use crate::{
    atlassian::client::{ExtraCaSource, IdentityProbe},
    config::{self, AppConfig, Persona},
    storage::{CacheCounts, Storage},
};

use super::super::runtime::open_client;

pub(in crate::cli) fn tls_report(sources: &[ExtraCaSource]) -> Value {
    json!({
        "native_roots": true,
        "extra_ca_sources": sources
            .iter()
            .map(|s| json!({
                "env": s.env,
                "path": s.path,
                "certificates": s.certificates,
                "error": s.error,
            }))
            .collect::<Vec<_>>(),
    })
}

pub(in crate::cli) fn tls_roots_line(sources: &[ExtraCaSource]) -> String {
    let mut line = "OS trust store + bundled roots".to_string();
    if sources.is_empty() {
        line.push_str(" (no extra CA; set ATLASSIAN_EXTRA_CA_PEM for a corporate root)");
        return line;
    }
    for source in sources {
        match &source.error {
            None => line.push_str(&format!(
                " + {}={} ({} certificate(s))",
                source.env, source.path, source.certificates
            )),
            Some(err) => line.push_str(&format!(
                " + {}={} (ignored: {err})",
                source.env, source.path
            )),
        }
    }
    line
}

/// "env_credentials" object of the doctor report: whether the environment carries
/// credentials and which site they are primary for (so a 401 caused by a stray
/// ATLASSIAN_PAT is diagnosable). Never includes the credential itself.
pub(in crate::cli) fn env_credentials_report(cfg: &AppConfig) -> Value {
    let env = crate::atlassian::client::PoolEnv::from_process_env();
    json!({
        "present": env.credentials_site_url.is_some(),
        "applies_to_site": env.credentials_site_id(&cfg.effective_sites()),
    })
}

/// "env:ATLASSIAN_CONFIG_DIR" when the override is set, else "default".
pub(in crate::cli) fn config_dir_source(env_override: Option<&str>) -> &'static str {
    if env_override.is_some_and(|v| !v.trim().is_empty()) {
        "env:ATLASSIAN_CONFIG_DIR"
    } else {
        "default"
    }
}

/// Everything "doctor --json" reports, gathered before printing.
pub(in crate::cli) struct DoctorFacts<'a> {
    pub(in crate::cli) persona: Persona,
    pub(in crate::cli) profile: &'a str,
    pub(in crate::cli) site_id: &'a str,
    pub(in crate::cli) credential_account: &'a str,
    pub(in crate::cli) confluence_credential_account: Option<&'a str>,
    pub(in crate::cli) env_credentials: Value,
    pub(in crate::cli) tls: Value,
    pub(in crate::cli) deployment: &'a str,
    pub(in crate::cli) site_url: &'a str,
    pub(in crate::cli) confluence_url: &'a str,
    pub(in crate::cli) logged_in: bool,
    pub(in crate::cli) auth_status: &'a str,
    pub(in crate::cli) config_dir: &'a Path,
    pub(in crate::cli) config_dir_source: &'a str,
    pub(in crate::cli) data_dir: &'a Path,
    pub(in crate::cli) config_path: &'a Path,
    pub(in crate::cli) credentials_fallback_path: &'a Path,
    pub(in crate::cli) db_path: &'a Path,
    pub(in crate::cli) db_on_network_fs: bool,
    pub(in crate::cli) download_dir: &'a Path,
    pub(in crate::cli) cache_counts: Value,
    pub(in crate::cli) cache_error: Option<&'a str>,
    /// "None" when "--probe" was not requested.
    pub(in crate::cli) probe: Option<&'a IdentityProbe>,
}

/// JSON body of "doctor --json". "probe_me" / "probe_error" describe Jira (as before);
/// "probe_confluence_me" / "probe_confluence_error" describe Confluence.
pub(in crate::cli) fn doctor_report(facts: &DoctorFacts<'_>) -> Value {
    let mut probe_me = Value::Null;
    let mut probe_error = Value::Null;
    let mut probe_confluence_me = Value::Null;
    let mut probe_confluence_error = Value::Null;
    if let Some(probe) = facts.probe {
        match &probe.jira {
            Some(Ok(user)) => probe_me = json!(user),
            Some(Err(failure)) => probe_error = json!(failure.message),
            None => probe_error = json!("Jira was not probed: no site URL is configured."),
        }
        match &probe.confluence {
            Some(Ok(user)) => probe_confluence_me = json!(user),
            Some(Err(failure)) => probe_confluence_error = json!(failure.message),
            None => {}
        }
    }
    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "persona": facts.persona.as_str(),
        "profile": facts.profile,
        "site_id": facts.site_id,
        "credential_account": facts.credential_account,
        "confluence_credential_account": facts.confluence_credential_account,
        "env_credentials": facts.env_credentials,
        "tls": facts.tls,
        "deployment": facts.deployment,
        "site_url": facts.site_url,
        "confluence_url": facts.confluence_url,
        "logged_in": facts.logged_in,
        "auth_status": facts.auth_status,
        "config_dir": facts.config_dir,
        "config_dir_source": facts.config_dir_source,
        "data_dir": facts.data_dir,
        "config_path": facts.config_path,
        "config_exists": facts.config_path.exists(),
        "credentials_fallback_path": facts.credentials_fallback_path,
        "credentials_fallback_exists": facts.credentials_fallback_path.exists(),
        "db_path": facts.db_path,
        "db_exists": facts.db_path.exists(),
        "db_on_network_fs": facts.db_on_network_fs,
        "download_dir": facts.download_dir,
        "cache_counts": facts.cache_counts,
        "cache_error": facts.cache_error,
        "probe_me": probe_me,
        "probe_error": probe_error,
        "probe_confluence_me": probe_confluence_me,
        "probe_confluence_error": probe_confluence_error,
    })
}

pub(in crate::cli) async fn cmd_doctor(
    cfg: &AppConfig,
    persona: Persona,
    probe: bool,
    json_out: bool,
) -> Result<()> {
    let (auth, client) = open_client(cfg, false)?;
    let cfg_path = config::config_file_path();
    let cred_path = config::credentials_fallback_path();
    let db_path = config::cache_db_path(&cfg.profile);
    let dl_dir = cfg.resolved_download_dir();
    let auth_status = auth.status_summary();
    let logged_in = auth.is_logged_in();
    let effective_site_url = client.site_url().to_string();
    let effective_conf_url = client.confluence_root_url();
    let effective_deployment = client.deployment().as_str();

    let (cache_counts, cache_error) = if db_path.exists() {
        match Storage::open_readonly(&db_path).and_then(|s| s.cache_counts()) {
            Ok(counts) => (Some(counts), None),
            Err(err) => (None, Some(format!("{err:#}"))),
        }
    } else {
        (None, None)
    };

    let ca_sources = crate::atlassian::client::extra_ca_sources();

    let identity = if probe {
        Some(client.probe_identity().await)
    } else {
        None
    };
    let config_dir = config::config_dir();
    let data_dir = config::data_dir(&cfg.profile);
    let config_dir_override = std::env::var("ATLASSIAN_CONFIG_DIR").ok();
    let dir_source = config_dir_source(config_dir_override.as_deref());

    let facts = DoctorFacts {
        persona,
        profile: &cfg.profile,
        site_id: client.site_id(),
        credential_account: auth.profile(),
        confluence_credential_account: client.confluence_credential_account(),
        env_credentials: env_credentials_report(cfg),
        tls: tls_report(&ca_sources),
        deployment: effective_deployment,
        site_url: &effective_site_url,
        confluence_url: &effective_conf_url,
        logged_in,
        auth_status: &auth_status,
        config_dir: &config_dir,
        config_dir_source: dir_source,
        data_dir: &data_dir,
        config_path: &cfg_path,
        credentials_fallback_path: &cred_path,
        db_path: &db_path,
        db_on_network_fs: bitefoundry_sqlite::is_network_filesystem(&db_path),
        download_dir: &dl_dir,
        cache_counts: json!(&cache_counts),
        cache_error: cache_error.as_deref(),
        probe: identity.as_ref(),
    };

    if json_out {
        println!("{}", serde_json::to_string_pretty(&doctor_report(&facts))?);
    } else {
        print_doctor_human(&facts, &ca_sources, cache_counts.as_ref());
    }
    Ok(())
}

fn print_doctor_human(
    facts: &DoctorFacts<'_>,
    ca_sources: &[ExtraCaSource],
    cache_counts: Option<&CacheCounts>,
) {
    println!(
        "atlassian-cli v{} ({})",
        env!("CARGO_PKG_VERSION"),
        facts.persona.as_str()
    );
    println!(
        "Profile: {} · Deployment: {}",
        facts.profile, facts.deployment
    );
    println!(
        "Jira URL: {}",
        if facts.site_url.is_empty() {
            "(not set)"
        } else {
            facts.site_url
        }
    );
    println!(
        "Confluence URL: {}",
        if facts.confluence_url.is_empty() {
            "(not set)"
        } else {
            facts.confluence_url
        }
    );
    println!("Auth status: {}", facts.auth_status);
    if let Some(account) = facts.confluence_credential_account {
        println!("Confluence credential: separate account '{account}'");
    }
    println!("TLS roots: {}", tls_roots_line(ca_sources));
    println!(
        "Config dir: {} ({})",
        facts.config_dir.display(),
        if facts.config_dir_source == "default" {
            "default; override with ATLASSIAN_CONFIG_DIR"
        } else {
            "ATLASSIAN_CONFIG_DIR override"
        }
    );
    println!("Data dir: {}", facts.data_dir.display());
    println!(
        "Config file: {} ({})",
        facts.config_path.display(),
        if facts.config_path.exists() {
            "exists"
        } else {
            "missing"
        }
    );
    println!(
        "Credentials fallback: {} ({})",
        facts.credentials_fallback_path.display(),
        if facts.credentials_fallback_path.exists() {
            "exists"
        } else {
            "missing"
        }
    );
    println!(
        "SQLite DB: {} ({})",
        facts.db_path.display(),
        if facts.db_path.exists() {
            "exists"
        } else {
            "missing"
        }
    );
    println!("SQLite network filesystem: {}", facts.db_on_network_fs);
    if facts.db_on_network_fs {
        println!("SQLite uses DELETE journal mode on this filesystem to avoid WAL locking issues.");
    }
    println!("Download dir: {}", facts.download_dir.display());
    if let Some(counts) = cache_counts {
        println!(
            "Cache: projects={}, boards={}, issues={}, spaces={}, pages={}",
            counts.projects, counts.boards, counts.issues, counts.spaces, counts.pages
        );
    }
    if let Some(err) = facts.cache_error {
        println!("Cache error: {err}");
    }
    if let Some(identity) = facts.probe {
        match &identity.jira {
            Some(Ok(me)) => println!(
                "Live probe OK: {} ({}) [id={}]",
                me.display_name,
                me.email.as_deref().unwrap_or("-"),
                me.id
            ),
            Some(Err(failure)) => println!("Live probe failed: {}", failure.message),
            None => println!("Live probe skipped: no Jira URL is configured."),
        }
        match &identity.confluence {
            Some(Ok(me)) => println!(
                "Confluence probe OK: {} ({}) [id={}]",
                me.display_name,
                me.email.as_deref().unwrap_or("-"),
                me.id
            ),
            Some(Err(failure)) => println!("Confluence probe failed: {}", failure.message),
            None => {}
        }
    }
}
