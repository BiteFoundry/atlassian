use crate::models::{DocBlock, InlineNode, PanelKind, StatusCategory};

use super::markdown::parse_markdown;

#[inline]
pub(super) fn ascii_lower_cow(s: &str) -> std::borrow::Cow<'_, str> {
    if s.bytes().any(|b| b.is_ascii_uppercase()) {
        std::borrow::Cow::Owned(s.to_ascii_lowercase())
    } else {
        std::borrow::Cow::Borrowed(s)
    }
}

pub(crate) fn xml_escape(s: &str) -> std::borrow::Cow<'_, str> {
    let bytes = s.as_bytes();
    let Some(first) = bytes
        .iter()
        .position(|&b| matches!(b, b'&' | b'<' | b'>' | b'"'))
    else {
        return std::borrow::Cow::Borrowed(s);
    };
    let mut out = String::with_capacity(s.len() + 16);
    out.push_str(&s[..first]);
    let mut last = first;
    for (i, &b) in bytes.iter().enumerate().skip(first) {
        let repl = match b {
            b'&' => "&amp;",
            b'<' => "&lt;",
            b'>' => "&gt;",
            b'"' => "&quot;",
            _ => continue,
        };
        if i > last {
            out.push_str(&s[last..i]);
        }
        out.push_str(repl);
        last = i + 1;
    }
    if last < s.len() {
        out.push_str(&s[last..]);
    }
    std::borrow::Cow::Owned(out)
}

/// Compiles Markdown into Confluence Storage XHTML (for Data Center v1 page/comment writes).
pub fn markdown_to_storage_xhtml(markdown: &str) -> String {
    let blocks = parse_markdown(markdown);
    blocks_to_storage_xhtml(&blocks)
}

fn blocks_to_storage_xhtml(blocks: &[DocBlock]) -> String {
    let mut out = String::new();
    for block in blocks {
        match block {
            DocBlock::Paragraph { spans } => {
                out.push_str("<p>");
                out.push_str(&inlines_to_storage_xhtml(spans));
                out.push_str("</p>");
            }
            DocBlock::Heading { level, spans } => {
                let lvl = (*level).clamp(1, 6);
                out.push_str(&format!(
                    "<h{lvl}>{}</h{lvl}>",
                    inlines_to_storage_xhtml(spans)
                ));
            }
            DocBlock::BulletList { items } => {
                out.push_str("<ul>");
                for item in items {
                    out.push_str("<li>");
                    out.push_str(&blocks_to_storage_xhtml(item));
                    out.push_str("</li>");
                }
                out.push_str("</ul>");
            }
            DocBlock::OrderedList { items, .. } => {
                out.push_str("<ol>");
                for item in items {
                    out.push_str("<li>");
                    out.push_str(&blocks_to_storage_xhtml(item));
                    out.push_str("</li>");
                }
                out.push_str("</ol>");
            }
            DocBlock::TaskList { items } => {
                out.push_str("<ac:task-list>");
                for item in items {
                    let st = if item.checked {
                        "complete"
                    } else {
                        "incomplete"
                    };
                    out.push_str(&format!(
                        "<ac:task><ac:task-status>{st}</ac:task-status><ac:task-body>{}</ac:task-body></ac:task>",
                        inlines_to_storage_xhtml(&item.content)
                    ));
                }
                out.push_str("</ac:task-list>");
            }
            DocBlock::CodeBlock { language, code } => {
                out.push_str("<ac:structured-macro ac:name=\"code\">");
                if let Some(lang) = language.as_deref().filter(|s| !s.is_empty()) {
                    out.push_str(&format!(
                        "<ac:parameter ac:name=\"language\">{}</ac:parameter>",
                        xml_escape(lang)
                    ));
                }
                let safe_code = code.replace("]]>", "]]]]><![CDATA[>");
                out.push_str(&format!(
                    "<ac:plain-text-body><![CDATA[{safe_code}]]></ac:plain-text-body>"
                ));
                out.push_str("</ac:structured-macro>");
            }
            DocBlock::Blockquote { blocks: inner } => {
                out.push_str("<blockquote>");
                out.push_str(&blocks_to_storage_xhtml(inner));
                out.push_str("</blockquote>");
            }
            DocBlock::Panel {
                kind,
                title,
                blocks: inner,
            } => {
                let macro_name = match kind {
                    PanelKind::Info => "info",
                    PanelKind::Note | PanelKind::Error => "note",
                    PanelKind::Warning => "warning",
                    PanelKind::Success => "tip",
                };
                out.push_str(&format!("<ac:structured-macro ac:name=\"{macro_name}\">"));
                if let Some(t) = title.as_deref().filter(|s| !s.is_empty()) {
                    out.push_str(&format!(
                        "<ac:parameter ac:name=\"title\">{}</ac:parameter>",
                        xml_escape(t)
                    ));
                }
                out.push_str("<ac:rich-text-body>");
                out.push_str(&blocks_to_storage_xhtml(inner));
                out.push_str("</ac:rich-text-body></ac:structured-macro>");
            }
            DocBlock::Expand {
                title,
                blocks: inner,
            } => {
                out.push_str("<ac:structured-macro ac:name=\"expand\">");
                out.push_str(&format!(
                    "<ac:parameter ac:name=\"title\">{}</ac:parameter>",
                    xml_escape(title)
                ));
                out.push_str("<ac:rich-text-body>");
                out.push_str(&blocks_to_storage_xhtml(inner));
                out.push_str("</ac:rich-text-body></ac:structured-macro>");
            }
            DocBlock::Table { headers, rows } => {
                out.push_str("<table>");
                if !headers.is_empty() {
                    out.push_str("<thead><tr>");
                    for cell in headers {
                        out.push_str(&format!("<th>{}</th>", inlines_to_storage_xhtml(cell)));
                    }
                    out.push_str("</tr></thead>");
                }
                out.push_str("<tbody>");
                for row in rows {
                    out.push_str("<tr>");
                    for cell in row {
                        out.push_str(&format!("<td>{}</td>", inlines_to_storage_xhtml(cell)));
                    }
                    out.push_str("</tr>");
                }
                out.push_str("</tbody></table>");
            }
            DocBlock::Media {
                id_or_filename,
                alt,
                url,
            } => {
                let alt_attr = alt
                    .as_deref()
                    .map(|a| format!(" ac:alt=\"{}\"", xml_escape(a)))
                    .unwrap_or_default();
                if let Some(u) = url {
                    out.push_str(&format!(
                        "<ac:image{alt_attr}><ri:url ri:value=\"{}\"/></ac:image>",
                        xml_escape(u)
                    ));
                } else {
                    out.push_str(&format!(
                        "<ac:image{alt_attr}><ri:attachment ri:filename=\"{}\"/></ac:image>",
                        xml_escape(id_or_filename)
                    ));
                }
            }
            DocBlock::Rule => out.push_str("<hr/>"),
        }
    }
    out
}

