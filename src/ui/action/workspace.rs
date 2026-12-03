//! Workspace-level domain actions: sync, updates, settings toggles, Jira/Confluence mutations,
//! form openers, browser launch, remote search, and directory pinning.

use crate::{
    config::{self, ImageProtocolPreference as ConfigImageProtocol},
    ui::{
        app::{AppState, UiState, WorkspaceTab},
        filter::is_personal_space,
        keymap::Action,
        overlays::{
            self,
            comment::{CommentOverlay, CommentTarget},
            confirm::ConfirmDialog,
            issue_form::IssueFormOverlay,
            page_form::PageFormOverlay,
            path_input::PathInputOverlay,
            settings::SettingsCommand,
            Overlay,
        },
    },
};

pub(super) fn try_dispatch(
    action: Action,
    app: &mut AppState,
    ui: &mut UiState,
) -> Result<bool, Action> {
    match action {
        Action::DiscoverCloudSites => {
            app.request_discover_cloud_sites(ui);
        }
        Action::SyncAll => {
            app.request_multi_site_sync(ui);
            app.refresh_active_context(ui);
        }
        Action::CheckUpdate => {
            app.request_check_update(ui);
            ui.info("Checking GitHub releases for updates…");
        }
        Action::ToggleNotify => {
            apply_settings_command(SettingsCommand::ToggleNotifications, app, ui);
        }
        Action::ToggleDensity => {
            apply_settings_command(SettingsCommand::ToggleViewDensity, app, ui);
        }
        Action::CycleTheme => {
            apply_settings_command(SettingsCommand::CycleColorTheme, app, ui);
        }
        Action::CycleImageProtocol => {
            apply_settings_command(SettingsCommand::CycleImageProtocol, app, ui);
        }
        Action::ToggleInlineImages => {
            apply_settings_command(SettingsCommand::ToggleInlineImages, app, ui);
        }
        Action::ToggleNavRail => {
            apply_settings_command(SettingsCommand::ToggleLeftSidebar, app, ui);
        }
        Action::ToggleHrefDisplay => {
            ui.show_hrefs = !ui.show_hrefs;
            ui.info(if ui.show_hrefs {
                "Showing inline link URLs (href: On)"
            } else {
                "Hiding inline link URLs (href: Off)"
            });
        }
        Action::OpenTransition => open_transition(app, ui),
        Action::AssignToMe => {
            if let Some((site, key)) = app.selected_issue_ref(ui) {
                app.request_assign_to_me_for_site(ui, Some(&site), &key);
            } else {
                ui.info("No Jira issue selected");
            }
        }
        Action::OpenAssignee => {
            if let Some((site, key)) = app.selected_issue_ref(ui) {
                // Only borrow the opened issue's project when it *is* the selected row.
                let proj = app
                    .active_issue
                    .as_ref()
                    .filter(|d| d.summary.key == key)
                    .map(|d| d.summary.project_key.as_str())
                    .unwrap_or("");
                app.request_open_assignee_picker(ui, Some(&site), &key, proj);
            } else {
                ui.info("No Jira issue selected");
            }
        }
        Action::OpenComment => open_comment(app, ui),
        Action::NewItem => open_new_item(app, ui),
        Action::EditItem => open_edit_item(app, ui),
        Action::UploadAttachment => open_upload_attachment(app, ui),
        Action::DownloadAttachment => download_first_attachment(app, ui),
        Action::OpenInBrowser => open_in_browser(app, ui),
        Action::YankUrl => yank_active_url(app, ui),
        Action::YankId => yank_active_id(app, ui),
        Action::YankBody => yank_active_body(app, ui),
        Action::RequestDeleteItem => request_delete_item(app, ui),
        Action::DeleteIssue { site_id, key } => {
            app.request_delete_issue(ui, site_id.as_deref(), &key);
        }
        Action::DeletePage { site_id, page_id } => {
            app.request_delete_page(ui, site_id.as_deref(), &page_id);
        }
        Action::RemoteSearch => {
            ui.active_tab = WorkspaceTab::Search;
            let q = ui.search_ui.query.text.clone();
            app.request_remote_search(ui, &q);
        }
        Action::TogglePin => toggle_pin(app, ui),
        other => return Err(other),
    }
    Ok(false)
}

pub(super) fn sync_open_settings_overlay(app: &AppState, ui: &mut UiState) {
    let caps = ui.graphics_caps;
    for overlay in &mut ui.overlays {
        if let Overlay::Settings(ov) = overlay {
            ov.sync_from_caps(app, caps);
        }
    }
}

