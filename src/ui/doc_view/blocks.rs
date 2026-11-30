//! Block, inline, list, code-block, and table rendering helpers for `doc_view`.

use bitefoundry_html::layout::{
    pad_display_width, render_wrapped_table, TableAlign, TableBorder, TableSpec,
};
use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
};
use unicode_width::UnicodeWidthStr;

use crate::{
    img_preview::DecodedImageCache,
    models::{DocBlock, InlineNode, InlineStyle, PanelKind, TaskItem},
    ui::theme::Theme,
};

use super::{truncate_width, wrap_plain_text, wrap_spans_with_prefix};

/// Renders a slice of `InlineNode`s into styled `Span`s, optionally appending ` (https://...)` next to link labels.
pub fn inline_nodes_to_spans_with_hrefs(
    nodes: &[InlineNode],
    theme: &Theme,
    show_hrefs: bool,
) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    for node in nodes {
        match node {
            InlineNode::Text { text, style } => {
                spans.push(Span::styled(text.clone(), map_inline_style(style, theme)));
                if show_hrefs {
                    if let Some(url) = style
                        .link_url
                        .as_deref()
                        .map(str::trim)
                        .filter(|u| !u.is_empty())
                    {
                        if text.trim() != url {
                            spans.push(Span::styled(format!(" ({url})"), theme.muted_style()));
                        }
                    }
                }
            }
            InlineNode::Mention { display, .. } => {
                let label = if display.starts_with('@') {
                    display.clone()
                } else {
                    format!("@{display}")
                };
                let style = if theme.no_color {
                    Style::default().add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
                } else {
                    Style::default()
                        .bg(theme.mention_bg)
                        .fg(theme.mention_fg)
                        .add_modifier(Modifier::BOLD)
                };
                spans.push(Span::styled(format!(" {label} "), style));
            }
            InlineNode::StatusLozenge { text, category } => {
                spans.push(theme.status_lozenge_span(text, *category));
            }
            InlineNode::IssueRef { key } => {
                let style = if theme.no_color {
                    Style::default().add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                        .bg(theme.chip_bg)
                        .fg(theme.chip_fg)
                        .add_modifier(Modifier::BOLD)
                };
                spans.push(Span::styled(format!("[{key}]"), style));
            }
            InlineNode::PageRef { title, .. } => {
                let style = if theme.no_color {
                    Style::default().add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                        .bg(theme.wiki_chip_bg)
                        .fg(theme.confluence_teal)
                        .add_modifier(Modifier::BOLD)
                };
                spans.push(Span::styled(format!("[Wiki: {title}]"), style));
            }
            InlineNode::Emoji { text } => {
                spans.push(Span::raw(text.clone()));
            }
            InlineNode::HardBreak => {
                spans.push(Span::raw("\n"));
            }
        }
    }
    spans
}

fn map_inline_style(style: &InlineStyle, theme: &Theme) -> Style {
    let mut st = if theme.no_color {
        Style::default()
    } else {
        Style::default().fg(theme.fg_primary)
    };
    if style.bold {
        st = st.add_modifier(Modifier::BOLD);
    }
    if style.italic {
        st = st.add_modifier(Modifier::ITALIC);
    }
    if style.strike {
        st = st.add_modifier(Modifier::CROSSED_OUT);
    }
    if style.underline {
        st = st.add_modifier(Modifier::UNDERLINED);
    }
    if style.code {
        st = theme.code_style();
    }
    if style.link_url.is_some() {
        st = if theme.no_color {
            st.add_modifier(Modifier::UNDERLINED)
        } else {
            st.fg(theme.accent).add_modifier(Modifier::UNDERLINED)
        };
    }
    st
}

