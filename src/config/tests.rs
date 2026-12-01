use std::{fs, path::PathBuf};

use super::*;

fn lifecycle_site(id: &str, url: &str, deployment: DeploymentKind) -> SiteProfile {
    SiteProfile {
        id: id.into(),
        name: id.into(),
        site_url: url.into(),
        deployment,
        account_id: id.into(),
        ..SiteProfile::default()
    }
}

fn two_site_config() -> AppConfig {
    AppConfig {
        sites: vec![
            lifecycle_site("acme", "https://acme.atlassian.net", DeploymentKind::Cloud),
            lifecycle_site(
                "corp",
                "https://jira.corp.example",
                DeploymentKind::DataCenter,
            ),
        ],
        default_site: Some("acme".into()),
        site_url: "https://acme.atlassian.net".into(),
        ..AppConfig::default()
    }
}

#[test]
fn set_default_site_clears_stale_active_site() {
    let mut cfg = two_site_config();
    cfg.active_site = Some("acme".into());
    let cleared = cfg.set_default_site("corp").unwrap();
    assert_eq!(cleared.as_deref(), Some("acme"));
    assert!(cfg.active_site.is_none());
    assert_eq!(cfg.resolved_site_profile().unwrap().id, "corp");
}

#[test]
fn set_default_site_syncs_legacy_url_fields() {
    let mut cfg = two_site_config();
    cfg.set_default_site("CORP").unwrap();
    assert_eq!(cfg.default_site.as_deref(), Some("corp"));
    assert_eq!(cfg.site_url, "https://jira.corp.example");
    assert_eq!(cfg.deployment, DeploymentKind::DataCenter);
    assert!(cfg.set_default_site("nope").is_err());
}

#[test]
fn set_default_site_keeps_matching_active_site() {
    let mut cfg = two_site_config();
    cfg.active_site = Some("corp".into());
    assert_eq!(cfg.set_default_site("corp").unwrap(), None);
    assert_eq!(cfg.active_site.as_deref(), Some("corp"));
}

#[test]
fn oauth_login_keeps_existing_legacy_dc_site() {
    // A legacy single-site Data Center configuration, then a discovered Cloud site.
    let mut cfg = AppConfig {
        site_url: "https://jira.corp.example".into(),
        deployment: DeploymentKind::DataCenter,
        ..AppConfig::default()
    };
    cfg.materialize_legacy_site();
    cfg.upsert_site(lifecycle_site(
        "acme",
        "https://acme.atlassian.net",
        DeploymentKind::Cloud,
    ));
    let urls: Vec<String> = cfg
        .effective_sites()
        .into_iter()
        .map(|s| s.site_url)
        .collect();
    assert_eq!(urls.len(), 2, "{urls:?}");
    assert!(urls.contains(&"https://jira.corp.example".to_string()));
    assert!(urls.contains(&"https://acme.atlassian.net".to_string()));

    // Without the migration the legacy site would be shadowed by "sites".
    let mut plain = AppConfig {
        site_url: "https://jira.corp.example".into(),
        ..AppConfig::default()
    };
    plain.upsert_site(lifecycle_site(
        "acme",
        "https://acme.atlassian.net",
        DeploymentKind::Cloud,
    ));
    assert_eq!(plain.effective_sites().len(), 1);
}

#[test]
fn sites_remove_uses_canonical_id_for_cache_delete() {
    let mut cfg = two_site_config();
    let removed = cfg
        .remove_effective_site("ACME")
        .expect("found case-insensitively");
    assert_eq!(removed.id, "acme", "the cache is keyed by the canonical id");
    assert!(cfg.default_site.is_none());
    // The legacy mirror no longer names the removed site.
    assert_eq!(cfg.site_url, "https://jira.corp.example");
    assert!(cfg.remove_effective_site("acme").is_none());
}

#[test]
fn removing_last_site_clears_legacy_urls() {
    let mut cfg = AppConfig {
        sites: vec![lifecycle_site(
            "corp",
            "https://jira.corp.example",
            DeploymentKind::DataCenter,
        )],
        site_url: "https://jira.corp.example".into(),
        confluence_url: "https://wiki.corp.example".into(),
        default_site: Some("corp".into()),
        active_site: Some("corp".into()),
        ..AppConfig::default()
    };
    cfg.remove_effective_site("corp").unwrap();
    assert!(cfg.site_url.is_empty() && cfg.confluence_url.is_empty());
    assert!(
        cfg.effective_sites().is_empty(),
        "no implicit 'default' site comes back"
    );
    assert!(cfg.default_site.is_none() && cfg.active_site.is_none());
}

