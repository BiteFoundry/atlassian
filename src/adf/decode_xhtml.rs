use std::sync::OnceLock;

use regex::Regex;
use scraper::{ElementRef, Html, Node};

use crate::models::{DocBlock, InlineNode, InlineStyle, PanelKind, StatusCategory, TaskItem};

use super::{
    decode_adf::flatten_blocks_to_inlines,
    encode_legacy::ascii_lower_cow,
    refs::{extract_issue_key_from_url, extract_page_id_from_url, split_text_with_issue_refs},
};

fn cdata_or_comment_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    // A missing `-->` leaves the optional body unmatched, so only `<!--` is removed.
    RE.get_or_init(|| {
        Regex::new(r"(?s)<!\[CDATA\[(.*?)\]\]>|<!--(?:.*?-->)?")
            .expect("valid CDATA or comment regex")
    })
}

fn self_closing_ac_ri_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"<((?:ac|ri):[a-zA-Z0-9_-]+)([^>]*?)\s*/>")
            .expect("valid self-closing xml regex")
    })
}

pub(crate) fn preprocess_storage_xhtml(xhtml: &str) -> String {
    let cleaned = cdata_or_comment_regex().replace_all(xhtml, |caps: &regex::Captures<'_>| {
        caps.get(1).map_or_else(String::new, |inner| {
            inner
                .as_str()
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
        })
    });
    self_closing_ac_ri_regex()
        .replace_all(&cleaned, "<$1$2></$1>")
        .into_owned()
}

/// Parses Confluence Storage XHTML (`<ac:structured-macro>`, tables, headings, status macros, etc.) into `DocBlock`s.
pub fn parse_storage_xhtml(xhtml: &str) -> Vec<DocBlock> {
    if xhtml.trim().is_empty() {
        return Vec::new();
    }
    let normalized = preprocess_storage_xhtml(xhtml);
    let fragment = Html::parse_fragment(&normalized);
    let root = fragment.root_element();
    parse_xhtml_children(root)
}

fn parse_xhtml_children(parent: ElementRef<'_>) -> Vec<DocBlock> {
    let mut blocks = Vec::new();
    let mut pending_inlines: Vec<InlineNode> = Vec::new();

    let flush_inlines = |pending: &mut Vec<InlineNode>, out: &mut Vec<DocBlock>| {
        if !pending.is_empty() {
            let has_content = pending.iter().any(|n| match n {
                InlineNode::Text { text, .. } => !text.trim().is_empty(),
                InlineNode::HardBreak => false,
                _ => true,
            });
            if has_content {
                out.push(DocBlock::Paragraph {
                    spans: trim_edge_whitespace_inlines(std::mem::take(pending)),
                });
            } else {
                pending.clear();
            }
        }
    };

    for child in parent.children() {
        match child.value() {
            Node::Text(t) => {
                if !t.is_empty() {
                    let collapsed = collapse_html_whitespace(t);
                    if !collapsed.is_empty() {
                        pending_inlines.extend(split_text_with_issue_refs(
                            &collapsed,
                            &InlineStyle::default(),
                        ));
                    }
                }
            }
            Node::Element(el) => {
                let tag = ascii_lower_cow(el.name());
                if let Some(el_ref) = ElementRef::wrap(child) {
                    if is_inline_xhtml_element(&tag, el_ref) {
                        parse_xhtml_inline_element(
                            el_ref,
                            &InlineStyle::default(),
                            &mut pending_inlines,
                        );
                    } else {
                        flush_inlines(&mut pending_inlines, &mut blocks);
                        blocks.extend(parse_xhtml_block_element(el_ref));
                    }
                }
            }
            _ => {}
        }
    }
    flush_inlines(&mut pending_inlines, &mut blocks);
    blocks
}

fn is_inline_xhtml_element(tag: &str, el: ElementRef<'_>) -> bool {
    match tag {
        "a" | "strong" | "b" | "em" | "i" | "del" | "s" | "u" | "code" | "span" | "br" | "sub"
        | "sup" | "ac:link" | "time" => true,
        "ac:structured-macro" => el
            .value()
            .attr("ac:name")
            .is_some_and(|n| n.eq_ignore_ascii_case("status") || n.eq_ignore_ascii_case("jira")),
        _ => false,
    }
}

