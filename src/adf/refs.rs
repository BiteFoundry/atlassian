use std::{collections::HashSet, sync::OnceLock};

use regex::Regex;

use crate::models::{CrossRefTarget, DocBlock, InlineNode, InlineStyle};

fn issue_key_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[A-Z][A-Z0-9_]{1,15}-\d+").expect("valid issue key regex"))
}

fn browse_issue_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"/browse/([A-Z][A-Z0-9_]{1,15}-\d+)").expect("valid browse regex")
    })
}

fn confluence_page_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?:/pages/(\d+)|(?:[?&]|\b)pageId=(\d+))").expect("valid page id regex")
    })
}

fn is_false_positive_key(key: &str) -> bool {
    matches!(
        key,
        "UTF-8" | "UTF-16" | "UTF-32" | "SHA-1" | "SHA-256" | "SHA-512" | "MD-5" | "ISO-8601"
    )
}

fn is_boundary_before(s: &str, start: usize) -> bool {
    if start == 0 {
        return true;
    }
    s[..start]
        .chars()
        .next_back()
        .map(|c| !c.is_ascii_alphanumeric() && c != '_' && c != '-')
        .unwrap_or(true)
}

fn is_boundary_after(s: &str, end: usize) -> bool {
    if end >= s.len() {
        return true;
    }
    s[end..]
        .chars()
        .next()
        .map(|c| !c.is_ascii_alphanumeric() && c != '-')
        .unwrap_or(true)
}

fn is_inside_url_at(s: &str, start: usize) -> bool {
    let prefix = &s[..start];
    if let Some(last_ws) = prefix.rfind(char::is_whitespace) {
        let token = &prefix[last_ws..];
        token.contains("http://") || token.contains("https://")
    } else {
        prefix.contains("http://") || prefix.contains("https://")
    }
}

pub(super) fn extract_issue_key_from_url(url: &str) -> Option<String> {
    browse_issue_regex()
        .captures(url)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
}

pub(super) fn extract_page_id_from_url(url: &str) -> Option<String> {
    confluence_page_regex()
        .captures(url)
        .and_then(|c| c.get(1).or_else(|| c.get(2)))
        .map(|m| m.as_str().to_string())
}

pub(super) fn split_text_with_issue_refs(text: &str, style: &InlineStyle) -> Vec<InlineNode> {
    if text.is_empty() {
        return Vec::new();
    }
    if style.code || style.link_url.is_some() {
        return vec![InlineNode::Text {
            text: text.to_string(),
            style: style.clone(),
        }];
    }

    let mut out = Vec::new();
    let mut cursor = 0usize;
    for m in issue_key_regex().find_iter(text) {
        let key = m.as_str();
        if is_false_positive_key(key)
            || !is_boundary_before(text, m.start())
            || !is_boundary_after(text, m.end())
            || is_inside_url_at(text, m.start())
        {
            continue;
        }
        if m.start() > cursor {
            out.push(InlineNode::Text {
                text: text[cursor..m.start()].to_string(),
                style: style.clone(),
            });
        }
        out.push(InlineNode::IssueRef {
            key: key.to_string(),
        });
        cursor = m.end();
    }

    if cursor < text.len() {
        out.push(InlineNode::Text {
            text: text[cursor..].to_string(),
            style: style.clone(),
        });
    }
    if out.is_empty() {
        out.push(InlineNode::Text {
            text: text.to_string(),
            style: style.clone(),
        });
    }
    out
}

struct RefCollector {
    seen_issues: HashSet<String>,
    seen_pages: HashSet<String>,
    refs: Vec<CrossRefTarget>,
}

impl RefCollector {
    fn new() -> Self {
        Self {
            seen_issues: HashSet::new(),
            seen_pages: HashSet::new(),
            refs: Vec::new(),
        }
    }

    fn push_issue(&mut self, key: String) {
        if !is_false_positive_key(&key) && self.seen_issues.insert(key.clone()) {
            self.refs
                .push(CrossRefTarget::JiraIssue { key, label: None });
        }
    }

    fn push_page(&mut self, page_id: String, title: Option<String>) {
        if self.seen_pages.insert(page_id.clone()) {
            self.refs
                .push(CrossRefTarget::ConfluencePage { page_id, title });
        }
    }
}

/// Extracts all Jira issue keys (`PROJ-123`) and Confluence page links referenced inside `DocBlock`s or raw text.
pub fn extract_cross_refs(blocks: &[DocBlock], raw_text: &str) -> Vec<CrossRefTarget> {
    let mut collector = RefCollector::new();
    collect_refs_from_blocks(blocks, &mut collector);
    scan_text_for_refs(raw_text, &mut collector);
    collector.refs
}

fn collect_refs_from_blocks(blocks: &[DocBlock], collector: &mut RefCollector) {
    for block in blocks {
        match block {
            DocBlock::Paragraph { spans } | DocBlock::Heading { spans, .. } => {
                collect_refs_from_inlines(spans, collector);
            }
            DocBlock::BulletList { items } | DocBlock::OrderedList { items, .. } => {
                for item in items {
                    collect_refs_from_blocks(item, collector);
                }
            }
            DocBlock::TaskList { items } => {
                for item in items {
                    collect_refs_from_inlines(&item.content, collector);
                }
            }
            DocBlock::Blockquote { blocks: inner }
            | DocBlock::Panel { blocks: inner, .. }
            | DocBlock::Expand { blocks: inner, .. } => {
                collect_refs_from_blocks(inner, collector);
            }
            DocBlock::Table { headers, rows } => {
                for cell in headers {
                    collect_refs_from_inlines(cell, collector);
                }
                for row in rows {
                    for cell in row {
                        collect_refs_from_inlines(cell, collector);
                    }
                }
            }
            DocBlock::Media { url: Some(u), .. } => {
                scan_text_for_refs(u, collector);
            }
            _ => {}
        }
    }
}

fn collect_refs_from_inlines(spans: &[InlineNode], collector: &mut RefCollector) {
    for node in spans {
        match node {
            InlineNode::IssueRef { key } => collector.push_issue(key.clone()),
            InlineNode::PageRef { page_id, title } => {
                let t = title.trim();
                collector.push_page(
                    page_id.clone(),
                    if t.is_empty() {
                        None
                    } else {
                        Some(t.to_string())
                    },
                );
            }
            InlineNode::Text { text, style } => {
                if let Some(ref url) = style.link_url {
                    scan_text_for_refs(url, collector);
                }
                if !style.code {
                    scan_text_for_refs(text, collector);
                }
            }
            _ => {}
        }
    }
}

fn scan_text_for_refs(text: &str, collector: &mut RefCollector) {
    for m in issue_key_regex().find_iter(text) {
        let key = m.as_str();
        if !is_false_positive_key(key)
            && is_boundary_before(text, m.start())
            && is_boundary_after(text, m.end())
        {
            collector.push_issue(key.to_string());
        }
    }
    for cap in confluence_page_regex().captures_iter(text) {
        if let Some(m) = cap.get(1).or_else(|| cap.get(2)) {
            collector.push_page(m.as_str().to_string(), None);
        }
    }
}
