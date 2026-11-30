//! Asynchronous Confluence `UiMsg` handlers (spaces, page tree, page details, mutations, deletes).

use crate::{
    models::{PageDetail, PageSummary},
    ui::overlays::Overlay,
};

use super::super::{
    helpers::{keep_known_children_state, SiteKey},
    state::{UiMsg, UiState},
    AppState,
};

struct PageMovedData {
    site_id: String,
    space_key: String,
    page_id: String,
    title: String,
    old_parent_id: Option<String>,
    new_parent_id: String,
    new_parent_title: String,
    updated: PageSummary,
    task_label: String,
}

impl AppState {
    pub(super) fn handle_confluence_ui_msg(&mut self, ui: &mut UiState, msg: UiMsg) {
        match msg {
            UiMsg::SpacesLoaded(Ok(spaces)) => {
                self.spaces = spaces;
                self.clamp_selections(ui);
            }
            UiMsg::SpacesLoaded(Err(e)) => ui.error(e),
            UiMsg::RootPagesLoaded {
                site_id,
                space_key,
                pages,
            } => self.handle_root_pages_loaded(ui, site_id, space_key, pages),
            UiMsg::ChildPagesLoaded {
                site_id,
                parent_id,
                task_label,
                children,
            } => self.handle_child_pages_loaded(ui, site_id, parent_id, task_label, children),
            UiMsg::PageDetailLoaded {
                seq,
                site_id,
                page_id,
                detail,
                not_found,
            } => self.handle_page_detail_loaded(ui, seq, site_id, page_id, detail, not_found),
            UiMsg::PageMutated {
                site_id,
                detail,
                toast,
                clear_draft_key,
            } => self.handle_page_mutated(ui, site_id, detail, toast, clear_draft_key),
            UiMsg::PageActionFailed { task_label, error } => {
                ui.tasks.finish(&task_label, Some(error.clone()));
                ui.error(&error);
                self.notify_desktop("Atlassian Confluence Error", &error);
            }
            UiMsg::PageDeleted {
                site_id,
                page_id,
                task_label,
            } => self.handle_page_deleted(ui, site_id, page_id, task_label),
            UiMsg::PageMoved {
                site_id,
                space_key,
                page_id,
                title,
                old_parent_id,
                new_parent_id,
                new_parent_title,
                updated,
                task_label,
            } => self.handle_page_moved(
                ui,
                PageMovedData {
                    site_id,
                    space_key,
                    page_id,
                    title,
                    old_parent_id,
                    new_parent_id,
                    new_parent_title,
                    updated,
                    task_label,
                },
            ),
            UiMsg::PageMoveFailed { task_label, error } => {
                ui.tasks.finish(&task_label, Some(error.clone()));
                ui.error(&error);
                self.notify_desktop("Atlassian Confluence Error", &error);
            }
            // All other variants are routed by `handle_ui_msg`.
            _ => {}
        }
    }

    fn handle_root_pages_loaded(
        &mut self,
        ui: &mut UiState,
        site_id: String,
        space_key: String,
        pages: Result<Vec<PageSummary>, String>,
    ) {
        ui.tasks
            .finish(&format!("Space {space_key}"), pages.as_ref().err().cloned());
        if !self.site_scope.matches(&site_id) {
            return;
        }
        match pages {
            Ok(list) => {
                let matches_space = self
                    .active_space(ui)
                    .filter(|sp| sp.key == space_key)
                    .and_then(|_| self.active_space_site_id(ui))
                    .map(|s| s.eq_ignore_ascii_case(&site_id))
                    .unwrap_or(true);
                if matches_space {
                    let prefetch_ids: Vec<String> = list.iter().map(|p| p.id.clone()).collect();
                    self.root_pages_by_space
                        .insert(SiteKey::new(&site_id, &space_key), list);
                    self.auto_expand_space_home(ui, &site_id, &space_key);
                    self.clamp_selections(ui);
                    let active_pid = self.active_page.as_ref().map(|p| p.summary.id.clone());
                    self.prefetch_uncached_pages(&site_id, &prefetch_ids, active_pid.as_deref());
                }
            }
            Err(e) => ui.error(format!("Failed to load root pages: {e}")),
        }
    }

