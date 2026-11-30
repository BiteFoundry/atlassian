use serde_json::{json, Value};

use crate::adf::markdown_to_adf;

use super::adf::{section_body_range, SectionTarget};
use super::*;

fn replacement(old: &str, new: &str) -> TextReplacement {
    TextReplacement {
        old_text: old.into(),
        new_text: new.into(),
    }
}

#[test]
fn adf_append_retains_native_nodes_and_root_properties() {
    let source = json!({
        "version": 1, "type": "doc", "extra": "keep",
        "content": [{"type": "paragraph", "content": [
            {"type": "mention", "attrs": {"id": "account-01", "text": "@Alice"}},
            {"type": "status", "attrs": {"text": "READY", "color": "green", "localId": "state"}}
        ]}]
    });
    let edited = BodyEdit::Append("Next paragraph.")
        .adf(source.clone())
        .unwrap()
        .unwrap();
    let mut expected = source.clone();
    expected["content"]
        .as_array_mut()
        .unwrap()
        .push(json!({"type":"paragraph","content":[{"type":"text","text":"Next paragraph."}]}));
    assert_eq!(edited, expected);
    assert!(BodyEdit::Append(" \r\n ").adf(source).unwrap().is_none());
}

#[test]
fn adf_replacement_keeps_marks_and_refuses_split_or_ambiguous_text() {
    let doc = json!({"type":"doc", "version":1, "content":[
        {"type":"panel","attrs":{"localId":"panel-01"},"content":[
            {"type":"paragraph","content":[
                {"type":"text","text":"canary","marks":[{"type":"strong"}]},
                {"type":"text","text":" rollout"}
            ]}
        ]}
    ]});
    let edited = BodyEdit::Replace(&replacement("canary", "canary-verified"))
        .adf(doc.clone())
        .unwrap()
        .unwrap();
    let mut expected = doc.clone();
    expected["content"][0]["content"][0]["content"][0]["text"] = json!("canary-verified");
    assert_eq!(edited, expected);
    for (old, reason) in [
        ("canary rollout", "spans multiple"),
        ("missing", "not found"),
        ("a", "more than one"),
    ] {
        let error = BodyEdit::Replace(&replacement(old, "next"))
            .adf(doc.clone())
            .unwrap_err();
        assert!(error.to_string().contains(reason), "{error:#}");
    }
}

#[test]
fn storage_edits_only_selected_text_or_appends_after_native_xhtml() {
    let source = r#"<ac:layout><ac:layout-section ac:type="two_equal">
<ac:layout-cell><p><strong data-note="2 > 1">canary &amp; stable</strong> next</p>
<ac:structured-macro ac:name="status" ac:macro-id="id"><ac:parameter ac:name="title">canary</ac:parameter></ac:structured-macro>
</ac:layout-cell><ac:layout-cell><ac:image><ri:attachment ri:filename="id.png"/></ac:image></ac:layout-cell>
</ac:layout-section></ac:layout>"#;
    let edited = BodyEdit::Replace(&replacement("canary & stable", "verified < stable"))
        .storage(source)
        .unwrap()
        .unwrap();
    assert_eq!(
        edited,
        source.replacen("canary &amp; stable", "verified &lt; stable", 1)
    );
    assert!(BodyEdit::Replace(&replacement("stable next", "x"))
        .storage(source)
        .unwrap_err()
        .to_string()
        .contains("spans multiple"));
    assert_eq!(
        BodyEdit::Append("Appended.")
            .storage(source)
            .unwrap()
            .unwrap(),
        format!("{source}<p>Appended.</p>")
    );
}

#[test]
fn wiki_append_preserves_markup_and_separates_paragraphs() {
    let source = "h2. Rollout\r\n\r\n[~person] {status:colour=Green|title=Ready}";
    assert_eq!(
        BodyEdit::Append("Confirmed.")
            .wiki(source)
            .unwrap()
            .unwrap(),
        format!("{source}\n\nConfirmed.")
    );
    assert!(BodyEdit::Append("\n ").wiki(source).unwrap().is_none());
}