fn parse_xhtml_block_element(el: ElementRef<'_>) -> Vec<DocBlock> {
    let tag = ascii_lower_cow(el.value().name());
    match tag.as_ref() {
        "style" | "script" | "noscript" | "head" | "meta" | "title" | "xml" | "svg" | "canvas"
        | "ac:parameter" => Vec::new(),
        "p" => {
            let mut spans = Vec::new();
            parse_xhtml_inlines_of(el, &InlineStyle::default(), &mut spans);
            let spans = trim_edge_whitespace_inlines(spans);
            if spans.is_empty() {
                Vec::new()
            } else {
                vec![DocBlock::Paragraph { spans }]
            }
        }
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
            let level = tag[1..].parse::<u8>().unwrap_or(1).clamp(1, 6);
            let mut spans = Vec::new();
            parse_xhtml_inlines_of(el, &InlineStyle::default(), &mut spans);
            vec![DocBlock::Heading {
                level,
                spans: trim_edge_whitespace_inlines(spans),
            }]
        }
        "ul" => {
            let items = el
                .children()
                .filter_map(ElementRef::wrap)
                .filter(|c| c.value().name().eq_ignore_ascii_case("li"))
                .map(parse_xhtml_children)
                .collect();
            vec![DocBlock::BulletList { items }]
        }
        "ol" => {
            let start = el
                .value()
                .attr("start")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(1)
                .max(1);
            let items = el
                .children()
                .filter_map(ElementRef::wrap)
                .filter(|c| c.value().name().eq_ignore_ascii_case("li"))
                .map(parse_xhtml_children)
                .collect();
            vec![DocBlock::OrderedList { start, items }]
        }
        "pre" => {
            let code_el = el
                .children()
                .filter_map(ElementRef::wrap)
                .find(|c| c.value().name().eq_ignore_ascii_case("code"));
            let language = code_el
                .and_then(|c| c.value().attr("class"))
                .and_then(|cls| {
                    cls.split_whitespace()
                        .find_map(|tok| tok.strip_prefix("language-"))
                })
                .map(str::to_string);
            let code = collect_raw_text(code_el.unwrap_or(el));
            vec![DocBlock::CodeBlock { language, code }]
        }
        "blockquote" => vec![DocBlock::Blockquote {
            blocks: parse_xhtml_children(el),
        }],
        "hr" => vec![DocBlock::Rule],
        "table" => vec![parse_xhtml_table(el)],
        "img" => {
            let src = el.value().attr("src").map(str::to_string);
            let alt = el
                .value()
                .attr("alt")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let id_or_filename = src.clone().unwrap_or_else(|| "image".to_string());
            vec![DocBlock::Media {
                id_or_filename,
                alt,
                url: src,
            }]
        }
        "ac:image" => {
            let alt = el
                .value()
                .attr("ac:alt")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let mut filename: Option<String> = None;
            let mut url: Option<String> = None;
            for child in el.descendants().filter_map(ElementRef::wrap) {
                let cname = child.value().name();
                if cname.eq_ignore_ascii_case("ri:attachment") {
                    if let Some(f) = child.value().attr("ri:filename") {
                        filename = Some(f.to_string());
                    }
                } else if cname.eq_ignore_ascii_case("ri:url") {
                    if let Some(u) = child.value().attr("ri:value") {
                        url = Some(u.to_string());
                    }
                }
            }
            let id_or_filename = filename
                .or_else(|| url.clone())
                .unwrap_or_else(|| "attachment".to_string());
            vec![DocBlock::Media {
                id_or_filename,
                alt,
                url,
            }]
        }
        "ac:task-list" => {
            let mut items = Vec::new();
            for child in el.children().filter_map(ElementRef::wrap) {
                if child.value().name().eq_ignore_ascii_case("ac:task") {
                    let mut checked = false;
                    let mut content = Vec::new();
                    for sub in child.children().filter_map(ElementRef::wrap) {
                        let sname = sub.value().name();
                        if sname.eq_ignore_ascii_case("ac:task-status") {
                            let status = collect_raw_text(sub);
                            let status = status.trim();
                            checked = status.eq_ignore_ascii_case("complete")
                                || status.eq_ignore_ascii_case("completed")
                                || status.eq_ignore_ascii_case("done");
                        } else if sname.eq_ignore_ascii_case("ac:task-body") {
                            parse_xhtml_inlines_of(sub, &InlineStyle::default(), &mut content);
                        }
                    }
                    items.push(TaskItem {
                        checked,
                        content: trim_edge_whitespace_inlines(content),
                    });
                }
            }
            vec![DocBlock::TaskList { items }]
        }
        "ac:structured-macro" => parse_xhtml_macro(el),
        _ => parse_xhtml_children(el),
    }
}