    fn handle_child_pages_loaded(
        &mut self,
        ui: &mut UiState,
        site_id: String,
        parent_id: String,
        task_label: String,
        children: Result<Vec<PageSummary>, String>,
    ) {
        // Finish before the scope check: a site switch while the
        // request was in flight must not leave the spinner running.
        ui.tasks
            .finish(&task_label, children.as_ref().err().cloned());
        if !self.site_scope.matches(&site_id) {
            return;
        }
        match children {
            Ok(list) => {
                let prefetch_ids: Vec<String> = list.iter().map(|p| p.id.clone()).collect();
                if list.is_empty() {
                    self.mark_page_childless(&site_id, &parent_id);
                }
                self.page_children_map
                    .insert(SiteKey::new(&site_id, parent_id), list);
                self.clamp_selections(ui);
                let active_pid = self.active_page.as_ref().map(|p| p.summary.id.clone());
                self.prefetch_uncached_pages(&site_id, &prefetch_ids, active_pid.as_deref());
            }
            Err(e) => ui.error(format!("Failed to load child pages: {e}")),
        }
    }

    fn handle_page_detail_loaded(
        &mut self,
        ui: &mut UiState,
        seq: Option<u64>,
        site_id: String,
        page_id: String,
        detail: Result<PageDetail, String>,
        not_found: bool,
    ) {
        if let Some(req_seq) = seq {
            if self
                .in_flight_page_detail
                .as_ref()
                .is_some_and(|f| f.seq == req_seq)
            {
                self.in_flight_page_detail = None;
            }
            if req_seq != self.page_detail_req_seq {
                return;
            }
        } else if self.active_page.as_ref().is_some_and(|cur| {
            cur.summary.id != page_id
                || self
                    .active_page_site_id
                    .as_deref()
                    .is_some_and(|s| !s.eq_ignore_ascii_case(&site_id))
        }) {
            return;
        }
        if !self.site_scope.matches(&site_id) {
            return;
        }
        if let Some((ref target_sid, ref target_pid)) = self.active_page_target {
            if !target_sid.eq_ignore_ascii_case(&site_id) || target_pid != &page_id {
                return;
            }
        }
        match detail {
            Ok(d) => {
                let detail_ver = d.summary.version_number;
                // Keep tree rows updated for title/version changes when matching space/parent.
                if let Some(roots) = self
                    .root_pages_by_space
                    .get_mut(&SiteKey::new(&site_id, &d.summary.space_key))
                {
                    if let Some(existing) = roots.iter_mut().find(|p| p.id == d.summary.id) {
                        keep_known_children_state(existing, &d.summary);
                    }
                }
                if let Some(ref parent_id) = d.summary.parent_id {
                    if let Some(kids) = self
                        .page_children_map
                        .get_mut(&SiteKey::new(&site_id, parent_id))
                    {
                        if let Some(existing) = kids.iter_mut().find(|p| p.id == d.summary.id) {
                            keep_known_children_state(existing, &d.summary);
                        }
                    }
                }
                for overlay in &mut ui.overlays {
                    if let Overlay::Attachments(ov) = overlay {
                        if ov.owner_label == d.summary.title
                            || self
                                .active_page
                                .as_ref()
                                .is_some_and(|prev| ov.owner_label == prev.summary.title)
                        {
                            ov.owner_label = d.summary.title.clone();
                            ov.items = d.attachments.clone();
                            if !ov.items.is_empty() && ov.selected >= ov.items.len() {
                                ov.selected = ov.items.len() - 1;
                            }
                        }
                    }
                }
                self.active_page = Some(d);
                self.active_page_site_id = Some(site_id.clone());
                self.active_page_target = Some((site_id, page_id));
                self.active_page_detail_version = Some(detail_ver);
            }
            Err(e) => {
                if not_found {
                    self.purge_deleted_page(ui, &site_id, &page_id, false);
                }
                ui.error(format!("Failed to load page: {e}"));
            }
        }
    }

