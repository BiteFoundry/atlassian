use serde_json::json;

use crate::models::{CrossRefTarget, DocBlock, InlineNode, PanelKind};

use super::*;

#[test]
fn test_adf_full_parse_and_markdown_roundtrip() {
    let adf = json!({
        "type": "doc",
        "version": 1,
        "content": [
            {
                "type": "heading",
                "attrs": { "level": 1 },
                "content": [{ "type": "text", "text": "아키텍처 설계" }]
            },
            {
                "type": "paragraph",
                "content": [
                    { "type": "text", "text": "담당: " },
                    { "type": "mention", "attrs": { "id": "u1", "text": "@Alice" } },
                    { "type": "text", "text": " 상태: " },
                    { "type": "status", "attrs": { "text": "IN PROGRESS", "color": "blue" } },
                    { "type": "text", "text": " 관련: PROJ-123 및 " },
                    { "type": "inlineCard", "attrs": { "url": "https://acme.atlassian.net/wiki/spaces/ENG/pages/456789" } }
                ]
            },
            {
                "type": "panel",
                "attrs": { "panelType": "warning", "title": "주의사항" },
                "content": [
                    { "type": "paragraph", "content": [{ "type": "text", "text": "배포 전 확인 필요" }] }
                ]
            },
            {
                "type": "taskList",
                "content": [
                    {
                        "type": "taskItem",
                        "attrs": { "state": "DONE" },
                        "content": [{ "type": "text", "text": "DB 마이그레이션" }]
                    },
                    {
                        "type": "taskItem",
                        "attrs": { "state": "TODO" },
                        "content": [{ "type": "text", "text": "카나리 배포" }]
                    }
                ]
            },
            {
                "type": "codeBlock",
                "attrs": { "language": "rust" },
                "content": [{ "type": "text", "text": "fn main() {}" }]
            },
            {
                "type": "table",
                "content": [
                    {
                        "type": "tableRow",
                        "content": [
                            { "type": "tableHeader", "content": [{ "type": "paragraph", "content": [{ "type": "text", "text": "항목" }] }] },
                            { "type": "tableHeader", "content": [{ "type": "paragraph", "content": [{ "type": "text", "text": "값" }] }] }
                        ]
                    },
                    {
                        "type": "tableRow",
                        "content": [
                            { "type": "tableCell", "content": [{ "type": "paragraph", "content": [{ "type": "text", "text": "포트" }] }] },
                            { "type": "tableCell", "content": [{ "type": "paragraph", "content": [{ "type": "text", "text": "8789" }] }] }
                        ]
                    }
                ]
            }
        ]
    });

    let blocks = parse_adf_value(&adf);
    assert_eq!(blocks.len(), 6);

    let md = blocks_to_markdown(&blocks);
    assert!(md.contains("# 아키텍처 설계"));
    assert!(md.contains("@Alice"));
    assert!(md.contains("[IN PROGRESS]"));
    assert!(md.contains("PROJ-123"));
    assert!(md.contains("> [!WARNING] 주의사항"));
    assert!(md.contains("- [x] DB 마이그레이션"));
    assert!(md.contains("- [ ] 카나리 배포"));
    assert!(md.contains("```rust\nfn main() {}\n```"));
    assert!(md.contains("| 항목 | 값 |"));

    let toc = extract_toc(&blocks);
    assert_eq!(toc.len(), 1);
    assert_eq!(toc[0].text, "아키텍처 설계");
    assert_eq!(toc[0].line_hint, 0);

    let refs = extract_cross_refs(&blocks, "Also check OPS-99 and pageId=112233");
    assert!(refs.contains(&CrossRefTarget::JiraIssue {
        key: "PROJ-123".into(),
        label: None,
    }));
    assert!(refs.contains(&CrossRefTarget::JiraIssue {
        key: "OPS-99".into(),
        label: None,
    }));
    assert!(refs.contains(&CrossRefTarget::ConfluencePage {
        page_id: "456789".into(),
        title: Some("https://acme.atlassian.net/wiki/spaces/ENG/pages/456789".into()),
    }));
    assert!(refs.contains(&CrossRefTarget::ConfluencePage {
        page_id: "112233".into(),
        title: None,
    }));
}