pub fn apply_settings_command(cmd: SettingsCommand, app: &mut AppState, ui: &mut UiState) {
    let mut mutated = false;
    match cmd {
        SettingsCommand::ToggleNotifications => {
            app.config.notify = !app.config.notify;
            app.sync_ui_from_config(ui);
            mutated = true;
            ui.info(format!(
                "Desktop notifications: {}",
                if app.config.notify { "On" } else { "Off" }
            ));
        }
        SettingsCommand::ToggleLeftSidebar => {
            app.config.show_nav_rail = !app.config.show_nav_rail;
            app.sync_ui_from_config(ui);
            mutated = true;
            ui.info(format!(
                "Left sidebar: {}",
                if ui.show_nav_rail { "Shown" } else { "Hidden" }
            ));
        }
        SettingsCommand::ToggleInlineImages => {
            app.config.inline_images = !app.config.inline_images;
            app.sync_ui_from_config(ui);
            mutated = true;
            ui.info(format!(
                "Inline image previews: {}",
                if ui.inline_images { "On" } else { "Off" }
            ));
        }
        SettingsCommand::CycleImageProtocol => {
            app.config.image_protocol = app.config.image_protocol.next();
            ui.graphics_caps.protocol =
                crate::img_preview::detect_graphics_caps(app.config.image_protocol).protocol;
            for overlay in &mut ui.overlays {
                if let Overlay::ImagePreview(ov) = overlay {
                    ov.protocol_overridden = false;
                    ov.apply_graphics_caps(ui.graphics_caps);
                }
            }
            app.request_load_preview_image(ui);
            mutated = true;
            let detail = match app.config.image_protocol {
                ConfigImageProtocol::Auto => {
                    format!("Auto ({})", ui.graphics_caps.protocol.label())
                }
                explicit => explicit.label().to_string(),
            };
            ui.info(format!("Image protocol: {detail}"));
        }
        SettingsCommand::ToggleViewDensity => {
            app.config.density = app.config.density.toggle();
            app.sync_ui_from_config(ui);
            mutated = true;
            ui.info(format!("View density: {}", app.config.density.label()));
        }
        SettingsCommand::CycleColorTheme => {
            app.config.theme_name = None;
            app.cli_theme_override = None;
            app.config.theme = app.config.theme.next();
            app.sync_ui_from_config(ui);
            app.image_cache.clear();
            mutated = true;
            ui.info(format!("Color theme: {}", app.config.theme.label()));
            if matches!(ui.overlays.last(), Some(Overlay::ImagePreview(_))) {
                app.request_load_preview_image(ui);
            }
        }
        SettingsCommand::ShowDownloadFolder => {
            ui.info(format!(
                "Download folder: {}",
                app.config.resolved_download_dir().display()
            ));
        }
        SettingsCommand::OpenKeyboardShortcuts => {
            ui.push_overlay(Overlay::Help);
        }
        SettingsCommand::ShowSiteUrl => {
            ui.info(format!("Site URL: {}", app.site_display()));
        }
        SettingsCommand::ShowDeploymentKind => {
            ui.info(format!("Deployment: {}", app.config.deployment.as_str()));
        }
        SettingsCommand::ShowConfigFilePath => {
            ui.info(format!(
                "Config file: {}",
                config::config_file_path().display()
            ));
        }
    }

    if mutated {
        if let Err(err) = app.save_config() {
            ui.error(format!("Failed to save config.toml: {err}"));
        }
        sync_open_settings_overlay(app, ui);
    }
}

fn open_transition(app: &AppState, ui: &mut UiState) {
    if let Some((site, key)) = app.selected_issue_ref(ui) {
        app.request_open_transitions(ui, Some(&site), &key);
    } else {
        ui.info("Select a Jira issue to transition first");
    }
}