    fn handle_page_mutated(
        &mut self,
        ui: &mut UiState,
        site_id: String,
        detail: PageDetail,
        toast: String,
        clear_draft_key: Option<String>,
    ) {
        if let Some(dk) = clear_draft_key.as_deref() {
            self.clear_draft_and_save(dk);
        }
        ui.tasks.finish("Update page", None);
        ui.tasks.finish("Create page", None);
        let sk = detail.summary.space_key.clone();
        let title = detail.summary.title.clone();
        let pid_owned = detail.summary.id.clone();
        let mut parent_to_fetch: Option<(String, String)> = None;
        if self.site_scope.matches(&site_id) {
            if let Some(pid) = &detail.summary.parent_id {
                let parent = SiteKey::new(&site_id, pid);
                if let Some(kids) = self.page_children_map.get_mut(&parent) {
                    if let Some(existing) = kids.iter_mut().find(|p| p.id == detail.summary.id) {
                        let prev_has_children = existing.has_children;
                        *existing = detail.summary.clone();
                        if existing.has_children.is_none() {
                            existing.has_children = prev_has_children;
                        }
                    } else {
                        kids.push(detail.summary.clone());
                    }
                    self.expanded_pages.insert(parent);
                } else {
                    // Do NOT insert a 1-element Vec when parent wasn't loaded yet, or
                    // pre-existing siblings would be hidden; mark parent & fetch live children.
                    let mut parent_title = String::new();
                    for (k, roots) in self.root_pages_by_space.iter_mut() {
                        if k.is_site(&site_id) {
                            if let Some(p) = roots.iter_mut().find(|p| p.id == *pid) {
                                p.has_children = Some(true);
                                parent_title = p.title.clone();
                            }
                        }
                    }
                    for (k, kids) in self.page_children_map.iter_mut() {
                        if k.is_site(&site_id) {
                            if let Some(p) = kids.iter_mut().find(|p| p.id == *pid) {
                                p.has_children = Some(true);
                                if parent_title.is_empty() {
                                    parent_title = p.title.clone();
                                }
                            }
                        }
                    }
                    self.expanded_pages.insert(parent);
                    parent_to_fetch = Some((pid.clone(), parent_title));
                }
            } else {
                let roots = self
                    .root_pages_by_space
                    .entry(SiteKey::new(&site_id, &sk))
                    .or_default();
                if let Some(existing) = roots.iter_mut().find(|p| p.id == detail.summary.id) {
                    let prev_has_children = existing.has_children;
                    *existing = detail.summary.clone();
                    if existing.has_children.is_none() {
                        existing.has_children = prev_has_children;
                    }
                } else {
                    roots.push(detail.summary.clone());
                }
            }

            // Keep My Work recent pages updated.
            if let Some(pos) = self.my_pages.iter().enumerate().position(|(idx, p)| {
                p.id == pid_owned
                    && self
                        .my_page_site_ids
                        .get(idx)
                        .map(|s| s.eq_ignore_ascii_case(&site_id))
                        .unwrap_or(true)
            }) {
                self.my_pages[pos] = detail.summary.clone();
            } else {
                let show_pill = self.is_multi_site_all_mode();
                let pill = show_pill.then(|| self.site_display_label(&site_id));
                self.my_pages.insert(0, detail.summary.clone());
                self.my_page_site_ids.insert(0, site_id.clone());
                self.my_page_site_labels.insert(0, pill);
                if self.my_pages.len() > 30 {
                    self.my_pages.truncate(30);
                    self.my_page_site_ids.truncate(30);
                    self.my_page_site_labels.truncate(30);
                }
            }

            let is_create = toast.starts_with("Created ")
                || clear_draft_key
                    .as_deref()
                    .is_some_and(|dk| dk.contains("page:new"));
            let active_matches_site = self
                .active_page_site_id
                .as_deref()
                .map(|s| s.eq_ignore_ascii_case(&site_id))
                .unwrap_or(true);
            if is_create || active_matches_site {
                let detail_ver = detail.summary.version_number;
                self.active_page = Some(detail);
                self.active_page_site_id = Some(site_id.clone());
                self.active_page_target = Some((site_id.clone(), pid_owned));
                self.active_page_detail_version = Some(detail_ver);
            }
        }
        if let Some((parent_id, parent_title)) = parent_to_fetch {
            self.request_page_children_for_site(ui, &site_id, &parent_id, &parent_title, true);
        }
        self.refresh_scoped_cache_counts();
        self.clamp_selections(ui);
        ui.success(&toast);
        self.notify_desktop_page(&sk, &title);
    }