#[test]
fn test_markdown_to_adf_roundtrip() {
    let md = "# Title\n\nHello **world** with `code` and [link](https://example.com).\n\n> [!NOTE] Heads up\n> Check PROJ-42\n\n- [x] Done\n- [ ] Todo\n\n```rust\nlet x = 1;\n```\n\n| A | B |\n| --- | --- |\n| 1 | 2 |\n\n---";
    let adf = markdown_to_adf(md);
    assert_eq!(adf["type"], "doc");
    assert_eq!(adf["version"], 1);
    let parsed = parse_adf_value(&adf);
    let roundtrip = blocks_to_markdown(&parsed);
    assert!(roundtrip.contains("# Title"));
    assert!(roundtrip.contains("**world**"));
    assert!(roundtrip.contains("`code`"));
    assert!(roundtrip.contains("[link](https://example.com)"));
    assert!(roundtrip.contains("> [!NOTE] Heads up"));
    assert!(roundtrip.contains("- [x] Done"));
    assert!(roundtrip.contains("```rust\nlet x = 1;\n```"));
    assert!(roundtrip.contains("| A | B |"));
    assert!(roundtrip.contains("---"));
}

#[test]
fn test_storage_xhtml_macros_and_tasks() {
    let xhtml = r#"
        <h2>Release Notes</h2>
        <p>See <ac:structured-macro ac:name="jira"><ac:parameter ac:name="key">PLAT-77</ac:parameter></ac:structured-macro>
        Status: <ac:structured-macro ac:name="status"><ac:parameter ac:name="colour">Green</ac:parameter><ac:parameter ac:name="title">SHIPPED</ac:parameter></ac:structured-macro></p>
        <ac:structured-macro ac:name="info"><ac:parameter ac:name="title">Notice</ac:parameter><ac:rich-text-body><p>Zero downtime</p></ac:rich-text-body></ac:structured-macro>
        <ac:structured-macro ac:name="code"><ac:parameter ac:name="language">rust</ac:parameter><ac:plain-text-body><![CDATA[fn ok(a: i32, b: i32) -> bool { a < b && b > 0 }]]></ac:plain-text-body></ac:structured-macro>
        <ac:image><ri:attachment ri:filename="arch.png"/></ac:image>
        <ac:task-list><ac:task><ac:task-status>complete</ac:task-status><ac:task-body>Verify SHA-256</ac:task-body></ac:task></ac:task-list>
    "#;
    let blocks = parse_storage_xhtml(xhtml);
    let md = blocks_to_markdown(&blocks);
    assert!(md.contains("## Release Notes"));
    assert!(md.contains("PLAT-77"));
    assert!(md.contains("[SHIPPED]"));
    assert!(md.contains("> [!INFO] Notice"));
    assert!(md.contains("a < b && b > 0"));
    assert!(md.contains("![arch.png](arch.png)"));
    assert!(md.contains("- [x] Verify SHA-256"));
}

#[test]
fn test_jira_wiki_parse_and_compile() {
    let wiki = "h2. Deployment\n{panel:title=Alert}\nCheck *bold* and {{inline}} and [~alice] for OPS-10.\n{panel}\n{code:bash}\necho ok\n{code}\n||Key||Owner||\n|OPS-10|Alice|";
    let blocks = parse_jira_wiki(wiki);
    let md = blocks_to_markdown(&blocks);
    assert!(md.contains("## Deployment"));
    assert!(md.contains("**bold**"));
    assert!(md.contains("`inline`"));
    assert!(md.contains("@alice"));
    assert!(md.contains("OPS-10"));
    assert!(md.contains("```bash\necho ok\n```"));
    assert!(md.contains("| Key | Owner |"));

    let xhtml = markdown_to_storage_xhtml("# Hi\n\n**Bold** & <tag>");
    assert!(xhtml.contains("<h1>Hi</h1>"));
    assert!(xhtml.contains("<strong>Bold</strong> &amp; &lt;tag&gt;"));

    let back_wiki = markdown_to_jira_wiki("# Hi\n\n`code` [docs](https://a.b)");
    assert!(back_wiki.contains("h1. Hi"));
    assert!(back_wiki.contains("{{code}}"));
    assert!(back_wiki.contains("[docs|https://a.b]"));
}

