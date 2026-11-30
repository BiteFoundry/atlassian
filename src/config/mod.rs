//! Application configuration, Persona detection (`jira` / `confluence` / `conf`),
//! Cloud vs Data Center deployment settings, UI preferences, and persistent drafts (`drafts.json`).

mod app_config;
mod drafts;
mod paths;
mod sites;
#[cfg(test)]
mod tests;
mod types;

pub const DEFAULT_GITHUB_REPO: &str = "BiteFoundry/atlassian";
pub const DEFAULT_SERVE_PORT: u16 = 8789;

/// Terminal image rendering protocol preference (`auto` detects Kitty / iTerm2 / Sixel / Halfblock).
pub use bitefoundry_media::ImageProtocolPreference;

pub use app_config::AppConfig;
pub use drafts::DraftStore;
pub use paths::{
    cache_db_path, canonicalize_existing_ancestor, config_dir, config_file_path,
    credentials_fallback_path, data_dir, drafts_file_path, ensure_parent, normalize_base_url,
    slugify_site_id, write_atomic, write_atomic_0600,
};
pub(crate) use paths::{expand_tilde, normalize_url_for_match};
pub use types::{DensityMode, DeploymentKind, Persona, SiteProfile, ThemePreset};

pub(super) fn default_true() -> bool {
    true
}

#[cfg(test)]
pub(crate) static TEST_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