#[test]
fn density_mode_toggle_and_labels() {
    assert_eq!(DensityMode::default(), DensityMode::Cozy);
    assert_eq!(DensityMode::Cozy.label(), "Cozy");
    assert_eq!(DensityMode::Compact.label(), "Compact");
    assert_eq!(DensityMode::Cozy.toggle(), DensityMode::Compact);
    assert_eq!(DensityMode::Compact.toggle(), DensityMode::Cozy);
}

#[test]
fn theme_preset_cycle_and_labels() {
    let mut p = ThemePreset::default();
    assert_eq!(p, ThemePreset::Auto);
    let expected = [
        (ThemePreset::Auto, "Auto"),
        (ThemePreset::Dark, "Midnight Dark"),
        (ThemePreset::Light, "Daylight Light"),
        (ThemePreset::Ansi256, "ANSI 256"),
        (ThemePreset::Ansi16, "ANSI 16"),
        (ThemePreset::NoColor, "No Color"),
    ];
    for (preset, label) in expected {
        assert_eq!(p, preset);
        assert_eq!(p.label(), label);
        p = p.next();
    }
    assert_eq!(p, ThemePreset::Auto);
}

#[test]
fn image_protocol_preference_cycle_parse_and_roundtrip() {
    let mut proto = ImageProtocolPreference::default();
    assert_eq!(proto, ImageProtocolPreference::Auto);
    let expected = [
        (ImageProtocolPreference::Auto, "Auto", "auto"),
        (ImageProtocolPreference::Kitty, "Kitty", "kitty"),
        (ImageProtocolPreference::Iterm2, "iTerm2", "iterm2"),
        (ImageProtocolPreference::Sixel, "Sixel", "sixel"),
        (ImageProtocolPreference::Halfblock, "Halfblock", "halfblock"),
    ];
    for (variant, label, as_s) in expected {
        assert_eq!(proto, variant);
        assert_eq!(proto.label(), label);
        assert_eq!(proto.as_str(), as_s);
        assert_eq!(ImageProtocolPreference::parse_str(as_s), Some(variant));
        proto = proto.next();
    }
    assert_eq!(proto, ImageProtocolPreference::Auto);
    assert_eq!(
        ImageProtocolPreference::parse_str("iterm"),
        Some(ImageProtocolPreference::Iterm2)
    );
    assert_eq!(
        ImageProtocolPreference::parse_str("halfblocks"),
        Some(ImageProtocolPreference::Halfblock)
    );
}

#[test]
fn app_config_toml_roundtrip_and_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");

    let mut cfg = AppConfig {
        site_url: "https://acme.atlassian.net".into(),
        theme: ThemePreset::Light,
        density: DensityMode::Compact,
        image_protocol: ImageProtocolPreference::Sixel,
        inline_images: false,
        notify: false,
        show_nav_rail: false,
        download_dir: Some(PathBuf::from("/tmp/dl")),
        ..Default::default()
    };
    cfg.save_to(&path).unwrap();

    let reloaded = AppConfig::load_from(&path).unwrap();
    assert_eq!(reloaded.theme, ThemePreset::Light);
    assert_eq!(reloaded.density, DensityMode::Compact);
    assert_eq!(reloaded.image_protocol, ImageProtocolPreference::Sixel);
    assert!(!reloaded.inline_images);
    assert!(!reloaded.notify);
    assert!(!reloaded.show_nav_rail);
    assert_eq!(reloaded.download_dir, Some(PathBuf::from("/tmp/dl")));

    // Partial legacy TOML without new fields falls back to defaults cleanly
    let legacy_path = dir.path().join("legacy.toml");
    fs::write(
        &legacy_path,
        "site_url = \"https://example.atlassian.net\"\n",
    )
    .unwrap();
    let legacy = AppConfig::load_from(&legacy_path).unwrap();
    assert_eq!(legacy.theme, ThemePreset::Auto);
    assert_eq!(legacy.density, DensityMode::Cozy);
    assert_eq!(legacy.image_protocol, ImageProtocolPreference::Auto);
    assert!(legacy.inline_images);
    assert!(legacy.notify);
    assert!(legacy.show_nav_rail);

    cfg.image_protocol = ImageProtocolPreference::Iterm2;
    cfg.save_to(&path).unwrap();
    assert_eq!(
        AppConfig::load_from(&path).unwrap().image_protocol,
        ImageProtocolPreference::Iterm2
    );
}

