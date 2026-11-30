//! Asynchronous media & attachment `UiMsg` handlers (images, HTML preview, uploads/downloads).

use crate::{
    models::AttachmentItem,
    ui::overlays::{html_preview::HtmlPreviewOverlay, Overlay},
};

use super::super::{
    state::{UiMsg, UiState},
    AppState,
};

impl AppState {
    pub(super) fn handle_media_ui_msg(&mut self, ui: &mut UiState, msg: UiMsg) {
        match msg {
            UiMsg::ImageLoaded {
                cache_key,
                rendered,
            } => match rendered {
                Ok(img) => {
                    let visible_key = match ui.overlays.last() {
                        Some(Overlay::ImagePreview(ov)) if !ov.protocol.is_pixel() => {
                            let area =
                                ratatui::layout::Rect::new(0, 0, ui.term_width, ui.term_height);
                            ov.lookup_cached(area, self).map(|(key, _)| key)
                        }
                        _ => None,
                    };
                    let evicted = self.image_cache.insert(cache_key, img);
                    // A fetch started before navigation can complete after the visible image.
                    if visible_key.is_some_and(|key| evicted.contains(&key)) {
                        self.request_load_preview_image(ui);
                    }
                }
                Err(err) => {
                    if let Some(Overlay::ImagePreview(ov)) = ui.overlays.last_mut() {
                        ov.error = Some(err);
                    }
                }
            },
            UiMsg::HtmlAttachmentLoaded {
                title,
                source_url,
                task_label,
                content_kind,
                result,
            } => {
                ui.tasks.finish(&task_label, result.as_ref().err().cloned());
                let effective_kind = if content_kind == bitefoundry_html::ContentKind::Markdown {
                    bitefoundry_html::ContentKind::Markdown
                } else if let Ok(ref raw) = result {
                    let sniffed = bitefoundry_html::sniff_content_kind(
                        None,
                        Some(title.as_str()),
                        Some(raw.as_bytes()),
                    );
                    if sniffed == bitefoundry_html::ContentKind::Markdown {
                        bitefoundry_html::ContentKind::Markdown
                    } else {
                        content_kind
                    }
                } else {
                    content_kind
                };
                if let Some(Overlay::HtmlPreview(ov)) = ui.overlays.last_mut() {
                    if !source_url.is_empty() {
                        ov.source_url = source_url;
                    }
                    ov.set_loaded_with_kind(effective_kind, result);
                } else if let Ok(body) = result {
                    let mut ov = if effective_kind == bitefoundry_html::ContentKind::Markdown {
                        HtmlPreviewOverlay::new_markdown(title, body)
                    } else {
                        HtmlPreviewOverlay::new(title, body)
                    };
                    ov.source_url = source_url;
                    ui.push_overlay(Overlay::HtmlPreview(Box::new(ov)));
                } else if let Err(err) = result {
                    ui.error(format!("Failed to load attachment preview: {err}"));
                }
            }
            UiMsg::PreviewImageSniffedAsHtml {
                title,
                source_url,
                html,
            } => {
                if matches!(ui.overlays.last(), Some(Overlay::ImagePreview(_))) {
                    ui.pop_overlay();
                }
                let mut ov = HtmlPreviewOverlay::new(title, html);
                ov.source_url = source_url;
                ui.push_overlay(Overlay::HtmlPreview(Box::new(ov)));
                ui.info("Detected HTML content — opened in interactive HTML Preview");
            }
            UiMsg::HtmlServed(res) => match res {
                Ok(url) => {
                    self.last_served_html_url = Some(url.clone());
                    if let Some(Overlay::HtmlPreview(ov)) = ui.overlays.last_mut() {
                        ov.last_served_url = Some(url.clone());
                        if let Some(sess) = ov.session_mut() {
                            sess.last_status = Some(format!("Served at {url}"));
                        }
                    }
                    if !cfg!(test) {
                        if let Err(err) = open::that(&url) {
                            ui.error(format!("Served at {url} (browser open failed: {err})"));
                            return;
                        }
                    }
                    ui.success(format!("Opened HTML in browser: {url}"));
                }
                Err(err) => {
                    ui.error(format!("Failed to serve HTML locally: {err}"));
                }
            },
            UiMsg::AttachmentDownloaded { task_label, result } => match result {
                Ok(file) => {
                    ui.tasks.finish(&task_label, None);
                    ui.success(format!("Saved: {}", file.path.display()));
                    self.notify_desktop("Atlassian Download", &format!("Saved {}", file.filename));
                }
                Err(e) => {
                    ui.tasks.finish(&task_label, Some(e.clone()));
                    ui.error(format!("Download failed: {e}"));
                    self.notify_desktop("Atlassian Download Failed", &e);
                }
            },
            UiMsg::AttachmentUploaded {
                site_id,
                issue_key,
                page_id,
                result,
            } => self.handle_attachment_uploaded(ui, site_id, issue_key, page_id, result),
            // All other variants are routed by `handle_ui_msg`.
            _ => {}
        }
    }

