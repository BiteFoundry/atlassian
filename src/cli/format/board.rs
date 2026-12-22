//! Unicode box-drawing Kanban board renderer for CLI output.

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::{
    models::{BoardSummary, IssueSummary, SprintSummary, StatusCategory},
    safe_text::sanitize_terminal_inline,
};

pub(crate) fn format_kanban_board(
    board: &BoardSummary,
    sprint: Option<&SprintSummary>,
    issues: &[IssueSummary],
) -> String {
    let mut columns: Vec<(String, Vec<&IssueSummary>)> = if !board.columns.is_empty() {
        board
            .columns
            .iter()
            .map(|c| (c.name.clone(), Vec::new()))
            .collect()
    } else {
        vec![
            ("TO DO".to_string(), Vec::new()),
            ("IN PROGRESS".to_string(), Vec::new()),
            ("DONE".to_string(), Vec::new()),
        ]
    };

    for issue in issues {
        let idx = if !board.columns.is_empty() {
            board
                .columns
                .iter()
                .position(|c| {
                    c.status_ids.iter().any(|id| id == &issue.status.id)
                        || c.status_names
                            .iter()
                            .any(|n| n.eq_ignore_ascii_case(&issue.status.name))
                })
                .or_else(|| {
                    board
                        .columns
                        .iter()
                        .position(|c| c.category_hint == issue.status.category)
                })
                .unwrap_or(0)
        } else {
            match issue.status.category {
                StatusCategory::Todo => 0,
                StatusCategory::InProgress => 1,
                StatusCategory::Done => 2,
            }
        };
        if let Some((_, list)) = columns.get_mut(idx) {
            list.push(issue);
        }
    }

    let col_width: usize = 28;
    let mut out = String::new();
    let sprint_label = sprint
        .map(|s| {
            format!(
                " · Sprint: {} [{}]",
                sanitize_terminal_inline(&s.name),
                sanitize_terminal_inline(&s.state)
            )
        })
        .unwrap_or_default();
    out.push_str(&format!(
        "Board #{}: {} ({}){sprint_label}\n",
        board.id,
        sanitize_terminal_inline(&board.name),
        sanitize_terminal_inline(&board.board_type)
    ));

    if board.columns_fallback {
        out.push_str("(default columns — board config unavailable)\n");
    }
    let col_count = columns.len().max(1);
    let top = format!(
        "┌{}┐\n",
        vec!["─".repeat(col_width + 2); col_count].join("┬")
    );
    let mid = format!(
        "├{}┤\n",
        vec!["─".repeat(col_width + 2); col_count].join("┼")
    );
    let bot = format!(
        "└{}┘\n",
        vec!["─".repeat(col_width + 2); col_count].join("┴")
    );

    out.push_str(&top);
    let header_cells: Vec<String> = columns
        .iter()
        .map(|(name, list)| {
            let label = format!("{name} ({})", list.len());
            format!(" {} ", pad_width(&label, col_width))
        })
        .collect();
    out.push_str(&format!("│{}│\n", header_cells.join("│")));
    out.push_str(&mid);

    let max_cards = columns.iter().map(|(_, l)| l.len()).max().unwrap_or(0);
    if max_cards == 0 {
        let empty_cells: Vec<String> = columns
            .iter()
            .enumerate()
            .map(|(i, _)| {
                let txt = if i == 0 { "(no issues)" } else { "" };
                format!(" {} ", pad_width(txt, col_width))
            })
            .collect();
        out.push_str(&format!("│{}│\n", empty_cells.join("│")));
    } else {
        for row in 0..max_cards {
            let line1: Vec<String> = columns
                .iter()
                .map(|(_, list)| {
                    let text = list
                        .get(row)
                        .map(|i| {
                            let assignee = i
                                .assignee
                                .as_ref()
                                .map(|u| u.display_name.as_str())
                                .unwrap_or("-");
                            format!("{} ({assignee})", i.key)
                        })
                        .unwrap_or_default();
                    format!(" {} ", pad_width(&text, col_width))
                })
                .collect();
            let line2: Vec<String> = columns
                .iter()
                .map(|(_, list)| {
                    let text = list.get(row).map(|i| i.summary.clone()).unwrap_or_default();
                    format!(" {} ", pad_width(&text, col_width))
                })
                .collect();
            out.push_str(&format!("│{}│\n", line1.join("│")));
            out.push_str(&format!("│{}│\n", line2.join("│")));
        }
    }
    out.push_str(&bot);
    out
}

fn pad_width(raw: &str, max_width: usize) -> String {
    let clean = sanitize_terminal_inline(raw);
    let mut acc = String::new();
    let mut width = 0;
    for ch in clean.chars() {
        let cw = ch.width().unwrap_or(0);
        if width + cw > max_width {
            if max_width >= 1 {
                while width + 1 > max_width && !acc.is_empty() {
                    if let Some(popped) = acc.pop() {
                        width = width.saturating_sub(popped.width().unwrap_or(0));
                    }
                }
                acc.push('…');
                width += 1;
            }
            break;
        }
        acc.push(ch);
        width += cw;
    }
    if width < max_width {
        acc.push_str(&" ".repeat(max_width - width));
    }
    let _ = acc.width();
    acc
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{IssueStatus, IssueType, UserSummary};

    #[test]
    fn kanban_board_sanitizes_ansi_bidi_and_unicode_tags() {
        let board = BoardSummary {
            id: 7,
            name: "\x1b[31mEvil\x1b[0m Board".into(),
            board_type: "scrum".into(),
            project_key: Some("ENG".into()),
            ..Default::default()
        };
        let issue = IssueSummary {
            key: "ENG-1".into(),
            id: "1".into(),
            summary: format!("Fix\x1b]52;c;secret\x07 \u{202E}bug{}\nfake", '\u{E0001}'),
            status: IssueStatus {
                id: "1".into(),
                name: "To Do".into(),
                category: StatusCategory::Todo,
            },
            issue_type: IssueType {
                name: "Task".into(),
                ..Default::default()
            },
            assignee: Some(UserSummary {
                display_name: "Alice\x1b[2J".into(),
                ..Default::default()
            }),
            ..Default::default()
        };

        let rendered = format_kanban_board(&board, None, &[issue]);
        assert!(!rendered.contains('\x1b'));
        assert!(!rendered.contains('\u{202E}'));
        assert!(!rendered.contains('\u{E0001}'));
        assert!(rendered.contains("Board #7: Evil Board (scrum)"));
        assert!(rendered.contains("ENG-1 (Alice)"));
        assert!(rendered.contains("Fix bug fake"));
    }
}
