use serde_json::Value;

use crate::models::{DocBlock, InlineNode, PanelKind, TocEntry};

use super::{decode_adf::parse_adf_inlines, markdown::parse_md_inlines};

/// Renders `DocBlock`s back to clean GitHub-Flavored Markdown (for CLI output, `$EDITOR` round-trip, and FTS5 indexing).
pub fn blocks_to_markdown(blocks: &[DocBlock]) -> String {
    let (md, _) = render_markdown_with_toc(blocks);
    md
}

/// Renders `DocBlock`s to plain searchable text.
pub fn blocks_to_plain_text(blocks: &[DocBlock]) -> String {
    let mut parts = Vec::new();
    collect_plain_text_blocks(blocks, &mut parts);
    parts.join("\n")
}

/// Extracts the TOC plain display title and `view` Markdown display title for an ADF heading node
/// using the same inline renderer as `extract_toc` and `blocks_to_markdown`.
pub(crate) fn adf_heading_display_variants(node: &Value) -> Option<(String, String)> {
    let content = node.get("content")?.as_array()?;
    let spans = parse_adf_inlines(content);
    let plain = inlines_to_plain_text(&spans).trim().to_string();
    let markdown = inlines_to_markdown(&spans).trim().to_string();
    Some((plain, markdown))
}

/// Normalizes a Markdown heading string into its visible inline plain text using the same inline
/// parser/renderer as `view`.
pub(crate) fn normalize_markdown_heading_text(raw: &str) -> String {
    let spans = parse_md_inlines(raw.trim());
    inlines_to_plain_text(&spans).trim().to_string()
}

/// Extracts Table of Contents (`H1`–`H6`) entries from `DocBlock`s with cumulative `line_hint`.
pub fn extract_toc(blocks: &[DocBlock]) -> Vec<TocEntry> {
    let (_, toc) = render_markdown_with_toc(blocks);
    toc
}

fn render_markdown_with_toc(blocks: &[DocBlock]) -> (String, Vec<TocEntry>) {
    let mut lines: Vec<String> = Vec::new();
    let mut toc: Vec<TocEntry> = Vec::new();
    render_blocks_to_lines(blocks, &mut lines, &mut toc, "");
    (lines.join("\n"), toc)
}

