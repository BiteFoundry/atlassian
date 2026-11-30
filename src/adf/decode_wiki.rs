use crate::models::{DocBlock, InlineNode, InlineStyle, PanelKind};

use super::refs::{
    extract_issue_key_from_url, extract_page_id_from_url, split_text_with_issue_refs,
};

/// Parses Jira Data Center/Server Wiki Markup (`h1.`, `{code}`, `{panel}`, `||hdr||`, `[PROJ-123]`) into `DocBlock`s.
pub fn parse_jira_wiki(markup: &str) -> Vec<DocBlock> {
    if markup.trim().is_empty() {
        return Vec::new();
    }
    let lines: Vec<&str> = markup.lines().collect();
    let mut blocks = Vec::new();
    let mut i = 0usize;

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();

        if trimmed.is_empty() {
            i += 1;
            continue;
        }

        // Horizontal rule
        if trimmed == "----" || trimmed == "---" {
            blocks.push(DocBlock::Rule);
            i += 1;
            continue;
        }

        // Headings: h1. .. h6.
        if let Some((level, rest)) = parse_wiki_heading(trimmed) {
            blocks.push(DocBlock::Heading {
                level,
                spans: parse_wiki_inlines(rest),
            });
            i += 1;
            continue;
        }

        // {code...} / {noformat}
        if trimmed.starts_with("{code") || trimmed.starts_with("{noformat") {
            let is_noformat = trimmed.starts_with("{noformat");
            let end_tag = if is_noformat { "{noformat}" } else { "{code}" };
            if let Some(close_brace) = trimmed.find('}') {
                let header = &trimmed[1..close_brace];
                let language = if is_noformat {
                    None
                } else {
                    extract_wiki_code_lang(header)
                };
                let after_open = &trimmed[close_brace + 1..];
                if let Some(end_pos) = after_open.find(end_tag) {
                    blocks.push(DocBlock::CodeBlock {
                        language,
                        code: after_open[..end_pos].trim().to_string(),
                    });
                    i += 1;
                    continue;
                }
                let mut code_lines = Vec::new();
                if !after_open.is_empty() {
                    code_lines.push(after_open.to_string());
                }
                i += 1;
                while i < lines.len() {
                    let cur = lines[i];
                    if let Some(pos) = cur.find(end_tag) {
                        let tail = cur[..pos].trim_end();
                        if !tail.is_empty() {
                            code_lines.push(tail.to_string());
                        }
                        i += 1;
                        break;
                    }
                    code_lines.push(cur.to_string());
                    i += 1;
                }
                blocks.push(DocBlock::CodeBlock {
                    language,
                    code: code_lines.join("\n"),
                });
                continue;
            }
        }

        // {panel...} / {info} / {note} / {warning} / {tip}
        if let Some((kind, title, open_tag, after_open)) = parse_wiki_panel_open(trimmed) {
            let end_tag = format!("{{{open_tag}}}");
            if let Some(pos) = after_open.find(&end_tag) {
                let inner = &after_open[..pos];
                blocks.push(DocBlock::Panel {
                    kind,
                    title,
                    blocks: parse_jira_wiki(inner),
                });
                i += 1;
                continue;
            }
            let mut inner_lines = Vec::new();
            if !after_open.trim().is_empty() {
                inner_lines.push(after_open.to_string());
            }
            i += 1;
            while i < lines.len() {
                let cur = lines[i];
                if let Some(pos) = cur.find(&end_tag) {
                    let tail = cur[..pos].trim_end();
                    if !tail.is_empty() {
                        inner_lines.push(tail.to_string());
                    }
                    i += 1;
                    break;
                }
                inner_lines.push(cur.to_string());
                i += 1;
            }
            blocks.push(DocBlock::Panel {
                kind,
                title,
                blocks: parse_jira_wiki(&inner_lines.join("\n")),
            });
            continue;
        }

        // {quote}...{quote}
        if let Some(after_open) = trimmed.strip_prefix("{quote}") {
            if let Some(pos) = after_open.find("{quote}") {
                blocks.push(DocBlock::Blockquote {
                    blocks: parse_jira_wiki(&after_open[..pos]),
                });
                i += 1;
                continue;
            }
            let mut inner_lines = Vec::new();
            if !after_open.trim().is_empty() {
                inner_lines.push(after_open.to_string());
            }
            i += 1;
            while i < lines.len() {
                let cur = lines[i];
                if let Some(pos) = cur.find("{quote}") {
                    let tail = cur[..pos].trim_end();
                    if !tail.is_empty() {
                        inner_lines.push(tail.to_string());
                    }
                    i += 1;
                    break;
                }
                inner_lines.push(cur.to_string());
                i += 1;
            }
            blocks.push(DocBlock::Blockquote {
                blocks: parse_jira_wiki(&inner_lines.join("\n")),
            });
            continue;
        }

        // bq. single line quote
        if let Some(rest) = trimmed.strip_prefix("bq. ") {
            blocks.push(DocBlock::Blockquote {
                blocks: vec![DocBlock::Paragraph {
                    spans: parse_wiki_inlines(rest),
                }],
            });
            i += 1;
            continue;
        }

        // Table: ||hdr|| or |cell|
        if trimmed.starts_with("||") || (trimmed.starts_with('|') && trimmed.ends_with('|')) {
            let mut headers: Vec<Vec<InlineNode>> = Vec::new();
            let mut rows: Vec<Vec<Vec<InlineNode>>> = Vec::new();
            while i < lines.len() {
                let t = lines[i].trim();
                if t.starts_with("||") {
                    let cells = split_wiki_table_cells(t, "||");
                    let parsed: Vec<Vec<InlineNode>> =
                        cells.into_iter().map(|c| parse_wiki_inlines(&c)).collect();
                    if headers.is_empty() && rows.is_empty() {
                        headers = parsed;
                    } else {
                        rows.push(parsed);
                    }
                    i += 1;
                } else if t.starts_with('|') {
                    let cells = split_wiki_table_cells(t, "|");
                    let parsed: Vec<Vec<InlineNode>> =
                        cells.into_iter().map(|c| parse_wiki_inlines(&c)).collect();
                    rows.push(parsed);
                    i += 1;
                } else {
                    break;
                }
            }
            blocks.push(DocBlock::Table { headers, rows });
            continue;
        }

        // Bullet / Ordered list
        if is_wiki_bullet_line(trimmed) {
            let mut items = Vec::new();
            while i < lines.len() && is_wiki_bullet_line(lines[i].trim()) {
                let t = lines[i].trim();
                let rest = t.trim_start_matches('*').trim_start();
                items.push(vec![DocBlock::Paragraph {
                    spans: parse_wiki_inlines(rest),
                }]);
                i += 1;
            }
            blocks.push(DocBlock::BulletList { items });
            continue;
        }

        if is_wiki_ordered_line(trimmed) {
            let mut items = Vec::new();
            while i < lines.len() && is_wiki_ordered_line(lines[i].trim()) {
                let t = lines[i].trim();
                let rest = t.trim_start_matches('#').trim_start();
                items.push(vec![DocBlock::Paragraph {
                    spans: parse_wiki_inlines(rest),
                }]);
                i += 1;
            }
            blocks.push(DocBlock::OrderedList { start: 1, items });
            continue;
        }

        // Media line: !file.png! or !file.png|alt=foo!
        if trimmed.starts_with('!')
            && trimmed.ends_with('!')
            && !trimmed.ends_with("\\!")
            && trimmed.len() > 2
            && !trimmed[1..trimmed.len() - 1].contains('\n')
            && !trimmed[1..trimmed.len() - 1].contains(' ')
        {
            let inner = &trimmed[1..trimmed.len() - 1];
            let filename = inner.split('|').next().unwrap_or(inner).trim().to_string();
            blocks.push(DocBlock::Media {
                id_or_filename: filename,
                alt: None,
                url: None,
            });
            i += 1;
            continue;
        }

        // Paragraph: collect contiguous normal lines
        let mut para_lines = Vec::new();
        while i < lines.len() {
            let t = lines[i].trim();
            if t.is_empty()
                || t == "----"
                || parse_wiki_heading(t).is_some()
                || t.starts_with("{code")
                || t.starts_with("{noformat")
                || t.starts_with("{quote}")
                || t.starts_with("bq. ")
                || parse_wiki_panel_open(t).is_some()
                || t.starts_with("||")
                || (t.starts_with('|') && t.ends_with('|'))
                || is_wiki_bullet_line(t)
                || is_wiki_ordered_line(t)
            {
                break;
            }
            para_lines.push(t);
            i += 1;
        }
        let joined = para_lines.join(" ");
        blocks.push(DocBlock::Paragraph {
            spans: parse_wiki_inlines(&joined),
        });
    }

    blocks
}

