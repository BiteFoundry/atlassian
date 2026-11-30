use scraper::{ElementRef, Html};

use crate::models::{DocBlock, InlineNode, InlineStyle, PanelKind};

use super::{
    decode_xhtml::{collect_raw_text, parse_storage_xhtml},
    markdown::{parse_markdown, InlineTarget, MdAstBuilder, MdContainer},
    render::{blocks_to_plain_text, inlines_to_plain_text},
};

impl MdAstBuilder {
    pub(super) fn try_consume_blockquote_callout_header(&mut self) -> bool {
        let is_unchecked_bq = matches!(
            self.stack.last(),
            Some(MdContainer::Blockquote {
                checked_callout: false,
                blocks,
                ..
            }) if blocks.is_empty()
        );
        if !is_unchecked_bq {
            return false;
        }
        let Some(InlineTarget::Paragraph {
            spans,
            only_image,
            saw_non_image,
        }) = self.inline_target.as_mut()
        else {
            return false;
        };
        let plain = inlines_to_plain_text(spans);
        let matched = parse_callout_header(plain.trim());
        if let Some(MdContainer::Blockquote {
            panel_meta,
            checked_callout,
            ..
        }) = self.stack.last_mut()
        {
            *checked_callout = true;
            if let Some((kind, title)) = matched {
                *panel_meta = Some((kind, title));
                spans.clear();
                *only_image = None;
                *saw_non_image = false;
                return true;
            }
        }
        false
    }

    pub(super) fn handle_inline_html(&mut self, raw: &str) {
        let trimmed = raw.trim();
        if trimmed.is_empty() || (trimmed.starts_with("<!--") && trimmed.ends_with("-->")) {
            return;
        }
        let Some(inner) = trimmed.strip_prefix('<').and_then(|s| s.strip_suffix('>')) else {
            self.push_text(raw);
            return;
        };
        let inner = inner.trim();
        let is_closing = inner.starts_with('/');
        let tag_body = inner.trim_start_matches('/').trim();
        let tag_name: String = tag_body
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == ':' || *c == '-')
            .collect::<String>()
            .to_ascii_lowercase();

        match (is_closing, tag_name.as_str()) {
            (false, "u") => self.underline_depth += 1,
            (true, "u") => self.underline_depth = self.underline_depth.saturating_sub(1),
            (false, "b" | "strong") => self.bold_depth += 1,
            (true, "b" | "strong") => self.bold_depth = self.bold_depth.saturating_sub(1),
            (false, "i" | "em") => self.italic_depth += 1,
            (true, "i" | "em") => self.italic_depth = self.italic_depth.saturating_sub(1),
            (false, "s" | "del" | "strike") => self.strike_depth += 1,
            (true, "s" | "del" | "strike") => {
                self.strike_depth = self.strike_depth.saturating_sub(1)
            }
            (false, "code") => self.code_depth += 1,
            (true, "code") => self.code_depth = self.code_depth.saturating_sub(1),
            (false, "br") => self.push_inline_node(InlineNode::HardBreak),
            (false, "a") => {
                let href = extract_inline_html_href(trimmed).unwrap_or_default();
                self.link_stack.push(href);
            }
            (true, "a") => {
                self.link_stack.pop();
            }
            (_, "style" | "script" | "noscript" | "details" | "summary") => {}
            _ => {
                self.push_inline_node(InlineNode::Text {
                    text: raw.to_string(),
                    style: self.current_style(),
                });
            }
        }
    }

    pub(super) fn handle_html_block(&mut self, raw: &str) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return;
        }
        if trimmed.starts_with("<!--") && trimmed.ends_with("-->") {
            return;
        }

        let lower = trimmed.to_ascii_lowercase();

        // Case 1: Closing `</details>` for an open `MdContainer::Expand` frame
        if lower.starts_with("</details") {
            if let Some(end_gt) = trimmed.find('>') {
                if matches!(self.stack.last(), Some(MdContainer::Expand { .. })) {
                    if let Some(MdContainer::Expand { title, blocks }) = self.stack.pop() {
                        self.push_block(DocBlock::Expand { title, blocks });
                    }
                    let rest = trimmed[end_gt + 1..].trim();
                    if !rest.is_empty() {
                        for b in parse_markdown(rest) {
                            self.push_block(b);
                        }
                    }
                    return;
                }
            }
        }

        // Case 2: Opening `<details...>` (either self-contained with `</details>` or split across blank lines)
        if lower.starts_with("<details") && trimmed[8..].starts_with(['>', ' ', '\t', '\n', '\r']) {
            if let Some(open_end) = trimmed.find('>') {
                if let Some((close_start, close_end)) =
                    find_matching_details_close(trimmed, open_end + 1)
                {
                    let inner = &trimmed[open_end + 1..close_start];
                    let (title, body) = extract_details_summary(inner);
                    let blocks = parse_markdown(body);
                    self.push_block(DocBlock::Expand { title, blocks });

                    let trailing = trimmed[close_end..].trim();
                    if !trailing.is_empty() {
                        for b in parse_markdown(trailing) {
                            self.push_block(b);
                        }
                    }
                    return;
                } else {
                    let inner = &trimmed[open_end + 1..];
                    let (title, body) = extract_details_summary(inner);
                    let initial_blocks = if body.trim().is_empty() {
                        Vec::new()
                    } else {
                        parse_markdown(body)
                    };
                    self.flush_list_item_tight_inlines();
                    self.stack.push(MdContainer::Expand {
                        title,
                        blocks: initial_blocks,
                    });
                    return;
                }
            }
        }

        // Case 3: Generic HTML block — delegate to sanitized `parse_storage_xhtml`
        for b in parse_storage_xhtml(trimmed) {
            self.push_block(b);
        }
    }
}

