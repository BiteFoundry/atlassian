use serde_json::{json, Value};

use crate::models::{DocBlock, InlineNode, PanelKind, StatusCategory};

use super::markdown::parse_markdown;

/// Compiles Markdown into Atlassian Document Format (ADF v1) JSON value.
pub fn markdown_to_adf(markdown: &str) -> Value {
    let blocks = parse_markdown(markdown);
    let content: Vec<Value> = blocks.iter().map(block_to_adf).collect();
    json!({
        "type": "doc",
        "version": 1,
        "content": content
    })
}

fn block_to_adf(block: &DocBlock) -> Value {
    match block {
        DocBlock::Paragraph { spans } => json!({
            "type": "paragraph",
            "content": inlines_to_adf(spans)
        }),
        DocBlock::Heading { level, spans } => json!({
            "type": "heading",
            "attrs": { "level": (*level).clamp(1, 6) },
            "content": inlines_to_adf(spans)
        }),
        DocBlock::BulletList { items } => json!({
            "type": "bulletList",
            "content": items.iter().map(|item| json!({
                "type": "listItem",
                "content": item.iter().map(block_to_adf).collect::<Vec<_>>()
            })).collect::<Vec<_>>()
        }),
        DocBlock::OrderedList { start, items } => json!({
            "type": "orderedList",
            "attrs": { "order": *start },
            "content": items.iter().map(|item| json!({
                "type": "listItem",
                "content": item.iter().map(block_to_adf).collect::<Vec<_>>()
            })).collect::<Vec<_>>()
        }),
        DocBlock::TaskList { items } => json!({
            "type": "taskList",
            "attrs": { "localId": "task-list" },
            "content": items.iter().enumerate().map(|(idx, item)| json!({
                "type": "taskItem",
                "attrs": {
                    "localId": format!("task-{idx}"),
                    "state": if item.checked { "DONE" } else { "TODO" }
                },
                "content": inlines_to_adf(&item.content)
            })).collect::<Vec<_>>()
        }),
        DocBlock::CodeBlock { language, code } => {
            let mut attrs = serde_json::Map::new();
            if let Some(lang) = language.as_deref().filter(|s| !s.is_empty()) {
                attrs.insert("language".to_string(), Value::String(lang.to_string()));
            }
            let content = if code.is_empty() {
                Vec::new()
            } else {
                vec![json!({ "type": "text", "text": code })]
            };
            json!({
                "type": "codeBlock",
                "attrs": Value::Object(attrs),
                "content": content
            })
        }
        DocBlock::Blockquote { blocks: inner } => json!({
            "type": "blockquote",
            "content": inner.iter().map(block_to_adf).collect::<Vec<_>>()
        }),
        DocBlock::Panel {
            kind,
            title,
            blocks: inner,
        } => {
            let panel_type = match kind {
                PanelKind::Info => "info",
                PanelKind::Note => "note",
                PanelKind::Warning => "warning",
                PanelKind::Success => "success",
                PanelKind::Error => "error",
            };
            let mut attrs = serde_json::Map::new();
            attrs.insert(
                "panelType".to_string(),
                Value::String(panel_type.to_string()),
            );
            if let Some(t) = title.as_deref().filter(|s| !s.is_empty()) {
                attrs.insert("title".to_string(), Value::String(t.to_string()));
            }
            let mut content: Vec<Value> = inner.iter().map(block_to_adf).collect();
            if content.is_empty() {
                content.push(json!({ "type": "paragraph", "content": [] }));
            }
            json!({
                "type": "panel",
                "attrs": Value::Object(attrs),
                "content": content
            })
        }
        DocBlock::Expand {
            title,
            blocks: inner,
        } => json!({
            "type": "expand",
            "attrs": { "title": title },
            "content": inner.iter().map(block_to_adf).collect::<Vec<_>>()
        }),
        DocBlock::Table { headers, rows } => {
            let mut table_rows = Vec::new();
            if !headers.is_empty() {
                let hdr_cells: Vec<Value> = headers
                    .iter()
                    .map(|cell| {
                        json!({
                            "type": "tableHeader",
                            "content": [{
                                "type": "paragraph",
                                "content": inlines_to_adf(cell)
                            }]
                        })
                    })
                    .collect();
                table_rows.push(json!({ "type": "tableRow", "content": hdr_cells }));
            }
            for row in rows {
                let cells: Vec<Value> = row
                    .iter()
                    .map(|cell| {
                        json!({
                            "type": "tableCell",
                            "content": [{
                                "type": "paragraph",
                                "content": inlines_to_adf(cell)
                            }]
                        })
                    })
                    .collect();
                table_rows.push(json!({ "type": "tableRow", "content": cells }));
            }
            json!({
                "type": "table",
                "attrs": { "isNumberColumnEnabled": false, "layout": "default" },
                "content": table_rows
            })
        }
        DocBlock::Media {
            id_or_filename,
            alt,
            url,
        } => {
            let mut attrs = serde_json::Map::new();
            if let Some(ext_url) = url
                .as_deref()
                .filter(|u| u.starts_with("http://") || u.starts_with("https://"))
            {
                attrs.insert("type".to_string(), Value::String("external".to_string()));
                attrs.insert("url".to_string(), Value::String(ext_url.to_string()));
                if let Some(a) = alt.as_deref().filter(|s| !s.is_empty()) {
                    attrs.insert("alt".to_string(), Value::String(a.to_string()));
                }
            } else {
                attrs.insert("id".to_string(), Value::String(id_or_filename.clone()));
                attrs.insert("type".to_string(), Value::String("file".to_string()));
                if let Some(a) = alt {
                    attrs.insert("alt".to_string(), Value::String(a.clone()));
                }
                if let Some(u) = url {
                    attrs.insert("url".to_string(), Value::String(u.clone()));
                }
            }
            json!({
                "type": "mediaSingle",
                "content": [{ "type": "media", "attrs": Value::Object(attrs) }]
            })
        }
        DocBlock::Rule => json!({ "type": "rule" }),
    }
}

