//! Shared CLI commands across both `atlassian` and `conf` personas (`login`, `sites`, `daemon`, `serve`, `mcp`, etc.).

use std::path::PathBuf;

use clap::Subcommand;

use crate::{
    config::DEFAULT_SERVE_PORT,
    shell_alias::{AliasCommand, ShellKind, DEFAULT_CONF_ALIAS, DEFAULT_JIRA_ALIAS},
};

use super::DeploymentArg;

#[derive(clap::Args, Debug, Clone)]
pub struct SiteAddArgs {
    /// Atlassian site URL (e.g. https://acme.atlassian.net or https://jira.corp.internal)
    pub url: String,
    /// Optional explicit site slug ID (auto-derived from URL if omitted)
    #[arg(long)]
    pub id: Option<String>,
    /// Human-readable site display name
    #[arg(long)]
    pub name: Option<String>,
    /// Shared credential account ID (e.g. a saved --cloud-account)
    #[arg(long)]
    pub account: Option<String>,
    /// Personal Access Token (Bearer PAT)
    #[arg(long)]
    pub pat: Option<String>,
    /// Email / username for API token or Basic auth
    #[arg(long)]
    pub email: Option<String>,
    /// API token or password
    #[arg(long)]
    pub token: Option<String>,
    /// Optional separate Confluence base URL (Data Center)
    #[arg(long = "confluence-url")]
    pub confluence_url: Option<String>,
    /// Cloud vs Data Center API dialect
    #[arg(long, value_enum)]
    pub deployment: Option<DeploymentArg>,
    #[arg(short = 'j', long)]
    pub json: bool,
}

