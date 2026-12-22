//! Asynchronous Confluence page move request (`move_page`) triggered by sidebar drag-and-drop.

use crate::models::PageSummary;

use super::{
    state::{UiMsg, UiState},
    AppState,
};

impl AppState {
    #[allow(clippy::too_many_arguments)]
    pub fn request_move_page_for_site(
        &mut self,
        ui: &mut UiState,
        site_id: Option<&str>,
        space_key: &str,
        page_id: &str,
        title: &str,
        old_parent_id: Option<&str>,
        version: Option<i32>,
        new_parent_id: &str,
        new_parent_title: &str,
    ) {
        let site = site_id
            .map(str::to_string)
            .or_else(|| self.active_space_site_id(ui).map(str::to_string))
            .or_else(|| self.active_page_site_id.clone());
        let (resolved_site, client) = self.site_id_and_client_for(site.as_deref());
        let task_label = format!("Move page #{page_id}");

        if tokio::runtime::Handle::try_current().is_err() {
            let mut updated = self
                .current_confluence_tree(ui)
                .into_iter()
                .find(|r| r.page.id == page_id)
                .map(|r| r.page)
                .unwrap_or_else(|| PageSummary {
                    id: page_id.to_string(),
                    space_key: space_key.to_string(),
                    title: title.to_string(),
                    version_number: version.unwrap_or(1),
                    ..Default::default()
                });
            updated.parent_id = Some(new_parent_id.to_string());
            let _ = self.storage.upsert_authoritative_pages_for_site(
                &resolved_site,
                std::slice::from_ref(&updated),
            );
            self.handle_ui_msg(
                ui,
                UiMsg::PageMoved {
                    site_id: resolved_site,
                    space_key: space_key.to_string(),
                    page_id: page_id.to_string(),
                    title: title.to_string(),
                    old_parent_id: old_parent_id.map(str::to_string),
                    new_parent_id: new_parent_id.to_string(),
                    new_parent_title: new_parent_title.to_string(),
                    updated,
                    task_label,
                },
            );
            return;
        }

        ui.tasks.begin(&task_label);
        let storage = self.storage.clone();
        let tx = self.ui_tx.clone();
        let sk = space_key.to_string();
        let pid = page_id.to_string();
        let title_owned = title.to_string();
        let old_parent = old_parent_id.map(str::to_string);
        let target_parent = new_parent_id.to_string();
        let target_title = new_parent_title.to_string();
        self.spawn_write(async move {
            let resolved_version = match version {
                Some(v) => Some(v),
                None if client.deployment() == crate::config::DeploymentKind::DataCenter => {
                    match client.get_page_revision(&pid).await {
                        Ok(rev) if rev.version_number > 0 => Some(rev.version_number),
                        Ok(_) => None,
                        Err(e) => {
                            let _ = tx.send(UiMsg::PageMoveFailed {
                                task_label,
                                error: format!("Failed to move '{title_owned}': {e}"),
                            });
                            return;
                        }
                    }
                }
                None => None,
            };
            match client
                .move_page(&pid, &target_parent, resolved_version)
                .await
            {
                Ok(updated) => {
                    let _ = storage.upsert_authoritative_pages_for_site(
                        &resolved_site,
                        std::slice::from_ref(&updated),
                    );
                    let _ = tx.send(UiMsg::PageMoved {
                        site_id: resolved_site,
                        space_key: sk,
                        page_id: pid,
                        title: title_owned,
                        old_parent_id: old_parent,
                        new_parent_id: target_parent,
                        new_parent_title: target_title,
                        updated,
                        task_label,
                    });
                }
                Err(e) => {
                    let _ = tx.send(UiMsg::PageMoveFailed {
                        task_label,
                        error: format!("Failed to move '{title_owned}': {e}"),
                    });
                }
            }
        });
    }
}
