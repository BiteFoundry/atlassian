use anyhow::Result;

use super::{normalize_base_url, normalize_url_for_match, slugify_site_id, AppConfig, SiteProfile};

impl AppConfig {
    /// Returns all configured sites, transparently synthesizing a `"default"` site from
    /// legacy `site_url` / `confluence_url` / `deployment` when `sites` is empty and
    /// `site_url` is non-empty.
    pub fn effective_sites(&self) -> Vec<SiteProfile> {
        if !self.sites.is_empty() {
            return self
                .sites
                .iter()
                .cloned()
                .map(|mut s| {
                    s.site_url = normalize_base_url(&s.site_url);
                    s.confluence_url = normalize_base_url(&s.confluence_url);
                    if s.id.trim().is_empty() {
                        s.id = slugify_site_id(if !s.site_url.is_empty() {
                            &s.site_url
                        } else {
                            &s.name
                        });
                    }
                    if s.account_id.trim().is_empty() {
                        s.account_id = if self.profile.trim().is_empty() {
                            "default".to_string()
                        } else {
                            self.profile.trim().to_string()
                        };
                    }
                    s
                })
                .collect();
        }

        let legacy_url = normalize_base_url(&self.site_url);
        if legacy_url.is_empty() {
            return Vec::new();
        }

        let account_id = if self.profile.trim().is_empty() {
            "default".to_string()
        } else {
            self.profile.trim().to_string()
        };
        let derived_name = slugify_site_id(&legacy_url);
        vec![SiteProfile {
            id: "default".to_string(),
            name: if derived_name.is_empty() {
                "default".to_string()
            } else {
                derived_name
            },
            site_url: legacy_url,
            confluence_url: normalize_base_url(&self.confluence_url),
            deployment: self.deployment,
            cloud_id: None,
            account_id,
            enabled: true,
            scopes: Vec::new(),
            confluence_account_id: None,
        }]
    }

    /// Inserts or updates a `SiteProfile` (matching by `id`, then `cloud_id`, then normalized `site_url`).
    pub fn upsert_site(&mut self, mut site: SiteProfile) {
        site.site_url = normalize_base_url(&site.site_url);
        site.confluence_url = normalize_base_url(&site.confluence_url);
        if site.id.trim().is_empty() {
            site.id = slugify_site_id(if !site.site_url.is_empty() {
                &site.site_url
            } else {
                &site.name
            });
        } else {
            site.id = site.id.trim().to_string();
        }
        if site.name.trim().is_empty() {
            site.name = site.id.clone();
        }
        if site.account_id.trim().is_empty() {
            site.account_id = if self.profile.trim().is_empty() {
                "default".to_string()
            } else {
                self.profile.trim().to_string()
            };
        }

        let incoming_cloud_id = site
            .cloud_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        if let Some(existing) = self
            .sites
            .iter_mut()
            .find(|s| s.id.eq_ignore_ascii_case(&site.id))
        {
            *existing = site;
            return;
        }
        if let Some(ref cid) = incoming_cloud_id {
            if let Some(existing) = self.sites.iter_mut().find(|s| {
                s.cloud_id
                    .as_deref()
                    .map(str::trim)
                    .is_some_and(|ecid| ecid == cid)
            }) {
                *existing = site;
                return;
            }
        }
        if !site.site_url.is_empty() {
            if let Some(existing) = self
                .sites
                .iter_mut()
                .find(|s| normalize_base_url(&s.site_url).eq_ignore_ascii_case(&site.site_url))
            {
                *existing = site;
                return;
            }
        }

        self.sites.push(site);
    }

    /// Copies a legacy single-site configuration (top-level site_url) into "sites" before a
    /// first [Self::upsert_site], so adding a site never drops the one configured the old way.
    pub fn materialize_legacy_site(&mut self) {
        if self.sites.is_empty() && !self.site_url.trim().is_empty() {
            self.sites = self.effective_sites();
        }
    }

