//! Clap argument and subcommand definitions for dual-persona (`atlassian` / `conf`) CLI.

mod jira;
mod shared;
mod wiki;

use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand, ValueEnum};

use crate::{atlassian::body::TextReplacement, config::DeploymentKind};

use bitefoundry_runtime::cli::read_text_input;

pub use jira::{JiraSubcommand, JiraWorkflow};
pub use shared::{DaemonCommand, SharedCommand, SiteAddArgs, SitesCommand};
pub use wiki::{ConfluenceWorkflow, WikiCommand};

#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeploymentArg {
    Cloud,
    #[value(alias = "dc")]
    Datacenter,
}

impl From<DeploymentArg> for DeploymentKind {
    fn from(value: DeploymentArg) -> Self {
        match value {
            DeploymentArg::Cloud => DeploymentKind::Cloud,
            DeploymentArg::Datacenter => DeploymentKind::DataCenter,
        }
    }
}

#[derive(Parser, Debug)]
#[command(
    name = "atlassian",
    version,
    about = "Native terminal client for Atlassian Jira & Confluence",
    long_about = "Native terminal client for Atlassian Cloud and Data Center (Jira · Agile · Confluence).\nRun without arguments to check login status and launch the TUI."
)]
pub struct Cli {
    /// Target Atlassian site ID, name, or URL (overrides default_site)
    #[arg(long, global = true, env = "ATLASSIAN_SITE", value_name = "SITE")]
    pub site: Option<String>,
    /// Color theme name for this TUI session (e.g. default, midnight-dark, catppuccin-mocha,
    /// tokyo-night, nord, dracula, warm-paper, or custom .toml theme name)
    #[arg(long, global = true, value_name = "THEME")]
    pub theme: Option<String>,
    /// Use pure 7-bit ASCII icons instead of Unicode glyphs (for legacy terminals / fonts)
    #[arg(long = "no-nerd-fonts", global = true)]
    pub no_nerd_fonts: bool,
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Parser, Debug)]
#[command(
    name = "confluence",
    version,
    about = "Native terminal client for Atlassian Confluence & Jira",
    long_about = "Native terminal client for Atlassian Cloud and Data Center (Confluence · Jira).\nRun without arguments to open the Confluence Space & Page Tree TUI."
)]
pub struct ConfluenceCli {
    /// Target Atlassian site ID, name, or URL (overrides default_site)
    #[arg(long, global = true, env = "ATLASSIAN_SITE", value_name = "SITE")]
    pub site: Option<String>,
    /// Color theme name for this TUI session (e.g. default, midnight-dark, catppuccin-mocha,
    /// tokyo-night, nord, dracula, warm-paper, or custom .toml theme name)
    #[arg(long, global = true, value_name = "THEME")]
    pub theme: Option<String>,
    /// Use pure 7-bit ASCII icons instead of Unicode glyphs (for legacy terminals / fonts)
    #[arg(long = "no-nerd-fonts", global = true)]
    pub no_nerd_fonts: bool,
    #[command(subcommand)]
    pub command: Option<ConfluenceCommand>,
}

#[derive(clap::Args, Debug)]
pub struct EditBodyArgs {
    /// Replace the entire body with Markdown
    #[arg(
        short = 'b',
        long,
        allow_hyphen_values = true,
        conflicts_with = "body_file"
    )]
    pub(super) body: Option<String>,
    /// Replace the entire body from a Markdown file (`-` reads stdin)
    #[arg(long = "body-file")]
    pub(super) body_file: Option<PathBuf>,
    /// Append Markdown while preserving the existing body
    #[arg(
        long,
        allow_hyphen_values = true,
        conflicts_with_all = ["body", "body_file", "append_file"]
    )]
    pub(super) append: Option<String>,
    /// Append a Markdown file while preserving the existing body (`-` reads stdin)
    #[arg(long = "append-file", conflicts_with_all = ["body", "body_file"])]
    pub(super) append_file: Option<PathBuf>,
    /// Replace one unique text occurrence in place
    #[arg(
        long,
        num_args = 2,
        value_names = ["OLD", "NEW"],
        allow_hyphen_values = true,
        conflicts_with_all = ["body", "body_file", "append", "append_file"]
    )]
    pub(super) replace: Option<Vec<String>>,
    /// Preview the computed changes without saving (always prints JSON)
    #[arg(long)]
    pub(super) dry_run: bool,
}

#[derive(clap::Args, Debug)]
pub struct PageBodyArgs {
    #[command(flatten)]
    pub(super) body: EditBodyArgs,
    /// Replace the section under an exact top-level or layout-column heading on a Confluence Cloud ADF page
    #[arg(
        long,
        num_args = 2,
        value_names = ["HEADING", "MARKDOWN"],
        allow_hyphen_values = true,
        conflicts_with_all = ["body", "body_file", "append", "append_file", "replace"]
    )]
    pub(super) replace_section: Option<Vec<String>>,
    /// Like --replace-section, reading the section Markdown from FILE (`-` reads stdin)
    #[arg(
        long = "replace-section-file",
        num_args = 2,
        value_names = ["HEADING", "FILE"],
        allow_hyphen_values = true,
        conflicts_with_all = ["body", "body_file", "append", "append_file", "replace", "replace_section"]
    )]
    pub(super) replace_section_file: Option<Vec<String>>,
}

impl EditBodyArgs {
    pub(super) fn read(self) -> Result<(Option<String>, Option<String>, Option<TextReplacement>)> {
        let full = read_text_input(self.body.as_deref(), self.body_file.as_deref())?;
        let append = read_text_input(self.append.as_deref(), self.append_file.as_deref())?;
        let replacement = self.replace.map(|values| {
            let mut values = values.into_iter();
            TextReplacement {
                old_text: values.next().expect("clap requires OLD"),
                new_text: values.next().expect("clap requires NEW"),
            }
        });
        Ok((full, append, replacement))
    }
}

#[derive(Subcommand, Debug)]
#[allow(clippy::large_enum_variant)]
pub enum Command {
    #[command(flatten)]
    Shared(SharedCommand),
    #[command(flatten)]
    Jira(JiraSubcommand),
    /// Confluence command namespace (`atlassian wiki <subcmd>`)
    #[command(visible_alias = "conf")]
    Wiki {
        #[command(subcommand)]
        command: WikiCommand,
    },
}

#[derive(Subcommand, Debug)]
#[allow(clippy::large_enum_variant)]
pub enum ConfluenceCommand {
    #[command(flatten)]
    Shared(SharedCommand),
    #[command(flatten)]
    Wiki(WikiCommand),
    /// Jira command namespace (`confluence jira <subcmd>`)
    Jira {
        #[command(subcommand)]
        command: JiraSubcommand,
    },
}
