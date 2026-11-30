//! Opt-in shell alias generation (`init`) and idempotent profile management (`alias`).

mod commands;
mod profile;
mod script;
#[cfg(test)]
mod tests;

use std::path::PathBuf;

use clap::{Subcommand, ValueEnum};

pub const DEFAULT_JIRA_ALIAS: &str = "j";
pub const DEFAULT_CONF_ALIAS: &str = "cf";

const BLOCK_START: &str = "# >>> bitefoundry atlassian aliases >>>";
const BLOCK_END: &str = "# <<< bitefoundry atlassian aliases <<<";

#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellKind {
    #[value(aliases = ["pwsh", "ps"])]
    Powershell,
    Zsh,
    Bash,
    Fish,
    Tcsh,
    Csh,
    #[value(aliases = ["dash", "ash", "ksh"])]
    Sh,
}

impl ShellKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ShellKind::Powershell => "powershell",
            ShellKind::Zsh => "zsh",
            ShellKind::Bash => "bash",
            ShellKind::Fish => "fish",
            ShellKind::Tcsh => "tcsh",
            ShellKind::Csh => "csh",
            ShellKind::Sh => "sh",
        }
    }
}

#[derive(Subcommand, Debug)]
pub enum AliasCommand {
    /// Install opt-in short shell aliases (default: `j` for Jira, `cf` for Confluence) into your shell profile
    Install {
        /// Target shell (auto-detected if omitted)
        #[arg(long, value_enum)]
        shell: Option<ShellKind>,
        /// Explicit shell profile file path
        #[arg(long)]
        profile: Option<PathBuf>,
        /// Alias name for `atlassian` (Jira TUI & CLI)
        #[arg(long, default_value = DEFAULT_JIRA_ALIAS)]
        jira: String,
        /// Alias name for `conf` (Confluence TUI & CLI)
        #[arg(long, default_value = DEFAULT_CONF_ALIAS)]
        conf: String,
        /// Define aliases even if another command with the same name exists on PATH
        #[arg(long)]
        force: bool,
        /// Preview the profile path and block without modifying any file
        #[arg(long = "dry-run")]
        dry_run: bool,
        #[arg(short = 'j', long)]
        json: bool,
    },
    /// Remove the managed BiteFoundry alias block from your shell profile
    Uninstall {
        /// Target shell (auto-detected if omitted)
        #[arg(long, value_enum)]
        shell: Option<ShellKind>,
        /// Explicit shell profile file path
        #[arg(long)]
        profile: Option<PathBuf>,
        /// Preview removal without modifying any file
        #[arg(long = "dry-run")]
        dry_run: bool,
        #[arg(short = 'j', long)]
        json: bool,
    },
    /// Show profile path, installation status, and PATH collision checks
    Status {
        /// Target shell (auto-detected if omitted)
        #[arg(long, value_enum)]
        shell: Option<ShellKind>,
        /// Explicit shell profile file path
        #[arg(long)]
        profile: Option<PathBuf>,
        /// Alias name to check for `atlassian`
        #[arg(long, default_value = DEFAULT_JIRA_ALIAS)]
        jira: String,
        /// Alias name to check for `conf`
        #[arg(long, default_value = DEFAULT_CONF_ALIAS)]
        conf: String,
        #[arg(short = 'j', long)]
        json: bool,
    },
}

pub use commands::{cmd_alias, cmd_init};
pub use profile::{
    default_profile_paths, extract_managed_block, find_path_collision, remove_managed_block,
    upsert_managed_block,
};
pub use script::{
    detect_shell, render_init_script, render_managed_block, validate_alias_name,
    validate_alias_name_for_shell, validate_alias_pair, validate_alias_pair_for_shell,
};