fn parse_wiki_heading(trimmed: &str) -> Option<(u8, &str)> {
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 3 && bytes[0] == b'h' && (b'1'..=b'6').contains(&bytes[1]) && bytes[2] == b'.'
    {
        let level = bytes[1] - b'0';
        let rest = trimmed[3..].trim();
        Some((level, rest))
    } else {
        None
    }
}

fn extract_wiki_code_lang(header: &str) -> Option<String> {
    let rest = header.strip_prefix("code")?.trim_start_matches(':').trim();
    if rest.is_empty() {
        return None;
    }
    if !rest.contains('=') {
        return Some(rest.to_string());
    }
    for part in rest.split('|') {
        let part = part.trim();
        if let Some((k, v)) = part.split_once('=') {
            if k.trim().eq_ignore_ascii_case("language") || k.trim().eq_ignore_ascii_case("lang") {
                let v = v.trim();
                if !v.is_empty() {
                    return Some(v.to_string());
                }
            }
        } else if !part.is_empty() {
            return Some(part.to_string());
        }
    }
    None
}

fn parse_wiki_panel_open(trimmed: &str) -> Option<(PanelKind, Option<String>, &'static str, &str)> {
    for (tag, kind) in [
        ("panel", PanelKind::Info),
        ("info", PanelKind::Info),
        ("note", PanelKind::Note),
        ("warning", PanelKind::Warning),
        ("tip", PanelKind::Success),
    ] {
        let prefix = format!("{{{tag}");
        if let Some(rest) = trimmed.strip_prefix(&prefix) {
            if rest.starts_with('}') || rest.starts_with(':') {
                if let Some(close_idx) = trimmed.find('}') {
                    let header = &trimmed[1..close_idx];
                    let title = header.split_once(':').and_then(|(_, params)| {
                        params.split('|').find_map(|p| {
                            let (k, v) = p.split_once('=')?;
                            if k.trim().eq_ignore_ascii_case("title") {
                                let t = v.trim();
                                if !t.is_empty() {
                                    return Some(t.to_string());
                                }
                            }
                            None
                        })
                    });
                    return Some((kind, title, tag, &trimmed[close_idx + 1..]));
                }
            }
        }
    }
    None
}

