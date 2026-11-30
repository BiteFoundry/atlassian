//! Rich `DocBlock` -> styled `Vec<Line<'static>>` renderer (Unicode width-aware).

use std::{
    borrow::Cow,
    cell::RefCell,
    hash::{Hash, Hasher},
    sync::Arc,
};

use bitefoundry_html::layout::{
    pad_display_width, render_wrapped_table, wrap_styled_spans, TableAlign, TableBorder, TableSpec,
    WrapPrefix,
};
use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
};
use rustc_hash::{FxHashMap, FxHasher};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::{
    img_preview::DecodedImageCache,
    models::{DocBlock, InlineNode, InlineStyle, TaskItem},
    ui::theme::Theme,
};

pub use bitefoundry_tui_chrome::truncate_width;

/// Pads `text` on the right with spaces to reach at least `target_width` display columns.
pub fn pad_right_width(text: &str, target_width: usize) -> String {
    let w = text.width();
    if w >= target_width {
        text.to_string()
    } else {
        let mut out = String::with_capacity(text.len() + (target_width - w));
        out.push_str(text);
        for _ in 0..(target_width - w) {
            out.push(' ');
        }
        out
    }
}

/// Wraps plain text into lines of at most `max_width` display columns (CJK-aware, UTF-8 safe).
pub fn wrap_plain_text(text: &str, max_width: usize) -> Vec<String> {
    let w = max_width.max(1);
    let mut lines = Vec::new();
    for raw_line in text.split('\n') {
        let line = raw_line.trim_end_matches('\r');
        if line.is_empty() {
            lines.push(String::new());
            continue;
        }
        let mut current = String::new();
        let mut cur_w = 0usize;
        for ch in line.chars() {
            let cw = ch.width().unwrap_or(0);
            if cur_w + cw > w && !current.is_empty() {
                lines.push(std::mem::take(&mut current));
                cur_w = 0;
            }
            current.push(ch);
            cur_w += cw;
        }
        lines.push(current);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

pub(crate) fn blocks_or_markdown<'a>(
    blocks: &'a [DocBlock],
    markdown: Option<&str>,
) -> Cow<'a, [DocBlock]> {
    match markdown {
        Some(text) if blocks.is_empty() => Cow::Owned(crate::adf::parse_markdown(text)),
        _ => Cow::Borrowed(blocks),
    }
}

/// Renders a slice of `DocBlock`s into styled ratatui `Line`s wrapped to `width`.
pub fn render_blocks(
    blocks: &[DocBlock],
    width: u16,
    theme: &Theme,
    image_cache: Option<&DecodedImageCache>,
    inline_images: bool,
) -> Vec<Line<'static>> {
    render_blocks_with_options(blocks, width, theme, image_cache, inline_images, false)
}

/// Renders a slice of `DocBlock`s into styled ratatui `Line`s with optional inline `(href)` URL display.
pub fn render_blocks_with_options(
    blocks: &[DocBlock],
    width: u16,
    theme: &Theme,
    image_cache: Option<&DecodedImageCache>,
    inline_images: bool,
    show_hrefs: bool,
) -> Vec<Line<'static>> {
    render_blocks_with_prefix(
        blocks,
        width,
        theme,
        image_cache,
        inline_images,
        show_hrefs,
        &[],
    )
}

/// Renders a slice of `DocBlock`s into styled ratatui `Line`s with a leading `prefix` baked into
/// each line during wrapping (avoiding post-hoc `Vec::insert(0, ...)` shifts).
pub fn render_blocks_with_prefix(
    blocks: &[DocBlock],
    width: u16,
    theme: &Theme,
    image_cache: Option<&DecodedImageCache>,
    inline_images: bool,
    show_hrefs: bool,
    prefix: &[Span<'static>],
) -> Vec<Line<'static>> {
    if width == 0 {
        return Vec::new();
    }
    let w = width as usize;
    let mut out = Vec::new();
    render_block_list(
        blocks,
        w,
        theme,
        image_cache,
        inline_images,
        show_hrefs,
        prefix,
        &mut out,
    );
    // Trim trailing blank lines for tidy layout.
    let prefix_w: usize = prefix.iter().map(|s| s.content.width()).sum();
    while out
        .last()
        .is_some_and(|l| l.spans.is_empty() || l.width() <= prefix_w)
    {
        out.pop();
    }
    out
}

const SECTION_RENDER_CACHE_MAX: usize = 1024;
const SECTION_FLAG_INLINE_IMAGES: u8 = 1 << 0;
const SECTION_FLAG_SHOW_HREFS: u8 = 1 << 1;