fn inlines_to_adf(spans: &[InlineNode]) -> Vec<Value> {
    spans
        .iter()
        .filter_map(|node| match node {
            InlineNode::Text { text, style } => {
                if text.is_empty() {
                    return None;
                }
                let mut marks = Vec::new();
                if style.bold {
                    marks.push(json!({ "type": "strong" }));
                }
                if style.italic {
                    marks.push(json!({ "type": "em" }));
                }
                if style.strike {
                    marks.push(json!({ "type": "strike" }));
                }
                if style.underline {
                    marks.push(json!({ "type": "underline" }));
                }
                if style.code {
                    marks.push(json!({ "type": "code" }));
                }
                if let Some(ref href) = style.link_url {
                    marks.push(json!({
                        "type": "link",
                        "attrs": { "href": href }
                    }));
                }
                Some(if marks.is_empty() {
                    json!({ "type": "text", "text": text })
                } else {
                    json!({ "type": "text", "text": text, "marks": marks })
                })
            }
            InlineNode::Mention { id, display } => Some(json!({
                "type": "mention",
                "attrs": { "id": id, "text": format!("@{display}") }
            })),
            InlineNode::StatusLozenge { text, category } => {
                let color = match category {
                    StatusCategory::Done => "green",
                    StatusCategory::InProgress => "blue",
                    StatusCategory::Todo => "neutral",
                };
                Some(json!({
                    "type": "status",
                    "attrs": { "text": text, "color": color }
                }))
            }
            InlineNode::IssueRef { key } => (!key.is_empty()).then(|| json!({ "type": "text", "text": key })),
            InlineNode::PageRef { page_id, title } => {
                let text = if title.is_empty() { page_id } else { title };
                (!text.is_empty()).then(|| {
                    json!({
                        "type": "text",
                        "text": text,
                        "marks": [{ "type": "link", "attrs": { "href": format!("/pages/{page_id}") } }]
                    })
                })
            }
            InlineNode::Emoji { text } => Some(json!({
                "type": "emoji",
                "attrs": { "shortName": text, "text": text }
            })),
            InlineNode::HardBreak => Some(json!({ "type": "hardBreak" })),
        })
        .collect()
}
