//! Confluence Storage XHTML normalization and Jira/Confluence HTML document builders.

use std::collections::HashMap;

use bitefoundry_html::ContentKind;
use scraper::{ElementRef, Html, Node};

use crate::{
    adf,
    models::{IssueDetail, PageDetail},
};

/// Strictly checks whether an attachment's MIME type or filename identifies it as HTML.
pub fn is_html_attachment(mime_type: &str, filename: &str) -> bool {
    let mime = (!mime_type.trim().is_empty()).then_some(mime_type);
    let name = (!filename.trim().is_empty()).then_some(filename);
    bitefoundry_html::sniff_content_kind(mime, name, None) == ContentKind::Html
}

/// Strictly checks whether an attachment's MIME type or filename identifies it as Markdown.
pub fn is_markdown_attachment(mime_type: &str, filename: &str) -> bool {
    let mime = (!mime_type.trim().is_empty()).then_some(mime_type);
    let name = (!filename.trim().is_empty()).then_some(filename);
    bitefoundry_html::sniff_content_kind(mime, name, None) == ContentKind::Markdown
}

/// Returns `true` when an attachment is HTML or Markdown and previewable via [`super::HtmlPreviewOverlay`].
pub fn is_previewable_markup_attachment(mime_type: &str, filename: &str) -> bool {
    is_html_attachment(mime_type, filename) || is_markdown_attachment(mime_type, filename)
}

/// Pre-processes Confluence Storage XHTML (`ac:structured-macro`, `<ac:parameter>`, CDATA,
/// `<ac:image>`, `<ac:task-list>`, `<ac:link>`) into clean standard HTML so `bitefoundry-html`
/// renders macros without leaking `<ac:parameter>` or raw diagram CDATA source.
pub fn normalize_confluence_storage_xhtml(raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    if !lower.contains("<ac:") && !lower.contains("<ri:") && !lower.contains("<![cdata[") {
        return raw.to_string();
    }

    let normalized = crate::adf::preprocess_storage_xhtml(raw);

    let fragment = Html::parse_fragment(&normalized);
    let mut out = String::with_capacity(raw.len());
    serialize_normalized_children(fragment.root_element(), &mut out);
    out
}