    fn handle_page_deleted(
        &mut self,
        ui: &mut UiState,
        site_id: String,
        page_id: String,
        task_label: String,
    ) {
        ui.tasks.finish(&task_label, None);
        for pages in self.root_pages_by_space.values_mut() {
            pages.retain(|p| p.id != page_id);
        }
        for children in self.page_children_map.values_mut() {
            children.retain(|p| p.id != page_id);
        }
        let node = SiteKey::new(&site_id, &page_id);
        self.expanded_pages.remove(&node);
        self.page_children_map.remove(&node);
        if self
            .active_page
            .as_ref()
            .is_some_and(|p| p.summary.id == page_id)
        {
            self.active_page = None;
            self.active_page_target = None;
        }
        ui.wiki_render_cache.clear();
        self.clamp_selections(ui);
        ui.success(format!("Deleted Confluence page #{page_id}"));
    }

    fn handle_page_moved(&mut self, ui: &mut UiState, data: PageMovedData) {
        let PageMovedData {
            site_id,
            space_key,
            page_id,
            title,
            old_parent_id,
            new_parent_id,
            new_parent_title,
            mut updated,
            task_label,
        } = data;
        ui.tasks.finish(&task_label, None);
        if self.site_scope.matches(&site_id) {
            let mut prev_has_children = updated.has_children;
            for (k, pages) in self.root_pages_by_space.iter_mut() {
                if k.is_site(&site_id) {
                    if let Some(existing) = pages.iter().find(|p| p.id == page_id) {
                        if prev_has_children.is_none() {
                            prev_has_children = existing.has_children;
                        }
                    }
                    pages.retain(|p| p.id != page_id);
                }
            }
            for (k, children) in self.page_children_map.iter_mut() {
                if k.is_site(&site_id) {
                    if let Some(existing) = children.iter().find(|p| p.id == page_id) {
                        if prev_has_children.is_none() {
                            prev_has_children = existing.has_children;
                        }
                    }
                    children.retain(|p| p.id != page_id);
                }
            }
            if let Some(ref old_pid) = old_parent_id {
                let old_key = SiteKey::new(&site_id, old_pid);
                if self
                    .page_children_map
                    .get(&old_key)
                    .is_some_and(Vec::is_empty)
                {
                    self.mark_page_childless(&site_id, old_pid);
                }
            }

            updated.parent_id = Some(new_parent_id.clone());
            if updated.has_children.is_none() {
                updated.has_children = prev_has_children;
            }
            let parent_key = SiteKey::new(&site_id, &new_parent_id);
            for (k, roots) in self.root_pages_by_space.iter_mut() {
                if k.is_site(&site_id) {
                    if let Some(p) = roots.iter_mut().find(|p| p.id == new_parent_id) {
                        p.has_children = Some(true);
                    }
                }
            }
            for (k, kids) in self.page_children_map.iter_mut() {
                if k.is_site(&site_id) {
                    if let Some(p) = kids.iter_mut().find(|p| p.id == new_parent_id) {
                        p.has_children = Some(true);
                    }
                }
            }
            if let Some(kids) = self.page_children_map.get_mut(&parent_key) {
                kids.push(updated);
            } else if tokio::runtime::Handle::try_current().is_err() {
                self.page_children_map
                    .insert(parent_key.clone(), vec![updated]);
            }
            self.user_collapsed_pages.remove(&parent_key);
            self.expanded_pages.insert(parent_key);

            if tokio::runtime::Handle::try_current().is_ok() {
                self.request_space_root_pages_for_site(ui, Some(&site_id), &space_key);
                self.request_page_children_for_site(
                    ui,
                    &site_id,
                    &new_parent_id,
                    &new_parent_title,
                    true,
                );
                if let Some(ref old_pid) = old_parent_id {
                    self.request_page_children_for_site(ui, &site_id, old_pid, "", true);
                }
                if self
                    .current_open_page_identity()
                    .is_some_and(|(sid, pid)| sid.eq_ignore_ascii_case(&site_id) && pid == page_id)
                {
                    self.request_page_detail_for_site(ui, Some(&site_id), &page_id);
                }
            }
        }
        ui.wiki_render_cache.clear();
        self.clamp_selections(ui);
        if let Some(new_idx) = self
            .current_confluence_tree(ui)
            .iter()
            .position(|r| r.page.id == page_id)
        {
            ui.confluence_ui.selected_tree_row = new_idx;
        }
        ui.success(format!("Moved '{title}' under '{new_parent_title}'"));
    }
}