struct BlockRenderCtx<'a> {
    width: usize,
    theme: &'a Theme,
    image_cache: Option<&'a DecodedImageCache>,
    inline_images: bool,
    show_hrefs: bool,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_block_list(
    blocks: &[DocBlock],
    width: usize,
    theme: &Theme,
    image_cache: Option<&DecodedImageCache>,
    inline_images: bool,
    show_hrefs: bool,
    prefix: &[Span<'static>],
    out: &mut Vec<Line<'static>>,
) {
    let ctx = BlockRenderCtx {
        width,
        theme,
        image_cache,
        inline_images,
        show_hrefs,
    };
    render_blocks(&ctx, blocks, prefix, out);
}

fn render_blocks(
    ctx: &BlockRenderCtx<'_>,
    blocks: &[DocBlock],
    prefix: &[Span<'static>],
    out: &mut Vec<Line<'static>>,
) {
    let prefix_w: usize = prefix.iter().map(|s| s.content.width()).sum();
    let inner_w = ctx.width.saturating_sub(prefix_w);

    for (idx, block) in blocks.iter().enumerate() {
        let mut emit_trailing_gap = true;
        match block {
            DocBlock::Paragraph { spans } => render_paragraph_block(ctx, spans, prefix, out),
            DocBlock::Heading { level, spans } => {
                render_heading_block(ctx, *level, spans, inner_w, prefix, out);
            }
            DocBlock::BulletList { items } => {
                render_bullet_list(ctx, items, inner_w, prefix, out);
            }
            DocBlock::OrderedList { start, items } => {
                render_ordered_list(ctx, *start, items, inner_w, prefix, out);
            }
            DocBlock::TaskList { items } => render_task_list(ctx, items, prefix, out),
            DocBlock::CodeBlock { language, code } => {
                render_code_block(language.as_deref(), code, inner_w, ctx.theme, prefix, out);
            }
            DocBlock::Blockquote { blocks: inner } => {
                let mut bq_pfx = prefix.to_vec();
                bq_pfx.push(Span::styled("│ ", ctx.theme.subtle_style()));
                render_blocks(ctx, inner, &bq_pfx, out);
            }
            DocBlock::Panel {
                kind,
                title,
                blocks: inner,
            } => render_panel_block(ctx, *kind, title.as_deref(), inner, prefix, out),
            DocBlock::Expand {
                title,
                blocks: inner,
            } => render_expand_block(ctx, title, inner, prefix, out),
            DocBlock::Table { headers, rows } => {
                render_table(
                    headers,
                    rows,
                    ctx.width,
                    ctx.theme,
                    ctx.show_hrefs,
                    prefix,
                    out,
                );
            }
            DocBlock::Media {
                id_or_filename,
                alt,
                ..
            } => {
                emit_trailing_gap =
                    !render_media_block(ctx, id_or_filename, alt.as_deref(), prefix, out);
            }
            DocBlock::Rule => {
                let mut sp = prefix.to_vec();
                sp.push(Span::styled(
                    "─".repeat(inner_w.min(64)),
                    ctx.theme.subtle_style(),
                ));
                out.push(Line::from(sp));
            }
        }
        if emit_trailing_gap && idx + 1 < blocks.len() {
            out.push(Line::from(prefix.to_vec()));
        }
    }
}

fn render_paragraph_block(
    ctx: &BlockRenderCtx<'_>,
    spans: &[InlineNode],
    prefix: &[Span<'static>],
    out: &mut Vec<Line<'static>>,
) {
    let styled = inline_nodes_to_spans_with_hrefs(spans, ctx.theme, ctx.show_hrefs);
    let wrapped = wrap_spans_with_prefix(&styled, ctx.width, prefix, prefix);
    if wrapped.is_empty() {
        out.push(Line::from(prefix.to_vec()));
    } else {
        out.extend(wrapped);
    }
}

fn render_heading_block(
    ctx: &BlockRenderCtx<'_>,
    level: u8,
    spans: &[InlineNode],
    inner_w: usize,
    prefix: &[Span<'static>],
    out: &mut Vec<Line<'static>>,
) {
    let (pfx_str, style) = heading_style(level, ctx.theme);
    let mut h_spans = vec![Span::styled(pfx_str.to_string(), style)];
    for mut sp in inline_nodes_to_spans_with_hrefs(spans, ctx.theme, ctx.show_hrefs) {
        sp.style = sp.style.patch(style);
        h_spans.push(sp);
    }
    out.extend(wrap_spans_with_prefix(&h_spans, ctx.width, prefix, prefix));
    if level <= 2 {
        let rule_w = inner_w.min(48);
        let mut r_spans = prefix.to_vec();
        r_spans.push(Span::styled("─".repeat(rule_w), ctx.theme.subtle_style()));
        out.push(Line::from(r_spans));
    }
}

fn render_bullet_list(
    ctx: &BlockRenderCtx<'_>,
    items: &[Vec<DocBlock>],
    inner_w: usize,
    prefix: &[Span<'static>],
    out: &mut Vec<Line<'static>>,
) {
    let bullet_style = if ctx.theme.no_color {
        Style::default()
    } else {
        Style::default().fg(ctx.theme.accent)
    };
    for item in items {
        render_list_item(ctx, item, ("• ", "  ", bullet_style), inner_w, prefix, out);
    }
}

fn render_ordered_list(
    ctx: &BlockRenderCtx<'_>,
    start: usize,
    items: &[Vec<DocBlock>],
    inner_w: usize,
    prefix: &[Span<'static>],
    out: &mut Vec<Line<'static>>,
) {
    let num_style = ctx.theme.accent_style();
    for (i, item) in items.iter().enumerate() {
        let marker = format!("{}. ", start + i);
        let cont = " ".repeat(marker.width());
        render_list_item(ctx, item, (&marker, &cont, num_style), inner_w, prefix, out);
    }
}

fn render_task_list(
    ctx: &BlockRenderCtx<'_>,
    items: &[TaskItem],
    prefix: &[Span<'static>],
    out: &mut Vec<Line<'static>>,
) {
    for TaskItem { checked, content } in items {
        let (icon, icon_style) = if *checked {
            (
                "☑ ",
                if ctx.theme.no_color {
                    Style::default().add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                        .fg(ctx.theme.success)
                        .add_modifier(Modifier::BOLD)
                },
            )
        } else {
            ("☐ ", ctx.theme.muted_style())
        };
        let mut first_pfx = prefix.to_vec();
        first_pfx.push(Span::styled(icon, icon_style));
        let mut cont_pfx = prefix.to_vec();
        cont_pfx.push(Span::raw("  "));
        let mut spans = inline_nodes_to_spans_with_hrefs(content, ctx.theme, ctx.show_hrefs);
        if *checked {
            for sp in &mut spans {
                sp.style = ctx.theme.muted_style().add_modifier(Modifier::CROSSED_OUT);
            }
        }
        out.extend(wrap_spans_with_prefix(
            &spans, ctx.width, &first_pfx, &cont_pfx,
        ));
    }
}

fn render_panel_block(
    ctx: &BlockRenderCtx<'_>,
    kind: PanelKind,
    title: Option<&str>,
    inner: &[DocBlock],
    prefix: &[Span<'static>],
    out: &mut Vec<Line<'static>>,
) {
    let (color, icon, default_lbl) = ctx.theme.panel_meta(kind);
    let accent = if ctx.theme.no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(color).add_modifier(Modifier::BOLD)
    };
    let border_span = Span::styled("▌ ", accent);
    let mut panel_pfx = prefix.to_vec();
    panel_pfx.push(border_span);
    let title_text = title
        .filter(|t| !t.trim().is_empty())
        .unwrap_or(default_lbl);
    let title_spans = vec![Span::styled(format!("{icon} {title_text}"), accent)];
    out.extend(wrap_spans_with_prefix(
        &title_spans,
        ctx.width,
        &panel_pfx,
        &panel_pfx,
    ));
    render_blocks(ctx, inner, &panel_pfx, out);
}

fn render_expand_block(
    ctx: &BlockRenderCtx<'_>,
    title: &str,
    inner: &[DocBlock],
    prefix: &[Span<'static>],
    out: &mut Vec<Line<'static>>,
) {
    let mut first_hdr_pfx = prefix.to_vec();
    first_hdr_pfx.push(Span::styled("▾ ", ctx.theme.accent_style()));
    let mut exp_pfx = prefix.to_vec();
    exp_pfx.push(Span::styled("  ", ctx.theme.muted_style()));
    let title_spans = vec![Span::styled(title.to_string(), ctx.theme.accent_style())];
    out.extend(wrap_spans_with_prefix(
        &title_spans,
        ctx.width,
        &first_hdr_pfx,
        &exp_pfx,
    ));
    render_blocks(ctx, inner, &exp_pfx, out);
}

/// Returns `true` when an inline image was rendered directly (skipping the trailing blank gap).
fn render_media_block(
    ctx: &BlockRenderCtx<'_>,
    id_or_filename: &str,
    alt: Option<&str>,
    prefix: &[Span<'static>],
    out: &mut Vec<Line<'static>>,
) -> bool {
    let label = alt
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(id_or_filename);
    if ctx.inline_images {
        if let Some(cache) = ctx.image_cache {
            if let Some(img) = cache.get(id_or_filename) {
                for line in &img.lines {
                    let mut sp = prefix.to_vec();
                    sp.extend(line.spans.clone());
                    out.push(Line::from(sp));
                }
                return true;
            }
        }
    }
    let chip_style = if ctx.theme.no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default()
            .bg(ctx.theme.chip_bg)
            .fg(ctx.theme.chip_fg)
            .add_modifier(Modifier::BOLD)
    };
    let media_spans = vec![Span::styled(
        format!("[Image: {label} — press v to preview]"),
        chip_style,
    )];
    out.extend(wrap_spans_with_prefix(
        &media_spans,
        ctx.width,
        prefix,
        prefix,
    ));
    false
}

fn render_list_item(
    ctx: &BlockRenderCtx<'_>,
    item_blocks: &[DocBlock],
    marker_spec: (&str, &str, Style),
    inner_w: usize,
    prefix: &[Span<'static>],
    out: &mut Vec<Line<'static>>,
) {
    let (marker, cont_pad, marker_style) = marker_spec;
    let mut sub_out = Vec::new();
    let avail = inner_w.saturating_sub(marker.width()).max(2);
    let sub_ctx = BlockRenderCtx {
        width: avail,
        ..*ctx
    };
    render_blocks(&sub_ctx, item_blocks, &[], &mut sub_out);
    if sub_out.is_empty() {
        let mut sp = prefix.to_vec();
        sp.push(Span::styled(marker.to_string(), marker_style));
        out.push(Line::from(sp));
        return;
    }
    for (i, line) in sub_out.into_iter().enumerate() {
        let mut sp = prefix.to_vec();
        if i == 0 {
            sp.push(Span::styled(marker.to_string(), marker_style));
        } else {
            sp.push(Span::raw(cont_pad.to_string()));
        }
        sp.extend(line.spans);
        out.push(Line::from(sp));
    }
}

fn heading_style(level: u8, theme: &Theme) -> (&'static str, Style) {
    if theme.no_color {
        return match level {
            1 => (
                "H1 ",
                Style::default().add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
            ),
            2 => ("H2 ", Style::default().add_modifier(Modifier::BOLD)),
            3 => ("H3 ", Style::default().add_modifier(Modifier::BOLD)),
            4 => ("H4 ", Style::default().add_modifier(Modifier::BOLD)),
            5 => ("H5 ", Style::default().add_modifier(Modifier::BOLD)),
            _ => (
                "H6 ",
                Style::default().add_modifier(Modifier::DIM | Modifier::BOLD),
            ),
        };
    }
    match level {
        1 => (
            "H1 ",
            Style::default()
                .fg(theme.confluence_teal)
                .add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
        ),
        2 => (
            "H2 ",
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ),
        3 => (
            "H3 ",
            Style::default()
                .fg(theme.accent_soft)
                .add_modifier(Modifier::BOLD),
        ),
        4 => (
            "H4 ",
            Style::default()
                .fg(theme.purple)
                .add_modifier(Modifier::BOLD),
        ),
        5 => (
            "H5 ",
            Style::default()
                .fg(theme.amber)
                .add_modifier(Modifier::BOLD),
        ),
        _ => (
            "H6 ",
            Style::default()
                .fg(theme.fg_muted)
                .add_modifier(Modifier::BOLD),
        ),
    }
}

fn render_code_block(
    language: Option<&str>,
    code: &str,
    inner_w: usize,
    theme: &Theme,
    prefix: &[Span<'static>],
    out: &mut Vec<Line<'static>>,
) {
    let box_w = inner_w.min(96);
    if box_w < 6 {
        let code_spans = vec![Span::styled(code.to_string(), theme.code_style())];
        let total_w = prefix.iter().map(|s| s.content.width()).sum::<usize>() + inner_w;
        out.extend(wrap_spans_with_prefix(&code_spans, total_w, prefix, prefix));
        return;
    }
    let lang_label = language
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .unwrap_or("code");
    let max_lang_w = box_w.saturating_sub(5).max(1);
    let fitted_lang = truncate_width(lang_label, max_lang_w);
    let header_title = format!("─ {fitted_lang} ");
    let top_fill = box_w.saturating_sub(2 + header_title.width());
    let border_st = theme.subtle_style();
    let mut top = prefix.to_vec();
    top.push(Span::styled(
        format!("┌{header_title}{}┐", "─".repeat(top_fill)),
        border_st,
    ));
    out.push(Line::from(top));

    let code_inner_w = box_w.saturating_sub(4).max(2);
    for raw_line in code.lines() {
        let expanded = raw_line.replace('\t', "    ");
        let wrapped = wrap_plain_text(&expanded, code_inner_w);
        for seg in wrapped {
            let padded = pad_display_width(&seg, code_inner_w, TableAlign::Left);
            let mut row = prefix.to_vec();
            row.push(Span::styled("│ ", border_st));
            row.push(Span::styled(padded, theme.code_style()));
            row.push(Span::styled(" │", border_st));
            out.push(Line::from(row));
        }
    }
    if code.is_empty() {
        let mut row = prefix.to_vec();
        row.push(Span::styled("│ ", border_st));
        row.push(Span::styled(" ".repeat(code_inner_w), theme.code_style()));
        row.push(Span::styled(" │", border_st));
        out.push(Line::from(row));
    }

    let mut bottom = prefix.to_vec();
    bottom.push(Span::styled(
        format!("└{}┘", "─".repeat(box_w.saturating_sub(2))),
        border_st,
    ));
    out.push(Line::from(bottom));
}

fn render_table(
    headers: &[Vec<InlineNode>],
    rows: &[Vec<Vec<InlineNode>>],
    max_width: usize,
    theme: &Theme,
    show_hrefs: bool,
    prefix: &[Span<'static>],
    out: &mut Vec<Line<'static>>,
) {
    let header_spans: Vec<Vec<Span<'static>>> = headers
        .iter()
        .map(|cell| inline_nodes_to_spans_with_hrefs(cell, theme, show_hrefs))
        .collect();
    let row_spans: Vec<Vec<Vec<Span<'static>>>> = rows
        .iter()
        .map(|row| {
            row.iter()
                .map(|cell| inline_nodes_to_spans_with_hrefs(cell, theme, show_hrefs))
                .collect()
        })
        .collect();
    let cell_style = if theme.no_color {
        Style::default()
    } else {
        Style::default().fg(theme.fg_primary)
    };
    let spec = TableSpec {
        headers: &header_spans,
        rows: &row_spans,
        alignments: &[],
        border: TableBorder::Box,
        prefix,
        border_style: theme.subtle_style(),
        header_style: theme.accent_style(),
        cell_style,
    };
    out.extend(render_wrapped_table(&spec, max_width));
}