fn split_wiki_table_cells(line: &str, delim: &str) -> Vec<String> {
    let trimmed = line.trim();
    let stripped = trimmed
        .strip_prefix(delim)
        .unwrap_or(trimmed)
        .strip_suffix(delim)
        .unwrap_or(trimmed);
    stripped
        .split(delim)
        .map(|s| s.trim().to_string())
        .collect()
}

fn is_wiki_bullet_line(trimmed: &str) -> bool {
    let stars = trimmed.bytes().take_while(|&b| b == b'*').count();
    stars >= 1 && trimmed[stars..].starts_with(' ')
}

fn is_wiki_ordered_line(trimmed: &str) -> bool {
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    hashes >= 1 && trimmed[hashes..].starts_with(' ')
}

pub(crate) fn is_wiki_escapable(ch: char) -> bool {
    matches!(
        ch,
        '\\' | '*' | '_' | '+' | '~' | '^' | '{' | '}' | '[' | ']' | '!' | '|' | '#' | '-'
    )
}

fn parse_wiki_inlines(input: &str) -> Vec<InlineNode> {
    let mut out = Vec::new();
    let mut buf = String::new();
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0usize;

    let flush_buf = |buf: &mut String, out: &mut Vec<InlineNode>| {
        if !buf.is_empty() {
            let taken = std::mem::take(buf);
            out.extend(split_text_with_issue_refs(&taken, &InlineStyle::default()));
        }
    };

    while i < chars.len() {
        // Backslash-escaped wiki metacharacters: \_, \#, \!, etc.
        if chars[i] == '\\' && i + 1 < chars.len() && is_wiki_escapable(chars[i + 1]) {
            buf.push(chars[i + 1]);
            i += 2;
            continue;
        }

        // {{monospace}}
        if i + 1 < chars.len() && chars[i] == '{' && chars[i + 1] == '{' {
            if let Some(end) = find_char_seq(&chars, i + 2, &['}', '}']) {
                flush_buf(&mut buf, &mut out);
                let code_text: String = chars[i + 2..end].iter().collect();
                out.push(InlineNode::Text {
                    text: code_text,
                    style: InlineStyle {
                        code: true,
                        ..Default::default()
                    },
                });
                i = end + 2;
                continue;
            }
        }

        // [~username] or [title|url] or [url]
        if chars[i] == '[' {
            if let Some(end) = chars[i + 1..]
                .iter()
                .position(|&c| c == ']')
                .map(|p| i + 1 + p)
            {
                let inner: String = chars[i + 1..end].iter().collect();
                if let Some(user) = inner.strip_prefix('~') {
                    flush_buf(&mut buf, &mut out);
                    let clean = user.strip_prefix("accountid:").unwrap_or(user).trim();
                    out.push(InlineNode::Mention {
                        id: clean.to_string(),
                        display: clean.to_string(),
                    });
                    i = end + 1;
                    continue;
                } else if let Some((title, url)) = inner.split_once('|') {
                    flush_buf(&mut buf, &mut out);
                    let url_t = url.trim();
                    let title_t = title.trim();
                    if let Some(key) = extract_issue_key_from_url(url_t) {
                        out.push(InlineNode::IssueRef { key });
                    } else if let Some(page_id) = extract_page_id_from_url(url_t) {
                        out.push(InlineNode::PageRef {
                            page_id,
                            title: title_t.to_string(),
                        });
                    } else {
                        out.push(InlineNode::Text {
                            text: title_t.to_string(),
                            style: InlineStyle {
                                link_url: Some(url_t.to_string()),
                                ..Default::default()
                            },
                        });
                    }
                    i = end + 1;
                    continue;
                } else if inner.starts_with("http://") || inner.starts_with("https://") {
                    flush_buf(&mut buf, &mut out);
                    let url_t = inner.trim();
                    if let Some(key) = extract_issue_key_from_url(url_t) {
                        out.push(InlineNode::IssueRef { key });
                    } else if let Some(page_id) = extract_page_id_from_url(url_t) {
                        out.push(InlineNode::PageRef {
                            page_id,
                            title: url_t.to_string(),
                        });
                    } else {
                        out.push(InlineNode::Text {
                            text: url_t.to_string(),
                            style: InlineStyle {
                                link_url: Some(url_t.to_string()),
                                ..Default::default()
                            },
                        });
                    }
                    i = end + 1;
                    continue;
                }
            }
        }

        // *bold*, _italic_, -strike-, +underline+
        if matches!(chars[i], '*' | '_' | '-' | '+') && is_wiki_delim_open(&chars, i) {
            let delim = chars[i];
            if let Some(end) = find_closing_wiki_delim(&chars, i + 1, delim) {
                flush_buf(&mut buf, &mut out);
                let inner = unescape_wiki_chars(&chars[i + 1..end]);
                let mut style = InlineStyle::default();
                match delim {
                    '*' => style.bold = true,
                    '_' => style.italic = true,
                    '-' => style.strike = true,
                    '+' => style.underline = true,
                    _ => {}
                }
                out.push(InlineNode::Text { text: inner, style });
                i = end + 1;
                continue;
            }
        }

        buf.push(chars[i]);
        i += 1;
    }

    flush_buf(&mut buf, &mut out);
    out
}

