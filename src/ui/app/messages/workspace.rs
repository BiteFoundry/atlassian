//! Asynchronous workspace-level `UiMsg` handlers (bootstrap, My Work, search, discovery, updates).

use std::time::Instant;

use crate::{
    models::{AttachmentItem, ConfluenceComment, IssueComment},
    storage::SiteRecord,
    ui::overlays::Overlay,
};

use super::super::{
    state::{UiMsg, UiState},
    AppState,
};

struct CommentsRefreshed {
    site_id: String,
    issue_key: Option<String>,
    page_id: Option<String>,
    issue_comments: Option<Result<Vec<IssueComment>, String>>,
    issue_comment_total: Option<usize>,
    page_comments: Option<Result<Vec<ConfluenceComment>, String>>,
}

impl AppState {
    pub(super) fn handle_workspace_ui_msg(&mut self, ui: &mut UiState, msg: UiMsg) {
        match msg {
            UiMsg::MeLoaded(Ok(me)) => {
                self.me = Some(me);
            }
            UiMsg::MeLoaded(Err(err)) => {
                ui.error(format!("Failed to verify user profile: {err}"));
            }
            UiMsg::BootstrapFinished(res) => match res {
                Ok(summary) => {
                    self.sync_summary = summary.clone();
                    ui.tasks.finish("Initial sync", None);
                    self.reload_cached_preserving_ui(ui);
                    ui.success(&summary);
                    self.notify_desktop("Atlassian Sync Complete", &summary);
                }
                Err(err) => {
                    ui.tasks.finish("Initial sync", Some(err.clone()));
                    ui.error(format!("Initial sync failed: {err}"));
                    self.notify_desktop("Atlassian Sync Failed", &err);
                }
            },
            UiMsg::MyWorkLoaded {
                seq,
                issues,
                issue_site_ids,
                issue_site_labels,
                pages,
                page_site_ids,
                page_site_labels,
            } => {
                ui.tasks.finish("Loading My Work", None);
                if seq != self.my_work_req_seq {
                    return;
                }
                self.my_issues = issues;
                self.my_issue_site_ids = issue_site_ids;
                self.my_issue_site_labels = issue_site_labels;
                self.my_pages = pages;
                self.my_page_site_ids = page_site_ids;
                self.my_page_site_labels = page_site_labels;
                self.last_my_work_refresh_at = Some(Instant::now());
                self.clamp_selections(ui);
            }
            UiMsg::AttachmentsRefreshed {
                site_id,
                issue_key,
                page_id,
                attachments: Ok(atts),
            } => self.handle_attachments_refreshed(ui, site_id, issue_key, page_id, atts),
            UiMsg::CommentsRefreshed {
                site_id,
                issue_key,
                page_id,
                issue_comments,
                issue_comment_total,
                page_comments,
            } => self.handle_comments_refreshed(CommentsRefreshed {
                site_id,
                issue_key,
                page_id,
                issue_comments,
                issue_comment_total,
                page_comments,
            }),
            UiMsg::RemoteSearchLoaded { seq, query, hits } => {
                ui.tasks.finish(
                    &format!("Remote search: {query}"),
                    hits.as_ref().err().cloned(),
                );
                if seq != self.remote_search_req_seq {
                    return;
                }
                if ui.search_ui.query.text.trim() != query.trim() {
                    return;
                }
                match hits {
                    Ok((list, site_ids, labels)) => {
                        self.search_hits = list;
                        self.search_hit_site_ids = site_ids;
                        self.search_hit_site_labels = labels;
                        ui.search_ui.is_remote = true;
                        ui.search_ui.selected_hit = 0;
                        self.clamp_selections(ui);
                    }
                    Err(e) => ui.error(format!("Remote search failed: {e}")),
                }
            }
            UiMsg::CloudSitesDiscovered(res) => {
                ui.tasks.finish("Discover Cloud sites", None);
                match res {
                    Ok(profiles) => {
                        let count = profiles.len();
                        for profile in profiles {
                            let _ = self.storage.upsert_site(&SiteRecord {
                                site_id: profile.id.clone(),
                                name: profile.display_name().to_string(),
                                site_url: profile.site_url.clone(),
                                deployment: profile.deployment.as_str().to_string(),
                                enabled: profile.enabled,
                                last_synced_at: None,
                                last_error: None,
                            });
                            self.config.upsert_site(profile);
                        }
                        self.rebuild_site_pool();
                        let _ = self.save_config();
                        self.reload_cached_preserving_ui(ui);
                        ui.success(format!("Discovered {count} Cloud site(s)"));
                    }
                    Err(e) => {
                        ui.error(format!("Cloud site discovery failed: {e}"));
                    }
                }
            }
            UiMsg::MultiSiteSyncFinished(outcome) => {
                self.syncing = false;
                self.sync_summary = outcome.summary.clone();
                ui.tasks.finish("Sync all sites", None);
                self.reload_cached_preserving_ui(ui);
                self.maybe_refresh_open_items_after_sync(ui);
                ui.success(outcome.summary);
            }
            UiMsg::UpdateChecked(res) => {
                ui.tasks.finish("Check for updates", None);
                match res {
                    Ok(info) => {
                        if info.update_available {
                            let msg = format!(
                                "New version {} available (current {})",
                                info.latest_version, info.current_version
                            );
                            ui.info(&msg);
                            self.notify_desktop("Atlassian Update Available", &msg);
                        } else {
                            ui.success(format!("Already up to date ({})", info.current_version));
                        }
                        ui.directory_ui.last_update = Some(info);
                    }
                    Err(e) => {
                        ui.error(format!("Update check failed: {e}"));
                        self.notify_desktop("Atlassian Update Check Failed", &e);
                    }
                }
            }
            // All other variants are routed by `handle_ui_msg`.
            _ => {}
        }
    }