fn parse_xhtml_macro(el: ElementRef<'_>) -> Vec<DocBlock> {
    let macro_name = ascii_lower_cow(el.value().attr("ac:name").unwrap_or(""));

    let mut params = std::collections::HashMap::<String, String>::new();
    let mut plain_body: Option<String> = None;
    let mut rich_body_el: Option<ElementRef<'_>> = None;

    for child in el.children().filter_map(ElementRef::wrap) {
        let cname = child.value().name();
        if cname.eq_ignore_ascii_case("ac:parameter") {
            if let Some(pname) = child.value().attr("ac:name") {
                params.insert(
                    pname.to_ascii_lowercase(),
                    collect_raw_text(child).trim().to_string(),
                );
            }
        } else if cname.eq_ignore_ascii_case("ac:plain-text-body") {
            plain_body = Some(collect_raw_text(child));
        } else if cname.eq_ignore_ascii_case("ac:rich-text-body") {
            rich_body_el = Some(child);
        }
    }

    match macro_name.as_ref() {
        "info" | "note" | "warning" | "tip" | "panel" => {
            let kind = match macro_name.as_ref() {
                "note" => PanelKind::Note,
                "warning" => PanelKind::Warning,
                "tip" => PanelKind::Success,
                _ => PanelKind::Info,
            };
            let title = params
                .get("title")
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let blocks = rich_body_el.map(parse_xhtml_children).unwrap_or_else(|| {
                plain_body
                    .map(|t| {
                        vec![DocBlock::Paragraph {
                            spans: split_text_with_issue_refs(&t, &InlineStyle::default()),
                        }]
                    })
                    .unwrap_or_default()
            });
            vec![DocBlock::Panel {
                kind,
                title,
                blocks,
            }]
        }
        "code" | "noformat" => {
            let language = params
                .get("language")
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let code = plain_body
                .or_else(|| rich_body_el.map(collect_raw_text))
                .unwrap_or_default();
            vec![DocBlock::CodeBlock { language, code }]
        }
        "expand" => {
            let title = params
                .get("title")
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Details".to_string());
            let blocks = rich_body_el.map(parse_xhtml_children).unwrap_or_default();
            vec![DocBlock::Expand { title, blocks }]
        }
        "status" => {
            let title = params.get("title").cloned().unwrap_or_default();
            let colour = params
                .get("colour")
                .or_else(|| params.get("color"))
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_default();
            let category = match colour.as_str() {
                "green" => StatusCategory::Done,
                "blue" | "purple" => StatusCategory::InProgress,
                _ => StatusCategory::Todo,
            };
            vec![DocBlock::Paragraph {
                spans: vec![InlineNode::StatusLozenge {
                    text: title,
                    category,
                }],
            }]
        }
        "jira" => {
            if let Some(key) = params.get("key").filter(|k| !k.trim().is_empty()) {
                vec![DocBlock::Paragraph {
                    spans: vec![InlineNode::IssueRef {
                        key: key.trim().to_string(),
                    }],
                }]
            } else {
                Vec::new()
            }
        }
        "html" => vec![DocBlock::Panel {
            kind: PanelKind::Info,
            title: Some("[◈ Embedded HTML · Press H]".to_string()),
            blocks: Vec::new(),
        }],
        "mermaid" | "drawio" | "gliffy" | "plantuml" | "chart" => vec![DocBlock::Panel {
            kind: PanelKind::Info,
            title: Some(format!("[◈ Diagram ({macro_name}) · Press H/o]")),
            blocks: Vec::new(),
        }],
        _ => {
            if let Some(rich) = rich_body_el {
                parse_xhtml_children(rich)
            } else {
                Vec::new()
            }
        }
    }
}