#[test]
fn storage_xhtml_comments_preserve_visible_text_and_cdata() {
    let blocks = parse_storage_xhtml(
        "<!-- hidden A --> visible <!-- hidden B -->\n\
         <p><![CDATA[example <!-- literal -->]]></p>\n\
         <!-- unclosed <p>last paragraph</p>",
    );
    let plain = blocks_to_plain_text(&blocks);
    for expected in [
        "visible",
        "example <!-- literal -->",
        "unclosed",
        "last paragraph",
    ] {
        assert!(plain.contains(expected), "{plain}");
    }
    assert!(!plain.contains("hidden"), "{plain}");
}

#[test]
fn markdown_html_comments_preserve_visible_text() {
    let blocks = parse_markdown(
        "`<!-- literal -->`\n\n<!-- hidden A --> visible <!-- hidden B -->\n\n<!-- unclosed\n\n<p>After comment</p>",
    );
    let plain = blocks_to_plain_text(&blocks);
    assert!(plain.contains("visible"), "{plain}");
    assert!(plain.contains("unclosed"), "{plain}");
    assert!(!plain.contains("hidden"), "{plain}");
    assert!(!plain.contains("<!-- unclosed"), "{plain}");
    assert!(plain.contains("<!-- literal -->"), "{plain}");
    assert!(plain.contains("After comment"), "{plain}");
}

