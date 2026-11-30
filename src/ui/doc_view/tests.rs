use std::borrow::Cow;

use ratatui::{style::Modifier, text::Line};
use unicode_width::UnicodeWidthStr;

use super::*;
use crate::models::{DocBlock, InlineNode, InlineStyle, PanelKind, StatusCategory};

fn lines_to_strings(lines: &[Line<'_>]) -> Vec<String> {
    lines
        .iter()
        .map(|l| {
            l.spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
        })
        .collect()
}

#[test]
fn reader_uses_stored_blocks_and_keeps_markdown_fallback() {
    let fallback = blocks_or_markdown(&[], Some("Cached **plain** text"));
    assert!(matches!(&fallback, Cow::Owned(_)));
    let blocks = blocks_or_markdown(&fallback, Some("unused markdown"));
    assert!(matches!(&blocks, Cow::Borrowed(_)));
    assert_eq!(blocks.as_ptr(), fallback.as_ptr());
    let lines = render_blocks(&blocks, 80, &Theme::default(), None, false);
    assert_eq!(lines_to_strings(&lines), ["Cached plain text"]);
    assert!(
        lines[0]
            .spans
            .iter()
            .any(|s| s.content == "plain" && s.style.add_modifier.contains(Modifier::BOLD)),
        "expected bold span for `plain` in {:?}",
        lines[0].spans
    );
    assert!(blocks_or_markdown(&[], None).is_empty());
}

#[test]
fn blocks_or_markdown_and_roundtrip_details_u() {
    let md = "## Heading\n**bold** and _italic_";
    let fallback = blocks_or_markdown(&[], Some(md));
    assert!(matches!(&fallback, Cow::Owned(_)));
    assert!(
        matches!(fallback.first(), Some(DocBlock::Heading { level: 2, .. })),
        "expected H2 heading block, got {fallback:?}"
    );
    let rendered = render_blocks(&fallback, 80, &Theme::default(), None, false);
    let text = lines_to_strings(&rendered).join("\n");
    assert!(text.contains("Heading"), "expected heading text:\n{text}");
    assert!(text.contains("bold"), "expected bold text:\n{text}");
    assert!(text.contains("italic"), "expected italic text:\n{text}");
    assert!(
        !text.contains("##"),
        "raw `##` leaked into rendered output:\n{text}"
    );
    assert!(
        !text.contains("**"),
        "raw `**` leaked into rendered output:\n{text}"
    );
    assert!(
        rendered.iter().flat_map(|l| &l.spans).any(|s| {
            s.content.contains("bold") && s.style.add_modifier.contains(Modifier::BOLD)
        }),
        "expected BOLD modifier on `bold`"
    );
    assert!(
        rendered.iter().flat_map(|l| &l.spans).any(|s| {
            s.content.contains("italic") && s.style.add_modifier.contains(Modifier::ITALIC)
        }),
        "expected ITALIC modifier on `italic`"
    );

    let details_blocks =
        crate::adf::parse_markdown("<details><summary>More</summary><u>Under</u></details>");
    assert_eq!(
        details_blocks.len(),
        1,
        "expected single Expand block: {details_blocks:?}"
    );
    match &details_blocks[0] {
        DocBlock::Expand { title, blocks } => {
            assert_eq!(title, "More");
            assert!(
                matches!(
                    blocks.as_slice(),
                    [DocBlock::Paragraph { spans }]
                        if spans.iter().any(|n| matches!(
                            n,
                            InlineNode::Text { text, style }
                                if text == "Under" && style.underline
                        ))
                ),
                "expected underlined `Under` paragraph inside Expand, got {blocks:?}"
            );
        }
        other => panic!("expected DocBlock::Expand, got {other:?}"),
    }

    let roundtrip_md = crate::adf::blocks_to_markdown(&details_blocks);
    let reparsed = crate::adf::parse_markdown(&roundtrip_md);
    assert_eq!(
        reparsed, details_blocks,
        "round-trip mismatch for:\n{roundtrip_md}"
    );
}

#[test]
fn renders_status_lozenge_panels_tables_and_code_blocks() {
    let theme = Theme::default();
    let blocks = vec![
        DocBlock::Paragraph {
            spans: vec![
                InlineNode::Text {
                    text: "Current status: ".into(),
                    style: InlineStyle::default(),
                },
                InlineNode::StatusLozenge {
                    text: "In Review".into(),
                    category: StatusCategory::InProgress,
                },
            ],
        },
        DocBlock::Panel {
            kind: PanelKind::Info,
            title: None,
            blocks: vec![DocBlock::Paragraph {
                spans: vec![InlineNode::Text {
                    text: "Informational callout body".into(),
                    style: InlineStyle::default(),
                }],
            }],
        },
        DocBlock::Panel {
            kind: PanelKind::Warning,
            title: Some("Caution".into()),
            blocks: vec![DocBlock::Paragraph {
                spans: vec![InlineNode::Text {
                    text: "Verify before deploying".into(),
                    style: InlineStyle::default(),
                }],
            }],
        },
        DocBlock::Table {
            headers: vec![
                vec![InlineNode::Text {
                    text: "Key".into(),
                    style: InlineStyle::default(),
                }],
                vec![InlineNode::Text {
                    text: "Assignee".into(),
                    style: InlineStyle::default(),
                }],
            ],
            rows: vec![vec![
                vec![InlineNode::Text {
                    text: "ATL-1".into(),
                    style: InlineStyle::default(),
                }],
                vec![InlineNode::Text {
                    text: "Alice".into(),
                    style: InlineStyle::default(),
                }],
            ]],
        },
        DocBlock::CodeBlock {
            language: Some("rust".into()),
            code: "fn main() {}".into(),
        },
    ];

    let rendered = render_blocks(&blocks, 80, &theme, None, false);
    let text = lines_to_strings(&rendered).join("\n");

    assert!(text.contains(" IN REVIEW "), "expected lozenge in:\n{text}");
    assert!(text.contains("▌ ℹ Info"), "expected info panel in:\n{text}");
    assert!(
        text.contains("▌ ⚠ Caution"),
        "expected warning panel in:\n{text}"
    );
    assert!(
        text.contains("┌"),
        "expected box-drawing table/code in:\n{text}"
    );
    assert!(
        text.contains("┬"),
        "expected table header separator in:\n{text}"
    );
    assert!(text.contains("│ ATL-1"), "expected table row in:\n{text}");
    assert!(
        text.contains("┌─ rust"),
        "expected code block header in:\n{text}"
    );
    assert!(
        text.contains("fn main() {}"),
        "expected code body in:\n{text}"
    );
}

#[test]
fn wide_unicode_wrapping_and_truncation_never_split_utf8() {
    let s = "ＡＢＣＤＥＦＧＨＩＪ";
    let truncated = truncate_width(s, 7);
    assert!(truncated.width() <= 7);
    assert!(truncated.ends_with('…'));

    let wrapped = wrap_plain_text(s, 6);
    assert!(wrapped.iter().all(|l| l.width() <= 6));
    assert_eq!(wrapped.concat(), s);
}

#[test]
fn show_hrefs_appends_url_next_to_link_labels() {
    let theme = Theme::default();
    let blocks = vec![DocBlock::Paragraph {
        spans: vec![
            InlineNode::Text {
                text: "Read ".into(),
                style: InlineStyle::default(),
            },
            InlineNode::Text {
                text: "RFC-42".into(),
                style: InlineStyle {
                    link_url: Some("https://acme.dev/rfc-42".into()),
                    ..Default::default()
                },
            },
        ],
    }];

    let hidden = lines_to_strings(&render_blocks_with_options(
        &blocks, 100, &theme, None, false, false,
    ))
    .join("\n");
    assert!(hidden.contains("RFC-42"));
    assert!(!hidden.contains("https://acme.dev/rfc-42"));

    let shown = lines_to_strings(&render_blocks_with_options(
        &blocks, 100, &theme, None, false, true,
    ))
    .join("\n");
    assert!(shown.contains("RFC-42 (https://acme.dev/rfc-42)"));
}

#[test]
fn narrow_drawer_wraps_bg_styled_code_wiki_mention_lozenge_and_blocks_losslessly() {
    let theme = Theme::midnight_dark();
    let code_45 = "very_long_inline_code_identifier_with_45_char";
    assert_eq!(code_45.len(), 45);
    let wiki_title = "긴 한글 문서 아키텍처 가이드";
    let mention_name = "hong_gildong_platform_engineering";
    let blocks = vec![
        DocBlock::Paragraph {
            spans: vec![
                InlineNode::Text {
                    text: code_45.into(),
                    style: InlineStyle {
                        code: true,
                        ..Default::default()
                    },
                },
                InlineNode::Text {
                    text: " ".into(),
                    style: InlineStyle::default(),
                },
                InlineNode::PageRef {
                    page_id: "100".into(),
                    title: wiki_title.into(),
                },
                InlineNode::Text {
                    text: " ".into(),
                    style: InlineStyle::default(),
                },
                InlineNode::Mention {
                    id: "u1".into(),
                    display: mention_name.into(),
                },
                InlineNode::Text {
                    text: " ".into(),
                    style: InlineStyle::default(),
                },
                InlineNode::StatusLozenge {
                    text: "WAITING FOR EXTERNAL REVIEW".into(),
                    category: StatusCategory::InProgress,
                },
            ],
        },
        DocBlock::Panel {
            kind: PanelKind::Warning,
            title: Some("긴 한글 경고 패널 제목이 26컬럼 드로어에서 안전하게 줄바꿈됩니다".into()),
            blocks: vec![],
        },
        DocBlock::Expand {
            title: "접기 펼치기 긴 제목 테스트 26컬럼 폭 불변식 검증".into(),
            blocks: vec![],
        },
        DocBlock::Media {
            id_or_filename: "architecture-overview-diagram-v2.png".into(),
            alt: Some("아키텍처 다이어그램 미리보기".into()),
            url: None,
        },
    ];

    let rendered = render_blocks(&blocks, 26, &theme, None, false);
    for (i, line) in rendered.iter().enumerate() {
        assert!(
            line.width() <= 26,
            "line {i} exceeded width 26 (width={}): {:?}",
            line.width(),
            line
        );
    }

    let compact: String = lines_to_strings(&rendered)
        .join("")
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '▌' && *c != '▾')
        .collect();
    assert!(
        compact.contains(code_45),
        "45-char inline code lost:\n{compact}"
    );
    for tok in ["[Wiki:", "긴", "한글", "문서", "아키텍처", "가이드]"] {
        assert!(
            compact.contains(tok),
            "wiki chip token `{tok}` lost:\n{compact}"
        );
    }
    assert!(
        compact.contains(&format!("@{mention_name}")),
        "mention lost:\n{compact}"
    );
    assert!(
        compact.contains("WAITINGFOREXTERNALREVIEW"),
        "status lozenge lost:\n{compact}"
    );
    assert!(
        compact.contains("26컬럼드로어에서안전하게줄바꿈됩니다"),
        "panel title lost:\n{compact}"
    );
    assert!(
        compact.contains("접기펼치기긴제목테스트"),
        "expand title lost:\n{compact}"
    );
    assert!(
        compact.contains("아키텍처다이어그램미리보기"),
        "media chip lost:\n{compact}"
    );
}

