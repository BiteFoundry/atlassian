use std::path::Path;

use serde::{Deserialize, Serialize};

use super::{default_true, normalize_base_url};

/// Layout density mode in TUI (`Cozy` spacious default vs `Compact` high-density rows).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DensityMode {
    #[default]
    Cozy,
    Compact,
}

impl DensityMode {
    pub fn toggle(self) -> Self {
        match self {
            Self::Cozy => Self::Compact,
            Self::Compact => Self::Cozy,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Cozy => "Cozy",
            Self::Compact => "Compact",
        }
    }

    pub fn parse_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "cozy" => Some(Self::Cozy),
            "compact" => Some(Self::Compact),
            _ => None,
        }
    }
}

/// Terminal color theme preset (`Auto` detects `NO_COLOR`, `COLORTERM`, and `TERM`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemePreset {
    #[default]
    Auto,
    Dark,
    Light,
    Ansi256,
    Ansi16,
    #[serde(alias = "no-color", alias = "no_color")]
    NoColor,
}

impl ThemePreset {
    pub fn next(self) -> Self {
        match self {
            Self::Auto => Self::Dark,
            Self::Dark => Self::Light,
            Self::Light => Self::Ansi256,
            Self::Ansi256 => Self::Ansi16,
            Self::Ansi16 => Self::NoColor,
            Self::NoColor => Self::Auto,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Dark => "Midnight Dark",
            Self::Light => "Daylight Light",
            Self::Ansi256 => "ANSI 256",
            Self::Ansi16 => "ANSI 16",
            Self::NoColor => "No Color",
        }
    }

    pub fn parse_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" | "" => Some(Self::Auto),
            "dark" | "midnight" | "midnight_dark" => Some(Self::Dark),
            "light" | "daylight" | "daylight_light" => Some(Self::Light),
            "ansi256" | "256" => Some(Self::Ansi256),
            "ansi16" | "16" => Some(Self::Ansi16),
            "nocolor" | "no-color" | "no_color" | "none" => Some(Self::NoColor),
            _ => None,
        }
    }
}

/// Binary invocation persona (`atlassian` vs `confluence` / `conf`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Persona {
    #[default]
    Jira,
    Confluence,
}

impl Persona {
    /// Detects persona from `ATLASSIAN_PERSONA` env var first, then `argv[0]` stem (`confluence` / `conf`).
    pub fn detect() -> Self {
        if let Ok(raw) = std::env::var("ATLASSIAN_PERSONA") {
            let trimmed = raw.trim().to_ascii_lowercase();
            if trimmed == "confluence" || trimmed == "conf" || trimmed == "wiki" {
                return Self::Confluence;
            }
            if trimmed == "jira" || trimmed == "atlassian" {
                return Self::Jira;
            }
        }
        if let Some(arg0) = std::env::args_os().next() {
            if let Some(stem) = Path::new(&arg0).file_stem().and_then(|s| s.to_str()) {
                let lower = stem.to_ascii_lowercase();
                if lower.starts_with("confluence") || lower == "conf" {
                    return Self::Confluence;
                }
            }
        }
        Self::Jira
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Jira => "jira",
            Self::Confluence => "confluence",
        }
    }

    pub fn command_name(self) -> &'static str {
        match self {
            Self::Jira => "atlassian",
            Self::Confluence => "confluence",
        }
    }
}

/// Target Atlassian deployment flavor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum DeploymentKind {
    /// Atlassian Cloud (`https://<site>.atlassian.net`): Jira v3 (`/search/jql`), Agile v1, Confluence v2 (`/wiki/api/v2`).
    #[default]
    Cloud,
    /// Jira / Confluence Data Center or Server (on-premise): Jira v2 (`/rest/api/2`), Agile v1, Confluence v1 (`/rest/api/content`).
    DataCenter,
}

impl DeploymentKind {
    /// Auto-infers deployment flavor from the site URL when not explicitly specified.
    pub fn infer_from_url(site_url: &str) -> Self {
        let lower = site_url.trim().to_ascii_lowercase();
        if lower.contains(".atlassian.net") || lower.contains(".jira.com") {
            Self::Cloud
        } else {
            Self::DataCenter
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cloud => "cloud",
            Self::DataCenter => "datacenter",
        }
    }
}

/// A registered Atlassian Cloud or Data Center site profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SiteProfile {
    /// Stable slug identifier (e.g. `"acme"`, `"corp-dc"`, `"default"`).
    pub id: String,
    /// Human-readable site display name (e.g. `"Acme Cloud"`).
    pub name: String,
    /// Human-facing Jira / site base URL (e.g. `https://acme.atlassian.net`).
    pub site_url: String,
    /// Optional separate Confluence base URL (primarily for Data Center setups).
    pub confluence_url: String,
    /// Cloud vs Data Center API dialect.
    pub deployment: DeploymentKind,
    /// Atlassian Cloud `cloudId` discovered via OAuth 2.0 (3LO) `/accessible-resources`.
    /// When `Some`, API calls route through `https://api.atlassian.com/ex/{jira,confluence}/{cloud_id}`.
    pub cloud_id: Option<String>,
    /// Account identifier in `AuthManager` / OS Keyring (multiple sites can share one account).
    pub account_id: String,
    /// Whether this site participates in federated sync and search.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// OAuth scopes granted for this Cloud site (empty for API token / PAT sites).
    #[serde(default)]
    pub scopes: Vec<String>,
    /// Separate credential account for Confluence (Data Center PATs are per application).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confluence_account_id: Option<String>,
}

impl Default for SiteProfile {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            site_url: String::new(),
            confluence_url: String::new(),
            deployment: DeploymentKind::Cloud,
            cloud_id: None,
            account_id: "default".to_string(),
            enabled: true,
            scopes: Vec::new(),
            confluence_account_id: None,
        }
    }
}

impl SiteProfile {
    pub fn effective_confluence_root(&self) -> String {
        if !self.confluence_url.trim().is_empty() {
            return normalize_base_url(&self.confluence_url);
        }
        let base = normalize_base_url(&self.site_url);
        if base.is_empty() {
            return String::new();
        }
        match self.deployment {
            DeploymentKind::Cloud => {
                if base.ends_with("/wiki") {
                    base
                } else {
                    format!("{base}/wiki")
                }
            }
            DeploymentKind::DataCenter => base,
        }
    }

    pub fn display_name(&self) -> &str {
        let trimmed = self.name.trim();
        if !trimmed.is_empty() {
            trimmed
        } else {
            &self.id
        }
    }

    pub fn is_oauth_cloud(&self) -> bool {
        self.cloud_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .is_some()
    }
}