    fn handle_attachment_uploaded(
        &mut self,
        ui: &mut UiState,
        site_id: String,
        issue_key: Option<String>,
        page_id: Option<String>,
        result: Result<Vec<AttachmentItem>, String>,
    ) {
        match result {
            Ok(uploaded) => {
                ui.tasks.finish("Upload attachment", None);
                ui.success("Attachment uploaded");
                self.notify_desktop("Atlassian Upload", "Attachment uploaded");
                if let Some(k) = issue_key {
                    let added_len = uploaded.len();
                    let mut reconciled_total: Option<usize> = None;
                    if self
                        .current_open_issue_identity()
                        .is_some_and(|(sid, cur_k)| {
                            sid.eq_ignore_ascii_case(&site_id) && cur_k == k
                        })
                    {
                        if let Some(ref mut detail) = self.active_issue {
                            for att in &uploaded {
                                let exists = !att.id.is_empty()
                                    && detail.attachments.iter().any(|e| e.id == att.id);
                                if !exists {
                                    detail.attachments.push(att.clone());
                                }
                            }
                            detail.summary.attachment_count = detail.attachments.len();
                            reconciled_total = Some(detail.attachments.len());
                            for overlay in &mut ui.overlays {
                                if let Overlay::Attachments(ov) = overlay {
                                    if ov.owner_label == detail.summary.key {
                                        ov.items = detail.attachments.clone();
                                    }
                                }
                            }
                        }
                        self.request_issue_detail_for_site(ui, Some(&site_id), &k);
                    }
                    self.for_each_local_issue_mut(Some(&site_id), &k, |it| {
                        if let Some(tot) = reconciled_total {
                            it.attachment_count = tot;
                        } else {
                            it.attachment_count = it.attachment_count.saturating_add(added_len);
                        }
                    });
                }
                if let Some(pid) = page_id {
                    if self
                        .current_open_page_identity()
                        .is_some_and(|(sid, cur_p)| {
                            sid.eq_ignore_ascii_case(&site_id) && cur_p == pid
                        })
                    {
                        if let Some(ref mut page) = self.active_page {
                            for att in &uploaded {
                                let exists = !att.id.is_empty()
                                    && page.attachments.iter().any(|e| e.id == att.id);
                                if !exists {
                                    page.attachments.push(att.clone());
                                }
                            }
                            for overlay in &mut ui.overlays {
                                if let Overlay::Attachments(ov) = overlay {
                                    if ov.owner_label == page.summary.title {
                                        ov.items = page.attachments.clone();
                                    }
                                }
                            }
                        }
                        self.request_page_detail_for_site(ui, Some(&site_id), &pid);
                    }
                }
            }
            Err(e) => {
                ui.tasks.finish("Upload attachment", Some(e.clone()));
                ui.error(format!("Upload failed: {e}"));
                self.notify_desktop("Atlassian Upload Failed", &e);
            }
        }
    }
}