#[test]
fn test_storage_xhtml_blocks_style_script_cdata_and_ac_parameter_leaks() {
    let xhtml = r#"
        <style>.secret-css-leak { color: #ff00ff; }</style>
        <script>const SECRET_JS_LEAK = "never-show";</script>
        <noscript>SECRET_NOSCRIPT_LEAK</noscript>
        <svg width="40" height="40"><desc>SECRET_SVG_DESC</desc><rect width="40" height="40"/></svg>
        <canvas>SECRET_CANVAS_FALLBACK</canvas>
        <ac:parameter ac:name="orphan">SECRET_AC_PARAMETER</ac:parameter>
        <p>Clean intro <style>.inline-css{display:none}</style><script>alert("inline-js")</script><ac:parameter ac:name="inline">SECRET_INLINE_PARAM</ac:parameter> text.</p>
        <ac:structured-macro ac:name="html">
            <ac:parameter ac:name="sanitize">false</ac:parameter>
            <ac:plain-text-body><![CDATA[<div class="raw-widget"><style>.widget-css{}</style><p>SECRET_HTML_CDATA</p></div>]]></ac:plain-text-body>
        </ac:structured-macro>
        <ac:structured-macro ac:name="mermaid">
            <ac:parameter ac:name="theme">dark</ac:parameter>
            <ac:plain-text-body><![CDATA[graph TD; SECRET_MERMAID_NODE --> B;]]></ac:plain-text-body>
        </ac:structured-macro>
        <ac:structured-macro ac:name="custom-unknown">
            <ac:parameter ac:name="token">SECRET_UNKNOWN_PARAM</ac:parameter>
            <ac:plain-text-body><![CDATA[SECRET_UNKNOWN_CDATA_DUMP]]></ac:plain-text-body>
        </ac:structured-macro>
    "#;

    let blocks = parse_storage_xhtml(xhtml);
    let md = blocks_to_markdown(&blocks);
    let plain = blocks_to_plain_text(&blocks);

    for rendered in [&md, &plain] {
        assert!(
            rendered.contains("Clean intro"),
            "expected visible text:\n{rendered}"
        );
        assert!(
            rendered.contains("[◈ Embedded HTML · Press H]"),
            "expected HTML macro summary:\n{rendered}"
        );
        assert!(
            rendered.contains("[◈ Diagram (mermaid) · Press H/o]"),
            "expected Mermaid diagram panel:\n{rendered}"
        );

        for forbidden in [
            "secret-css-leak",
            "SECRET_JS_LEAK",
            "SECRET_NOSCRIPT_LEAK",
            "SECRET_SVG_DESC",
            "SECRET_CANVAS_FALLBACK",
            "SECRET_AC_PARAMETER",
            "inline-css",
            "inline-js",
            "SECRET_INLINE_PARAM",
            "SECRET_HTML_CDATA",
            "widget-css",
            "SECRET_MERMAID_NODE",
            "SECRET_UNKNOWN_PARAM",
            "SECRET_UNKNOWN_CDATA_DUMP",
            "<ac:parameter",
        ] {
            assert!(
                !rendered.contains(forbidden),
                "leaked `{forbidden}` in output:\n{rendered}"
            );
        }
    }
}

#[test]
fn parse_markdown_nested_inlines_escapes_callouts_and_details_u() {
    let md = concat!(
        "***both*** and **bold *italic*** and \\*escaped\\*\n\n",
        "> [!INFO] Custom Info\n> Info line\n\n",
        "> [!WARNING]\n> Watch out\n\n",
        "> [!TIP] Fast Path\n> Use cache\n\n",
        "<details><summary>More</summary><u>Under</u></details>"
    );
    let blocks = parse_markdown(md);
    assert_eq!(blocks.len(), 5, "unexpected blocks: {blocks:#?}");

    // 1. Nested inline styles & backslash escapes
    match &blocks[0] {
        DocBlock::Paragraph { spans } => {
            assert!(spans.iter().any(|n| matches!(
                n,
                InlineNode::Text { text, style }
                    if text == "both" && style.bold && style.italic
            )));
            assert!(spans.iter().any(|n| matches!(
                n,
                InlineNode::Text { text, style }
                    if text == "bold " && style.bold && !style.italic
            )));
            assert!(spans.iter().any(|n| matches!(
                n,
                InlineNode::Text { text, style }
                    if text == "italic" && style.bold && style.italic
            )));
            assert!(spans.iter().any(|n| matches!(
                n,
                InlineNode::Text { text, style }
                    if text.contains("*escaped*") && !style.bold && !style.italic
            )));
        }
        other => panic!("expected Paragraph, got {other:?}"),
    }

    // 2-4. Callouts -> DocBlock::Panel
    assert!(matches!(
        &blocks[1],
        DocBlock::Panel {
            kind: PanelKind::Info,
            title: Some(t),
            blocks: inner,
        } if t == "Custom Info" && !inner.is_empty()
    ));
    assert!(matches!(
        &blocks[2],
        DocBlock::Panel {
            kind: PanelKind::Warning,
            title: None,
            blocks: inner,
        } if !inner.is_empty()
    ));
    assert!(matches!(
        &blocks[3],
        DocBlock::Panel {
            kind: PanelKind::Success,
            title: Some(t),
            blocks: inner,
        } if t == "Fast Path" && !inner.is_empty()
    ));

    // 5. <details><summary> + <u> -> DocBlock::Expand + underline: true
    match &blocks[4] {
        DocBlock::Expand {
            title,
            blocks: inner,
        } => {
            assert_eq!(title, "More");
            assert!(matches!(
                inner.as_slice(),
                [DocBlock::Paragraph { spans }]
                    if spans.iter().any(|n| matches!(
                        n,
                        InlineNode::Text { text, style }
                            if text == "Under" && style.underline
                    ))
            ));
        }
        other => panic!("expected Expand, got {other:?}"),
    }

    // Round-trip blocks_to_markdown -> parse_markdown
    let rt_md = blocks_to_markdown(&blocks[4..5]);
    let rt_blocks = parse_markdown(&rt_md);
    assert_eq!(rt_blocks, blocks[4..5], "round-trip failed for:\n{rt_md}");
}