fn inlines_to_storage_xhtml(spans: &[InlineNode]) -> String {
    let mut out = String::new();
    for node in spans {
        match node {
            InlineNode::Text { text, style } => {
                let mut inner = xml_escape(text).into_owned();
                if style.code {
                    inner = format!("<code>{inner}</code>");
                }
                if style.bold {
                    inner = format!("<strong>{inner}</strong>");
                }
                if style.italic {
                    inner = format!("<em>{inner}</em>");
                }
                if style.strike {
                    inner = format!("<del>{inner}</del>");
                }
                if style.underline {
                    inner = format!("<u>{inner}</u>");
                }
                if let Some(ref href) = style.link_url {
                    inner = format!("<a href=\"{}\">{inner}</a>", xml_escape(href));
                }
                out.push_str(&inner);
            }
            InlineNode::Mention { id, display } => {
                out.push_str(&format!(
                    "<ac:link><ri:user ri:account-id=\"{}\"/><ac:plain-text-link-body><![CDATA[@{}]]></ac:plain-text-link-body></ac:link>",
                    xml_escape(id),
                    display
                ));
            }
            InlineNode::StatusLozenge { text, category } => {
                let colour = match category {
                    StatusCategory::Done => "Green",
                    StatusCategory::InProgress => "Blue",
                    StatusCategory::Todo => "Grey",
                };
                out.push_str(&format!(
                    "<ac:structured-macro ac:name=\"status\"><ac:parameter ac:name=\"colour\">{colour}</ac:parameter><ac:parameter ac:name=\"title\">{}</ac:parameter></ac:structured-macro>",
                    xml_escape(text)
                ));
            }
            InlineNode::IssueRef { key } => {
                out.push_str(&format!(
                    "<ac:structured-macro ac:name=\"jira\"><ac:parameter ac:name=\"key\">{}</ac:parameter></ac:structured-macro>",
                    xml_escape(key)
                ));
            }
            InlineNode::PageRef { page_id, title } => {
                out.push_str(&format!(
                    "<a href=\"/pages/{}\">{}</a>",
                    xml_escape(page_id),
                    xml_escape(title)
                ));
            }
            InlineNode::Emoji { text } => out.push_str(&xml_escape(text)),
            InlineNode::HardBreak => out.push_str("<br/>"),
        }
    }
    out
}

