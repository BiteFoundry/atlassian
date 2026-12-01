use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use bitefoundry_runtime::write_atomic_config;
use serde::{Deserialize, Serialize};

use super::{
    config_dir, config_file_path, default_true, expand_tilde, normalize_base_url, slugify_site_id,
    DensityMode, DeploymentKind, ImageProtocolPreference, SiteProfile, ThemePreset,
    DEFAULT_GITHUB_REPO,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    /// Base Atlassian site URL (e.g. `https://acme.atlassian.net` or `https://jira.company.com`).
    pub site_url: String,
    /// Optional separate Confluence base URL for Data Center setups where Jira and Confluence live on different hosts
    /// (e.g. `https://confluence.company.com`). When empty, derived from `site_url` (`{site_url}/wiki` on Cloud or `{site_url}` on DC).
    pub confluence_url: String,
    /// Cloud vs Data Center API dialect.
    pub deployment: DeploymentKind,
    /// Multi-site profiles (`[[sites]]` in `config.toml`).
    #[serde(default)]
    pub sites: Vec<SiteProfile>,
    /// Active TUI site filter (`None` = All Sites federated view).
    #[serde(default)]
    pub active_site: Option<String>,
    /// Default target site ID for single-site CLI / MCP / HTTP commands when `--site` is omitted.
    #[serde(default)]
    pub default_site: Option<String>,
    /// Optional Atlassian Cloud OAuth 2.0 (3LO) client ID (overridden by `ATLASSIAN_OAUTH_CLIENT_ID`).
    #[serde(default)]
    pub oauth_client_id: Option<String>,
    /// Optional Atlassian Cloud OAuth 2.0 (3LO) client secret (overridden by `ATLASSIAN_OAUTH_CLIENT_SECRET`).
    #[serde(default)]
    pub oauth_client_secret: Option<String>,
    /// Default Jira project key (e.g. `PROJ`).
    pub default_project: Option<String>,
    /// Default Agile board ID.
    pub default_board_id: Option<i64>,
    /// Default Confluence space key (e.g. `ENG`).
    pub default_space_key: Option<String>,
    /// Poll interval in seconds for background sync.
    pub sync_interval_secs: u64,
    /// TUI color theme preset (`auto`, `dark`, `light`, `ansi256`, `ansi16`, `nocolor`).
    #[serde(default)]
    pub theme: ThemePreset,
    /// Named theme ID from `bitefoundry-theme` (e.g. `default`, `midnight-dark`,
    /// `catppuccin-mocha`, `tokyo-night`, `nord`, `dracula`, or a custom `.toml` stem).
    /// When `Some`, takes precedence over legacy `theme`; when `None`, legacy `theme` applies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme_name: Option<String>,
    /// TUI layout density (`cozy` or `compact`).
    #[serde(default)]
    pub density: DensityMode,
    /// Preferred terminal image rendering protocol (`auto`, `kitty`, `iterm2`, `sixel`, `halfblock`).
    #[serde(default)]
    pub image_protocol: ImageProtocolPreference,
    /// Render inline image thumbnails in TUI and CLI when supported.
    #[serde(default = "default_true")]
    pub inline_images: bool,
    /// Enable desktop notifications on newly assigned/updated issues.
    #[serde(default = "default_true")]
    pub notify: bool,
    /// Show left navigation sidebar in wide/medium terminals.
    #[serde(default = "default_true")]
    pub show_nav_rail: bool,
    /// Automatically show right detail/TOC drawer in wide terminals.
    #[serde(default = "default_true")]
    pub auto_detail_drawer: bool,
    /// Download destination directory for attachments.
    #[serde(default)]
    pub download_dir: Option<PathBuf>,
    /// GitHub repository (`owner/repo`) for `atlassian update` / `confluence update`.
    pub github_repo: String,
    /// Active profile name (`default` unless overridden).
    pub profile: String,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            site_url: String::new(),
            confluence_url: String::new(),
            deployment: DeploymentKind::Cloud,
            sites: Vec::new(),
            active_site: None,
            default_site: None,
            oauth_client_id: None,
            oauth_client_secret: None,
            default_project: None,
            default_board_id: None,
            default_space_key: None,
            sync_interval_secs: 45,
            theme: std::env::var("ATLASSIAN_THEME")
                .ok()
                .and_then(|s| ThemePreset::parse_str(&s))
                .unwrap_or_default(),
            theme_name: std::env::var("ATLASSIAN_THEME")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty() && ThemePreset::parse_str(s).is_none()),
            density: std::env::var("ATLASSIAN_DENSITY")
                .ok()
                .and_then(|s| DensityMode::parse_str(&s))
                .unwrap_or_default(),
            image_protocol: std::env::var("ATLASSIAN_IMAGE_PROTOCOL")
                .ok()
                .and_then(|s| ImageProtocolPreference::parse_str(&s))
                .unwrap_or_default(),
            inline_images: true,
            notify: true,
            show_nav_rail: true,
            auto_detail_drawer: true,
            download_dir: None,
            github_repo: DEFAULT_GITHUB_REPO.to_string(),
            profile: "default".to_string(),
        }
    }
}