#[test]
fn adf_section_edit_supports_layout_columns_and_rejects_duplicates() {
    let heading = |text: &str, level: u64| {
        json!({
            "type": "heading",
            "attrs": { "level": level },
            "content": [{ "type": "text", "text": text }]
        })
    };
    let paragraph = |text: &str| {
        json!({
            "type": "paragraph",
            "content": [{ "type": "text", "text": text }]
        })
    };
    let panel = json!({
        "type": "panel",
        "attrs": { "panelType": "info", "localId": "p-1" },
        "content": [heading("Hidden In Panel", 2), paragraph("Keep panel")]
    });
    let table = json!({
        "type": "table",
        "attrs": { "localId": "t-1" },
        "content": [{
            "type": "tableRow",
            "content": [{ "type": "tableCell", "content": [paragraph("Cell")] }]
        }]
    });
    let doc = json!({
        "version": 1,
        "type": "doc",
        "extra": "keep-root",
        "content": [
            panel,
            {
                "type": "layoutSection",
                "attrs": { "localId": "ls-1" },
                "content": [
                    {
                        "type": "layoutColumn",
                        "attrs": { "width": 50 },
                        "content": [
                            paragraph("Before heading"),
                            heading("Column Target", 2),
                            paragraph("Old column body"),
                            heading("Nested Sub", 3),
                            paragraph("Old sub body"),
                            heading("Next Column Section", 2),
                            paragraph("Keep after next")
                        ]
                    },
                    {
                        "type": "layoutColumn",
                        "attrs": { "width": 50 },
                        "content": [
                            heading("Side Column", 2),
                            paragraph("Side body")
                        ]
                    }
                ]
            },
            table
        ]
    });

    let edit = SectionReplacement {
        heading: "Column Target".into(),
        markdown: "- item 1\n- item 2".into(),
    };
    let updated = BodyEdit::Section(&edit).adf(doc.clone()).unwrap().unwrap();
    assert_eq!(updated["extra"], "keep-root");
    assert_eq!(updated["content"][0], doc["content"][0]);
    assert_eq!(updated["content"][2], doc["content"][2]);
    assert_eq!(updated["content"][1]["attrs"], doc["content"][1]["attrs"]);
    assert_eq!(
        updated["content"][1]["content"][1],
        doc["content"][1]["content"][1]
    );
    let col0 = updated["content"][1]["content"][0]["content"]
        .as_array()
        .unwrap();
    assert_eq!(col0[0], paragraph("Before heading"));
    assert_eq!(col0[1], heading("Column Target", 2));
    assert_eq!(col0[2]["type"], "bulletList");
    assert_eq!(col0[3], heading("Next Column Section", 2));
    assert_eq!(col0[4], paragraph("Keep after next"));
    assert_eq!(col0.len(), 5);

    // No-op edit returns None.
    assert!(BodyEdit::Section(&edit).adf(updated).unwrap().is_none());

    // Column-end boundary: heading with no following heading stops at end of column.
    let side_edit = SectionReplacement {
        heading: "Side Column".into(),
        markdown: "Updated side".into(),
    };
    let side_updated = BodyEdit::Section(&side_edit)
        .adf(doc.clone())
        .unwrap()
        .unwrap();
    assert_eq!(
        side_updated["content"][1]["content"][0],
        doc["content"][1]["content"][0]
    );
    assert_eq!(
        side_updated["content"][1]["content"][1]["content"],
        json!([heading("Side Column", 2), paragraph("Updated side")])
    );
    assert_eq!(side_updated["content"][2], doc["content"][2]);

    // Empty markdown removes section content while keeping heading and sibling nodes.
    let clear_edit = SectionReplacement {
        heading: "Side Column".into(),
        markdown: "".into(),
    };
    let cleared = BodyEdit::Section(&clear_edit)
        .adf(doc.clone())
        .unwrap()
        .unwrap();
    assert_eq!(
        cleared["content"][1]["content"][1]["content"],
        json!([heading("Side Column", 2)])
    );

    // Heading inside a panel is NOT matched.
    let panel_err = BodyEdit::Section(&SectionReplacement {
        heading: "Hidden In Panel".into(),
        markdown: "x".into(),
    })
    .adf(doc.clone())
    .unwrap_err();
    assert!(
        panel_err.to_string().contains("was not found"),
        "{panel_err:#}"
    );

    // Same heading at top-level and inside a layout column is rejected as ambiguous.
    let mut dup_top_and_col = doc.clone();
    dup_top_and_col["content"]
        .as_array_mut()
        .unwrap()
        .push(heading("Column Target", 2));
    let dup_err = BodyEdit::Section(&edit).adf(dup_top_and_col).unwrap_err();
    assert!(
        dup_err.to_string().contains("more than one section"),
        "{dup_err:#}"
    );

    // Same heading in two different layout columns is also rejected as ambiguous.
    let mut dup_two_cols = doc;
    dup_two_cols["content"][1]["content"][1]["content"]
        .as_array_mut()
        .unwrap()
        .push(heading("Column Target", 3));
    let dup_col_err = BodyEdit::Section(&edit).adf(dup_two_cols).unwrap_err();
    assert!(
        dup_col_err.to_string().contains("more than one section"),
        "{dup_col_err:#}"
    );
}

fn heading_node(text: &str, level: u64) -> Value {
    json!({
        "type": "heading",
        "attrs": { "level": level },
        "content": [{ "type": "text", "text": text }]
    })
}

fn paragraph_node(text: &str) -> Value {
    json!({
        "type": "paragraph",
        "content": [{ "type": "text", "text": text }]
    })
}