/// Compiles Markdown into Jira Wiki Markup (for Data Center v2 issue/comment writes).
pub fn markdown_to_jira_wiki(markdown: &str) -> String {
    let blocks = parse_markdown(markdown);
    blocks_to_jira_wiki(&blocks)
}

fn blocks_to_jira_wiki(blocks: &[DocBlock]) -> String {
    let mut parts = Vec::new();
    for block in blocks {
        match block {
            DocBlock::Paragraph { spans } => parts.push(inlines_to_jira_wiki(spans)),
            DocBlock::Heading { level, spans } => {
                let lvl = (*level).clamp(1, 6);
                parts.push(format!("h{lvl}. {}", inlines_to_jira_wiki(spans)));
            }
            DocBlock::BulletList { items } => {
                let lines: Vec<String> = items
                    .iter()
                    .map(|item| {
                        let text = blocks_to_jira_wiki(item);
                        format!("* {text}")
                    })
                    .collect();
                parts.push(lines.join("\n"));
            }
            DocBlock::OrderedList { items, .. } => {
                let lines: Vec<String> = items
                    .iter()
                    .map(|item| {
                        let text = blocks_to_jira_wiki(item);
                        format!("# {text}")
                    })
                    .collect();
                parts.push(lines.join("\n"));
            }
            DocBlock::TaskList { items } => {
                let lines: Vec<String> = items
                    .iter()
                    .map(|item| {
                        let mark = if item.checked { "(/) " } else { "(x) " };
                        format!("* {mark}{}", inlines_to_jira_wiki(&item.content))
                    })
                    .collect();
                parts.push(lines.join("\n"));
            }
            DocBlock::CodeBlock { language, code } => {
                let open = match language.as_deref().filter(|s| !s.is_empty()) {
                    Some(lang) => format!("{{code:{lang}}}"),
                    None => "{code}".to_string(),
                };
                parts.push(format!("{open}\n{code}\n{{code}}"));
            }
            DocBlock::Blockquote { blocks: inner } => {
                parts.push(format!(
                    "{{quote}}\n{}\n{{quote}}",
                    blocks_to_jira_wiki(inner)
                ));
            }
            DocBlock::Panel {
                title,
                blocks: inner,
                ..
            } => {
                let open = match title.as_deref().filter(|s| !s.is_empty()) {
                    Some(t) => format!("{{panel:title={t}}}"),
                    None => "{panel}".to_string(),
                };
                parts.push(format!("{open}\n{}\n{{panel}}", blocks_to_jira_wiki(inner)));
            }
            DocBlock::Expand {
                title,
                blocks: inner,
            } => {
                parts.push(format!(
                    "{{panel:title={title}}}\n{}\n{{panel}}",
                    blocks_to_jira_wiki(inner)
                ));
            }
            DocBlock::Table { headers, rows } => {
                let mut tlines = Vec::new();
                if !headers.is_empty() {
                    let cells: Vec<String> =
                        headers.iter().map(|c| inlines_to_jira_wiki(c)).collect();
                    tlines.push(format!("||{}||", cells.join("||")));
                }
                for row in rows {
                    let cells: Vec<String> = row.iter().map(|c| inlines_to_jira_wiki(c)).collect();
                    tlines.push(format!("|{}|", cells.join("|")));
                }
                parts.push(tlines.join("\n"));
            }
            DocBlock::Media { id_or_filename, .. } => parts.push(format!("!{id_or_filename}!")),
            DocBlock::Rule => parts.push("----".to_string()),
        }
    }
    parts.join("\n\n")
}

fn inlines_to_jira_wiki(spans: &[InlineNode]) -> String {
    let mut out = String::new();
    for node in spans {
        match node {
            InlineNode::Text { text, style } => {
                let mut s = if style.code {
                    format!("{{{{{text}}}}}")
                } else {
                    text.clone()
                };
                if style.bold {
                    s = format!("*{s}*");
                }
                if style.italic {
                    s = format!("_{s}_");
                }
                if style.strike {
                    s = format!("-{s}-");
                }
                if style.underline {
                    s = format!("+{s}+");
                }
                if let Some(ref url) = style.link_url {
                    s = format!("[{s}|{url}]");
                }
                out.push_str(&s);
            }
            InlineNode::Mention { id, .. } => out.push_str(&format!("[~{id}]")),
            InlineNode::StatusLozenge { text, .. } => out.push_str(&format!("[{text}]")),
            InlineNode::IssueRef { key } => out.push_str(key),
            InlineNode::PageRef { page_id, title } => {
                out.push_str(&format!("[{title}|/pages/{page_id}]"));
            }
            InlineNode::Emoji { text } => out.push_str(text),
            InlineNode::HardBreak => out.push('\n'),
        }
    }
    out
}
