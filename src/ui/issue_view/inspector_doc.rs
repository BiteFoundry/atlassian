//! Issue Inspector document builder (breadcrumb, metadata, description, subtasks, links, attachments, comments).

use std::sync::Arc;

use bitefoundry_html::layout::{wrap_styled_spans, WrapPrefix};
use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
};
use unicode_width::UnicodeWidthStr;

use crate::{
    config::DensityMode,
    models::{IssueDetail, StatusCategory},
    ui::{
        app::{AppState, CachedLineHit, CachedRenderedDoc, SegmentedDocBuilder, UiState},
        doc_view::{pad_right_width, render_blocks_or_markdown_cached, truncate_width},
        hitmap::{ButtonId, HitTarget},
        theme::Theme,
    },
};

use super::inspector::issue_action_buttons;

type IssueLineHit = CachedLineHit;

const PREFIX_TAG_ISSUE_DESC: u8 = 2;
const PREFIX_TAG_ISSUE_COMMENT: u8 = 3;

pub fn build_issue_inspector_lines(
    detail: &IssueDetail,
    width: u16,
    app: &AppState,
    ui: &UiState,
    compact: bool,
) -> Vec<Line<'static>> {
    build_issue_inspector_doc(detail, width, app, ui, compact).to_vec()
}

pub(super) fn build_issue_inspector_doc(
    detail: &IssueDetail,
    width: u16,
    app: &AppState,
    ui: &UiState,
    compact: bool,
) -> CachedRenderedDoc {
    let is_compact = compact || app.config.density == DensityMode::Compact;
    let w = (width as usize).max(20);
    let mut doc = SegmentedDocBuilder::default();

    let action_row = append_header_and_action_bar(detail, w, compact, &ui.theme, &mut doc);
    append_metadata_section(detail, w, is_compact, &ui.theme, &mut doc);
    append_description_section(detail, w, is_compact, app, ui, &mut doc);
    append_subtasks_section(detail, w, is_compact, &ui.theme, &mut doc);
    append_links_section(detail, w, is_compact, &ui.theme, &mut doc);
    append_attachments_section(detail, w, is_compact, &ui.theme, &mut doc);
    append_comments_section(detail, w, is_compact, ui, &mut doc);

    doc.finish(action_row)
}

fn append_header_and_action_bar(
    detail: &IssueDetail,
    w: usize,
    compact: bool,
    theme: &Theme,
    doc: &mut SegmentedDocBuilder,
) -> usize {
    let s = &detail.summary;

    // 1. Breadcrumb
    let parent_crumb = s
        .parent_key
        .as_deref()
        .map(|p| format!("{p} / "))
        .unwrap_or_default();
    let (type_icon, type_color) = theme.issue_type_badge(&s.issue_type);
    doc.extend_lines(wrap_styled_spans(
        &[
            Span::styled(format!("{type_icon} "), Style::default().fg(type_color)),
            Span::styled(
                format!("{} / {}{}", s.project_key, parent_crumb, s.key),
                theme.muted_style(),
            ),
        ],
        w,
        WrapPrefix {
            first: &[Span::raw(" ")],
            cont: &[Span::raw("   ")],
        },
    ));

    // 2. Bold Summary
    doc.extend_lines(wrap_styled_spans(
        &[Span::styled(
            s.summary.clone(),
            Style::default().add_modifier(Modifier::BOLD),
        )],
        w,
        WrapPrefix {
            first: &[Span::raw(" ")],
            cont: &[Span::raw(" ")],
        },
    ));

    // 3. Action hint bar
    let action_row = doc.len();
    let action_bar = format!(
        " {}",
        issue_action_buttons(compact)
            .iter()
            .map(|(lbl, _)| *lbl)
            .collect::<Vec<_>>()
            .join(" ")
    );
    let action_style = if theme.no_color {
        Style::default().add_modifier(Modifier::DIM)
    } else {
        Style::default().fg(theme.accent_soft)
    };
    doc.push_line(Line::from(Span::styled(
        truncate_width(&action_bar, w),
        action_style,
    )));
    doc.push_line(Line::from(Span::styled(
        "─".repeat(w.min(120)),
        theme.subtle_style(),
    )));
    action_row
}