#[test]
fn draft_store_crud_and_persistence() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("drafts.json");

    let mut store = DraftStore::load_from(&path).unwrap();
    assert!(store.is_empty());

    store.set("comment:ATL-1", "Working on the fix.");
    store.set("page:ENG:new", "# Architecture Notes");
    assert_eq!(store.len(), 2);
    assert_eq!(store.get("comment:ATL-1"), Some("Working on the fix."));

    // Blank values remove the draft
    store.set("page:ENG:new", "   ");
    assert_eq!(store.get("page:ENG:new"), None);
    assert_eq!(store.len(), 1);

    store.save_to(&path).unwrap();
    let loaded = DraftStore::load_from(&path).unwrap();
    assert_eq!(loaded, store);
    assert_eq!(loaded.get("comment:ATL-1"), Some("Working on the fix."));

    let mut loaded = loaded;
    assert_eq!(
        loaded.remove("comment:ATL-1"),
        Some("Working on the fix.".to_string())
    );
    assert!(loaded.is_empty());
}

#[test]
fn slugify_site_id_handles_urls_and_names() {
    assert_eq!(slugify_site_id("https://acme.atlassian.net"), "acme");
    assert_eq!(slugify_site_id("https://My-Team.atlassian.net/"), "my-team");
    assert_eq!(
        slugify_site_id("https://jira.company.com:8443/"),
        "jira-company-com-8443"
    );
    assert_eq!(slugify_site_id("Acme Corp (Prod)"), "acme-corp-prod");
    assert_eq!(
        slugify_site_id("side-project.atlassian.net"),
        "side-project"
    );
    assert_eq!(slugify_site_id("   "), "site");
}

#[test]
fn app_config_legacy_migration_and_multisite_helpers() {
    // Legacy single-site config transparently synthesizes "default" site
    let legacy = AppConfig {
        site_url: "https://legacy.atlassian.net/".into(),
        deployment: DeploymentKind::Cloud,
        profile: "work".into(),
        ..Default::default()
    };
    let eff = legacy.effective_sites();
    assert_eq!(eff.len(), 1);
    assert_eq!(eff[0].id, "default");
    assert_eq!(eff[0].site_url, "https://legacy.atlassian.net");
    assert_eq!(
        eff[0].effective_confluence_root(),
        "https://legacy.atlassian.net/wiki"
    );
    assert_eq!(eff[0].account_id, "work");
    assert!(eff[0].enabled);
    assert_eq!(
        legacy
            .find_effective_site("https://legacy.atlassian.net")
            .map(|s| s.id),
        Some("default".into())
    );

    // Multi-site CRUD, find_site, enabled_sites, and TOML roundtrip
    let mut cfg = AppConfig::default();
    assert!(cfg.effective_sites().is_empty());

    cfg.upsert_site(SiteProfile {
        id: "acme".into(),
        name: "Acme Cloud".into(),
        site_url: "https://acme.atlassian.net/".into(),
        confluence_url: String::new(),
        deployment: DeploymentKind::Cloud,
        cloud_id: Some("cloud-aaa".into()),
        account_id: "oauth-main".into(),
        enabled: true,
        scopes: vec!["read:jira-work".into()],
        confluence_account_id: None,
    });
    cfg.upsert_site(SiteProfile {
        id: "corp-dc".into(),
        name: "Corp On-Prem".into(),
        site_url: "https://jira.corp.local/".into(),
        confluence_url: "https://wiki.corp.local/".into(),
        deployment: DeploymentKind::DataCenter,
        cloud_id: None,
        account_id: "dc-pat".into(),
        enabled: false,
        scopes: Vec::new(),
        confluence_account_id: None,
    });
    cfg.active_site = Some("acme".into());
    cfg.default_site = Some("acme".into());

    // Match by id, name, full URL, scheme-less URL, and cloud_id
    assert_eq!(cfg.find_site("ACME").map(|s| s.id.as_str()), Some("acme"));
    assert_eq!(
        cfg.find_site("Corp On-Prem").map(|s| s.id.as_str()),
        Some("corp-dc")
    );
    assert_eq!(
        cfg.find_site("https://acme.atlassian.net/")
            .map(|s| s.id.as_str()),
        Some("acme")
    );
    assert_eq!(
        cfg.find_site("jira.corp.local").map(|s| s.id.as_str()),
        Some("corp-dc")
    );
    assert_eq!(
        cfg.find_site("cloud-aaa").map(|s| s.id.as_str()),
        Some("acme")
    );
    assert!(cfg.find_site("missing").is_none());

    assert_eq!(cfg.enabled_sites().len(), 1);
    assert_eq!(cfg.enabled_sites()[0].id, "acme");

    // Upsert by matching cloud_id updates in place without duplicating
    cfg.upsert_site(SiteProfile {
        id: "acme-renamed".into(),
        name: "Acme Updated".into(),
        site_url: "https://acme.atlassian.net".into(),
        confluence_url: String::new(),
        deployment: DeploymentKind::Cloud,
        cloud_id: Some("cloud-aaa".into()),
        account_id: "oauth-main".into(),
        enabled: true,
        scopes: vec!["read:jira-work".into(), "write:jira-work".into()],
        confluence_account_id: None,
    });
    assert_eq!(cfg.sites.len(), 2);
    assert_eq!(cfg.find_site("acme-renamed").unwrap().name, "Acme Updated");

    // TOML persistence roundtrip
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("multisite.toml");
    cfg.save_to(&path).unwrap();
    let reloaded = AppConfig::load_from(&path).unwrap();
    assert_eq!(reloaded.sites.len(), 2);
    assert_eq!(reloaded.sites[0].cloud_id.as_deref(), Some("cloud-aaa"));
    assert_eq!(reloaded.sites[1].confluence_url, "https://wiki.corp.local");

    // Removing active/default site clears references
    cfg.active_site = Some("acme-renamed".into());
    cfg.default_site = Some("acme-renamed".into());
    assert!(cfg.remove_site("acme-renamed"));
    assert!(!cfg.remove_site("acme-renamed"));
    assert_eq!(cfg.active_site, None);
    assert_eq!(cfg.default_site, None);
    assert_eq!(cfg.sites.len(), 1);
}