fn parse_xhtml_table(table_el: ElementRef<'_>) -> DocBlock {
    let mut headers: Vec<Vec<InlineNode>> = Vec::new();
    let mut rows: Vec<Vec<Vec<InlineNode>>> = Vec::new();
    let mut tr_elements: Vec<ElementRef<'_>> = Vec::new();

    collect_table_rows(table_el, &mut tr_elements);

    for (idx, tr) in tr_elements.into_iter().enumerate() {
        let mut row_cells: Vec<Vec<InlineNode>> = Vec::new();
        let mut all_th = true;
        let mut any_cell = false;

        for cell in tr.children().filter_map(ElementRef::wrap) {
            let cname = cell.value().name();
            let is_th = cname.eq_ignore_ascii_case("th");
            if is_th || cname.eq_ignore_ascii_case("td") {
                any_cell = true;
                if !is_th {
                    all_th = false;
                }
                let cell_blocks = parse_xhtml_children(cell);
                row_cells.push(flatten_blocks_to_inlines(&cell_blocks));
            }
        }

        if !any_cell {
            continue;
        }
        if idx == 0 && all_th && headers.is_empty() {
            headers = row_cells;
        } else {
            rows.push(row_cells);
        }
    }

    DocBlock::Table { headers, rows }
}

fn collect_table_rows<'a>(el: ElementRef<'a>, out: &mut Vec<ElementRef<'a>>) {
    for child in el.children().filter_map(ElementRef::wrap) {
        let cname = child.value().name();
        if cname.eq_ignore_ascii_case("tr") {
            out.push(child);
        } else if cname.eq_ignore_ascii_case("thead")
            || cname.eq_ignore_ascii_case("tbody")
            || cname.eq_ignore_ascii_case("tfoot")
        {
            collect_table_rows(child, out);
        }
    }
}

fn parse_xhtml_inlines_of(el: ElementRef<'_>, style: &InlineStyle, out: &mut Vec<InlineNode>) {
    for child in el.children() {
        match child.value() {
            Node::Text(t) => {
                let collapsed = collapse_html_whitespace(t);
                if !collapsed.is_empty() {
                    out.extend(split_text_with_issue_refs(&collapsed, style));
                }
            }
            Node::Element(_) => {
                if let Some(child_el) = ElementRef::wrap(child) {
                    parse_xhtml_inline_element(child_el, style, out);
                }
            }
            _ => {}
        }
    }
}