fn append_metadata_section(
    detail: &IssueDetail,
    w: usize,
    is_compact: bool,
    theme: &Theme,
    doc: &mut SegmentedDocBuilder,
) {
    let s = &detail.summary;
    // 4. 2-Column Metadata
    let (prio_icon, prio_color) = theme.priority_badge(s.priority.as_ref());
    let prio_name = s
        .priority
        .as_ref()
        .map(|p| p.name.as_str())
        .unwrap_or("Medium");
    let assignee = s
        .assignee
        .as_ref()
        .map(|u| u.display_name.as_str())
        .unwrap_or("Unassigned");
    let reporter = s
        .reporter
        .as_ref()
        .map(|u| u.display_name.as_str())
        .unwrap_or("-");
    let labels = if s.labels.is_empty() {
        "-".to_string()
    } else {
        s.labels.join(", ")
    };
    let sprint = s.sprint_name.as_deref().unwrap_or("-");
    let fix_v = if detail.fix_versions.is_empty() {
        "-".to_string()
    } else {
        detail.fix_versions.join(", ")
    };
    let pts = s
        .story_points
        .map(|p| format!("{p:.1}"))
        .unwrap_or_else(|| "-".to_string());

    let push_wrapped_meta = |doc: &mut SegmentedDocBuilder,
                             label: &str,
                             label_style: Style,
                             value_spans: Vec<Span<'static>>| {
        let first_pfx = [Span::styled(label.to_string(), label_style)];
        let cont_pfx = [Span::raw("  ")];
        doc.extend_lines(wrap_styled_spans(
            &value_spans,
            w,
            WrapPrefix {
                first: &first_pfx,
                cont: &cont_pfx,
            },
        ));
    };

    let status_span = theme.status_lozenge_span(&s.status.name, s.status.category);
    let prio_span = Span::styled(
        format!("{prio_icon} {prio_name}"),
        Style::default().fg(prio_color),
    );
    let stacked = w < 44;
    let status_prio_w = " Status: ".width()
        + status_span.content.width()
        + "   Priority: ".width()
        + prio_span.content.width();
    if !stacked && status_prio_w <= w {
        doc.push_line(Line::from(vec![
            Span::styled(" Status: ", theme.muted_style()),
            status_span,
            Span::raw("   "),
            Span::styled("Priority: ", theme.muted_style()),
            prio_span,
        ]));
    } else {
        push_wrapped_meta(doc, " Status: ", theme.muted_style(), vec![status_span]);
        push_wrapped_meta(doc, " Priority: ", theme.muted_style(), vec![prio_span]);
    }

    let col1_w = (w / 2).max(16);
    let col2_w = w.saturating_sub(col1_w);
    let mut push_meta_pair =
        |l_label: &str, l_val: &str, l_style: Style, r_label: &str, r_val: &str, r_style: Style| {
            let left_full = format!(" {l_label}{l_val}");
            let right_full = format!("{r_label}{r_val}");
            if !stacked && left_full.width() < col1_w && right_full.width() <= col2_w {
                doc.push_line(Line::from(vec![
                    Span::styled(pad_right_width(&left_full, col1_w), l_style),
                    Span::styled(right_full, r_style),
                ]));
            } else {
                push_wrapped_meta(
                    doc,
                    &format!(" {l_label}"),
                    theme.muted_style(),
                    vec![Span::styled(l_val.to_string(), l_style)],
                );
                push_wrapped_meta(
                    doc,
                    &format!(" {r_label}"),
                    theme.muted_style(),
                    vec![Span::styled(r_val.to_string(), r_style)],
                );
            }
        };

    push_meta_pair(
        "Assignee: ",
        assignee,
        Style::default(),
        "Reporter: ",
        reporter,
        theme.muted_style(),
    );
    push_meta_pair(
        "Sprint: ",
        sprint,
        Style::default(),
        "Story Points: ",
        &pts,
        Style::default(),
    );
    push_meta_pair(
        "Labels: ",
        &labels,
        Style::default(),
        "Fix Versions: ",
        &fix_v,
        theme.muted_style(),
    );
    push_wrapped_meta(
        doc,
        " Updated: ",
        theme.muted_style(),
        vec![Span::styled(s.updated_at.clone(), theme.muted_style())],
    );
    if !is_compact {
        doc.push_line(Line::from(""));
    }
}