fn render_blocks_to_lines(
    blocks: &[DocBlock],
    lines: &mut Vec<String>,
    toc: &mut Vec<TocEntry>,
    prefix: &str,
) {
    for (idx, block) in blocks.iter().enumerate() {
        if idx > 0 {
            lines.push(prefix.trim_end().to_string());
        }
        match block {
            DocBlock::Paragraph { spans } => {
                let text = inlines_to_markdown(spans);
                for line in text.split('\n') {
                    lines.push(format!("{prefix}{line}"));
                }
            }
            DocBlock::Heading { level, spans } => {
                let hashes = "#".repeat((*level).clamp(1, 6) as usize);
                let line_hint = lines.len();
                let plain_title = inlines_to_plain_text(spans).trim().to_string();
                toc.push(TocEntry {
                    level: *level,
                    text: plain_title,
                    line_hint,
                });
                let rendered = inlines_to_markdown(spans);
                lines.push(format!("{prefix}{hashes} {rendered}"));
            }
            DocBlock::BulletList { items } => {
                for item in items {
                    render_list_item(item, "- ", "  ", prefix, lines, toc);
                }
            }
            DocBlock::OrderedList { start, items } => {
                for (offset, item) in items.iter().enumerate() {
                    let marker = format!("{}. ", start + offset);
                    let indent = " ".repeat(marker.len());
                    render_list_item(item, &marker, &indent, prefix, lines, toc);
                }
            }
            DocBlock::TaskList { items } => {
                for item in items {
                    let box_str = if item.checked { "[x]" } else { "[ ]" };
                    let rendered = inlines_to_markdown(&item.content);
                    lines.push(format!("{prefix}- {box_str} {rendered}"));
                }
            }
            DocBlock::CodeBlock { language, code } => {
                let fence = if code.contains("```") { "````" } else { "```" };
                let lang = language.as_deref().unwrap_or("");
                lines.push(format!("{prefix}{fence}{lang}"));
                for code_line in code.lines() {
                    lines.push(format!("{prefix}{code_line}"));
                }
                if code.is_empty() {
                    lines.push(prefix.to_string());
                }
                lines.push(format!("{prefix}{fence}"));
            }
            DocBlock::Blockquote { blocks: inner } => {
                let quote_prefix = format!("{prefix}> ");
                render_blocks_to_lines(inner, lines, toc, &quote_prefix);
            }
            DocBlock::Panel {
                kind,
                title,
                blocks: inner,
            } => {
                let tag = match kind {
                    PanelKind::Info => "[!INFO]",
                    PanelKind::Note => "[!NOTE]",
                    PanelKind::Warning => "[!WARNING]",
                    PanelKind::Success => "[!TIP]",
                    PanelKind::Error => "[!CAUTION]",
                };
                if let Some(t) = title.as_deref().filter(|s| !s.trim().is_empty()) {
                    lines.push(format!("{prefix}> {tag} {t}"));
                } else {
                    lines.push(format!("{prefix}> {tag}"));
                }
                if !inner.is_empty() {
                    let quote_prefix = format!("{prefix}> ");
                    render_blocks_to_lines(inner, lines, toc, &quote_prefix);
                }
            }
            DocBlock::Expand {
                title,
                blocks: inner,
            } => {
                lines.push(format!("{prefix}<details><summary>{title}</summary>"));
                lines.push(prefix.trim_end().to_string());
                render_blocks_to_lines(inner, lines, toc, prefix);
                lines.push(prefix.trim_end().to_string());
                lines.push(format!("{prefix}</details>"));
            }
            DocBlock::Table { headers, rows } => {
                let col_count = headers
                    .len()
                    .max(rows.iter().map(Vec::len).max().unwrap_or(0));
                if col_count > 0 {
                    let hdr_cells: Vec<String> = (0..col_count)
                        .map(|c| {
                            headers
                                .get(c)
                                .map(|s| escape_table_cell(&inlines_to_markdown(s)))
                                .unwrap_or_default()
                        })
                        .collect();
                    lines.push(format!("{prefix}| {} |", hdr_cells.join(" | ")));
                    let sep: Vec<&str> = vec!["---"; col_count];
                    lines.push(format!("{prefix}| {} |", sep.join(" | ")));
                    for row in rows {
                        let row_cells: Vec<String> = (0..col_count)
                            .map(|c| {
                                row.get(c)
                                    .map(|s| escape_table_cell(&inlines_to_markdown(s)))
                                    .unwrap_or_default()
                            })
                            .collect();
                        lines.push(format!("{prefix}| {} |", row_cells.join(" | ")));
                    }
                }
            }
            DocBlock::Media {
                id_or_filename,
                alt,
                url,
            } => {
                let label = alt.as_deref().unwrap_or(id_or_filename);
                let target = url.as_deref().unwrap_or(id_or_filename);
                lines.push(format!("{prefix}![{label}]({target})"));
            }
            DocBlock::Rule => {
                lines.push(format!("{prefix}---"));
            }
        }
    }
}

fn render_list_item(
    item_blocks: &[DocBlock],
    first_marker: &str,
    cont_indent: &str,
    prefix: &str,
    lines: &mut Vec<String>,
    toc: &mut Vec<TocEntry>,
) {
    if item_blocks.is_empty() {
        lines.push(format!("{prefix}{first_marker}"));
        return;
    }
    let mut sub_lines = Vec::new();
    render_blocks_to_lines(item_blocks, &mut sub_lines, toc, "");
    for (idx, sub_line) in sub_lines.into_iter().enumerate() {
        if idx == 0 {
            lines.push(format!("{prefix}{first_marker}{sub_line}"));
        } else if sub_line.is_empty() {
            lines.push(prefix.trim_end().to_string());
        } else {
            lines.push(format!("{prefix}{cont_indent}{sub_line}"));
        }
    }
}

fn escape_table_cell(s: &str) -> String {
    s.replace('\n', " ").replace('|', "\\|")
}

fn max_consecutive_backticks(s: &str) -> usize {
    let mut best = 0usize;
    let mut cur = 0usize;
    for ch in s.chars() {
        if ch == '`' {
            cur += 1;
            best = best.max(cur);
        } else {
            cur = 0;
        }
    }
    best
}

