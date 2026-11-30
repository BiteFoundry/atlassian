//! Rendering implementation for [`IssueFormOverlay`].

use ratatui::{
    layout::{Constraint, Direction, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{
        Block, BorderType, Borders, Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState,
    },
    Frame,
};

use crate::ui::{
    app::{AppState, UiState},
    doc_view::truncate_width,
    hitmap::{ButtonId, HitMap, HitTarget},
    overlays::{
        centered_rect, modal_block, modal_pill_muted, modal_pill_primary, modal_pill_secondary,
        register_modal_chrome, render_button_bar, wrap_text_with_cursor_line,
    },
    theme::Theme,
};

use super::{IssueFormField, IssueFormOverlay};

impl IssueFormOverlay {
    pub fn draw(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        _app: &AppState,
        ui: &UiState,
        hitmap: &mut HitMap,
    ) {
        let theme = &ui.theme;
        let rect = centered_rect(
            area,
            80.min(area.width.saturating_sub(4)).max(34),
            24.min(area.height.saturating_sub(2)).max(14),
        );
        bitefoundry_tui_chrome::clear_box_area(frame.buffer_mut(), rect);

        let title = match &self.edit_key {
            Some(k) => format!(" Edit Issue — {k} "),
            None => " New Jira Issue ".to_string(),
        };
        let block = modal_block(title, theme, true);
        let inner = block.inner(rect);
        frame.render_widget(block, rect);
        register_modal_chrome(rect, frame, theme, hitmap, true);
        if inner.width == 0 || inner.height < 8 {
            return;
        }

        let has_err = self.error.is_some() && inner.height >= 10;
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints(if has_err {
                vec![
                    Constraint::Length(5),
                    Constraint::Min(3),
                    Constraint::Length(1),
                    Constraint::Length(1),
                ]
            } else {
                vec![
                    Constraint::Length(5),
                    Constraint::Min(3),
                    Constraint::Length(1),
                ]
            })
            .split(inner);

        self.render_top_fields(frame, chunks[0], theme, hitmap);
        self.render_description_pane(frame, chunks[1], theme, hitmap);

        let btn_area = if has_err {
            if let Some(err) = &self.error {
                frame.render_widget(
                    Paragraph::new(Line::from(Span::styled(
                        truncate_width(&format!(" Error: {err}"), chunks[2].width as usize),
                        Style::default().fg(theme.error),
                    ))),
                    chunks[2],
                );
            }
            chunks[3]
        } else {
            chunks[2]
        };

        render_button_bar(
            frame,
            btn_area,
            &[
                (
                    "[Ctrl+S] Submit",
                    ButtonId::OverlaySubmit,
                    modal_pill_primary(theme),
                ),
                (
                    "[Ctrl+E] $EDITOR",
                    ButtonId::OverlayExternalEditor,
                    modal_pill_secondary(theme),
                ),
                (
                    "[Esc] Cancel",
                    ButtonId::OverlayCancel,
                    modal_pill_muted(theme),
                ),
            ],
            Some("· Tab next · Ctrl+V paste"),
            theme,
            hitmap,
        );
    }

    fn render_top_fields(&self, frame: &mut Frame, area: Rect, theme: &Theme, hitmap: &mut HitMap) {
        let field_line =
            |f: IssueFormField, label: &str, val: &str, locked: bool| -> Line<'static> {
                let active = self.field == f;
                let lbl_style = if active {
                    theme.accent_style()
                } else {
                    theme.muted_style()
                };
                let cursor = if active && !locked { "▏" } else { "" };
                Line::from(vec![
                    Span::styled(format!(" {label:<12}: "), lbl_style),
                    Span::styled(
                        val.to_string(),
                        if locked {
                            theme.muted_style()
                        } else if active {
                            Style::default().fg(theme.fg).add_modifier(Modifier::BOLD)
                        } else {
                            Style::default().fg(theme.fg)
                        },
                    ),
                    Span::styled(cursor, theme.accent_style()),
                ])
            };

        let is_edit = self.edit_key.is_some();
        let type_display = if is_edit {
            self.issue_type.text.clone()
        } else {
            format!("◀ {} ▶", self.issue_type.text)
        };
        let top_lines = vec![
            field_line(
                IssueFormField::Project,
                "Project",
                &self.project.text,
                is_edit,
            ),
            field_line(
                IssueFormField::IssueType,
                "Type (←/→)",
                &type_display,
                is_edit,
            ),
            field_line(
                IssueFormField::Summary,
                "Summary",
                &self.summary.text,
                false,
            ),
            field_line(
                IssueFormField::Priority,
                "Priority",
                &self.priority.text,
                false,
            ),
            field_line(
                IssueFormField::Labels,
                "Labels (,)",
                &self.labels.text,
                false,
            ),
        ];
        frame.render_widget(Paragraph::new(top_lines), area);
        for idx in 0..5usize {
            hitmap.add_line(
                area.x,
                area.y + idx as u16,
                area.width,
                HitTarget::OverlayField(idx),
            );
        }
    }

    fn render_description_pane(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        theme: &Theme,
        hitmap: &mut HitMap,
    ) {
        let desc_active = self.field == IssueFormField::Description;
        let desc_block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .style(Style::default().bg(theme.card_bg).fg(theme.fg))
            .title(Line::from(Span::styled(
                " Description (Markdown · Ctrl+E $EDITOR) ",
                theme.title(desc_active),
            )))
            .border_style(theme.border_style(desc_active));
        let desc_inner = desc_block.inner(area);
        frame.render_widget(desc_block, area);
        hitmap.add(area, HitTarget::OverlayScrollArea);
        hitmap.add(area, HitTarget::OverlayField(5));

        if desc_inner.width == 0 || desc_inner.height == 0 {
            return;
        }

        let view_h = desc_inner.height as usize;
        let initial_w = desc_inner.width.max(4) as usize;
        let (wrapped_check, _) =
            wrap_text_with_cursor_line(&self.description.text, self.description.cursor, initial_w);
        let show_scrollbar = wrapped_check.len() > view_h && desc_inner.width > 2;
        let text_w = if show_scrollbar {
            desc_inner.width.saturating_sub(1).max(4) as usize
        } else {
            initial_w
        };
        let (wrapped, cursor_line) =
            wrap_text_with_cursor_line(&self.description.text, self.description.cursor, text_w);
        let max_scroll = wrapped.len().saturating_sub(view_h) as u16;
        self.body_max_scroll = Some(max_scroll);

        if desc_active && self.follow_cursor {
            if cursor_line < self.body_scroll {
                self.body_scroll = cursor_line;
            } else if view_h > 0 && cursor_line >= self.body_scroll.saturating_add(view_h as u16) {
                self.body_scroll = cursor_line.saturating_sub(view_h as u16 - 1);
            }
            self.follow_cursor = false;
        }
        self.body_scroll = self.body_scroll.min(max_scroll);

        let mut desc_lines: Vec<Line<'static>> = wrapped.into_iter().map(Line::from).collect();
        if desc_active {
            if let Some(last) = desc_lines.last_mut() {
                last.spans.push(Span::styled("▏", theme.accent_style()));
            }
        }
        let text_area = if show_scrollbar {
            Rect::new(
                desc_inner.x,
                desc_inner.y,
                desc_inner.width.saturating_sub(1),
                desc_inner.height,
            )
        } else {
            desc_inner
        };
        frame.render_widget(
            Paragraph::new(desc_lines).scroll((self.body_scroll, 0)),
            text_area,
        );
        if show_scrollbar {
            let sb_area = Rect::new(
                desc_inner.right().saturating_sub(1),
                desc_inner.y,
                1,
                desc_inner.height,
            );
            let mut sb_state = ScrollbarState::new(max_scroll.saturating_add(1) as usize)
                .position(self.body_scroll as usize);
            let scrollbar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
                .thumb_style(Style::default().fg(theme.accent))
                .track_style(theme.muted_style());
            frame.render_stateful_widget(scrollbar, sb_area, &mut sb_state);
        }
    }
}