fn append_description_section(
    detail: &IssueDetail,
    w: usize,
    is_compact: bool,
    app: &AppState,
    ui: &UiState,
    doc: &mut SegmentedDocBuilder,
) {
    let theme = &ui.theme;
    // 5. Description (cached per-section as Arc<[Line<'static>]>)
    doc.push_line(Line::from(Span::styled(
        " ▾ Description",
        theme.accent_style(),
    )));
    let desc_md = (!detail.description_markdown.trim().is_empty())
        .then_some(detail.description_markdown.as_str());
    let desc_seg = if detail.description_blocks.is_empty() && desc_md.is_none() {
        Arc::from([])
    } else {
        render_blocks_or_markdown_cached(
            &detail.description_blocks,
            desc_md,
            w as u16,
            theme,
            Some(&app.image_cache),
            ui.inline_images,
            ui.show_hrefs,
            &[Span::raw("  ")],
            PREFIX_TAG_ISSUE_DESC,
        )
    };
    if desc_seg.is_empty() && detail.description_blocks.is_empty() {
        doc.push_line(Line::from(Span::styled(
            "  (no description)",
            theme.muted_style(),
        )));
    } else {
        doc.push_segment(desc_seg);
    }
    if !is_compact {
        doc.push_line(Line::from(""));
    }
}

fn append_subtasks_section(
    detail: &IssueDetail,
    w: usize,
    is_compact: bool,
    theme: &Theme,
    doc: &mut SegmentedDocBuilder,
) {
    // 6. Subtasks
    if detail.subtasks.is_empty() {
        return;
    }
    doc.push_line(Line::from(Span::styled(
        format!(" ▾ Subtasks ({})", detail.subtasks.len()),
        theme.accent_style(),
    )));
    for (idx, st) in detail.subtasks.iter().enumerate() {
        let done = st.status.category == StatusCategory::Done;
        let chk = if done { "☑" } else { "☐" };
        let chk_col = if theme.no_color {
            ratatui::style::Color::Reset
        } else if done {
            theme.success
        } else {
            theme.fg_muted
        };
        let start_idx = doc.len();
        let wrapped = wrap_styled_spans(
            &[
                Span::styled(format!("{} ", st.key), theme.accent_style()),
                Span::raw(st.summary.clone()),
            ],
            w,
            WrapPrefix {
                first: &[Span::styled(
                    format!("  {chk} "),
                    Style::default().fg(chk_col),
                )],
                cont: &[Span::raw("    ")],
            },
        );
        for offset in 0..wrapped.len() {
            doc.push_hit(IssueLineHit {
                line_idx: start_idx + offset,
                x_offset: 0,
                width: None,
                target: HitTarget::DetailSubtask(idx),
            });
        }
        doc.extend_lines(wrapped);
    }
    if !is_compact {
        doc.push_line(Line::from(""));
    }
}

fn append_links_section(
    detail: &IssueDetail,
    w: usize,
    is_compact: bool,
    theme: &Theme,
    doc: &mut SegmentedDocBuilder,
) {
    // 7. Linked Issues & Linked Confluence Pages
    if detail.linked_issues.is_empty() && detail.linked_pages.is_empty() {
        return;
    }
    let link_hdr_style = if theme.no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default()
            .fg(theme.confluence_teal)
            .add_modifier(Modifier::BOLD)
    };
    doc.extend_lines(wrap_styled_spans(
        &[Span::styled(
            "▾ Linked Issues & Confluence Pages ([g] to jump)",
            link_hdr_style,
        )],
        w,
        WrapPrefix {
            first: &[Span::raw(" ")],
            cont: &[Span::raw("   ")],
        },
    ));
    for (idx, lp) in detail.linked_pages.iter().enumerate() {
        let start_idx = doc.len();
        let wrapped = wrap_styled_spans(
            &[
                Span::styled("[Confluence] ", link_hdr_style),
                Span::raw(lp.title.clone()),
            ],
            w,
            WrapPrefix {
                first: &[Span::raw("  ")],
                cont: &[Span::raw("    ")],
            },
        );
        for offset in 0..wrapped.len() {
            doc.push_hit(IssueLineHit {
                line_idx: start_idx + offset,
                x_offset: 0,
                width: None,
                target: HitTarget::DetailConfluenceLink(idx),
            });
        }
        doc.extend_lines(wrapped);
    }
    for (idx, li) in detail.linked_issues.iter().enumerate() {
        let start_idx = doc.len();
        let wrapped = wrap_styled_spans(
            &[
                Span::styled(format!("↳ {} ", li.relation_label), theme.muted_style()),
                Span::styled(format!("{} ", li.key), theme.accent_style()),
                theme.status_lozenge_span(&li.status.name, li.status.category),
                Span::raw(format!(" {}", li.summary)),
            ],
            w,
            WrapPrefix {
                first: &[Span::raw("  ")],
                cont: &[Span::raw("    ")],
            },
        );
        for offset in 0..wrapped.len() {
            doc.push_hit(IssueLineHit {
                line_idx: start_idx + offset,
                x_offset: 0,
                width: None,
                target: HitTarget::DetailIssueLink(idx),
            });
        }
        doc.extend_lines(wrapped);
    }
    if !is_compact {
        doc.push_line(Line::from(""));
    }
}