fn open_comment(app: &mut AppState, ui: &mut UiState) {
    if ui.active_tab == WorkspaceTab::Confluence {
        if let Some(page) = &app.active_page {
            let target = CommentTarget::Page {
                page_id: page.summary.id.clone(),
                title: page.summary.title.clone(),
            };
            let site = app.active_page_site_id.clone();
            let key = app.scoped_draft_key(site.as_deref(), target.draft_key());
            let overlay = if let Some(saved) = app.drafts.get(&key) {
                ui.info("Restored saved comment draft");
                CommentOverlay::with_draft(target, saved)
            } else {
                CommentOverlay::new(target)
            }
            .with_site(site);
            ui.push_overlay(Overlay::Comment(overlay));
            app.request_comments_refresh(ui);
            return;
        }
    }
    if let Some((site, key)) = app.selected_issue_ref(ui) {
        let target = CommentTarget::Issue(key);
        let draft_key = app.scoped_draft_key(Some(&site), target.draft_key());
        let overlay = if let Some(saved) = app.drafts.get(&draft_key) {
            ui.info("Restored saved comment draft");
            CommentOverlay::with_draft(target, saved)
        } else {
            CommentOverlay::new(target)
        }
        .with_site(Some(site));
        ui.push_overlay(Overlay::Comment(overlay));
        app.request_comments_refresh(ui);
    } else {
        ui.info("Select an issue or page to comment on first");
    }
}

fn open_new_item(app: &AppState, ui: &mut UiState) {
    if ui.active_tab == WorkspaceTab::Confluence {
        let space_key = app
            .active_space(ui)
            .map(|s| s.key.clone())
            .or_else(|| app.config.default_space_key.clone())
            .unwrap_or_default();
        if space_key.is_empty() {
            ui.info("Select a Confluence space first");
            return;
        }
        // The opened page is only a valid parent when it lives in the selected
        // space on the selected space's site; otherwise create at the space root.
        let space_site = app.tree_site(ui);
        let parent_id = app
            .active_page
            .as_ref()
            .filter(|p| p.summary.space_key.eq_ignore_ascii_case(&space_key))
            .filter(|_| {
                app.active_page_site_id
                    .as_deref()
                    .is_none_or(|s| s.eq_ignore_ascii_case(&space_site))
            })
            .map(|p| p.summary.id.clone());
        let mut form = PageFormOverlay::new_page(space_key, parent_id);
        // Personal space warning (ENT-PERSONAL): the selected space's name and type,
        // and whether it is the signed-in user's own space on that site.
        let selected = app
            .active_space(ui)
            .filter(|s| s.key.eq_ignore_ascii_case(&form.space_key));
        form.space_name = selected
            .map(|s| s.name.trim().to_string())
            .filter(|n| !n.is_empty());
        form.personal_space |= selected.is_some_and(is_personal_space);
        if form.personal_space {
            form.personal_owner_is_me =
                app.personal_space_owner_is_me(&space_site, &form.space_key);
        }
        form.site_id = Some(space_site);
        let draft_key = app.scoped_draft_key(form.site_id.as_deref(), form.draft_key());
        if let Some(saved) = app.drafts.get(&draft_key) {
            if form.apply_draft_raw(saved) {
                ui.info("Restored saved page draft");
            }
        }
        ui.push_overlay(Overlay::PageForm(form));
    } else {
        let default_proj = app
            .active_board(ui)
            .and_then(|b| b.project_key.clone())
            .or_else(|| app.config.default_project.clone())
            .or_else(|| app.projects.first().map(|p| p.key.clone()))
            .unwrap_or_default();
        let mut form = IssueFormOverlay::new_issue(&default_proj);
        form.site_id = app.selected_issue_ref(ui).map(|(site, _)| site);
        let draft_key = app.scoped_draft_key(form.site_id.as_deref(), form.draft_key());
        if let Some(saved) = app.drafts.get(&draft_key) {
            if form.apply_draft_raw(saved) {
                ui.info("Restored saved issue draft");
            }
        }
        ui.push_overlay(Overlay::IssueForm(form));
    }
}

fn open_edit_item(app: &AppState, ui: &mut UiState) {
    if ui.active_tab == WorkspaceTab::Confluence {
        if let Some(page) = &app.active_page {
            let mut form = PageFormOverlay::edit_page(page);
            form.site_id = app.active_page_site_id.clone();
            let draft_key = app.scoped_draft_key(form.site_id.as_deref(), form.draft_key());
            if let Some(saved) = app.drafts.get(&draft_key) {
                if form.apply_draft_raw(saved) {
                    ui.info("Restored saved page edit draft");
                }
            }
            ui.push_overlay(Overlay::PageForm(form));
        } else {
            ui.info("Select a Confluence page to edit first");
        }
    } else if let Some(issue) = &app.active_issue {
        let mut form = IssueFormOverlay::edit_issue(issue);
        form.site_id = app.active_issue_site_id.clone();
        let draft_key = app.scoped_draft_key(form.site_id.as_deref(), form.draft_key());
        if let Some(saved) = app.drafts.get(&draft_key) {
            if form.apply_draft_raw(saved) {
                ui.info("Restored saved issue edit draft");
            }
        }
        ui.push_overlay(Overlay::IssueForm(form));
    } else {
        ui.info("Select a Jira issue to edit first");
    }
}

