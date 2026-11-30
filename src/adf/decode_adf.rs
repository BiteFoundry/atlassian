use chrono::DateTime;
use serde_json::Value;

use crate::models::{DocBlock, InlineNode, InlineStyle, PanelKind, StatusCategory, TaskItem};

use super::{
    decode_wiki::parse_jira_wiki,
    refs::{extract_issue_key_from_url, extract_page_id_from_url, split_text_with_issue_refs},
    render::inlines_to_plain_text,
};

/// Parses an Atlassian Document Format (`{"type":"doc","version":1,"content":[...]}`) JSON value into `DocBlock`s.
pub fn parse_adf_value(val: &Value) -> Vec<DocBlock> {
    if val.is_null() {
        return Vec::new();
    }
    if let Some(s) = val.as_str() {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            return Vec::new();
        }
        return vec![DocBlock::Paragraph {
            spans: split_text_with_issue_refs(s, &InlineStyle::default()),
        }];
    }
    if let Some(arr) = val.as_array() {
        return parse_adf_block_slice(arr);
    }
    if let Some(obj) = val.as_object() {
        if obj.get("type").and_then(|v| v.as_str()) == Some("doc") {
            if let Some(arr) = obj.get("content").and_then(|v| v.as_array()) {
                return parse_adf_block_slice(arr);
            }
            return Vec::new();
        }
        return parse_adf_block_node(val);
    }
    Vec::new()
}

/// Parses an ADF JSON string into `DocBlock`s.
pub fn parse_adf_str(raw: &str) -> Vec<DocBlock> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    match serde_json::from_str::<Value>(trimmed) {
        Ok(v) => parse_adf_value(&v),
        Err(_) => parse_jira_wiki(raw),
    }
}

fn parse_adf_block_slice(nodes: &[Value]) -> Vec<DocBlock> {
    let mut blocks = Vec::new();
    for node in nodes {
        blocks.extend(parse_adf_block_node(node));
    }
    blocks
}

