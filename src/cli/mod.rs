//! Dual-persona (`atlassian` / `confluence` / `conf`) CLI parser and command dispatcher.

mod args;
mod confluence;
mod format;
mod jira;
mod login;
mod ops;
mod parse;
mod runtime;
mod sites;
#[cfg(test)]
mod tests;

use std::{ffi::OsString, path::Path};

use anyhow::Result;
use serde_json::json;

use crate::{
    atlassian::client::error_payload,
    config::{AppConfig, Persona},
};

pub use args::{
    Cli, Command, ConfluenceCli, ConfluenceCommand, ConfluenceWorkflow, DaemonCommand,
    DeploymentArg, EditBodyArgs, JiraSubcommand, JiraWorkflow, PageBodyArgs, SharedCommand,
    SiteAddArgs, SitesCommand, WikiCommand,
};
#[allow(unused_imports)]
pub(crate) use format::{delete_gate, format_kanban_board, looks_like_jira_key};
#[allow(unused_imports)]
pub(crate) use parse::{argv_requests_json, try_parse_cli_from};
use runtime::{apply_site_override, JsonReported};
#[cfg(test)]
#[allow(unused_imports)]
use runtime::{open_client, open_runtime};

pub fn report_error(err: &anyhow::Error) {
    eprintln!("Error: {err:#}");
    if err.downcast_ref::<JsonReported>().is_some() {
        return;
    }
    let argv: Vec<OsString> = std::env::args_os().collect();
    if argv_requests_json(&argv) {
        let payload = json!({
            "ok": false,
            "error": error_payload(err),
        });
        if let Ok(text) = serde_json::to_string_pretty(&payload) {
            println!("{text}");
        }
    }
}

pub async fn run() -> Result<()> {
    let persona = Persona::detect();
    match persona {
        Persona::Jira => {
            let cli: Cli = parse::parse_cli_with_stack("atlassian");
            let mut cfg = AppConfig::load()?;
            let site_override = cli.site.clone();
            let theme_override = cli.theme.clone();
            let no_nerd_fonts = cli.no_nerd_fonts;
            Box::pin(dispatch_jira_cli(
                &mut cfg,
                persona,
                site_override,
                theme_override,
                no_nerd_fonts,
                cli.command,
            ))
            .await
        }
        Persona::Confluence => {
            let launcher = std::env::var("ATLASSIAN_COMMAND_NAME").ok();
            let invoked_as_conf = std::env::args_os().next().is_some_and(|arg| {
                Path::new(&arg)
                    .file_stem()
                    .is_some_and(|stem| stem.eq_ignore_ascii_case("conf"))
            });
            let name =
                if launcher.as_deref() == Some("conf") || (launcher.is_none() && invoked_as_conf) {
                    "conf"
                } else {
                    "confluence"
                };
            let cli: ConfluenceCli = parse::parse_cli_with_stack(name);
            let mut cfg = AppConfig::load()?;
            let site_override = cli.site.clone();
            let theme_override = cli.theme.clone();
            let no_nerd_fonts = cli.no_nerd_fonts;
            Box::pin(dispatch_confluence_cli(
                &mut cfg,
                persona,
                site_override,
                theme_override,
                no_nerd_fonts,
                cli.command,
            ))
            .await
        }
    }
}

async fn dispatch_jira_cli(
    cfg: &mut AppConfig,
    persona: Persona,
    site_override: Option<String>,
    theme_override: Option<String>,
    no_nerd_fonts: bool,
    command: Option<Command>,
) -> Result<()> {
    match command {
        None => {
            let mut run_cfg = apply_site_override(cfg, site_override.as_deref())?;
            Box::pin(ops::cmd_tui(
                &mut run_cfg,
                persona,
                theme_override,
                no_nerd_fonts,
            ))
            .await
        }
        Some(Command::Shared(cmd)) => {
            Box::pin(ops::dispatch_shared_command(
                cfg,
                persona,
                site_override,
                theme_override,
                no_nerd_fonts,
                cmd,
            ))
            .await
        }
        Some(Command::Jira(cmd)) => {
            let scoped = apply_site_override(cfg, site_override.as_deref())?;
            Box::pin(jira::dispatch_jira_subcommand(
                &scoped,
                theme_override.as_deref(),
                no_nerd_fonts,
                cmd,
            ))
            .await
        }
        Some(Command::Wiki { command }) => {
            let scoped = apply_site_override(cfg, site_override.as_deref())?;
            Box::pin(confluence::dispatch_wiki_subcommand(
                &scoped,
                theme_override.as_deref(),
                no_nerd_fonts,
                command,
            ))
            .await
        }
    }
}

async fn dispatch_confluence_cli(
    cfg: &mut AppConfig,
    persona: Persona,
    site_override: Option<String>,
    theme_override: Option<String>,
    no_nerd_fonts: bool,
    command: Option<ConfluenceCommand>,
) -> Result<()> {
    match command {
        None => {
            let mut run_cfg = apply_site_override(cfg, site_override.as_deref())?;
            Box::pin(ops::cmd_tui(
                &mut run_cfg,
                persona,
                theme_override,
                no_nerd_fonts,
            ))
            .await
        }
        Some(ConfluenceCommand::Shared(cmd)) => {
            Box::pin(ops::dispatch_shared_command(
                cfg,
                persona,
                site_override,
                theme_override,
                no_nerd_fonts,
                cmd,
            ))
            .await
        }
        Some(ConfluenceCommand::Wiki(cmd)) => {
            let scoped = apply_site_override(cfg, site_override.as_deref())?;
            Box::pin(confluence::dispatch_wiki_subcommand(
                &scoped,
                theme_override.as_deref(),
                no_nerd_fonts,
                cmd,
            ))
            .await
        }
        Some(ConfluenceCommand::Jira { command }) => {
            let scoped = apply_site_override(cfg, site_override.as_deref())?;
            Box::pin(jira::dispatch_jira_subcommand(
                &scoped,
                theme_override.as_deref(),
                no_nerd_fonts,
                command,
            ))
            .await
        }
    }
}
