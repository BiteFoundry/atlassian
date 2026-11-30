//! Asynchronous Jira create/update issue forms, comment submission, and issue deletion.

use crate::{
    adf,
    models::{ConfluenceComment, IssueComment, OutgoingIssue, UserSummary},
    ui::overlays::{
        comment::{CommentOverlay, CommentTarget},
        issue_form::IssueFormOverlay,
    },
};

use super::super::{
    helpers::site_matches,
    state::{UiMsg, UiState},
    AppState,
};

impl AppState {
    pub fn request_submit_issue_form(
        &mut self,
        ui: &mut UiState,
        form: &IssueFormOverlay,
        draft_key: Option<String>,
    ) {
        if tokio::runtime::Handle::try_current().is_err() {
            if let Some(dk) = draft_key.as_deref() {
                self.clear_draft_and_save(dk);
            }
            return;
        }
        let site = self.issue_write_site(form.site_id.as_deref());
        let (site_id, client) = self.site_id_and_client_for(site.as_deref());
        let storage = self.storage.clone();
        let tx = self.ui_tx.clone();
        if let Some(key) = form.edit_key.clone() {
            let patch = form.build_edit_patch();
            if patch.summary.is_none()
                && patch.description_markdown.is_none()
                && patch.priority.is_none()
                && patch.assignee_id.is_none()
                && patch.labels.is_none()
            {
                if let Some(dk) = draft_key.as_deref() {
                    self.clear_draft_and_save(dk);
                }
                ui.info(format!("{key}: no fields changed"));
                return;
            }
            ui.tasks.begin(format!("Update {key}"));
            tokio::spawn(async move {
                match client.update_issue(&key, &patch).await {
                    Ok(detail) => {
                        let _ = storage.upsert_issue_detail_for_site(&site_id, &detail);
                        let _ = tx.send(UiMsg::IssueMutated {
                            site_id,
                            detail,
                            toast: format!("Updated {key}"),
                            clear_draft_key: draft_key,
                        });
                    }
                    Err(e) => {
                        let _ = tx.send(UiMsg::IssueActionFailed {
                            task_label: format!("Update {key}"),
                            error: format!("Failed to update issue (draft preserved): {e}"),
                        });
                    }
                }
            });
        } else {
            ui.tasks.begin("Create issue");
            let req = OutgoingIssue {
                project_key: form.project.text.trim().to_ascii_uppercase(),
                issue_type: form.issue_type.text.trim().to_string(),
                summary: form.summary.text.trim().to_string(),
                description_markdown: form.description.text.clone(),
                priority: (!form.priority.text.trim().is_empty())
                    .then(|| form.priority.text.trim().to_string()),
                assignee_id: None,
                labels: form.parsed_labels(),
                parent_key: None,
            };
            tokio::spawn(async move {
                match client.create_issue(&req).await {
                    Ok(detail) => {
                        let k = detail.summary.key.clone();
                        let _ = storage.upsert_issue_detail_for_site(&site_id, &detail);
                        let _ = tx.send(UiMsg::IssueMutated {
                            site_id,
                            detail,
                            toast: format!("Created {k}"),
                            clear_draft_key: draft_key,
                        });
                    }
                    Err(e) => {
                        let _ = tx.send(UiMsg::IssueActionFailed {
                            task_label: "Create issue".to_string(),
                            error: format!("Failed to create issue (draft preserved): {e}"),
                        });
                    }
                }
            });
        }
    }

    pub fn request_submit_comment(
        &mut self,
        ui: &mut UiState,
        overlay: &CommentOverlay,
        draft_key: Option<String>,
    ) {
        self.request_add_comment_with_draft(
            ui,
            overlay.site_id.clone(),
            overlay.target.clone(),
            overlay.body.text.clone(),
            draft_key,
        );
    }

    pub fn request_add_comment(&mut self, ui: &mut UiState, target: CommentTarget, body: String) {
        self.request_add_comment_with_draft(ui, None, target, body, None);
    }