impl AppConfig {
    pub fn load() -> Result<Self> {
        let path = config_file_path();
        let mut cfg = if path.exists() {
            Self::load_from(&path)?
        } else {
            Self::default()
        };

        if let Ok(url) = std::env::var("ATLASSIAN_SITE_URL").or_else(|_| std::env::var("JIRA_URL"))
        {
            if !url.trim().is_empty() {
                cfg.site_url = normalize_base_url(&url);
                if std::env::var("ATLASSIAN_DEPLOYMENT").is_err() && !path.exists() {
                    cfg.deployment = DeploymentKind::infer_from_url(&cfg.site_url);
                }
            }
        }
        if let Ok(conf_url) =
            std::env::var("ATLASSIAN_CONFLUENCE_URL").or_else(|_| std::env::var("CONFLUENCE_URL"))
        {
            if !conf_url.trim().is_empty() {
                cfg.confluence_url = normalize_base_url(&conf_url);
            }
        }
        if let Ok(dep) = std::env::var("ATLASSIAN_DEPLOYMENT") {
            match dep.trim().to_ascii_lowercase().as_str() {
                "cloud" => cfg.deployment = DeploymentKind::Cloud,
                "datacenter" | "dc" | "server" => cfg.deployment = DeploymentKind::DataCenter,
                _ => {}
            }
        }
        if let Ok(proj) = std::env::var("JIRA_DEFAULT_PROJECT") {
            if !proj.trim().is_empty() {
                cfg.default_project = Some(proj.trim().to_string());
            }
        }
        if let Ok(space) = std::env::var("CONFLUENCE_DEFAULT_SPACE") {
            if !space.trim().is_empty() {
                cfg.default_space_key = Some(space.trim().to_string());
            }
        }
        if let Ok(repo) = std::env::var("ATLASSIAN_GITHUB_REPO") {
            if !repo.trim().is_empty() {
                cfg.github_repo = repo.trim().to_string();
            }
        }
        if let Ok(theme) = std::env::var("ATLASSIAN_THEME") {
            let trimmed = theme.trim();
            if !trimmed.is_empty() {
                if let Some(parsed) = ThemePreset::parse_str(trimmed) {
                    cfg.theme = parsed;
                    cfg.theme_name = None;
                } else {
                    cfg.theme_name = Some(trimmed.to_string());
                }
            }
        }
        if let Ok(density) = std::env::var("ATLASSIAN_DENSITY") {
            if let Some(parsed) = DensityMode::parse_str(&density) {
                cfg.density = parsed;
            }
        }
        if let Ok(proto) = std::env::var("ATLASSIAN_IMAGE_PROTOCOL") {
            if !proto.trim().is_empty() {
                if let Some(parsed) = ImageProtocolPreference::parse_str(&proto) {
                    cfg.image_protocol = parsed;
                }
            }
        }
        cfg.site_url = normalize_base_url(&cfg.site_url);
        cfg.confluence_url = normalize_base_url(&cfg.confluence_url);
        for site in &mut cfg.sites {
            site.site_url = normalize_base_url(&site.site_url);
            site.confluence_url = normalize_base_url(&site.confluence_url);
            if site.id.trim().is_empty() {
                site.id = slugify_site_id(if !site.site_url.is_empty() {
                    &site.site_url
                } else {
                    &site.name
                });
            }
            if site.account_id.trim().is_empty() {
                site.account_id = cfg.profile.clone();
            }
        }
        Ok(cfg)
    }