#[test]
fn table_preserves_hard_break_multiline_cells_and_fits_six_columns_in_40_cols() {
    let theme = Theme::midnight_dark();

    let hb_blocks = vec![DocBlock::Table {
        headers: vec![
            vec![InlineNode::Text {
                text: "항목".into(),
                style: InlineStyle::default(),
            }],
            vec![InlineNode::Text {
                text: "내용".into(),
                style: InlineStyle::default(),
            }],
        ],
        rows: vec![vec![
            vec![InlineNode::Text {
                text: "배포".into(),
                style: InlineStyle::default(),
            }],
            vec![
                InlineNode::Text {
                    text: "ALPHA_LINE_1".into(),
                    style: InlineStyle {
                        bold: true,
                        ..Default::default()
                    },
                },
                InlineNode::HardBreak,
                InlineNode::Text {
                    text: "BETA_LINE_2".into(),
                    style: InlineStyle::default(),
                },
            ],
        ]],
    }];
    let hb_lines = render_blocks(&hb_blocks, 48, &theme, None, false);
    assert!(hb_lines.iter().all(|l| l.width() <= 48));
    let hb_strings = lines_to_strings(&hb_lines);
    let row1 = hb_strings
        .iter()
        .position(|l| l.contains("ALPHA_LINE_1"))
        .expect("ALPHA_LINE_1 present");
    let row2 = hb_strings
        .iter()
        .position(|l| l.contains("BETA_LINE_2"))
        .expect("BETA_LINE_2 present");
    assert_ne!(
        row1,
        row2,
        "InlineNode::HardBreak must split onto separate lines:\n{}",
        hb_strings.join("\n")
    );
    assert!(
        hb_lines[row1]
            .spans
            .iter()
            .any(|s| s.content.contains("ALPHA_LINE_1")
                && s.style.add_modifier.contains(Modifier::BOLD)),
        "expected BOLD style preserved in table cell"
    );

    let six_col_blocks = vec![DocBlock::Table {
        headers: ["C1", "C2", "C3", "C4", "C5", "C6"]
            .into_iter()
            .map(|h| {
                vec![InlineNode::Text {
                    text: h.into(),
                    style: InlineStyle::default(),
                }]
            })
            .collect(),
        rows: vec![vec![
            vec![InlineNode::Text {
                text: "K1".into(),
                style: InlineStyle::default(),
            }],
            vec![InlineNode::Text {
                text: "한글".into(),
                style: InlineStyle::default(),
            }],
            vec![InlineNode::Text {
                text: "V3".into(),
                style: InlineStyle::default(),
            }],
            vec![InlineNode::Text {
                text: "V4".into(),
                style: InlineStyle::default(),
            }],
            vec![InlineNode::Text {
                text: "V5".into(),
                style: InlineStyle::default(),
            }],
            vec![InlineNode::Text {
                text: "LASTCOL".into(),
                style: InlineStyle::default(),
            }],
        ]],
    }];
    let rendered = render_blocks(&six_col_blocks, 40, &theme, None, false);
    for (i, line) in rendered.iter().enumerate() {
        assert!(
            line.width() <= 40,
            "6-col table line {i} exceeded 40 cols (width={}): {:?}",
            line.width(),
            line
        );
    }
    let compact: String = lines_to_strings(&rendered)
        .join("")
        .chars()
        .filter(|c| !c.is_whitespace() && !"┌┬┐├┼┤└┴┘│─:".contains(*c))
        .collect();
    for expected in [
        "C1", "C2", "C3", "C4", "C5", "C6", "K1", "한글", "V3", "V4", "V5", "LASTCOL",
    ] {
        assert!(
            compact.contains(expected),
            "6-col table lost `{expected}` in:\n{}",
            lines_to_strings(&rendered).join("\n")
        );
    }
}