pub(super) fn open_upload_attachment(app: &AppState, ui: &mut UiState) {
    if let Some((site, target)) = app.active_upload_ref(ui) {
        let mut overlay = PathInputOverlay::new(target);
        overlay.site_id = site;
        ui.push_overlay(Overlay::PathInput(overlay));
    } else {
        ui.info("Select an issue or page to attach a file first");
    }
}

fn download_first_attachment(app: &AppState, ui: &mut UiState) {
    let (_, atts) = app.current_attachments(ui);
    if let Some(first) = atts.first().cloned() {
        app.request_download_attachment(ui, first);
    } else {
        ui.info("No attachments to download");
    }
}

fn open_in_browser(app: &AppState, ui: &mut UiState) {
    let url = if ui.active_tab == WorkspaceTab::Confluence {
        app.active_page.as_ref().map(|p| p.summary.web_url.clone())
    } else {
        app.active_issue.as_ref().map(|i| i.summary.web_url.clone())
    };
    if let Some(u) = url.filter(|s| !s.trim().is_empty()) {
        crate::ui::action::open_url(&u, ui);
    } else {
        ui.info("No web URL available to open");
    }
}

fn copy_yanked_text(label: &str, value: &str, ui: &mut UiState) {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        ui.info(format!("No {label} available to copy"));
        return;
    }
    let seq = if std::env::var_os("TMUX").is_some() {
        bitefoundry_tui_mouse::encode_osc52_tmux(trimmed)
    } else {
        bitefoundry_tui_mouse::encode_osc52(trimmed)
    };
    ui.pending_osc52 = Some(seq);
    if cfg!(test) {
        ui.success(format!("Copied {label}: {trimmed}"));
        return;
    }
    match overlays::copy_to_clipboard(trimmed) {
        Ok(()) => ui.success(format!("Copied {label}")),
        Err(_) => ui.success(format!("Copied {label} via OSC 52")),
    }
}

fn yank_active_url(app: &AppState, ui: &mut UiState) {
    let url = if ui.active_tab == WorkspaceTab::Confluence {
        app.active_page
            .as_ref()
            .map(|p| p.summary.web_url.clone())
            .or_else(|| {
                let tree = app.current_confluence_tree(ui);
                tree.get(ui.confluence_ui.selected_tree_row)
                    .map(|r| r.page.web_url.clone())
            })
    } else {
        app.active_issue
            .as_ref()
            .map(|i| i.summary.web_url.clone())
            .or_else(|| app.selected_board_issue(ui).map(|i| i.web_url.clone()))
    };
    match url.filter(|s| !s.trim().is_empty()) {
        Some(u) => copy_yanked_text("URL", &u, ui),
        None => ui.info("No URL available to copy"),
    }
}

fn yank_active_id(app: &AppState, ui: &mut UiState) {
    if ui.active_tab == WorkspaceTab::Confluence {
        let page_id = app
            .active_page
            .as_ref()
            .map(|p| p.summary.id.clone())
            .or_else(|| {
                let tree = app.current_confluence_tree(ui);
                tree.get(ui.confluence_ui.selected_tree_row)
                    .map(|r| r.page.id.clone())
            });
        match page_id.filter(|s| !s.trim().is_empty()) {
            Some(id) => copy_yanked_text("Page ID", &id, ui),
            None => ui.info("No Confluence page selected"),
        }
    } else {
        let key = app
            .selected_issue_ref(ui)
            .map(|(_, k)| k)
            .or_else(|| app.active_issue.as_ref().map(|i| i.summary.key.clone()));
        match key.filter(|s| !s.trim().is_empty()) {
            Some(k) => copy_yanked_text("Issue key", &k, ui),
            None => ui.info("No Jira issue selected"),
        }
    }
}

