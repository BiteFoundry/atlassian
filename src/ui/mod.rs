//! Unified Jira + Confluence UI module (`ratatui`): minimal-chrome persona header,
//! 3-tier responsive hairline layout, density support, and Braille spinner status bar.

pub mod action;
pub mod app;
pub mod board_view;
pub mod chrome;
pub mod confluence_view;
pub mod directory_view;
pub mod doc_view;
pub mod event;
pub mod filter;
pub mod hitmap;
pub mod issue_view;
pub mod keymap;
pub mod my_work_view;
pub mod notification;
pub mod overlays;
pub mod render;
pub mod search_view;
pub mod text_edit;
pub mod theme;
pub mod toast;

pub use self::chrome::visible_window;
pub use self::render::{draw, layout_mode, LayoutMode};