pub(super) fn parse_adf_block_node(node: &Value) -> Vec<DocBlock> {
    let node_type = node.get("type").and_then(|v| v.as_str()).unwrap_or("");
    let attrs = node.get("attrs");
    let content = node
        .get("content")
        .and_then(|v| v.as_array())
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    match node_type {
        "paragraph" => vec![DocBlock::Paragraph {
            spans: parse_adf_inlines(content),
        }],
        "heading" => {
            let level = attrs
                .and_then(|a| a.get("level"))
                .and_then(|v| v.as_u64())
                .unwrap_or(1)
                .clamp(1, 6) as u8;
            vec![DocBlock::Heading {
                level,
                spans: parse_adf_inlines(content),
            }]
        }
        "bulletList" => {
            let items = content
                .iter()
                .filter_map(|item| {
                    let sub = item
                        .get("content")
                        .and_then(|v| v.as_array())
                        .map(|arr| parse_adf_block_slice(arr))?;
                    Some(sub)
                })
                .collect();
            vec![DocBlock::BulletList { items }]
        }
        "orderedList" => {
            let start = attrs
                .and_then(|a| a.get("order"))
                .and_then(|v| v.as_u64())
                .unwrap_or(1)
                .max(1) as usize;
            let items = content
                .iter()
                .filter_map(|item| {
                    let sub = item
                        .get("content")
                        .and_then(|v| v.as_array())
                        .map(|arr| parse_adf_block_slice(arr))?;
                    Some(sub)
                })
                .collect();
            vec![DocBlock::OrderedList { start, items }]
        }
        "taskList" => {
            let items = collect_adf_task_items(content);
            vec![DocBlock::TaskList { items }]
        }
        "decisionList" => {
            let items = content
                .iter()
                .filter_map(|item| {
                    let spans = item
                        .get("content")
                        .and_then(|v| v.as_array())
                        .map(|arr| parse_adf_inlines(arr))?;
                    Some(vec![DocBlock::Paragraph { spans }])
                })
                .collect();
            vec![DocBlock::BulletList { items }]
        }
        "codeBlock" => {
            let language = attrs
                .and_then(|a| a.get("language"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let mut code = String::new();
            for child in content {
                match child.get("type").and_then(|v| v.as_str()).unwrap_or("") {
                    "text" => {
                        if let Some(t) = child.get("text").and_then(|v| v.as_str()) {
                            code.push_str(t);
                        }
                    }
                    "hardBreak" => code.push('\n'),
                    _ => {}
                }
            }
            vec![DocBlock::CodeBlock { language, code }]
        }
        "blockquote" => vec![DocBlock::Blockquote {
            blocks: parse_adf_block_slice(content),
        }],
        "panel" => {
            let kind = match attrs
                .and_then(|a| a.get("panelType"))
                .and_then(|v| v.as_str())
                .unwrap_or("info")
                .to_ascii_lowercase()
                .as_str()
            {
                "note" => PanelKind::Note,
                "warning" => PanelKind::Warning,
                "success" | "tip" => PanelKind::Success,
                "error" => PanelKind::Error,
                _ => PanelKind::Info,
            };
            let title = attrs
                .and_then(|a| a.get("title"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            vec![DocBlock::Panel {
                kind,
                title,
                blocks: parse_adf_block_slice(content),
            }]
        }
        "expand" | "nestedExpand" => {
            let title = attrs
                .and_then(|a| a.get("title"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Details")
                .to_string();
            vec![DocBlock::Expand {
                title,
                blocks: parse_adf_block_slice(content),
            }]
        }
        "table" => {
            let mut headers: Vec<Vec<InlineNode>> = Vec::new();
            let mut rows: Vec<Vec<Vec<InlineNode>>> = Vec::new();
            for (row_idx, row_node) in content.iter().enumerate() {
                if row_node.get("type").and_then(|v| v.as_str()) != Some("tableRow") {
                    continue;
                }
                let cells = row_node
                    .get("content")
                    .and_then(|v| v.as_array())
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let has_header_cells = cells
                    .iter()
                    .any(|c| c.get("type").and_then(|v| v.as_str()) == Some("tableHeader"));
                let parsed_row: Vec<Vec<InlineNode>> = cells
                    .iter()
                    .map(|cell| {
                        let cell_blocks = cell
                            .get("content")
                            .and_then(|v| v.as_array())
                            .map(|arr| parse_adf_block_slice(arr))
                            .unwrap_or_default();
                        flatten_blocks_to_inlines(&cell_blocks)
                    })
                    .collect();
                if row_idx == 0 && has_header_cells {
                    headers = parsed_row;
                } else {
                    rows.push(parsed_row);
                }
            }
            vec![DocBlock::Table { headers, rows }]
        }
        "mediaSingle" | "mediaGroup" => {
            let mut caption: Option<String> = None;
            let mut media_blocks = Vec::new();
            for child in content {
                let ctype = child.get("type").and_then(|v| v.as_str()).unwrap_or("");
                if ctype == "caption" {
                    let cap_inlines = child
                        .get("content")
                        .and_then(|v| v.as_array())
                        .map(|arr| parse_adf_inlines(arr))
                        .unwrap_or_default();
                    let cap_txt = inlines_to_plain_text(&cap_inlines).trim().to_string();
                    if !cap_txt.is_empty() {
                        caption = Some(cap_txt);
                    }
                } else if ctype == "media" {
                    media_blocks.extend(parse_adf_block_node(child));
                }
            }
            if let Some(cap) = caption {
                for b in &mut media_blocks {
                    if let DocBlock::Media { alt, .. } = b {
                        if alt.is_none() {
                            *alt = Some(cap.clone());
                        }
                    }
                }
            }
            media_blocks
        }
        "media" => {
            let id_or_filename = attrs
                .and_then(|a| {
                    a.get("__fileName")
                        .or_else(|| a.get("id"))
                        .or_else(|| a.get("url"))
                })
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("media")
                .to_string();
            let alt = attrs
                .and_then(|a| a.get("alt"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let url = attrs
                .and_then(|a| a.get("url"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            vec![DocBlock::Media {
                id_or_filename,
                alt,
                url,
            }]
        }
        "rule" => vec![DocBlock::Rule],
        "doc" => parse_adf_block_slice(content),
        _ => {
            if !content.is_empty() {
                parse_adf_block_slice(content)
            } else {
                Vec::new()
            }
        }
    }
}

fn collect_adf_task_items(nodes: &[Value]) -> Vec<TaskItem> {
    let mut items = Vec::new();
    for node in nodes {
        match node.get("type").and_then(|v| v.as_str()).unwrap_or("") {
            "taskItem" => {
                let checked = node
                    .get("attrs")
                    .and_then(|a| a.get("state"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.eq_ignore_ascii_case("DONE"))
                    .unwrap_or(false);
                let inner = node
                    .get("content")
                    .and_then(|v| v.as_array())
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let content = parse_adf_inlines(inner);
                items.push(TaskItem { checked, content });
            }
            "taskList" => {
                let inner = node
                    .get("content")
                    .and_then(|v| v.as_array())
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                items.extend(collect_adf_task_items(inner));
            }
            _ => {}
        }
    }
    items
}

pub(super) fn parse_adf_inlines(nodes: &[Value]) -> Vec<InlineNode> {
    let mut out = Vec::new();
    for node in nodes {
        let ntype = node.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let attrs = node.get("attrs");
        match ntype {
            "text" => {
                let text = node.get("text").and_then(|v| v.as_str()).unwrap_or("");
                let mut style = InlineStyle::default();
                if let Some(marks) = node.get("marks").and_then(|v| v.as_array()) {
                    for mark in marks {
                        match mark.get("type").and_then(|v| v.as_str()).unwrap_or("") {
                            "strong" => style.bold = true,
                            "em" => style.italic = true,
                            "strike" => style.strike = true,
                            "underline" => style.underline = true,
                            "code" => style.code = true,
                            "link" => {
                                if let Some(href) = mark
                                    .get("attrs")
                                    .and_then(|a| a.get("href"))
                                    .and_then(|v| v.as_str())
                                {
                                    style.link_url = Some(href.to_string());
                                }
                            }
                            _ => {}
                        }
                    }
                }
                if let Some(ref href) = style.link_url {
                    if !style.code {
                        if let Some(key) = extract_issue_key_from_url(href) {
                            let trimmed = text.trim();
                            if trimmed == key || trimmed == href || trimmed.is_empty() {
                                out.push(InlineNode::IssueRef { key });
                                continue;
                            }
                        }
                        if let Some(page_id) = extract_page_id_from_url(href) {
                            out.push(InlineNode::PageRef {
                                page_id,
                                title: text.to_string(),
                            });
                            continue;
                        }
                    }
                }
                out.extend(split_text_with_issue_refs(text, &style));
            }
            "mention" => {
                let id = attrs
                    .and_then(|a| a.get("id"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let raw_text = attrs
                    .and_then(|a| a.get("text"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                let display = raw_text.trim_start_matches('@').to_string();
                let display = if display.is_empty() {
                    id.clone()
                } else {
                    display
                };
                out.push(InlineNode::Mention { id, display });
            }
            "status" => {
                let text = attrs
                    .and_then(|a| a.get("text"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let color = attrs
                    .and_then(|a| a.get("color"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("neutral")
                    .to_ascii_lowercase();
                let category = match color.as_str() {
                    "green" => StatusCategory::Done,
                    "blue" | "purple" => StatusCategory::InProgress,
                    _ => StatusCategory::Todo,
                };
                out.push(InlineNode::StatusLozenge { text, category });
            }
            "inlineCard" | "blockCard" => {
                let url = attrs
                    .and_then(|a| a.get("url"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                if let Some(key) = extract_issue_key_from_url(&url) {
                    out.push(InlineNode::IssueRef { key });
                } else if let Some(page_id) = extract_page_id_from_url(&url) {
                    out.push(InlineNode::PageRef {
                        page_id,
                        title: url.clone(),
                    });
                } else if !url.is_empty() {
                    out.push(InlineNode::Text {
                        text: url.clone(),
                        style: InlineStyle {
                            link_url: Some(url),
                            ..Default::default()
                        },
                    });
                }
            }
            "emoji" => {
                let text = attrs
                    .and_then(|a| a.get("text").or_else(|| a.get("shortName")))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                if !text.is_empty() {
                    out.push(InlineNode::Emoji { text });
                }
            }
            "hardBreak" => out.push(InlineNode::HardBreak),
            "date" => {
                if let Some(ts_str) = attrs
                    .and_then(|a| a.get("timestamp"))
                    .and_then(|v| v.as_str())
                {
                    let formatted = ts_str
                        .parse::<i64>()
                        .ok()
                        .and_then(|ms| {
                            let secs = if ms.abs() > 10_000_000_000 {
                                ms / 1000
                            } else {
                                ms
                            };
                            DateTime::from_timestamp(secs, 0)
                        })
                        .map(|dt| dt.format("%Y-%m-%d").to_string())
                        .unwrap_or_else(|| ts_str.to_string());
                    out.push(InlineNode::Text {
                        text: formatted,
                        style: InlineStyle::default(),
                    });
                }
            }
            _ => {
                if let Some(arr) = node.get("content").and_then(|v| v.as_array()) {
                    out.extend(parse_adf_inlines(arr));
                }
            }
        }
    }
    out
}

pub(super) fn flatten_blocks_to_inlines(blocks: &[DocBlock]) -> Vec<InlineNode> {
    let mut out = Vec::new();
    for (idx, block) in blocks.iter().enumerate() {
        if idx > 0 && !out.is_empty() {
            out.push(InlineNode::HardBreak);
        }
        match block {
            DocBlock::Paragraph { spans } | DocBlock::Heading { spans, .. } => {
                out.extend(spans.clone());
            }
            DocBlock::Blockquote { blocks: inner }
            | DocBlock::Panel { blocks: inner, .. }
            | DocBlock::Expand { blocks: inner, .. } => {
                out.extend(flatten_blocks_to_inlines(inner));
            }
            DocBlock::CodeBlock { code, .. } => {
                out.push(InlineNode::Text {
                    text: code.clone(),
                    style: InlineStyle {
                        code: true,
                        ..Default::default()
                    },
                });
            }
            DocBlock::BulletList { items } | DocBlock::OrderedList { items, .. } => {
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(InlineNode::HardBreak);
                    }
                    out.extend(flatten_blocks_to_inlines(item));
                }
            }
            DocBlock::TaskList { items } => {
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(InlineNode::HardBreak);
                    }
                    out.extend(item.content.clone());
                }
            }
            _ => {}
        }
    }
    out
}