    pub(in crate::ui::app) fn request_add_comment_with_draft(
        &mut self,
        ui: &mut UiState,
        site: Option<String>,
        target: CommentTarget,
        body: String,
        draft_key: Option<String>,
    ) {
        let site = match &target {
            CommentTarget::Issue(_) => self.issue_write_site(site.as_deref()),
            CommentTarget::Page { .. } => site.or_else(|| self.active_page_site_id.clone()),
        };
        let (site_id, client) = self.site_id_and_client_for(site.as_deref());
        let optimistic_id = format!("optimistic:{}", crate::new_uuid_v4());
        let now = chrono::Utc::now().to_rfc3339();
        let author = self
            .known_me_for_site(&site_id, &client)
            .unwrap_or_else(|| UserSummary {
                id: "me".to_string(),
                display_name: "You".to_string(),
                ..Default::default()
            });
        let blocks = adf::parse_markdown(&body);

        match &target {
            CommentTarget::Issue(key) => {
                let opened_matches =
                    site_matches(self.active_issue_site_id.as_deref(), Some(&site_id));
                if let Some(detail) = self.active_issue.as_mut().filter(|_| opened_matches) {
                    if detail.summary.key == *key {
                        detail.comments.push(IssueComment {
                            id: optimistic_id.clone(),
                            issue_key: key.clone(),
                            author: author.clone(),
                            body_raw: body.clone(),
                            body_markdown: body.clone(),
                            blocks: blocks.clone(),
                            created_at: now.clone(),
                            updated_at: now.clone(),
                        });
                    }
                }
                self.bump_local_comment_count(Some(&site_id), key, 1);
            }
            CommentTarget::Page { page_id, .. } => {
                let opened_matches =
                    site_matches(self.active_page_site_id.as_deref(), Some(&site_id));
                if let Some(page) = self.active_page.as_mut().filter(|_| opened_matches) {
                    if page.summary.id == *page_id {
                        page.comments.push(ConfluenceComment {
                            id: optimistic_id.clone(),
                            page_id: page_id.clone(),
                            author_name: author.display_name.clone(),
                            body_raw: body.clone(),
                            body_markdown: body.clone(),
                            blocks: blocks.clone(),
                            created_at: now.clone(),
                        });
                    }
                }
            }
        }

        if tokio::runtime::Handle::try_current().is_err() {
            if let Some(dk) = draft_key.as_deref() {
                self.clear_draft_and_save(dk);
            }
            ui.success("Comment posted");
            return;
        }

        let storage = self.storage.clone();
        let tx = self.ui_tx.clone();
        match target {
            CommentTarget::Issue(key) => {
                let task_label = format!("Comment on {key}");
                ui.tasks.begin(&task_label);
                tokio::spawn(async move {
                    let res = match client.add_issue_comment(&key, &body).await {
                        Ok(comment) => {
                            let _ = storage.append_issue_comment_for_site(&site_id, &key, &comment);
                            Ok(())
                        }
                        Err(e) => Err(e.to_string()),
                    };
                    let _ = tx.send(UiMsg::CommentAdded {
                        site_id,
                        issue_key: Some(key),
                        page_id: None,
                        optimistic_id: Some(optimistic_id),
                        task_label,
                        clear_draft_key: draft_key,
                        result: res,
                    });
                });
            }
            CommentTarget::Page { page_id, title } => {
                let task_label = format!("Comment on {title}");
                ui.tasks.begin(&task_label);
                tokio::spawn(async move {
                    let res = match client.add_page_comment(&page_id, &body).await {
                        Ok(comment) => {
                            let _ =
                                storage.append_page_comment_for_site(&site_id, &page_id, &comment);
                            Ok(())
                        }
                        Err(e) => Err(e.to_string()),
                    };
                    let _ = tx.send(UiMsg::CommentAdded {
                        site_id,
                        issue_key: None,
                        page_id: Some(page_id),
                        optimistic_id: Some(optimistic_id),
                        task_label,
                        clear_draft_key: draft_key,
                        result: res,
                    });
                });
            }
        }
    }

    pub fn request_delete_issue(&mut self, ui: &mut UiState, site_id: Option<&str>, key: &str) {
        let site = self.issue_write_site(site_id);
        let (resolved_site, client) = self.site_id_and_client_for(site.as_deref());
        let task_label = format!("Delete {key}");
        if tokio::runtime::Handle::try_current().is_err() {
            let _ = self.storage.delete_issue_for_site(&resolved_site, key);
            self.handle_ui_msg(
                ui,
                UiMsg::IssueDeleted {
                    site_id: resolved_site,
                    key: key.to_string(),
                    task_label,
                },
            );
            return;
        }
        ui.tasks.begin(&task_label);
        let storage = self.storage.clone();
        let tx = self.ui_tx.clone();
        let key_owned = key.to_string();
        tokio::spawn(async move {
            match client.delete_issue(&key_owned).await {
                Ok(()) => {
                    let _ = storage.delete_issue_for_site(&resolved_site, &key_owned);
                    let _ = tx.send(UiMsg::IssueDeleted {
                        site_id: resolved_site,
                        key: key_owned,
                        task_label,
                    });
                }
                Err(e) => {
                    let _ = tx.send(UiMsg::IssueActionFailed {
                        task_label,
                        error: format!("Failed to delete {key_owned}: {e}"),
                    });
                }
            }
        });
    }
}