    pub fn load_from(path: &Path) -> Result<Self> {
        let raw = fs::read_to_string(path)
            .with_context(|| format!("Failed to read config file: {}", path.display()))?;
        toml::from_str::<AppConfig>(&raw)
            .with_context(|| format!("Failed to parse config file: {}", path.display()))
    }

    pub fn save(&self) -> Result<()> {
        #[cfg(test)]
        if std::env::var_os("ATLASSIAN_CONFIG_DIR").is_none() {
            return Ok(());
        }
        self.save_to(&config_file_path())
    }

    pub fn save_to(&self, path: &Path) -> Result<()> {
        let body = toml::to_string_pretty(self).context("Failed to serialize config")?;
        write_atomic_config(path, body.as_bytes())
            .with_context(|| format!("Failed to save config file: {}", path.display()))
    }

    /// Resolves OAuth 2.0 (3LO) client ID (`ATLASSIAN_OAUTH_CLIENT_ID` env var takes precedence).
    pub fn effective_oauth_client_id(&self) -> Option<String> {
        if let Ok(env_val) = std::env::var("ATLASSIAN_OAUTH_CLIENT_ID") {
            let trimmed = env_val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
        self.oauth_client_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    }

    /// Resolves OAuth 2.0 (3LO) client secret (`ATLASSIAN_OAUTH_CLIENT_SECRET` env var takes precedence).
    pub fn effective_oauth_client_secret(&self) -> Option<String> {
        if let Ok(env_val) = std::env::var("ATLASSIAN_OAUTH_CLIENT_SECRET") {
            let trimmed = env_val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
        self.oauth_client_secret
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    }

    pub fn jira_base_url(&self) -> String {
        normalize_base_url(&self.site_url)
    }

    /// Returns the root URL for Confluence.
    /// - Cloud (`https://acme.atlassian.net`): `https://acme.atlassian.net/wiki` (unless `confluence_url` overrides it)
    /// - Data Center: `confluence_url` if non-empty, otherwise `site_url`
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

    pub fn resolved_download_dir(&self) -> PathBuf {
        if let Some(ref d) = self.download_dir {
            let s = d.to_string_lossy();
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return expand_tilde(trimmed);
            }
        }
        dirs::download_dir()
            .unwrap_or_else(|| config_dir().join("downloads"))
            .join("atlassian")
    }

    /// Returns the active canonical theme ID for the Theme Picker and settings sync.
    pub fn active_theme_id(&self) -> String {
        if let Some(name) = self
            .theme_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return bitefoundry_theme::resolve_builtin_alias(name);
        }
        match self.theme {
            ThemePreset::Auto | ThemePreset::Dark => "midnight-dark".to_string(),
            ThemePreset::Light => "daylight-light".to_string(),
            ThemePreset::Ansi256 => "ansi256".to_string(),
            ThemePreset::Ansi16 => "ansi16".to_string(),
            ThemePreset::NoColor => "no-color".to_string(),
        }
    }

    /// Human-readable theme label for Settings and Directory status pills.
    /// Returns the exact legacy `ThemePreset::label()` when `theme_name` is `None`.
    pub fn theme_display_label(&self) -> String {
        let Some(name) = self
            .theme_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return self.theme.label().to_string();
        };
        let canonical = bitefoundry_theme::resolve_builtin_alias(name);
        if let Some(spec) = bitefoundry_theme::BUILTIN_THEMES
            .iter()
            .find(|spec| spec.id == canonical)
        {
            return spec.label.to_string();
        }
        match canonical.as_str() {
            "ansi256" => "ANSI 256".to_string(),
            "ansi16" => "ANSI 16".to_string(),
            "no-color" => "No Color".to_string(),
            _ => name.to_string(),
        }
    }
}