/// Allocation-free theme signature covering every palette token read by rich document renderers.
pub(crate) fn theme_render_sig(theme: &Theme) -> u64 {
    let mut h = FxHasher::default();
    theme.no_color.hash(&mut h);
    theme.accent.hash(&mut h);
    theme.accent_soft.hash(&mut h);
    theme.bg_canvas.hash(&mut h);
    theme.fg_primary.hash(&mut h);
    theme.fg_muted.hash(&mut h);
    theme.border.hash(&mut h);
    theme.success.hash(&mut h);
    theme.warning.hash(&mut h);
    theme.error.hash(&mut h);
    theme.jira_cobalt.hash(&mut h);
    theme.confluence_teal.hash(&mut h);
    theme.note.hash(&mut h);
    theme.chip_bg.hash(&mut h);
    theme.chip_fg.hash(&mut h);
    theme.wiki_chip_bg.hash(&mut h);
    theme.mention_bg.hash(&mut h);
    theme.mention_fg.hash(&mut h);
    theme.code_bg.hash(&mut h);
    theme.lozenge_todo_bg.hash(&mut h);
    theme.lozenge_todo_fg.hash(&mut h);
    theme.lozenge_progress_bg.hash(&mut h);
    theme.lozenge_progress_fg.hash(&mut h);
    theme.lozenge_done_bg.hash(&mut h);
    theme.lozenge_done_fg.hash(&mut h);
    h.finish()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct SectionRenderKey {
    content_hash: u64,
    env_sig: u64,
    width: u16,
    prefix_tag: u8,
    flags: u8,
}

struct SectionRenderCache {
    entries: FxHashMap<SectionRenderKey, (u64, Arc<[Line<'static>]>)>,
    access_seq: u64,
}

impl SectionRenderCache {
    fn new() -> Self {
        Self {
            entries: FxHashMap::default(),
            access_seq: 0,
        }
    }

    fn next_seq(&mut self) -> u64 {
        self.access_seq = self.access_seq.wrapping_add(1);
        self.access_seq
    }

    fn get(&mut self, key: &SectionRenderKey) -> Option<Arc<[Line<'static>]>> {
        let seq = self.next_seq();
        let entry = self.entries.get_mut(key)?;
        entry.0 = seq;
        Some(Arc::clone(&entry.1))
    }

    fn insert(&mut self, key: SectionRenderKey, lines: Arc<[Line<'static>]>) {
        let seq = self.next_seq();
        self.entries.insert(key, (seq, lines));
        if self.entries.len() > SECTION_RENDER_CACHE_MAX {
            self.evict_half();
        }
    }

    fn evict_half(&mut self) {
        let target_keep = SECTION_RENDER_CACHE_MAX / 2;
        if self.entries.len() <= target_keep {
            return;
        }
        let mut seqs: Vec<u64> = self.entries.values().map(|(seq, _)| *seq).collect();
        let pivot_idx = seqs.len().saturating_sub(target_keep);
        let (_, pivot, _) = seqs.select_nth_unstable(pivot_idx);
        let cutoff = *pivot;
        self.entries.retain(|_, (seq, _)| *seq >= cutoff);
    }

    #[cfg(test)]
    fn clear(&mut self) {
        self.entries.clear();
    }
}

thread_local! {
    static SECTION_RENDER_CACHE: RefCell<SectionRenderCache> =
        RefCell::new(SectionRenderCache::new());
    #[cfg(test)]
    static SECTION_RENDER_MISSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn reset_section_render_cache_for_tests() {
    SECTION_RENDER_CACHE.with_borrow_mut(SectionRenderCache::clear);
    SECTION_RENDER_MISSES.set(0);
}

#[cfg(test)]
pub(crate) fn section_render_misses_for_tests() -> usize {
    SECTION_RENDER_MISSES.get()
}

/// Renders a document body or comment section through a bounded `FxHashMap` LRU cache so
/// single-comment additions or metadata edits reuse unchanged body/comment `Arc<[Line<'static>]>`
/// slices in O(1) without re-parsing Markdown or re-wrapping styled spans.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_blocks_or_markdown_cached(
    blocks: &[DocBlock],
    markdown: Option<&str>,
    width: u16,
    theme: &Theme,
    image_cache: Option<&DecodedImageCache>,
    inline_images: bool,
    show_hrefs: bool,
    prefix: &[Span<'static>],
    prefix_tag: u8,
) -> Arc<[Line<'static>]> {
    if width == 0 {
        return Arc::from([]);
    }

    let mut ch = FxHasher::default();
    if blocks.is_empty() {
        0u8.hash(&mut ch);
        markdown.unwrap_or("").hash(&mut ch);
    } else {
        1u8.hash(&mut ch);
        blocks.hash(&mut ch);
    }
    let content_hash = ch.finish();

    let mut eh = FxHasher::default();
    theme_render_sig(theme).hash(&mut eh);
    if inline_images {
        if let Some(cache) = image_cache {
            cache.len().hash(&mut eh);
            cache.total_bytes().hash(&mut eh);
        }
    }
    let env_sig = eh.finish();

    let mut flags = 0u8;
    if inline_images && image_cache.is_some() {
        flags |= SECTION_FLAG_INLINE_IMAGES;
    }
    if show_hrefs {
        flags |= SECTION_FLAG_SHOW_HREFS;
    }

    let key = SectionRenderKey {
        content_hash,
        env_sig,
        width,
        prefix_tag,
        flags,
    };

    if let Some(hit) = SECTION_RENDER_CACHE.with_borrow_mut(|cache| cache.get(&key)) {
        return hit;
    }

    #[cfg(test)]
    SECTION_RENDER_MISSES.set(SECTION_RENDER_MISSES.get() + 1);

    let resolved = blocks_or_markdown(blocks, markdown);
    let rendered: Arc<[Line<'static>]> = if resolved.is_empty() {
        Arc::from([])
    } else {
        Arc::from(render_blocks_with_prefix(
            &resolved,
            width,
            theme,
            image_cache,
            inline_images,
            show_hrefs,
            prefix,
        ))
    };

    SECTION_RENDER_CACHE.with_borrow_mut(|cache| cache.insert(key, Arc::clone(&rendered)));
    rendered
}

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

#[allow(clippy::too_many_arguments)]
fn render_block_list(
    blocks: &[DocBlock],
    width: usize,
    theme: &Theme,
    image_cache: Option<&DecodedImageCache>,
    inline_images: bool,
    show_hrefs: bool,
    prefix: &[Span<'static>],
    out: &mut Vec<Line<'static>>,
) {
    let prefix_w: usize = prefix.iter().map(|s| s.content.width()).sum();
    let inner_w = width.saturating_sub(prefix_w);

    for (idx, block) in blocks.iter().enumerate() {
        match block {
            DocBlock::Paragraph { spans } => {
                let styled = inline_nodes_to_spans_with_hrefs(spans, theme, show_hrefs);
                let wrapped = wrap_spans_with_prefix(&styled, width, prefix, prefix);
                if wrapped.is_empty() {
                    out.push(Line::from(prefix.to_vec()));
                } else {
                    out.extend(wrapped);
                }
                if idx + 1 < blocks.len() {
                    out.push(Line::from(prefix.to_vec()));
                }
            }
            DocBlock::Heading { level, spans } => {
                let (pfx_str, style) = heading_style(*level, theme);
                let mut h_spans = vec![Span::styled(pfx_str.to_string(), style)];
                for mut sp in inline_nodes_to_spans_with_hrefs(spans, theme, show_hrefs) {
                    sp.style = sp.style.patch(style);
                    h_spans.push(sp);
                }
                out.extend(wrap_spans_with_prefix(&h_spans, width, prefix, prefix));
                if *level <= 2 {
                    let rule_w = inner_w.min(48);
                    let mut r_spans = prefix.to_vec();
                    r_spans.push(Span::styled("─".repeat(rule_w), theme.subtle_style()));
                    out.push(Line::from(r_spans));
                }
                if idx + 1 < blocks.len() {
                    out.push(Line::from(prefix.to_vec()));
                }
            }
            DocBlock::BulletList { items } => {
                let bullet_style = if theme.no_color {
                    Style::default()
                } else {
                    Style::default().fg(theme.accent)
                };
                for item in items {
                    render_list_item(
                        item,
                        "• ",
                        "  ",
                        bullet_style,
                        inner_w,
                        theme,
                        image_cache,
                        inline_images,
                        show_hrefs,
                        prefix,
                        out,
                    );
                }
                if idx + 1 < blocks.len() {
                    out.push(Line::from(prefix.to_vec()));
                }
            }
            DocBlock::OrderedList { start, items } => {
                let num_style = theme.accent_style();
                for (i, item) in items.iter().enumerate() {
                    let marker = format!("{}. ", start + i);
                    let cont = " ".repeat(marker.width());
                    render_list_item(
                        item,
                        &marker,
                        &cont,
                        num_style,
                        inner_w,
                        theme,
                        image_cache,
                        inline_images,
                        show_hrefs,
                        prefix,
                        out,
                    );
                }
                if idx + 1 < blocks.len() {
                    out.push(Line::from(prefix.to_vec()));
                }
            }
            DocBlock::TaskList { items } => {
                for TaskItem { checked, content } in items {
                    let (icon, icon_style) = if *checked {
                        (
                            "☑ ",
                            if theme.no_color {
                                Style::default().add_modifier(Modifier::BOLD)
                            } else {
                                Style::default()
                                    .fg(theme.success)
                                    .add_modifier(Modifier::BOLD)
                            },
                        )
                    } else {
                        ("☐ ", theme.muted_style())
                    };
                    let mut first_pfx = prefix.to_vec();
                    first_pfx.push(Span::styled(icon, icon_style));
                    let mut cont_pfx = prefix.to_vec();
                    cont_pfx.push(Span::raw("  "));
                    let mut spans = inline_nodes_to_spans_with_hrefs(content, theme, show_hrefs);
                    if *checked {
                        for sp in &mut spans {
                            sp.style = theme.muted_style().add_modifier(Modifier::CROSSED_OUT);
                        }
                    }
                    out.extend(wrap_spans_with_prefix(&spans, width, &first_pfx, &cont_pfx));
                }
                if idx + 1 < blocks.len() {
                    out.push(Line::from(prefix.to_vec()));
                }
            }
            DocBlock::CodeBlock { language, code } => {
                render_code_block(language.as_deref(), code, inner_w, theme, prefix, out);
                if idx + 1 < blocks.len() {
                    out.push(Line::from(prefix.to_vec()));
                }
            }
            DocBlock::Blockquote { blocks: inner } => {
                let mut bq_pfx = prefix.to_vec();
                bq_pfx.push(Span::styled("│ ", theme.subtle_style()));
                render_block_list(
                    inner,
                    width,
                    theme,
                    image_cache,
                    inline_images,
                    show_hrefs,
                    &bq_pfx,
                    out,
                );
                if idx + 1 < blocks.len() {
                    out.push(Line::from(prefix.to_vec()));
                }
            }
            DocBlock::Panel {
                kind,
                title,
                blocks: inner,
            } => {
                let (color, icon, default_lbl) = theme.panel_meta(*kind);
                let accent = if theme.no_color {
                    Style::default().add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(color).add_modifier(Modifier::BOLD)
                };
                let border_span = Span::styled("▌ ", accent);
                let mut panel_pfx = prefix.to_vec();
                panel_pfx.push(border_span);
                let title_text = title
                    .as_deref()
                    .filter(|t| !t.trim().is_empty())
                    .unwrap_or(default_lbl);
                let title_spans = vec![Span::styled(format!("{icon} {title_text}"), accent)];
                out.extend(wrap_spans_with_prefix(
                    &title_spans,
                    width,
                    &panel_pfx,
                    &panel_pfx,
                ));

                render_block_list(
                    inner,
                    width,
                    theme,
                    image_cache,
                    inline_images,
                    show_hrefs,
                    &panel_pfx,
                    out,
                );
                if idx + 1 < blocks.len() {
                    out.push(Line::from(prefix.to_vec()));
                }
            }
            DocBlock::Expand {
                title,
                blocks: inner,
            } => {
                let mut first_hdr_pfx = prefix.to_vec();
                first_hdr_pfx.push(Span::styled("▾ ", theme.accent_style()));
                let mut exp_pfx = prefix.to_vec();
                exp_pfx.push(Span::styled("  ", theme.muted_style()));
                let title_spans = vec![Span::styled(title.clone(), theme.accent_style())];
                out.extend(wrap_spans_with_prefix(
                    &title_spans,
                    width,
                    &first_hdr_pfx,
                    &exp_pfx,
                ));

                render_block_list(
                    inner,
                    width,
                    theme,
                    image_cache,
                    inline_images,
                    show_hrefs,
                    &exp_pfx,
                    out,
                );
                if idx + 1 < blocks.len() {
                    out.push(Line::from(prefix.to_vec()));
                }
            }
            DocBlock::Table { headers, rows } => {
                render_table(headers, rows, width, theme, show_hrefs, prefix, out);
                if idx + 1 < blocks.len() {
                    out.push(Line::from(prefix.to_vec()));
                }
            }
            DocBlock::Media {
                id_or_filename,
                alt,
                ..
            } => {
                let label = alt
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(id_or_filename);
                if inline_images {
                    if let Some(cache) = image_cache {
                        if let Some(img) = cache.get(id_or_filename) {
                            for line in &img.lines {
                                let mut sp = prefix.to_vec();
                                sp.extend(line.spans.clone());
                                out.push(Line::from(sp));
                            }
                            continue;
                        }
                    }
                }
                let chip_style = if theme.no_color {
                    Style::default().add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                        .bg(theme.chip_bg)
                        .fg(theme.chip_fg)
                        .add_modifier(Modifier::BOLD)
                };
                let media_spans = vec![Span::styled(
                    format!("[Image: {label} — press v to preview]"),
                    chip_style,
                )];
                out.extend(wrap_spans_with_prefix(&media_spans, width, prefix, prefix));
                if idx + 1 < blocks.len() {
                    out.push(Line::from(prefix.to_vec()));
                }
            }
            DocBlock::Rule => {
                let mut sp = prefix.to_vec();
                sp.push(Span::styled(
                    "─".repeat(inner_w.min(64)),
                    theme.subtle_style(),
                ));
                out.push(Line::from(sp));
                if idx + 1 < blocks.len() {
                    out.push(Line::from(prefix.to_vec()));
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_list_item(
    item_blocks: &[DocBlock],
    marker: &str,
    cont_pad: &str,
    marker_style: Style,
    inner_w: usize,
    theme: &Theme,
    image_cache: Option<&DecodedImageCache>,
    inline_images: bool,
    show_hrefs: bool,
    prefix: &[Span<'static>],
    out: &mut Vec<Line<'static>>,
) {
    let mut sub_out = Vec::new();
    let avail = inner_w.saturating_sub(marker.width()).max(2);
    render_block_list(
        item_blocks,
        avail,
        theme,
        image_cache,
        inline_images,
        show_hrefs,
        &[],
        &mut sub_out,
    );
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

/// Wraps a sequence of styled spans into `Line<'static>`s fitting `width` display columns.
pub fn wrap_spans_with_prefix(
    spans: &[Span<'static>],
    width: usize,
    first_prefix: &[Span<'static>],
    cont_prefix: &[Span<'static>],
) -> Vec<Line<'static>> {
    wrap_styled_spans(
        spans,
        width,
        WrapPrefix {
            first: first_prefix,
            cont: cont_prefix,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{PanelKind, StatusCategory};

    fn lines_to_strings(lines: &[Line<'_>]) -> Vec<String> {
        lines
            .iter()
            .map(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .collect()
    }

    #[test]
    fn reader_uses_stored_blocks_and_keeps_markdown_fallback() {
        let fallback = blocks_or_markdown(&[], Some("Cached **plain** text"));
        assert!(matches!(&fallback, Cow::Owned(_)));
        let blocks = blocks_or_markdown(&fallback, Some("unused markdown"));
        assert!(matches!(&blocks, Cow::Borrowed(_)));
        assert_eq!(blocks.as_ptr(), fallback.as_ptr());
        let lines = render_blocks(&blocks, 80, &Theme::default(), None, false);
        assert_eq!(lines_to_strings(&lines), ["Cached plain text"]);
        assert!(
            lines[0]
                .spans
                .iter()
                .any(|s| s.content == "plain" && s.style.add_modifier.contains(Modifier::BOLD)),
            "expected bold span for `plain` in {:?}",
            lines[0].spans
        );
        assert!(blocks_or_markdown(&[], None).is_empty());
    }

    #[test]
    fn blocks_or_markdown_and_roundtrip_details_u() {
        let md = "## Heading\n**bold** and _italic_";
        let fallback = blocks_or_markdown(&[], Some(md));
        assert!(matches!(&fallback, Cow::Owned(_)));
        assert!(
            matches!(fallback.first(), Some(DocBlock::Heading { level: 2, .. })),
            "expected H2 heading block, got {fallback:?}"
        );
        let rendered = render_blocks(&fallback, 80, &Theme::default(), None, false);
        let text = lines_to_strings(&rendered).join("\n");
        assert!(text.contains("Heading"), "expected heading text:\n{text}");
        assert!(text.contains("bold"), "expected bold text:\n{text}");
        assert!(text.contains("italic"), "expected italic text:\n{text}");
        assert!(
            !text.contains("##"),
            "raw `##` leaked into rendered output:\n{text}"
        );
        assert!(
            !text.contains("**"),
            "raw `**` leaked into rendered output:\n{text}"
        );
        assert!(
            rendered.iter().flat_map(|l| &l.spans).any(|s| {
                s.content.contains("bold") && s.style.add_modifier.contains(Modifier::BOLD)
            }),
            "expected BOLD modifier on `bold`"
        );
        assert!(
            rendered.iter().flat_map(|l| &l.spans).any(|s| {
                s.content.contains("italic") && s.style.add_modifier.contains(Modifier::ITALIC)
            }),
            "expected ITALIC modifier on `italic`"
        );

        // <details><summary> + <u> underline round-trip
        let details_blocks =
            crate::adf::parse_markdown("<details><summary>More</summary><u>Under</u></details>");
        assert_eq!(
            details_blocks.len(),
            1,
            "expected single Expand block: {details_blocks:?}"
        );
        match &details_blocks[0] {
            DocBlock::Expand { title, blocks } => {
                assert_eq!(title, "More");
                assert!(
                    matches!(
                        blocks.as_slice(),
                        [DocBlock::Paragraph { spans }]
                            if spans.iter().any(|n| matches!(
                                n,
                                InlineNode::Text { text, style }
                                    if text == "Under" && style.underline
                            ))
                    ),
                    "expected underlined `Under` paragraph inside Expand, got {blocks:?}"
                );
            }
            other => panic!("expected DocBlock::Expand, got {other:?}"),
        }

        let roundtrip_md = crate::adf::blocks_to_markdown(&details_blocks);
        let reparsed = crate::adf::parse_markdown(&roundtrip_md);
        assert_eq!(
            reparsed, details_blocks,
            "round-trip mismatch for:\n{roundtrip_md}"
        );
    }

    #[test]
    fn renders_status_lozenge_panels_tables_and_code_blocks() {
        let theme = Theme::default();
        let blocks = vec![
            DocBlock::Paragraph {
                spans: vec![
                    InlineNode::Text {
                        text: "Current status: ".into(),
                        style: InlineStyle::default(),
                    },
                    InlineNode::StatusLozenge {
                        text: "In Review".into(),
                        category: StatusCategory::InProgress,
                    },
                ],
            },
            DocBlock::Panel {
                kind: PanelKind::Info,
                title: None,
                blocks: vec![DocBlock::Paragraph {
                    spans: vec![InlineNode::Text {
                        text: "Informational callout body".into(),
                        style: InlineStyle::default(),
                    }],
                }],
            },
            DocBlock::Panel {
                kind: PanelKind::Warning,
                title: Some("Caution".into()),
                blocks: vec![DocBlock::Paragraph {
                    spans: vec![InlineNode::Text {
                        text: "Verify before deploying".into(),
                        style: InlineStyle::default(),
                    }],
                }],
            },
            DocBlock::Table {
                headers: vec![
                    vec![InlineNode::Text {
                        text: "Key".into(),
                        style: InlineStyle::default(),
                    }],
                    vec![InlineNode::Text {
                        text: "Assignee".into(),
                        style: InlineStyle::default(),
                    }],
                ],
                rows: vec![vec![
                    vec![InlineNode::Text {
                        text: "ATL-1".into(),
                        style: InlineStyle::default(),
                    }],
                    vec![InlineNode::Text {
                        text: "Alice".into(),
                        style: InlineStyle::default(),
                    }],
                ]],
            },
            DocBlock::CodeBlock {
                language: Some("rust".into()),
                code: "fn main() {}".into(),
            },
        ];

        let rendered = render_blocks(&blocks, 80, &theme, None, false);
        let text = lines_to_strings(&rendered).join("\n");

        assert!(text.contains(" IN REVIEW "), "expected lozenge in:\n{text}");
        assert!(text.contains("▌ ℹ Info"), "expected info panel in:\n{text}");
        assert!(
            text.contains("▌ ⚠ Caution"),
            "expected warning panel in:\n{text}"
        );
        assert!(
            text.contains("┌"),
            "expected box-drawing table/code in:\n{text}"
        );
        assert!(
            text.contains("┬"),
            "expected table header separator in:\n{text}"
        );
        assert!(text.contains("│ ATL-1"), "expected table row in:\n{text}");
        assert!(
            text.contains("┌─ rust"),
            "expected code block header in:\n{text}"
        );
        assert!(
            text.contains("fn main() {}"),
            "expected code body in:\n{text}"
        );
    }

    #[test]
    fn wide_unicode_wrapping_and_truncation_never_split_utf8() {
        let s = "ＡＢＣＤＥＦＧＨＩＪ";
        let truncated = truncate_width(s, 7);
        assert!(truncated.width() <= 7);
        assert!(truncated.ends_with('…'));

        let wrapped = wrap_plain_text(s, 6);
        assert!(wrapped.iter().all(|l| l.width() <= 6));
        assert_eq!(wrapped.concat(), s);
    }

    #[test]
    fn show_hrefs_appends_url_next_to_link_labels() {
        let theme = Theme::default();
        let blocks = vec![DocBlock::Paragraph {
            spans: vec![
                InlineNode::Text {
                    text: "Read ".into(),
                    style: InlineStyle::default(),
                },
                InlineNode::Text {
                    text: "RFC-42".into(),
                    style: InlineStyle {
                        link_url: Some("https://acme.dev/rfc-42".into()),
                        ..Default::default()
                    },
                },
            ],
        }];

        let hidden = lines_to_strings(&render_blocks_with_options(
            &blocks, 100, &theme, None, false, false,
        ))
        .join("\n");
        assert!(hidden.contains("RFC-42"));
        assert!(!hidden.contains("https://acme.dev/rfc-42"));

        let shown = lines_to_strings(&render_blocks_with_options(
            &blocks, 100, &theme, None, false, true,
        ))
        .join("\n");
        assert!(shown.contains("RFC-42 (https://acme.dev/rfc-42)"));
    }

    #[test]
    fn narrow_drawer_wraps_bg_styled_code_wiki_mention_lozenge_and_blocks_losslessly() {
        let theme = Theme::midnight_dark();
        let code_45 = "very_long_inline_code_identifier_with_45_char";
        assert_eq!(code_45.len(), 45);
        let wiki_title = "긴 한글 문서 아키텍처 가이드";
        let mention_name = "hong_gildong_platform_engineering";
        let blocks = vec![
            DocBlock::Paragraph {
                spans: vec![
                    InlineNode::Text {
                        text: code_45.into(),
                        style: InlineStyle {
                            code: true,
                            ..Default::default()
                        },
                    },
                    InlineNode::Text {
                        text: " ".into(),
                        style: InlineStyle::default(),
                    },
                    InlineNode::PageRef {
                        page_id: "100".into(),
                        title: wiki_title.into(),
                    },
                    InlineNode::Text {
                        text: " ".into(),
                        style: InlineStyle::default(),
                    },
                    InlineNode::Mention {
                        id: "u1".into(),
                        display: mention_name.into(),
                    },
                    InlineNode::Text {
                        text: " ".into(),
                        style: InlineStyle::default(),
                    },
                    InlineNode::StatusLozenge {
                        text: "WAITING FOR EXTERNAL REVIEW".into(),
                        category: StatusCategory::InProgress,
                    },
                ],
            },
            DocBlock::Panel {
                kind: PanelKind::Warning,
                title: Some(
                    "긴 한글 경고 패널 제목이 26컬럼 드로어에서 안전하게 줄바꿈됩니다".into(),
                ),
                blocks: vec![],
            },
            DocBlock::Expand {
                title: "접기 펼치기 긴 제목 테스트 26컬럼 폭 불변식 검증".into(),
                blocks: vec![],
            },
            DocBlock::Media {
                id_or_filename: "architecture-overview-diagram-v2.png".into(),
                alt: Some("아키텍처 다이어그램 미리보기".into()),
                url: None,
            },
        ];

        let rendered = render_blocks(&blocks, 26, &theme, None, false);
        for (i, line) in rendered.iter().enumerate() {
            assert!(
                line.width() <= 26,
                "line {i} exceeded width 26 (width={}): {:?}",
                line.width(),
                line
            );
        }

        // Collapse whitespace and check lossless preservation of all bg-styled tokens & block titles.
        let compact: String = lines_to_strings(&rendered)
            .join("")
            .chars()
            .filter(|c| !c.is_whitespace() && *c != '▌' && *c != '▾')
            .collect();
        assert!(
            compact.contains(code_45),
            "45-char inline code lost:\n{compact}"
        );
        for tok in ["[Wiki:", "긴", "한글", "문서", "아키텍처", "가이드]"] {
            assert!(
                compact.contains(tok),
                "wiki chip token `{tok}` lost:\n{compact}"
            );
        }
        assert!(
            compact.contains(&format!("@{mention_name}")),
            "mention lost:\n{compact}"
        );
        assert!(
            compact.contains("WAITINGFOREXTERNALREVIEW"),
            "status lozenge lost:\n{compact}"
        );
        assert!(
            compact.contains("26컬럼드로어에서안전하게줄바꿈됩니다"),
            "panel title lost:\n{compact}"
        );
        assert!(
            compact.contains("접기펼치기긴제목테스트"),
            "expand title lost:\n{compact}"
        );
        assert!(
            compact.contains("아키텍처다이어그램미리보기"),
            "media chip lost:\n{compact}"
        );
    }

    #[test]
    fn table_preserves_hard_break_multiline_cells_and_fits_six_columns_in_40_cols() {
        let theme = Theme::midnight_dark();

        // 1. HardBreak splits cell content across distinct rendered lines while preserving style.
        let hb_blocks = vec![DocBlock::Table {
            headers: vec![
                vec![InlineNode::Text {
                    text: "항목".into(),
                    style: InlineStyle::default(),
                }],
                vec![InlineNode::Text {
                    text: "내용".into(),
                    style: InlineStyle::default(),
                }],
            ],
            rows: vec![vec![
                vec![InlineNode::Text {
                    text: "배포".into(),
                    style: InlineStyle::default(),
                }],
                vec![
                    InlineNode::Text {
                        text: "ALPHA_LINE_1".into(),
                        style: InlineStyle {
                            bold: true,
                            ..Default::default()
                        },
                    },
                    InlineNode::HardBreak,
                    InlineNode::Text {
                        text: "BETA_LINE_2".into(),
                        style: InlineStyle::default(),
                    },
                ],
            ]],
        }];
        let hb_lines = render_blocks(&hb_blocks, 48, &theme, None, false);
        assert!(hb_lines.iter().all(|l| l.width() <= 48));
        let hb_strings = lines_to_strings(&hb_lines);
        let row1 = hb_strings
            .iter()
            .position(|l| l.contains("ALPHA_LINE_1"))
            .expect("ALPHA_LINE_1 present");
        let row2 = hb_strings
            .iter()
            .position(|l| l.contains("BETA_LINE_2"))
            .expect("BETA_LINE_2 present");
        assert_ne!(
            row1,
            row2,
            "InlineNode::HardBreak must split onto separate lines:\n{}",
            hb_strings.join("\n")
        );
        assert!(
            hb_lines[row1]
                .spans
                .iter()
                .any(|s| s.content.contains("ALPHA_LINE_1")
                    && s.style.add_modifier.contains(Modifier::BOLD)),
            "expected BOLD style preserved in table cell"
        );

        // 2. 6-column table fits strictly within width = 40 without losing any cell data.
        let six_col_blocks = vec![DocBlock::Table {
            headers: ["C1", "C2", "C3", "C4", "C5", "C6"]
                .into_iter()
                .map(|h| {
                    vec![InlineNode::Text {
                        text: h.into(),
                        style: InlineStyle::default(),
                    }]
                })
                .collect(),
            rows: vec![vec![
                vec![InlineNode::Text {
                    text: "K1".into(),
                    style: InlineStyle::default(),
                }],
                vec![InlineNode::Text {
                    text: "한글".into(),
                    style: InlineStyle::default(),
                }],
                vec![InlineNode::Text {
                    text: "V3".into(),
                    style: InlineStyle::default(),
                }],
                vec![InlineNode::Text {
                    text: "V4".into(),
                    style: InlineStyle::default(),
                }],
                vec![InlineNode::Text {
                    text: "V5".into(),
                    style: InlineStyle::default(),
                }],
                vec![InlineNode::Text {
                    text: "LASTCOL".into(),
                    style: InlineStyle::default(),
                }],
            ]],
        }];
        let rendered = render_blocks(&six_col_blocks, 40, &theme, None, false);
        for (i, line) in rendered.iter().enumerate() {
            assert!(
                line.width() <= 40,
                "6-col table line {i} exceeded 40 cols (width={}): {:?}",
                line.width(),
                line
            );
        }
        let compact: String = lines_to_strings(&rendered)
            .join("")
            .chars()
            .filter(|c| !c.is_whitespace() && !"┌┬┐├┼┤└┴┘│─:".contains(*c))
            .collect();
        for expected in [
            "C1", "C2", "C3", "C4", "C5", "C6", "K1", "한글", "V3", "V4", "V5", "LASTCOL",
        ] {
            assert!(
                compact.contains(expected),
                "6-col table lost `{expected}` in:\n{}",
                lines_to_strings(&rendered).join("\n")
            );
        }
    }
}