#[derive(Subcommand, Debug)]
pub enum SitesCommand {
    /// List all registered Atlassian sites and sync/cache status
    #[command(visible_alias = "ls")]
    List {
        #[arg(short = 'j', long)]
        json: bool,
    },
    /// Register a Cloud or Data Center Atlassian site
    Add(Box<SiteAddArgs>),
    /// Discover all consented Atlassian Cloud sites via OAuth 2.0 (3LO) accessible-resources
    Discover {
        #[arg(long)]
        account: Option<String>,
        #[arg(long = "client-id")]
        client_id: Option<String>,
        #[arg(long = "client-secret")]
        client_secret: Option<String>,
        #[arg(short = 'j', long)]
        json: bool,
    },
    /// Set the default target site for single-site CLI / HTTP / MCP commands
    Default {
        id: String,
        #[arg(short = 'j', long)]
        json: bool,
    },
    /// Enable a site for federated sync, search, and TUI views
    Enable {
        id: String,
        #[arg(short = 'j', long)]
        json: bool,
    },
    /// Disable a site without deleting its config or cached data
    Disable {
        id: String,
        #[arg(short = 'j', long)]
        json: bool,
    },
    /// Remove a registered site and purge its local cached data
    #[command(visible_alias = "rm")]
    Remove {
        id: String,
        #[arg(short = 'y', long)]
        yes: bool,
        #[arg(short = 'j', long)]
        json: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum DaemonCommand {
    /// Start the background sync daemon
    Start {
        #[arg(short = 'j', long)]
        json: bool,
    },
    /// Stop the running background sync daemon
    Stop {
        #[arg(short = 'j', long)]
        json: bool,
    },
    /// Show background sync daemon status
    Status {
        #[arg(short = 'j', long)]
        json: bool,
    },
    /// Restart the background sync daemon
    Restart {
        #[arg(short = 'j', long)]
        json: bool,
    },
    /// Run the background sync daemon in the foreground
    Run,
}

/// Commands shared identically across both `atlassian` (Jira-first) and `conf` (Confluence-first) personas.
#[derive(Subcommand, Debug)]
pub enum SharedCommand {
    /// Log in to Atlassian Cloud (OAuth 2.0 3LO / Shared Cloud Account / API Token) or Data Center (PAT/Basic)
    #[command(visible_alias = "in")]
    Login {
        #[arg(long)]
        url: Option<String>,
        #[arg(long)]
        confluence_url: Option<String>,
        #[arg(long)]
        email: Option<String>,
        #[arg(long)]
        token: Option<String>,
        #[arg(long)]
        pat: Option<String>,
        /// Data Center only: separate Confluence PAT, stored under the site's confluence_account_id
        #[arg(long = "confluence-pat")]
        confluence_pat: Option<String>,
        /// Credential account ID for --confluence-pat (default: "<account>-confluence")
        #[arg(long = "confluence-account")]
        confluence_account: Option<String>,
        #[arg(long, value_enum)]
        deployment: Option<DeploymentArg>,
        /// Sign in via Atlassian Cloud OAuth 2.0 (3LO) loopback flow and auto-discover all consented sites
        #[arg(long)]
        oauth: bool,
        /// Save a shared Atlassian Cloud account API token reusable across unlimited *.atlassian.net sites
        #[arg(long = "cloud-account")]
        cloud_account: bool,
        /// OAuth 2.0 (3LO) client ID (overrides ATLASSIAN_OAUTH_CLIENT_ID)
        #[arg(long = "client-id")]
        client_id: Option<String>,
        /// Optional OAuth 2.0 (3LO) client secret (overrides ATLASSIAN_OAUTH_CLIENT_SECRET)
        #[arg(long = "client-secret")]
        client_secret: Option<String>,
        /// Credential account ID to store/reuse credentials under
        #[arg(long)]
        account: Option<String>,
        /// Human-readable site name when registering a site during login
        #[arg(long)]
        name: Option<String>,
        /// Keep the current default site: verify and save this login without switching to it
        #[arg(long = "no-activate")]
        no_activate: bool,
        #[arg(short = 'j', long)]
        json: bool,
    },
    /// Manage connected Atlassian Cloud and Data Center sites
    Sites {
        #[command(subcommand)]
        action: Box<SitesCommand>,
    },
    /// Remove stored credentials
    #[command(visible_alias = "out")]
    Logout {
        #[arg(short = 'j', long)]
        json: bool,
    },
    /// Show the currently authenticated Atlassian user profile
    Whoami {
        #[arg(short = 'j', long)]
        json: bool,
    },
    /// Diagnose config, SQLite cache, keyring paths, deployment mode, and optional API probe
    Doctor {
        #[arg(long)]
        probe: bool,
        #[arg(short = 'j', long)]
        json: bool,
    },
    /// Preview image attachments of a Jira issue or Confluence page in the terminal
    Preview {
        target_id_or_key: String,
        #[arg(long = "attachment-id")]
        attachment_id: Option<String>,
        #[arg(long)]
        cols: Option<u16>,
        #[arg(long)]
        rows: Option<u16>,
    },
    /// Preview a local image file in the terminal
    #[command(name = "preview-file")]
    PreviewFile {
        path: PathBuf,
        #[arg(long)]
        cols: Option<u16>,
        #[arg(long)]
        rows: Option<u16>,
    },
    /// Sync Jira and Confluence workspace metadata into the local SQLite cache
    Sync {
        #[arg(short = 'j', long)]
        json: bool,
    },
    /// Manage the background sync daemon
    Daemon {
        #[command(subcommand)]
        action: DaemonCommand,
    },
    /// Manage opt-in short shell aliases (`j` -> atlassian, `cf` -> conf)
    Alias {
        #[command(subcommand)]
        action: AliasCommand,
    },
    /// Print shell initialization snippet defining short aliases (`j` -> atlassian, `cf` -> conf)
    Init {
        #[arg(value_enum)]
        shell: ShellKind,
        /// Alias name for `atlassian` (Jira TUI & CLI)
        #[arg(long, default_value = DEFAULT_JIRA_ALIAS)]
        jira: String,
        /// Alias name for `conf` (Confluence TUI & CLI)
        #[arg(long, default_value = DEFAULT_CONF_ALIAS)]
        conf: String,
        /// Define aliases even if another command with the same name exists on PATH
        #[arg(long)]
        force: bool,
    },
    /// Check GitHub Releases for updates or self-update the binary
    Update {
        #[arg(long)]
        check: bool,
        #[arg(long)]
        force: bool,
        #[arg(long)]
        repo: Option<String>,
        #[arg(short = 'j', long)]
        json: bool,
    },
    /// Launch the interactive terminal UI (TUI)
    Tui,
    /// Run the local HTTP JSON API server for AI agents
    #[command(visible_alias = "api")]
    Serve {
        #[arg(long, default_value = "127.0.0.1")]
        bind: String,
        #[arg(long, default_value_t = DEFAULT_SERVE_PORT)]
        port: u16,
        /// Require "Authorization: Bearer <TOKEN>" (mandatory unless --bind is a loopback address)
        #[arg(long)]
        token: Option<String>,
        /// Run a loopback server without a bearer token instead of generating one for the session
        #[arg(long = "allow-keyless", conflicts_with = "token")]
        allow_keyless: bool,
        /// Browser origin allowed to call the API cross-origin, e.g. http://localhost:5173 (repeatable; default: none)
        #[arg(long = "cors-origin", value_name = "ORIGIN")]
        cors_origin: Vec<String>,
        /// Expose write tools on the HTTP /mcp endpoint (default: read-only; attachment file tools stay stdio-only)
        #[arg(long = "mcp-allow-write")]
        mcp_allow_write: bool,
        /// Maximum characters in an HTTP /mcp tool response before truncation
        #[arg(long = "mcp-max-output-chars", value_name = "CHARS", default_value_t = bitefoundry_mcp::DEFAULT_MAX_OUTPUT_CHARS)]
        mcp_max_output_chars: usize,
    },
    /// Run the stdio MCP (JSON-RPC 2.0) server for AI agents
    #[command(visible_alias = "mcp-server")]
    Mcp {
        /// Expose only read-only query tools and reject write, sync, and download calls
        #[arg(long = "read-only")]
        read_only: bool,
        /// Maximum characters in a tool response before truncation
        #[arg(long, value_name = "CHARS", default_value_t = crate::mcp::MAX_MCP_OUTPUT_CHARS)]
        max_output_chars: usize,
    },
}
