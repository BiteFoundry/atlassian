//! Unified Rich Document Engine: ADF JSON ⇄ `DocBlock` AST ⇄ Markdown, plus Confluence Storage XHTML & Jira Wiki Markup parsers.

mod decode_adf;
mod decode_wiki;
mod decode_xhtml;
mod encode_adf;
mod encode_legacy;
mod markdown;
mod markdown_html;
mod refs;
mod render;
#[cfg(test)]
mod tests;

pub use decode_adf::{parse_adf_str, parse_adf_value};
pub(crate) use decode_wiki::is_wiki_escapable;
pub use decode_wiki::parse_jira_wiki;
pub use decode_xhtml::parse_storage_xhtml;
pub(crate) use decode_xhtml::preprocess_storage_xhtml;
pub use encode_adf::markdown_to_adf;
pub(crate) use encode_legacy::xml_escape;
pub use encode_legacy::{markdown_to_jira_wiki, markdown_to_storage_xhtml};
pub use markdown::parse_markdown;
pub use refs::extract_cross_refs;
pub(crate) use render::{adf_heading_display_variants, normalize_markdown_heading_text};
pub use render::{blocks_to_markdown, blocks_to_plain_text, extract_toc};