#[test]
fn effective_oauth_client_config_prefers_env_over_file() {
    let _lock = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());

    let prev_id = std::env::var("ATLASSIAN_OAUTH_CLIENT_ID").ok();
    let prev_secret = std::env::var("ATLASSIAN_OAUTH_CLIENT_SECRET").ok();
    std::env::remove_var("ATLASSIAN_OAUTH_CLIENT_ID");
    std::env::remove_var("ATLASSIAN_OAUTH_CLIENT_SECRET");

    let cfg = AppConfig {
        oauth_client_id: Some("file-cid".into()),
        oauth_client_secret: Some("file-csec".into()),
        ..Default::default()
    };
    assert_eq!(cfg.effective_oauth_client_id().as_deref(), Some("file-cid"));
    assert_eq!(
        cfg.effective_oauth_client_secret().as_deref(),
        Some("file-csec")
    );

    std::env::set_var("ATLASSIAN_OAUTH_CLIENT_ID", "env-cid");
    std::env::set_var("ATLASSIAN_OAUTH_CLIENT_SECRET", "env-csec");
    assert_eq!(cfg.effective_oauth_client_id().as_deref(), Some("env-cid"));
    assert_eq!(
        cfg.effective_oauth_client_secret().as_deref(),
        Some("env-csec")
    );

    match prev_id {
        Some(v) => std::env::set_var("ATLASSIAN_OAUTH_CLIENT_ID", v),
        None => std::env::remove_var("ATLASSIAN_OAUTH_CLIENT_ID"),
    }
    match prev_secret {
        Some(v) => std::env::set_var("ATLASSIAN_OAUTH_CLIENT_SECRET", v),
        None => std::env::remove_var("ATLASSIAN_OAUTH_CLIENT_SECRET"),
    }
}

#[test]
fn site_profile_without_confluence_account_roundtrips_unchanged() {
    // A 0.8.0-style config: no confluence_account_id anywhere.
    let legacy = r#"
site_url = "https://jira.corp.example"
confluence_url = "https://wiki.corp.example"
deployment = "datacenter"
sync_interval_secs = 45
github_repo = "BiteFoundry/atlassian"
profile = "default"

[[sites]]
id = "corp"
name = "Corp DC"
site_url = "https://jira.corp.example"
confluence_url = "https://wiki.corp.example"
deployment = "datacenter"
account_id = "corp"
enabled = true
scopes = []
"#;
    let cfg: AppConfig = toml::from_str(legacy).expect("0.8.0 config loads unchanged");
    assert_eq!(cfg.sites.len(), 1);
    assert_eq!(cfg.sites[0].confluence_account_id, None);

    let serialized = toml::to_string_pretty(&cfg).unwrap();
    assert!(
        !serialized.contains("confluence_account_id"),
        "an unset Confluence account must not be written: {serialized}"
    );
    let reparsed: AppConfig = toml::from_str(&serialized).unwrap();
    assert_eq!(reparsed.sites, cfg.sites);

    // When set, it is written and read back.
    let mut split = cfg.clone();
    split.sites[0].confluence_account_id = Some("corp-confluence".into());
    let serialized = toml::to_string_pretty(&split).unwrap();
    assert!(serialized.contains("confluence_account_id = \"corp-confluence\""));
    let reparsed: AppConfig = toml::from_str(&serialized).unwrap();
    assert_eq!(
        reparsed.sites[0].confluence_account_id.as_deref(),
        Some("corp-confluence")
    );
}