pub(super) fn flatten_task_item_inlines(blocks: Vec<DocBlock>) -> Vec<InlineNode> {
    let mut out = Vec::new();
    for (idx, block) in blocks.into_iter().enumerate() {
        if idx > 0 && !out.is_empty() {
            out.push(InlineNode::HardBreak);
        }
        match block {
            DocBlock::Paragraph { spans } | DocBlock::Heading { spans, .. } => out.extend(spans),
            other => {
                let text = blocks_to_plain_text(&[other]);
                if !text.trim().is_empty() {
                    out.push(InlineNode::Text {
                        text,
                        style: InlineStyle::default(),
                    });
                }
            }
        }
    }
    out
}

fn extract_inline_html_href(tag_html: &str) -> Option<String> {
    let frag = Html::parse_fragment(tag_html);
    for node in frag.root_element().descendants() {
        if let Some(el) = ElementRef::wrap(node) {
            if el.value().name().eq_ignore_ascii_case("a") {
                if let Some(href) = el.value().attr("href") {
                    let trimmed = href.trim();
                    if !trimmed.is_empty() {
                        return Some(trimmed.to_string());
                    }
                }
            }
        }
    }
    None
}

fn find_matching_details_close(raw: &str, search_from: usize) -> Option<(usize, usize)> {
    let lower = raw.to_ascii_lowercase();
    let mut depth = 1usize;
    let mut pos = search_from;
    while pos < lower.len() {
        let rest = &lower[pos..];
        let Some(rel_lt) = rest.find('<') else {
            break;
        };
        let tag_start = pos + rel_lt;
        let after = &lower[tag_start..];
        if after.starts_with("<details") && after[8..].starts_with(['>', ' ', '\t', '\n', '\r']) {
            depth += 1;
            pos = tag_start + 8;
        } else if after.starts_with("</details")
            && after[9..].starts_with(['>', ' ', '\t', '\n', '\r'])
        {
            depth -= 1;
            if depth == 0 {
                let close_gt = raw[tag_start..].find('>')?;
                return Some((tag_start, tag_start + close_gt + 1));
            }
            pos = tag_start + 9;
        } else {
            pos = tag_start + 1;
        }
    }
    None
}

fn extract_details_summary(inner: &str) -> (String, &str) {
    let lower = inner.to_ascii_lowercase();
    if let Some(sum_start) = lower.find("<summary") {
        let after_tag = &lower[sum_start + 8..];
        if after_tag.starts_with(['>', ' ', '\t', '\n', '\r']) {
            if let Some(rel_gt) = inner[sum_start..].find('>') {
                let content_start = sum_start + rel_gt + 1;
                if let Some(rel_close) = lower[content_start..].find("</summary") {
                    let close_start = content_start + rel_close;
                    if let Some(rel_close_gt) = inner[close_start..].find('>') {
                        let raw_title = &inner[content_start..close_start];
                        let frag = Html::parse_fragment(raw_title);
                        let title_text = collect_raw_text(frag.root_element()).trim().to_string();
                        let title = if title_text.is_empty() {
                            "Details".to_string()
                        } else {
                            title_text
                        };
                        let body = &inner[close_start + rel_close_gt + 1..];
                        return (title, body);
                    }
                }
            }
        }
    }
    ("Details".to_string(), inner)
}

fn parse_callout_header(line: &str) -> Option<(PanelKind, Option<String>)> {
    let upper_tags = [
        ("[!INFO]", PanelKind::Info),
        ("[!NOTE]", PanelKind::Note),
        ("[!WARNING]", PanelKind::Warning),
        ("[!TIP]", PanelKind::Success),
        ("[!SUCCESS]", PanelKind::Success),
        ("[!IMPORTANT]", PanelKind::Note),
        ("[!CAUTION]", PanelKind::Error),
        ("[!ERROR]", PanelKind::Error),
    ];
    let upper = line.to_ascii_uppercase();
    for (tag, kind) in upper_tags {
        if upper.starts_with(tag) {
            let rest = line[tag.len()..].trim();
            let title = if rest.is_empty() {
                None
            } else {
                Some(rest.to_string())
            };
            return Some((kind, title));
        }
    }
    None
}