    /// Makes the site matching "query" the default site and mirrors it into the legacy
    /// site_url / confluence_url / deployment fields. A persisted TUI selection
    /// (active_site) naming another site would shadow the new default, so it is cleared;
    /// the cleared id is returned.
    pub fn set_default_site(&mut self, query: &str) -> Result<Option<String>> {
        self.materialize_legacy_site();
        let found = self
            .find_effective_site(query)
            .ok_or_else(|| anyhow::anyhow!("Site '{}' not found.", query.trim()))?;
        self.default_site = Some(found.id.clone());
        self.site_url = found.site_url.clone();
        self.confluence_url = found.confluence_url.clone();
        self.deployment = found.deployment;
        let shadows = self
            .active_site
            .as_deref()
            .map(|active| {
                self.find_effective_site(active)
                    .is_none_or(|site| !site.id.eq_ignore_ascii_case(&found.id))
            })
            .unwrap_or(false);
        Ok(if shadows {
            self.active_site.take()
        } else {
            None
        })
    }

    /// The site scope of one request (MCP tool call, HTTP request). A per-call "site" wins:
    /// "all" means every site (Ok(None)), a configured site its canonical id, anything else is
    /// an error naming the configured sites. Without a per-call site the launch-time --site
    /// (active_site) applies, else every site. "current_site_id" (the serving client's site)
    /// and the legacy "default" id are always accepted.
    pub fn resolve_site_scope(
        &self,
        raw_site: Option<&str>,
        current_site_id: &str,
    ) -> std::result::Result<Option<String>, String> {
        match raw_site.map(str::trim).filter(|s| !s.is_empty()) {
            Some(site) if site.eq_ignore_ascii_case("all") => Ok(None),
            Some(site) => self
                .canonical_site_id(site, current_site_id)
                .map(Some)
                .ok_or_else(|| self.unknown_site_message(site)),
            None => Ok(self.active_site.as_deref().map(|active| {
                self.canonical_site_id(active, current_site_id)
                    .unwrap_or_else(|| active.trim().to_string())
            })),
        }
    }

    fn canonical_site_id(&self, query: &str, current_site_id: &str) -> Option<String> {
        let q = query.trim();
        if let Some(found) = self.find_effective_site(q) {
            return Some(found.id);
        }
        if q.eq_ignore_ascii_case(current_site_id) {
            return Some(current_site_id.to_string());
        }
        q.eq_ignore_ascii_case("default")
            .then(|| "default".to_string())
    }

    /// "unknown site 'x'; configured sites: a, b" (the error of a mistyped per-call site).
    pub fn unknown_site_message(&self, raw_site: &str) -> String {
        let ids: Vec<String> = self.effective_sites().into_iter().map(|s| s.id).collect();
        if ids.is_empty() {
            format!(
                "unknown site '{}'; no sites are configured",
                raw_site.trim()
            )
        } else {
            format!(
                "unknown site '{}'; configured sites: {}",
                raw_site.trim(),
                ids.join(", ")
            )
        }
    }

    /// A write goes to exactly one site, so "site=all" is refused with the configured sites.
    pub fn reject_all_sites_for_write(
        &self,
        raw_site: Option<&str>,
    ) -> std::result::Result<(), String> {
        if raw_site
            .map(str::trim)
            .is_some_and(|s| s.eq_ignore_ascii_case("all"))
        {
            let ids: Vec<String> = self.effective_sites().into_iter().map(|s| s.id).collect();
            return Err(format!(
                "site 'all' cannot be used for a write; name one site ({})",
                if ids.is_empty() {
                    "none configured".to_string()
                } else {
                    ids.join(", ")
                }
            ));
        }
        Ok(())
    }

    /// Removes the site matching "query" (id, name or URL) and returns it with its canonical
    /// id, for deleting its cache. Removing the last site also clears the legacy URL fields,
    /// which would otherwise bring it back as the implicit "default" site.
    pub fn remove_effective_site(&mut self, query: &str) -> Option<SiteProfile> {
        self.materialize_legacy_site();
        let found = self.find_effective_site(query)?;
        if !self.remove_site(&found.id) {
            return None;
        }
        if self.sites.is_empty() {
            self.site_url.clear();
            self.confluence_url.clear();
        } else if let Some(next) = self.default_site_profile() {
            // Keep the legacy mirror pointing at a site that still exists.
            if normalize_base_url(&self.site_url) == found.site_url {
                self.site_url = next.site_url.clone();
                self.confluence_url = next.confluence_url.clone();
                self.deployment = next.deployment;
            }
        }
        Some(found)
    }