#[test]
fn canonicalize_existing_ancestor_resolves_tail_and_normalizes_ancestors() {
    let dir = tempfile::tempdir().unwrap();
    let real_sub = dir.path().join("real");
    fs::create_dir(&real_sub).unwrap();

    let existing = canonicalize_existing_ancestor(&real_sub);
    assert_eq!(existing, fs::canonicalize(&real_sub).unwrap());

    let missing_tail = real_sub.join("deep").join("nonexistent").join("profile");
    let resolved = canonicalize_existing_ancestor(&missing_tail);
    assert_eq!(
        resolved,
        fs::canonicalize(&real_sub)
            .unwrap()
            .join("deep")
            .join("nonexistent")
            .join("profile")
    );

    let via_dotdot = real_sub
        .join("..")
        .join("real")
        .join("deep")
        .join("nonexistent");
    assert_eq!(
        canonicalize_existing_ancestor(&via_dotdot),
        fs::canonicalize(&real_sub)
            .unwrap()
            .join("deep")
            .join("nonexistent")
    );

    let link = dir.path().join("link_to_real");
    let linked = {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&real_sub, &link).unwrap();
            true
        }
        #[cfg(windows)]
        {
            match std::os::windows::fs::symlink_dir(&real_sub, &link) {
                Ok(()) => true,
                Err(e) if e.raw_os_error() == Some(1314) => false,
                Err(e) => panic!("unexpected symlink_dir error: {e}"),
            }
        }
    };
    if linked {
        let via_link = link.join("future").join("leaf");
        let via_real = real_sub.join("future").join("leaf");
        assert_eq!(
            canonicalize_existing_ancestor(&via_link),
            canonicalize_existing_ancestor(&via_real)
        );
    }
}

#[test]
fn env_dir_overrides_expand_tilde() {
    let _lock = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());

    let prev_cfg = std::env::var("ATLASSIAN_CONFIG_DIR").ok();
    let prev_data = std::env::var("ATLASSIAN_DATA_DIR").ok();

    if let Some(home) = dirs::home_dir() {
        std::env::set_var("ATLASSIAN_CONFIG_DIR", "~/.atlassian-custom-cfg");
        std::env::remove_var("ATLASSIAN_DATA_DIR");
        assert_eq!(config_dir(), home.join(".atlassian-custom-cfg"));
        assert_eq!(
            data_dir("work"),
            home.join(".atlassian-custom-cfg").join("work")
        );

        std::env::set_var("ATLASSIAN_DATA_DIR", "~/custom-atlassian-data");
        assert_eq!(
            data_dir("work"),
            home.join("custom-atlassian-data").join("work")
        );
    }

    match prev_cfg {
        Some(v) => std::env::set_var("ATLASSIAN_CONFIG_DIR", v),
        None => std::env::remove_var("ATLASSIAN_CONFIG_DIR"),
    }
    match prev_data {
        Some(v) => std::env::set_var("ATLASSIAN_DATA_DIR", v),
        None => std::env::remove_var("ATLASSIAN_DATA_DIR"),
    }
}