fn is_void_html_tag(tag: &str) -> bool {
    matches!(
        tag,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

fn collect_storage_raw_text(el: ElementRef<'_>) -> String {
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

fn serialize_normalized_children(parent: ElementRef<'_>, out: &mut String) {
    for child in parent.children() {
        match child.value() {
            Node::Text(t) => out.push_str(&escape_html(t)),
            Node::Element(_) => {
                if let Some(el) = ElementRef::wrap(child) {
                    serialize_normalized_element(el, out);
                }
            }
            _ => {}
        }
    }
}

fn serialize_normalized_element(el: ElementRef<'_>, out: &mut String) {
    let tag = el.value().name().to_ascii_lowercase();
    match tag.as_str() {
        "ac:parameter" | "ac:plain-text-body" => {}
        "ac:rich-text-body" | "ac:layout" | "ac:layout-section" | "ac:layout-cell" => {
            serialize_normalized_children(el, out);
        }
        "ac:structured-macro" => {
            let macro_name = el
                .value()
                .attr("ac:name")
                .unwrap_or("")
                .to_ascii_lowercase();
            let mut params = HashMap::<String, String>::new();
            let mut plain_body: Option<String> = None;
            let mut rich_body_el: Option<ElementRef<'_>> = None;

            for child in el.children().filter_map(ElementRef::wrap) {
                let cname = child.value().name().to_ascii_lowercase();
                if cname == "ac:parameter" {
                    if let Some(pname) = child.value().attr("ac:name") {
                        params.insert(
                            pname.to_ascii_lowercase(),
                            collect_storage_raw_text(child).trim().to_string(),
                        );
                    }
                } else if cname == "ac:plain-text-body" {
                    plain_body = Some(collect_storage_raw_text(child));
                } else if cname == "ac:rich-text-body" {
                    rich_body_el = Some(child);
                }
            }

            match macro_name.as_str() {
                "code" | "noformat" => {
                    let lang = params
                        .get("language")
                        .map(|s| s.trim())
                        .filter(|s| !s.is_empty());
                    let code = plain_body
                        .or_else(|| rich_body_el.map(collect_storage_raw_text))
                        .unwrap_or_default();
                    if let Some(l) = lang {
                        out.push_str(&format!(
                            "<pre><code class=\"language-{}\">{}</code></pre>",
                            escape_html_attr(l),
                            escape_html(&code)
                        ));
                    } else {
                        out.push_str(&format!("<pre><code>{}</code></pre>", escape_html(&code)));
                    }
                }
                "info" | "note" | "warning" | "tip" | "panel" => {
                    out.push_str("<blockquote>");
                    if let Some(title) = params
                        .get("title")
                        .map(|s| s.trim())
                        .filter(|s| !s.is_empty())
                    {
                        out.push_str(&format!("<p><strong>{}</strong></p>", escape_html(title)));
                    }
                    if let Some(rich) = rich_body_el {
                        serialize_normalized_children(rich, out);
                    } else if let Some(plain) = plain_body.filter(|s| !s.trim().is_empty()) {
                        out.push_str(&format!("<p>{}</p>", escape_html(plain.trim())));
                    }
                    out.push_str("</blockquote>");
                }
                "expand" => {
                    let title = params
                        .get("title")
                        .map(|s| s.trim())
                        .filter(|s| !s.is_empty())
                        .unwrap_or("Details");
                    out.push_str(&format!(
                        "<details><summary>{}</summary>",
                        escape_html(title)
                    ));
                    if let Some(rich) = rich_body_el {
                        serialize_normalized_children(rich, out);
                    }
                    out.push_str("</details>");
                }
                "html" => {
                    if let Some(html_body) = plain_body {
                        out.push_str(&html_body);
                    } else if let Some(rich) = rich_body_el {
                        serialize_normalized_children(rich, out);
                    }
                }
                "status" => {
                    if let Some(title) = params
                        .get("title")
                        .map(|s| s.trim())
                        .filter(|s| !s.is_empty())
                    {
                        out.push_str(&format!("<span>[{}]</span>", escape_html(title)));
                    }
                }
                "jira" => {
                    if let Some(key) = params
                        .get("key")
                        .map(|s| s.trim())
                        .filter(|s| !s.is_empty())
                    {
                        out.push_str(&format!("<span>{}</span>", escape_html(key)));
                    }
                }
                "mermaid" | "drawio" | "gliffy" | "plantuml" | "chart" => {
                    out.push_str(&format!(
                        "<blockquote><p>[◈ Diagram ({}) · Press o for Browser]</p></blockquote>",
                        escape_html(&macro_name)
                    ));
                }
                _ => {
                    if let Some(rich) = rich_body_el {
                        serialize_normalized_children(rich, out);
                    }
                }
            }
        }
        "ac:image" => {
            let alt = el
                .value()
                .attr("ac:alt")
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let mut src: Option<&str> = None;
            for child in el.descendants().filter_map(ElementRef::wrap) {
                let cname = child.value().name().to_ascii_lowercase();
                if cname == "ri:url" {
                    src = child.value().attr("ri:value");
                } else if cname == "ri:attachment" && src.is_none() {
                    src = child.value().attr("ri:filename");
                }
            }
            let src_val = src.unwrap_or("");
            let alt_val = alt.or(src).unwrap_or("image");
            out.push_str(&format!(
                "<img src=\"{}\" alt=\"{}\">",
                escape_html_attr(src_val),
                escape_html_attr(alt_val)
            ));
        }
        "ac:link" => {
            let mut label: Option<String> = None;
            let mut fallback: Option<String> = None;
            for child in el.descendants().filter_map(ElementRef::wrap) {
                let cname = child.value().name().to_ascii_lowercase();
                if cname == "ac:plain-text-link-body" || cname == "ac:link-body" {
                    let t = collect_storage_raw_text(child).trim().to_string();
                    if !t.is_empty() {
                        label = Some(t);
                    }
                } else if cname == "ri:page" {
                    if let Some(t) = child.value().attr("ri:content-title") {
                        fallback = Some(t.to_string());
                    }
                } else if cname == "ri:user" {
                    fallback = child
                        .value()
                        .attr("ri:username")
                        .or_else(|| child.value().attr("ri:account-id"))
                        .map(|u| format!("@{u}"));
                }
            }
            if let Some(text) = label.or(fallback) {
                out.push_str(&escape_html(&text));
            }
        }
        "ac:task-list" => {
            out.push_str("<ul>");
            for child in el.children().filter_map(ElementRef::wrap) {
                if child.value().name().eq_ignore_ascii_case("ac:task") {
                    let mut checked = false;
                    let mut body_el: Option<ElementRef<'_>> = None;
                    for sub in child.children().filter_map(ElementRef::wrap) {
                        let sname = sub.value().name().to_ascii_lowercase();
                        if sname == "ac:task-status" {
                            let status = collect_storage_raw_text(sub).trim().to_ascii_lowercase();
                            checked = matches!(status.as_str(), "complete" | "completed" | "done");
                        } else if sname == "ac:task-body" {
                            body_el = Some(sub);
                        }
                    }
                    out.push_str("<li><input type=\"checkbox\"");
                    if checked {
                        out.push_str(" checked");
                    }
                    out.push_str("> ");
                    if let Some(b) = body_el {
                        serialize_normalized_children(b, out);
                    }
                    out.push_str("</li>");
                }
            }
            out.push_str("</ul>");
        }
        _ if tag.starts_with("ac:") || tag.starts_with("ri:") => {
            serialize_normalized_children(el, out);
        }
        _ => {
            let orig_name = el.value().name();
            out.push('<');
            out.push_str(orig_name);
            for (k, v) in el.value().attrs() {
                out.push(' ');
                out.push_str(k);
                out.push_str("=\"");
                out.push_str(&escape_html_attr(v));
                out.push('"');
            }
            out.push('>');
            if !is_void_html_tag(&tag) {
                if tag == "script" || tag == "style" {
                    for child in el.children() {
                        if let Node::Text(t) = child.value() {
                            out.push_str(t);
                        }
                    }
                } else {
                    serialize_normalized_children(el, out);
                }
                out.push_str("</");
                out.push_str(orig_name);
                out.push('>');
            }
        }
    }
}

/// Builds interactive HTML markup for a Confluence [`PageDetail`] (preserving Confluence storage/rendered
/// HTML after normalizing Confluence storage macros, otherwise converting Markdown / `DocBlock` AST to HTML).
pub fn page_detail_to_html(page: &PageDetail) -> String {
    let raw = page.body_raw.trim();
    let rep = page.body_representation.trim().to_ascii_lowercase();
    let raw_is_html = !raw.is_empty()
        && (rep == "storage"
            || rep == "html"
            || rep.contains("view")
            || bitefoundry_html::looks_like_html_bytes(raw.as_bytes()));

    if raw_is_html {
        let normalized = normalize_confluence_storage_xhtml(raw);
        let head_lower: String = normalized
            .chars()
            .take(256)
            .collect::<String>()
            .to_ascii_lowercase();
        if head_lower.contains("<!doctype") || head_lower.contains("<html") {
            return normalized;
        }
        return format!(
            "<article><h1>{}</h1>\n{normalized}\n</article>",
            escape_html(&page.summary.title)
        );
    }

    let md = if !page.body_markdown.trim().is_empty() {
        page.body_markdown.clone()
    } else if !page.blocks.is_empty() {
        adf::blocks_to_markdown(&page.blocks)
    } else {
        String::new()
    };

    let body_html = if md.trim().is_empty() {
        "<p>(empty page body)</p>".to_string()
    } else {
        adf::markdown_to_storage_xhtml(&md)
    };

    let mut out = format!(
        "<article><h1>{}</h1>\n<p><strong>Space:</strong> {} · <strong>Version:</strong> v{}</p>\n{body_html}",
        escape_html(&page.summary.title),
        escape_html(&page.summary.space_key),
        page.summary.version_number,
    );
    if !page.summary.web_url.trim().is_empty() {
        out.push_str(&format!(
            "\n<p><a href=\"{}\">Open in Confluence</a></p>",
            escape_html_attr(&page.summary.web_url)
        ));
    }
    out.push_str("\n</article>");
    out
}

/// Builds interactive HTML markup for a Jira [`IssueDetail`] (preserving raw HTML description if present,
/// otherwise converting Markdown / `DocBlock` AST to HTML with collapsible comments).
pub fn issue_detail_to_html(issue: &IssueDetail) -> String {
    let s = &issue.summary;
    let raw_desc = issue.description_raw.trim();
    let desc_html =
        if !raw_desc.is_empty() && bitefoundry_html::looks_like_html_bytes(raw_desc.as_bytes()) {
            raw_desc.to_string()
        } else {
            let md = if !issue.description_markdown.trim().is_empty() {
                issue.description_markdown.clone()
            } else if !issue.description_blocks.is_empty() {
                adf::blocks_to_markdown(&issue.description_blocks)
            } else {
                String::new()
            };
            if md.trim().is_empty() {
                "<p>(no description)</p>".to_string()
            } else {
                adf::markdown_to_storage_xhtml(&md)
            }
        };

    let assignee = s
        .assignee
        .as_ref()
        .map(|u| u.display_name.as_str())
        .unwrap_or("Unassigned");
    let priority = s
        .priority
        .as_ref()
        .map(|p| p.name.as_str())
        .unwrap_or("Medium");

    let mut out = format!(
        "<article><h1>{}: {}</h1>\n<table><tr><th>Status</th><td>{}</td><th>Priority</th><td>{}</td></tr><tr><th>Assignee</th><td>{}</td><th>Project</th><td>{}</td></tr></table>\n<h2>Description</h2>\n{desc_html}",
        escape_html(&s.key),
        escape_html(&s.summary),
        escape_html(&s.status.name),
        escape_html(priority),
        escape_html(assignee),
        escape_html(&s.project_key),
    );

    if !issue.comments.is_empty() {
        out.push_str(&format!(
            "\n<details open><summary>Comments ({})</summary>",
            issue.comments.len()
        ));
        for c in &issue.comments {
            let c_html = if !c.body_markdown.trim().is_empty() {
                adf::markdown_to_storage_xhtml(&c.body_markdown)
            } else {
                format!("<p>{}</p>", escape_html(&c.body_raw))
            };
            out.push_str(&format!(
                "\n<section><p><strong>{}</strong> ({})</p>{c_html}</section>",
                escape_html(&c.author.display_name),
                escape_html(&c.created_at),
            ));
        }
        out.push_str("\n</details>");
    }

    if !s.web_url.trim().is_empty() {
        out.push_str(&format!(
            "\n<p><a href=\"{}\">Open {} in Jira</a></p>",
            escape_html_attr(&s.web_url),
            escape_html(&s.key)
        ));
    }
    out.push_str("\n</article>");
    out
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn escape_html_attr(s: &str) -> String {
    escape_html(s).replace('"', "&quot;")
}