fn layout_node(columns: Vec<Vec<Value>>) -> Value {
    let columns: Vec<Value> = columns
        .into_iter()
        .map(|content| {
            json!({
                "type": "layoutColumn",
                "attrs": { "width": 50 },
                "content": content
            })
        })
        .collect();
    json!({
        "type": "layoutSection",
        "attrs": { "localId": "ls-1" },
        "content": columns
    })
}

/// `H2 Overview`, `Intro`, then `layout`, then `H2 End` and its paragraph.
fn overview_layout_end_doc(layout: Value) -> Value {
    json!({
        "version": 1,
        "type": "doc",
        "content": [
            heading_node("Overview", 2),
            paragraph_node("Intro"),
            layout,
            heading_node("End", 2),
            paragraph_node("Tail")
        ]
    })
}

fn layout_with_sibling_sections() -> Value {
    layout_node(vec![
        vec![heading_node("Details", 2), paragraph_node("Details body")],
        vec![heading_node("Risks", 2), paragraph_node("Risks body")],
    ])
}

fn replace_overview(doc: &Value) -> Value {
    let edit = SectionReplacement {
        heading: "Overview".into(),
        markdown: "New intro".into(),
    };
    BodyEdit::Section(&edit).adf(doc.clone()).unwrap().unwrap()
}

fn new_intro_nodes() -> Vec<Value> {
    markdown_to_adf("New intro")["content"]
        .as_array()
        .unwrap()
        .clone()
}

#[test]
fn adf_replace_section_stops_before_layout_with_same_level_headings() {
    let doc = overview_layout_end_doc(layout_with_sibling_sections());
    let original = doc["content"].as_array().unwrap();

    let updated = replace_overview(&doc);
    let content = updated["content"].as_array().unwrap();
    let intro = new_intro_nodes();
    assert_eq!(content.len(), original.len() - 1 + intro.len());
    assert_eq!(content[0], original[0]);
    assert_eq!(content[1..1 + intro.len()], intro[..]);
    // The layout and both of its columns survive untouched, and so does the next section.
    assert_eq!(content[1 + intro.len()..], original[2..]);
    assert!(!updated.to_string().contains("\"Intro\""));

    // The same edit is now a no-op.
    let edit = SectionReplacement {
        heading: "Overview".into(),
        markdown: "New intro".into(),
    };
    assert!(BodyEdit::Section(&edit).adf(updated).unwrap().is_none());
}

#[test]
fn adf_replace_section_keeps_layout_without_headings_inside_section() {
    // A layout holding only paragraphs is content of the section, so it is replaced with it.
    let doc = overview_layout_end_doc(layout_node(vec![
        vec![paragraph_node("Left")],
        vec![paragraph_node("Right")],
    ]));
    let original = doc["content"].as_array().unwrap();

    let updated = replace_overview(&doc);
    let content = updated["content"].as_array().unwrap();
    let intro = new_intro_nodes();
    assert_eq!(content[0], original[0]);
    assert_eq!(content[1..1 + intro.len()], intro[..]);
    assert_eq!(content[1 + intro.len()..], original[3..]);
    assert!(content.iter().all(|node| node["type"] != "layoutSection"));
}

#[test]
fn adf_replace_section_keeps_layout_with_deeper_headings_inside_section() {
    // H3 headings in the columns are subsections of the H2 section, so the layout goes with it.
    let doc = overview_layout_end_doc(layout_node(vec![
        vec![heading_node("Sub A", 3), paragraph_node("A body")],
        vec![heading_node("Sub B", 3), paragraph_node("B body")],
    ]));
    let original = doc["content"].as_array().unwrap();

    let updated = replace_overview(&doc);
    let content = updated["content"].as_array().unwrap();
    let intro = new_intro_nodes();
    assert_eq!(content[0], original[0]);
    assert_eq!(content[1..1 + intro.len()], intro[..]);
    assert_eq!(content[1 + intro.len()..], original[3..]);
    assert!(content.iter().all(|node| node["type"] != "layoutSection"));
}

#[test]
fn adf_read_section_matches_replace_boundary() {
    let doc = overview_layout_end_doc(layout_with_sibling_sections());
    let content = doc["content"].as_array().unwrap();

    // The resolver that every section operation shares returns only `Intro` for `Overview`.
    let SectionTarget::TopLevel(range) = section_body_range(content, "Overview").unwrap() else {
        panic!("Overview is a top-level section");
    };
    assert_eq!(content[range], [paragraph_node("Intro")]);

    // A heading inside the layout still resolves to its own column section.
    let SectionTarget::LayoutColumn {
        section_index,
        column_index,
        range,
    } = section_body_range(content, "Risks").unwrap()
    else {
        panic!("Risks is a layout-column section");
    };
    assert_eq!((section_index, column_index, range), (2, 1, 1..2));
}
