//! Shared JQL/CQL query heuristics, limit clamping, and unified search hit mappers.

use crate::models::{IssueSummary, PageSummary, SearchHitKind, UnifiedSearchHit};

pub(crate) fn clamp_limit(limit: usize) -> usize {
    limit.clamp(1, 1_000)
}

pub(crate) fn escape_jql_str(raw: &str) -> String {
    raw.replace('\\', "\\\\").replace('"', "\\\"")
}

const JQL_AUTO_FIELDS: &[&str] = &[
    "project",
    "key",
    "issuekey",
    "issuetype",
    "type",
    "status",
    "assignee",
    "reporter",
    "summary",
    "text",
    "labels",
    "priority",
    "created",
    "updated",
    "resolution",
    "sprint",
];

const CQL_AUTO_FIELDS: &[&str] = &[
    "space",
    "type",
    "title",
    "text",
    "ancestor",
    "parent",
    "label",
    "creator",
    "created",
    "lastmodified",
    "id",
];

pub(crate) fn looks_like_jql_expr(raw: &str) -> bool {
    looks_like_structured_query_expr(raw, JQL_AUTO_FIELDS, true)
}

pub(crate) fn looks_like_cql_expr(raw: &str) -> bool {
    looks_like_structured_query_expr(raw, CQL_AUTO_FIELDS, false)
}

fn looks_like_structured_query_expr(raw: &str, known_fields: &[&str], allow_jira_cf: bool) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }

    // Leading `ORDER BY <expr>`
    if let Some(after_order) = strip_ascii_keyword(trimmed, "order") {
        let after_ws = after_order.trim_start();
        if after_ws.len() < after_order.len() {
            if let Some(after_by) = strip_ascii_keyword(after_ws, "by") {
                let operand = after_by.trim_start();
                if operand.len() < after_by.len() && !operand.is_empty() {
                    return true;
                }
            }
        }
    }

    let Some(after_field) = consume_query_field(trimmed, known_fields, allow_jira_cf) else {
        return false;
    };
    consume_operator_and_operand(after_field)
}

fn strip_ascii_keyword<'a>(input: &'a str, kw: &str) -> Option<&'a str> {
    if input.len() < kw.len() || !input.is_char_boundary(kw.len()) {
        return None;
    }
    let (head, tail) = input.split_at(kw.len());
    if !head.eq_ignore_ascii_case(kw) {
        return None;
    }
    if tail
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return None;
    }
    Some(tail)
}

fn consume_query_field<'a>(
    input: &'a str,
    known_fields: &[&str],
    allow_jira_cf: bool,
) -> Option<&'a str> {
    // Quoted field name: "Custom Field" = ...
    if let Some(rest) = input.strip_prefix('"') {
        let mut escaped = false;
        let mut inner_len = 0usize;
        for (idx, ch) in rest.char_indices() {
            if escaped {
                escaped = false;
                inner_len += 1;
                continue;
            }
            if ch == '\\' {
                escaped = true;
                inner_len += 1;
                continue;
            }
            if ch == '"' {
                if inner_len == 0 {
                    return None;
                }
                return Some(&rest[idx + 1..]);
            }
            inner_len += 1;
        }
        return None;
    }

    // Jira custom field syntax: cf[10016]
    if allow_jira_cf && input.len() >= 5 && input.is_char_boundary(3) {
        let (prefix, rest) = input.split_at(3);
        if prefix.eq_ignore_ascii_case("cf[") {
            let digits = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
            if digits > 0 && rest.as_bytes().get(digits) == Some(&b']') {
                return Some(&rest[digits + 1..]);
            }
        }
    }

    // Known field identifier (case-insensitive, word boundary)
    for &field in known_fields {
        if let Some(tail) = strip_ascii_keyword(input, field) {
            return Some(tail);
        }
    }
    None
}

fn consume_operator_and_operand(after_field: &str) -> bool {
    let op_start = after_field.trim_start();
    let had_ws_before_op = op_start.len() < after_field.len();

    for sym in ["!=", "!~", "<=", ">=", "=", "~", "<", ">"] {
        if let Some(after_op) = op_start.strip_prefix(sym) {
            return !after_op.trim().is_empty();
        }
    }

    if !had_ws_before_op {
        return false;
    }

    // `NOT IN`
    if let Some(after_not) = strip_ascii_keyword(op_start, "not") {
        let after_not_ws = after_not.trim_start();
        if after_not_ws.len() < after_not.len() {
            if let Some(after_in) = strip_ascii_keyword(after_not_ws, "in") {
                return has_keyword_operand(after_in, true);
            }
        }
    }
    // `IN`
    if let Some(after_in) = strip_ascii_keyword(op_start, "in") {
        return has_keyword_operand(after_in, true);
    }
    // `IS NOT` / `IS`
    if let Some(after_is) = strip_ascii_keyword(op_start, "is") {
        let after_is_ws = after_is.trim_start();
        if after_is_ws.len() < after_is.len() {
            if let Some(after_not) = strip_ascii_keyword(after_is_ws, "not") {
                return has_keyword_operand(after_not, false);
            }
            return !after_is_ws.is_empty();
        }
    }

    false
}

fn has_keyword_operand(after_kw: &str, allow_open_paren: bool) -> bool {
    let trimmed = after_kw.trim_start();
    if trimmed.is_empty() {
        return false;
    }
    trimmed.len() < after_kw.len() || (allow_open_paren && trimmed.starts_with('('))
}

pub(crate) fn issue_to_hit(issue: &IssueSummary) -> UnifiedSearchHit {
    UnifiedSearchHit {
        kind: SearchHitKind::JiraIssue,
        id_or_key: issue.key.clone(),
        container: issue.project_key.clone(),
        title: issue.summary.clone(),
        snippet: issue
            .assignee
            .as_ref()
            .map(|a| format!("{} · {}", issue.issue_type.name, a.display_name))
            .unwrap_or_else(|| issue.issue_type.name.clone()),
        status_or_version: issue.status.name.clone(),
        updated_at: issue.updated_at.clone(),
        web_url: issue.web_url.clone(),
    }
}

pub(crate) fn page_to_hit(page: &PageSummary) -> UnifiedSearchHit {
    UnifiedSearchHit {
        kind: SearchHitKind::ConfluencePage,
        id_or_key: page.id.clone(),
        container: page.space_key.clone(),
        title: page.title.clone(),
        snippet: page
            .author_name
            .clone()
            .unwrap_or_else(|| page.space_key.clone()),
        status_or_version: format!("v{}", page.version_number),
        updated_at: page.updated_at.clone(),
        web_url: page.web_url.clone(),
    }
}