fn parse_xhtml_inline_element(
    el: ElementRef<'_>,
    parent_style: &InlineStyle,
    out: &mut Vec<InlineNode>,
) {
    let tag = ascii_lower_cow(el.value().name());
    match tag.as_ref() {
        "style" | "script" | "noscript" | "head" | "meta" | "title" | "xml" | "svg" | "canvas"
        | "ac:parameter" => {}
        "strong" | "b" => {
            let mut st = parent_style.clone();
            st.bold = true;
            parse_xhtml_inlines_of(el, &st, out);
        }
        "em" | "i" => {
            let mut st = parent_style.clone();
            st.italic = true;
            parse_xhtml_inlines_of(el, &st, out);
        }
        "del" | "s" => {
            let mut st = parent_style.clone();
            st.strike = true;
            parse_xhtml_inlines_of(el, &st, out);
        }
        "u" => {
            let mut st = parent_style.clone();
            st.underline = true;
            parse_xhtml_inlines_of(el, &st, out);
        }
        "code" => {
            let mut st = parent_style.clone();
            st.code = true;
            parse_xhtml_inlines_of(el, &st, out);
        }
        "a" => {
            let href = el.value().attr("href").map(str::to_string);
            if let Some(ref url) = href {
                let label = collect_raw_text(el).trim().to_string();
                if let Some(key) = extract_issue_key_from_url(url) {
                    if label == key || label == *url || label.is_empty() {
                        out.push(InlineNode::IssueRef { key });
                        return;
                    }
                }
                if let Some(page_id) = extract_page_id_from_url(url) {
                    out.push(InlineNode::PageRef {
                        page_id,
                        title: if label.is_empty() { url.clone() } else { label },
                    });
                    return;
                }
            }
            let mut st = parent_style.clone();
            st.link_url = href;
            parse_xhtml_inlines_of(el, &st, out);
        }
        "br" => out.push(InlineNode::HardBreak),
        "ac:structured-macro" => {
            let macro_name = ascii_lower_cow(el.value().attr("ac:name").unwrap_or(""));
            let mut params = std::collections::HashMap::<String, String>::new();
            for child in el.children().filter_map(ElementRef::wrap) {
                if child.value().name().eq_ignore_ascii_case("ac:parameter") {
                    if let Some(pname) = child.value().attr("ac:name") {
                        params.insert(
                            pname.to_ascii_lowercase(),
                            collect_raw_text(child).trim().to_string(),
                        );
                    }
                }
            }
            if macro_name == "status" {
                let text = params.get("title").cloned().unwrap_or_default();
                let colour = params
                    .get("colour")
                    .or_else(|| params.get("color"))
                    .map(String::as_str)
                    .unwrap_or("");
                let category = if colour.eq_ignore_ascii_case("green") {
                    StatusCategory::Done
                } else if colour.eq_ignore_ascii_case("blue")
                    || colour.eq_ignore_ascii_case("purple")
                {
                    StatusCategory::InProgress
                } else {
                    StatusCategory::Todo
                };
                out.push(InlineNode::StatusLozenge { text, category });
            } else if macro_name == "jira" {
                if let Some(key) = params.get("key").filter(|k| !k.trim().is_empty()) {
                    out.push(InlineNode::IssueRef {
                        key: key.trim().to_string(),
                    });
                }
            } else if macro_name == "html" {
                out.push(InlineNode::Text {
                    text: "[◈ Embedded HTML · Press H]".to_string(),
                    style: parent_style.clone(),
                });
            } else if matches!(
                macro_name.as_ref(),
                "mermaid" | "drawio" | "gliffy" | "plantuml" | "chart"
            ) {
                out.push(InlineNode::Text {
                    text: format!("[◈ Diagram ({macro_name}) · Press H/o]"),
                    style: parent_style.clone(),
                });
            } else {
                for child in el.children().filter_map(ElementRef::wrap) {
                    if child
                        .value()
                        .name()
                        .eq_ignore_ascii_case("ac:rich-text-body")
                    {
                        parse_xhtml_inlines_of(child, parent_style, out);
                    }
                }
            }
        }
        "ac:link" => {
            let mut user_key: Option<String> = None;
            let mut page_title: Option<String> = None;
            let mut link_body: Option<String> = None;
            for child in el.descendants().filter_map(ElementRef::wrap) {
                let cname = child.value().name();
                if cname.eq_ignore_ascii_case("ri:user") {
                    user_key = child
                        .value()
                        .attr("ri:account-id")
                        .or_else(|| child.value().attr("ri:userkey"))
                        .or_else(|| child.value().attr("ri:username"))
                        .map(str::to_string);
                } else if cname.eq_ignore_ascii_case("ri:page") {
                    page_title = child.value().attr("ri:content-title").map(str::to_string);
                } else if cname.eq_ignore_ascii_case("ac:plain-text-link-body")
                    || cname.eq_ignore_ascii_case("ac:link-body")
                {
                    link_body = Some(collect_raw_text(child).trim().to_string());
                }
            }
            if let Some(uid) = user_key {
                let display = link_body
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| uid.clone());
                out.push(InlineNode::Mention { id: uid, display });
            } else if let Some(title) = page_title {
                let text = link_body.filter(|s| !s.is_empty()).unwrap_or(title);
                out.push(InlineNode::Text {
                    text,
                    style: parent_style.clone(),
                });
            } else {
                parse_xhtml_inlines_of(el, parent_style, out);
            }
        }
        "time" => {
            if let Some(dt) = el.value().attr("datetime") {
                out.push(InlineNode::Text {
                    text: dt.to_string(),
                    style: parent_style.clone(),
                });
            }
        }
        _ => parse_xhtml_inlines_of(el, parent_style, out),
    }
}

pub(super) fn collect_raw_text(el: ElementRef<'_>) -> String {
    let mut s = String::new();
    for node in el.descendants() {
        match node.value() {
            Node::Text(t) => s.push_str(t),
            Node::Comment(c) => {
                let trimmed = c.trim();
                if let Some(inner) = trimmed
                    .strip_prefix("[CDATA[")
                    .and_then(|rest| rest.strip_suffix("]]"))
                {
                    s.push_str(inner);
                }
            }
            Node::Element(e) if e.name().eq_ignore_ascii_case("br") => s.push('\n'),
            _ => {}
        }
    }
    s
}

fn collapse_html_whitespace(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_ws = false;
    for ch in raw.chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
    out
}

fn trim_edge_whitespace_inlines(mut spans: Vec<InlineNode>) -> Vec<InlineNode> {
    if let Some(InlineNode::Text { text, .. }) = spans.first_mut() {
        let trimmed = text.trim_start().to_string();
        *text = trimmed;
    }
    if let Some(InlineNode::Text { text, .. }) = spans.last_mut() {
        let trimmed = text.trim_end().to_string();
        *text = trimmed;
    }
    spans.retain(|n| match n {
        InlineNode::Text { text, .. } => !text.is_empty(),
        _ => true,
    });
    spans
}