#[test]
fn write_atomic_symlink_policy_for_config_and_secrets() {
    use bitefoundry_auth::write_atomic_0600;
    use bitefoundry_runtime::write_atomic_config;

    let dir = tempfile::tempdir().unwrap();
    let dotfiles = dir.path().join("dotfiles");
    let cfg_home = dir.path().join("config");
    fs::create_dir_all(&dotfiles).unwrap();
    fs::create_dir_all(&cfg_home).unwrap();

    let real_cfg = dotfiles.join("config.toml");
    fs::write(&real_cfg, b"old = true\n").unwrap();
    let linked_cfg = cfg_home.join("config.toml");

    let real_creds = dotfiles.join("credentials.json");
    fs::write(&real_creds, b"{}\n").unwrap();
    let linked_creds = cfg_home.join("credentials.json");

    let dangling_cfg = cfg_home.join("dangling.toml");
    let missing_target = dotfiles.join("missing.toml");

    let symlinks_supported = {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&real_cfg, &linked_cfg).unwrap();
            std::os::unix::fs::symlink(&real_creds, &linked_creds).unwrap();
            std::os::unix::fs::symlink(&missing_target, &dangling_cfg).unwrap();
            true
        }
        #[cfg(windows)]
        {
            match std::os::windows::fs::symlink_file(&real_cfg, &linked_cfg) {
                Ok(()) => {
                    std::os::windows::fs::symlink_file(&real_creds, &linked_creds).unwrap();
                    std::os::windows::fs::symlink_file(&missing_target, &dangling_cfg).unwrap();
                    true
                }
                Err(e) if e.raw_os_error() == Some(1314) => false,
                Err(e) => panic!("unexpected symlink_file error: {e}"),
            }
        }
    };

    if !symlinks_supported {
        return;
    }

    // Non-secret config through valid symlink updates real target and preserves the symlink.
    write_atomic_config(&linked_cfg, b"updated = true\n").unwrap();
    assert!(fs::symlink_metadata(&linked_cfg)
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(fs::read_to_string(&real_cfg).unwrap(), "updated = true\n");

    // Dangling symlink is rejected cleanly for non-secret atomic writes.
    let dangling_err = write_atomic_config(&dangling_cfg, b"nope = true\n").unwrap_err();
    assert!(
        format!("{dangling_err:#}").contains("broken symlink"),
        "unexpected error: {dangling_err:#}"
    );

    // Secret files (0600) refuse writing through any symlink.
    let secret_err = write_atomic_0600(&linked_creds, b"{\"secret\":1}").unwrap_err();
    assert!(
        format!("{secret_err:#}").contains("Refusing to write sensitive file through symlink"),
        "unexpected error: {secret_err:#}"
    );
    assert_eq!(fs::read_to_string(&real_creds).unwrap(), "{}\n");

    // Credential persistence and DraftStore also refuse symlinks without touching the target.
    let auth = crate::auth::AuthManager::new("default").with_fallback_path(&linked_creds);
    let cred_err = auth
        .save_credentials(&crate::auth::StoredCredentials::BearerPat {
            token: "pat-secret".into(),
            site_url: "https://jira.example.com".into(),
            deployment: DeploymentKind::DataCenter,
        })
        .unwrap_err();
    assert!(
        format!("{cred_err:#}").contains("Refusing to write sensitive file through symlink"),
        "unexpected error: {cred_err:#}"
    );
    assert_eq!(fs::read_to_string(&real_creds).unwrap(), "{}\n");

    let mut drafts = DraftStore::default();
    drafts.set("comment:ATL-1", "draft body");
    let draft_err = drafts.save_to(&linked_creds).unwrap_err();
    assert!(
        format!("{draft_err:#}").contains("Refusing to write sensitive file through symlink"),
        "unexpected error: {draft_err:#}"
    );
    assert_eq!(fs::read_to_string(&real_creds).unwrap(), "{}\n");
}

#[test]
fn theme_name_preserves_legacy_config_compatibility_and_roundtrips() {
    // Legacy config without `theme_name` parses identically and omits `theme_name` on save.
    let legacy: AppConfig = toml::from_str("theme = \"light\"\n").unwrap();
    assert_eq!(legacy.theme, ThemePreset::Light);
    assert_eq!(legacy.theme_name, None);
    assert_eq!(legacy.theme_display_label(), "Daylight Light");
    assert_eq!(legacy.active_theme_id(), "daylight-light");
    let serialized = toml::to_string_pretty(&legacy).unwrap();
    assert!(!serialized.contains("theme_name"));

    // Explicit `theme_name` round-trips and drives display label & active theme ID.
    let named: AppConfig =
        toml::from_str("theme = \"dark\"\ntheme_name = \"catppuccin-mocha\"\n").unwrap();
    assert_eq!(named.theme, ThemePreset::Dark);
    assert_eq!(named.theme_name.as_deref(), Some("catppuccin-mocha"));
    assert_eq!(named.theme_display_label(), "Catppuccin Mocha");
    assert_eq!(named.active_theme_id(), "catppuccin-mocha");
}