    /// Removes a site profile by ID (case-insensitive). Returns `true` if removed.
    pub fn remove_site(&mut self, id: &str) -> bool {
        let target = id.trim();
        if target.is_empty() {
            return false;
        }
        let before = self.sites.len();
        self.sites.retain(|s| !s.id.eq_ignore_ascii_case(target));
        let removed = self.sites.len() < before;
        if removed {
            if self
                .active_site
                .as_deref()
                .is_some_and(|a| a.eq_ignore_ascii_case(target))
            {
                self.active_site = None;
            }
            if self
                .default_site
                .as_deref()
                .is_some_and(|d| d.eq_ignore_ascii_case(target))
            {
                self.default_site = None;
            }
        }
        removed
    }

    /// Finds a configured site by `id`, `name`, or normalized URL (case-insensitive).
    pub fn find_site(&self, query: &str) -> Option<&SiteProfile> {
        let q = query.trim();
        if q.is_empty() {
            return None;
        }
        if let Some(s) = self.sites.iter().find(|s| s.id.eq_ignore_ascii_case(q)) {
            return Some(s);
        }
        if let Some(s) = self
            .sites
            .iter()
            .find(|s| s.name.trim().eq_ignore_ascii_case(q))
        {
            return Some(s);
        }
        let norm_q = normalize_url_for_match(q);
        if let Some(s) = self.sites.iter().find(|s| {
            let norm_site = normalize_url_for_match(&s.site_url);
            !norm_site.is_empty() && norm_site == norm_q
        }) {
            return Some(s);
        }
        self.sites.iter().find(|s| {
            s.cloud_id
                .as_deref()
                .map(str::trim)
                .is_some_and(|cid| cid.eq_ignore_ascii_case(q))
        })
    }

    /// Same matching rules as [`Self::find_site`], but also considers the synthesized legacy `"default"` site.
    pub fn find_effective_site(&self, query: &str) -> Option<SiteProfile> {
        let q = query.trim();
        if q.is_empty() {
            return None;
        }
        let sites = self.effective_sites();
        if let Some(s) = sites.iter().find(|s| s.id.eq_ignore_ascii_case(q)) {
            return Some(s.clone());
        }
        if let Some(s) = sites.iter().find(|s| s.name.trim().eq_ignore_ascii_case(q)) {
            return Some(s.clone());
        }
        let norm_q = normalize_url_for_match(q);
        if let Some(s) = sites.iter().find(|s| {
            let norm_site = normalize_url_for_match(&s.site_url);
            !norm_site.is_empty() && norm_site == norm_q
        }) {
            return Some(s.clone());
        }
        sites.into_iter().find(|s| {
            s.cloud_id
                .as_deref()
                .map(str::trim)
                .is_some_and(|cid| cid.eq_ignore_ascii_case(q))
        })
    }

    /// Returns all enabled sites from [`Self::effective_sites`].
    pub fn enabled_sites(&self) -> Vec<SiteProfile> {
        self.effective_sites()
            .into_iter()
            .filter(|s| s.enabled)
            .collect()
    }

    /// Resolves the default site profile (`default_site` -> `active_site` -> first enabled site).
    pub fn default_site_profile(&self) -> Option<SiteProfile> {
        if let Some(ref def_id) = self.default_site {
            if let Some(site) = self.find_effective_site(def_id) {
                return Some(site);
            }
        }
        if let Some(ref active_id) = self.active_site {
            if let Some(site) = self.find_effective_site(active_id) {
                return Some(site);
            }
        }
        self.enabled_sites().into_iter().next()
    }

    /// Resolves the effective target site profile in priority order:
    /// explicit `active_site` (`--site`), configured `default_site`, then first enabled/legacy site.
    pub fn resolved_site_profile(&self) -> Option<SiteProfile> {
        if let Some(ref active_id) = self.active_site {
            if let Some(site) = self.find_effective_site(active_id) {
                return Some(site);
            }
        }
        self.default_site_profile()
    }
}