fn inlines_to_markdown(spans: &[InlineNode]) -> String {
    let mut out = String::new();
    for node in spans {
        match node {
            InlineNode::Text { text, style } => {
                let mut formatted = if style.code {
                    let max_ticks = max_consecutive_backticks(text);
                    if max_ticks == 0 {
                        format!("`{text}`")
                    } else {
                        let fence = "`".repeat(max_ticks + 1);
                        format!("{fence} {text} {fence}")
                    }
                } else {
                    text.clone()
                };
                if style.bold {
                    formatted = format!("**{formatted}**");
                }
                if style.italic {
                    formatted = format!("*{formatted}*");
                }
                if style.strike {
                    formatted = format!("~~{formatted}~~");
                }
                if style.underline && !style.code {
                    formatted = format!("<u>{formatted}</u>");
                }
                if let Some(ref url) = style.link_url {
                    formatted = format!("[{formatted}]({url})");
                }
                out.push_str(&formatted);
            }
            InlineNode::Mention { display, .. } => {
                out.push('@');
                out.push_str(display.trim_start_matches('@'));
            }
            InlineNode::StatusLozenge { text, .. } => {
                out.push('[');
                out.push_str(text);
                out.push(']');
            }
            InlineNode::IssueRef { key } => {
                out.push_str(key);
            }
            InlineNode::PageRef { page_id, title } => {
                if title.trim().is_empty() || title == page_id {
                    out.push_str(&format!("[page:{page_id}](/pages/{page_id})"));
                } else {
                    out.push_str(&format!("[{title}](/pages/{page_id})"));
                }
            }
            InlineNode::Emoji { text } => out.push_str(text),
            InlineNode::HardBreak => out.push('\n'),
        }
    }
    out
}

pub(super) fn inlines_to_plain_text(spans: &[InlineNode]) -> String {
    let mut out = String::new();
    for node in spans {
        match node {
            InlineNode::Text { text, .. } => out.push_str(text),
            InlineNode::Mention { display, .. } => {
                out.push('@');
                out.push_str(display.trim_start_matches('@'));
            }
            InlineNode::StatusLozenge { text, .. } => out.push_str(text),
            InlineNode::IssueRef { key } => out.push_str(key),
            InlineNode::PageRef { title, page_id } => {
                if title.trim().is_empty() {
                    out.push_str(page_id);
                } else {
                    out.push_str(title);
                }
            }
            InlineNode::Emoji { text } => out.push_str(text),
            InlineNode::HardBreak => out.push('\n'),
        }
    }
    out
}

fn collect_plain_text_blocks(blocks: &[DocBlock], parts: &mut Vec<String>) {
    for block in blocks {
        match block {
            DocBlock::Paragraph { spans } | DocBlock::Heading { spans, .. } => {
                let t = inlines_to_plain_text(spans);
                if !t.trim().is_empty() {
                    parts.push(t);
                }
            }
            DocBlock::BulletList { items } | DocBlock::OrderedList { items, .. } => {
                for item in items {
                    collect_plain_text_blocks(item, parts);
                }
            }
            DocBlock::TaskList { items } => {
                for item in items {
                    let t = inlines_to_plain_text(&item.content);
                    if !t.trim().is_empty() {
                        parts.push(t);
                    }
                }
            }
            DocBlock::CodeBlock { code, .. } => {
                if !code.trim().is_empty() {
                    parts.push(code.clone());
                }
            }
            DocBlock::Blockquote { blocks: inner } => {
                collect_plain_text_blocks(inner, parts);
            }
            DocBlock::Panel {
                title,
                blocks: inner,
                ..
            } => {
                if let Some(t) = title.as_deref().filter(|s| !s.trim().is_empty()) {
                    parts.push(t.to_string());
                }
                collect_plain_text_blocks(inner, parts);
            }
            DocBlock::Expand {
                title,
                blocks: inner,
            } => {
                if !title.trim().is_empty() {
                    parts.push(title.clone());
                }
                collect_plain_text_blocks(inner, parts);
            }
            DocBlock::Table { headers, rows } => {
                if !headers.is_empty() {
                    let row_str: Vec<String> =
                        headers.iter().map(|c| inlines_to_plain_text(c)).collect();
                    parts.push(row_str.join(" "));
                }
                for row in rows {
                    let row_str: Vec<String> =
                        row.iter().map(|c| inlines_to_plain_text(c)).collect();
                    parts.push(row_str.join(" "));
                }
            }
            DocBlock::Media {
                id_or_filename,
                alt,
                ..
            } => {
                parts.push(alt.as_deref().unwrap_or(id_or_filename).to_string());
            }
            DocBlock::Rule => {}
        }
    }
}