fn unescape_wiki_chars(slice: &[char]) -> String {
    let mut out = String::with_capacity(slice.len());
    let mut idx = 0usize;
    while idx < slice.len() {
        if slice[idx] == '\\' && idx + 1 < slice.len() && is_wiki_escapable(slice[idx + 1]) {
            out.push(slice[idx + 1]);
            idx += 2;
        } else {
            out.push(slice[idx]);
            idx += 1;
        }
    }
    out
}

fn find_char_seq(chars: &[char], start: usize, seq: &[char]) -> Option<usize> {
    if seq.is_empty() || start + seq.len() > chars.len() {
        return None;
    }
    (start..=chars.len() - seq.len()).find(|&idx| &chars[idx..idx + seq.len()] == seq)
}

fn is_wiki_delim_open(chars: &[char], idx: usize) -> bool {
    let prev_ok = idx == 0 || !chars[idx - 1].is_alphanumeric();
    let next_ok =
        idx + 1 < chars.len() && !chars[idx + 1].is_whitespace() && chars[idx + 1] != chars[idx];
    prev_ok && next_ok
}

fn find_closing_wiki_delim(chars: &[char], start: usize, delim: char) -> Option<usize> {
    let mut j = start;
    while j < chars.len() {
        if chars[j] == '\\' && j + 1 < chars.len() && is_wiki_escapable(chars[j + 1]) {
            j += 2;
            continue;
        }
        if chars[j] == delim && j > start && !chars[j - 1].is_whitespace() {
            let next_ok = j + 1 >= chars.len() || !chars[j + 1].is_alphanumeric();
            if next_ok {
                return Some(j);
            }
        }
        j += 1;
    }
    None
}