    fn handle_attachments_refreshed(
        &mut self,
        ui: &mut UiState,
        site_id: String,
        issue_key: Option<String>,
        page_id: Option<String>,
        atts: Vec<AttachmentItem>,
    ) {
        if let Some(key) = issue_key {
            let new_count = atts.len();
            self.for_each_local_issue_mut(Some(&site_id), &key, |it| {
                it.attachment_count = new_count;
            });
            if self
                .current_open_issue_identity()
                .is_some_and(|(sid, cur_k)| sid.eq_ignore_ascii_case(&site_id) && cur_k == key)
            {
                if let Some(ref mut detail) = self.active_issue {
                    detail.attachments = atts.clone();
                    detail.summary.attachment_count = new_count;
                }
                for overlay in &mut ui.overlays {
                    if let Overlay::Attachments(ov) = overlay {
                        ov.items = atts.clone();
                        if !ov.items.is_empty() && ov.selected >= ov.items.len() {
                            ov.selected = ov.items.len() - 1;
                        }
                    }
                }
            }
        } else if let Some(pid) = page_id {
            if self
                .current_open_page_identity()
                .is_some_and(|(sid, cur_p)| sid.eq_ignore_ascii_case(&site_id) && cur_p == pid)
            {
                if let Some(ref mut page) = self.active_page {
                    page.attachments = atts.clone();
                }
                for overlay in &mut ui.overlays {
                    if let Overlay::Attachments(ov) = overlay {
                        ov.items = atts.clone();
                        if !ov.items.is_empty() && ov.selected >= ov.items.len() {
                            ov.selected = ov.items.len() - 1;
                        }
                    }
                }
            }
        }
    }

    fn handle_comments_refreshed(&mut self, data: CommentsRefreshed) {
        let CommentsRefreshed {
            site_id,
            issue_key,
            page_id,
            issue_comments,
            issue_comment_total,
            page_comments,
        } = data;
        if let (Some(key), Some(Ok(comments))) = (issue_key, issue_comments) {
            let count = issue_comment_total.unwrap_or(0).max(comments.len());
            self.for_each_local_issue_mut(Some(&site_id), &key, |it| {
                it.comment_count = count;
            });
            if self
                .current_open_issue_identity()
                .is_some_and(|(sid, cur_k)| sid.eq_ignore_ascii_case(&site_id) && cur_k == key)
            {
                if let Some(ref mut detail) = self.active_issue {
                    detail.comments = comments;
                    detail.summary.comment_count = count;
                }
            }
        } else if let (Some(pid), Some(Ok(comments))) = (page_id, page_comments) {
            if self
                .current_open_page_identity()
                .is_some_and(|(sid, cur_p)| sid.eq_ignore_ascii_case(&site_id) && cur_p == pid)
            {
                if let Some(ref mut page) = self.active_page {
                    page.comments = comments;
                }
            }
        }
    }
}