fn append_attachments_section(
    detail: &IssueDetail,
    w: usize,
    is_compact: bool,
    theme: &Theme,
    doc: &mut SegmentedDocBuilder,
) {
    // 8. Attachments
    if detail.attachments.is_empty() {
        return;
    }
    doc.extend_lines(wrap_styled_spans(
        &[Span::styled(
            format!(
                "▾ Attachments ({}) — [d] Download · [v] Preview",
                detail.attachments.len()
            ),
            theme.accent_style(),
        )],
        w,
        WrapPrefix {
            first: &[Span::raw(" ")],
            cont: &[Span::raw("   ")],
        },
    ));
    let file_style = if theme.no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.chip_fg)
    };
    for (idx, att) in detail.attachments.iter().enumerate() {
        let kb = (att.size / 1024).max(1);
        let start_idx = doc.len();
        let wrapped = wrap_styled_spans(
            &[
                Span::styled(att.filename.clone(), file_style),
                Span::styled(
                    format!(" ({kb} KB · {})", att.mime_type),
                    theme.muted_style(),
                ),
            ],
            w,
            WrapPrefix {
                first: &[Span::raw("  • ")],
                cont: &[Span::raw("    ")],
            },
        );
        for offset in 0..wrapped.len() {
            doc.push_hit(IssueLineHit {
                line_idx: start_idx + offset,
                x_offset: 0,
                width: None,
                target: HitTarget::Attachment(idx),
            });
        }
        doc.extend_lines(wrapped);
    }
    if !is_compact {
        doc.push_line(Line::from(""));
    }
}

fn append_comments_section(
    detail: &IssueDetail,
    w: usize,
    is_compact: bool,
    ui: &UiState,
    doc: &mut SegmentedDocBuilder,
) {
    let theme = &ui.theme;
    // 9. Comments Thread (each comment body cached independently as Arc<[Line<'static>]>)
    let comment_hdr_prefix = format!(" ▾ Comments ({}) — ", detail.comments.len());
    let comment_btn_lbl = "[c] Add Comment";
    if comment_hdr_prefix.width() + comment_btn_lbl.width() <= w {
        doc.push_hit(IssueLineHit {
            line_idx: doc.len(),
            x_offset: comment_hdr_prefix.width() as u16,
            width: Some(comment_btn_lbl.width() as u16),
            target: HitTarget::Button(ButtonId::Comment),
        });
        doc.push_line(Line::from(Span::styled(
            format!("{comment_hdr_prefix}{comment_btn_lbl}"),
            theme.accent_style(),
        )));
    } else {
        doc.extend_lines(wrap_styled_spans(
            &[Span::styled(
                format!("▾ Comments ({})", detail.comments.len()),
                theme.accent_style(),
            )],
            w,
            WrapPrefix {
                first: &[Span::raw(" ")],
                cont: &[Span::raw("   ")],
            },
        ));
        let btn_line_idx = doc.len();
        doc.push_hit(IssueLineHit {
            line_idx: btn_line_idx,
            x_offset: 3,
            width: Some(comment_btn_lbl.width() as u16),
            target: HitTarget::Button(ButtonId::Comment),
        });
        doc.extend_lines(wrap_styled_spans(
            &[Span::styled(comment_btn_lbl, theme.accent_style())],
            w,
            WrapPrefix {
                first: &[Span::raw("   ")],
                cont: &[Span::raw("   ")],
            },
        ));
    }
    if detail.comments.is_empty() {
        doc.push_line(Line::from(Span::styled(
            "  (no comments)",
            theme.muted_style(),
        )));
    } else {
        for c in &detail.comments {
            let author_style = if theme.no_color {
                Style::default().add_modifier(Modifier::BOLD)
            } else {
                Style::default()
                    .fg(theme.author(&c.author.display_name))
                    .add_modifier(Modifier::BOLD)
            };
            doc.push_line(Line::from(vec![
                Span::styled(format!("  {} ", c.author.display_name), author_style),
                Span::styled(c.created_at.clone(), theme.muted_style()),
            ]));
            let c_seg = render_blocks_or_markdown_cached(
                &c.blocks,
                Some(&c.body_markdown),
                w as u16,
                theme,
                None,
                false,
                ui.show_hrefs,
                &[Span::raw("    ")],
                PREFIX_TAG_ISSUE_COMMENT,
            );
            doc.push_segment(c_seg);
            if !is_compact {
                doc.push_line(Line::from(""));
            }
        }
    }
}