fn yank_active_body(app: &AppState, ui: &mut UiState) {
    if ui.active_tab == WorkspaceTab::Confluence {
        if let Some(page) = &app.active_page {
            let body = if page.body_markdown.trim().is_empty() {
                page.summary.title.as_str()
            } else {
                page.body_markdown.as_str()
            };
            copy_yanked_text("Page Markdown", body, ui);
        } else {
            ui.info("No Confluence page loaded to copy");
        }
    } else if let Some(issue) = &app.active_issue {
        let body = if issue.description_markdown.trim().is_empty() {
            issue.summary.summary.as_str()
        } else {
            issue.description_markdown.as_str()
        };
        copy_yanked_text("Issue Markdown", body, ui);
    } else {
        ui.info("No Jira issue loaded to copy");
    }
}

fn request_delete_item(app: &AppState, ui: &mut UiState) {
    if ui.active_tab == WorkspaceTab::Confluence {
        if let Some(page) = &app.active_page {
            let site_id = app.active_page_site_id.clone();
            let site_label = site_id.clone().unwrap_or_else(|| app.site_display());
            let page_id = page.summary.id.clone();
            let dialog = ConfirmDialog::destructive(
                "Delete Confluence Page",
                "Permanently delete this Confluence page from the remote site.",
                vec![
                    ("Site".to_string(), site_label),
                    ("Space".to_string(), page.summary.space_key.clone()),
                    (
                        "Page".to_string(),
                        format!("[{}] {}", page.summary.id, page.summary.title),
                    ),
                    ("Action".to_string(), "Delete page permanently".to_string()),
                ],
                Some(Action::DeletePage { site_id, page_id }),
            );
            ui.push_overlay(Overlay::Confirm(dialog));
        } else {
            ui.info("Select a Confluence page to delete first");
        }
        return;
    }

    if let Some((site, key)) = app.selected_issue_ref(ui) {
        let summary = app
            .active_issue
            .as_ref()
            .filter(|d| d.summary.key == key)
            .map(|d| d.summary.summary.clone())
            .or_else(|| {
                app.issues
                    .iter()
                    .find(|i| i.key == key)
                    .map(|i| i.summary.clone())
            })
            .unwrap_or_default();
        let target_label = if summary.is_empty() {
            key.clone()
        } else {
            format!("{key} — {summary}")
        };
        let dialog = ConfirmDialog::destructive(
            "Delete Jira Issue",
            "Permanently delete this Jira issue from the remote site.",
            vec![
                ("Site".to_string(), site.clone()),
                ("Issue".to_string(), target_label),
                ("Action".to_string(), "Delete issue permanently".to_string()),
            ],
            Some(Action::DeleteIssue {
                site_id: Some(site),
                key,
            }),
        );
        ui.push_overlay(Overlay::Confirm(dialog));
    } else {
        ui.info("Select a Jira issue to delete first");
    }
}

fn toggle_pin(app: &mut AppState, ui: &mut UiState) {
    if ui.active_tab == WorkspaceTab::Directory {
        if ui.directory_ui.section == 0 {
            let row = ui.directory_ui.selected_project;
            let site_id = app.project_row_site(row);
            let toggled_key = if let Some(p) = app.projects.get_mut(row) {
                p.pinned = !p.pinned;
                let _ = app
                    .storage
                    .set_project_pinned_for_site(&site_id, &p.key, p.pinned);
                ui.info(format!(
                    "{} {}",
                    p.key,
                    if p.pinned { "pinned" } else { "unpinned" }
                ));
                Some(p.key.clone())
            } else {
                None
            };
            if let Some(key) = toggled_key {
                app.sort_directory_pinned();
                if let Some(new_idx) = app
                    .projects
                    .iter()
                    .enumerate()
                    .position(|(i, p)| p.key == key && app.project_row_site(i) == site_id)
                {
                    ui.directory_ui.selected_project = new_idx;
                }
                app.clamp_selections(ui);
            }
        } else {
            let row = ui.directory_ui.selected_space;
            let site_id = app.space_row_site(row);
            let Some(s) = app.spaces.get_mut(row) else {
                return;
            };
            s.pinned = !s.pinned;
            let key = s.key.clone();
            let _ = app
                .storage
                .set_space_pinned_for_site(&site_id, &key, s.pinned);
            ui.info(format!(
                "{} {}",
                key,
                if s.pinned { "pinned" } else { "unpinned" }
            ));
            app.sort_directory_pinned();
            if let Some(new_idx) = app
                .spaces
                .iter()
                .enumerate()
                .position(|(i, sp)| sp.key == key && app.space_row_site(i) == site_id)
            {
                ui.directory_ui.selected_space = new_idx;
            }
            app.clamp_selections(ui);
        }
    }
}
