//! Intentional-friction confirmation modal (`ConfirmDialog`) powered by `bitefoundry_tui_chrome`.
//!
//! - [`ConfirmFriction::Standard`] accepts `Enter` / `y` / `Y` for safe local confirmations.
//! - [`ConfirmFriction::DestructiveUppercaseY`] requires uppercase `'Y'` (`Shift+Y` or Korean
//!   `Shift+ㅛ`) for irreversible remote mutations (such as deleting a Jira issue or Confluence
//!   page); muscle-memory `Enter`, lowercase `'y'`, and unshifted `'ㅛ'` are ignored.

use bitefoundry_tui_chrome::{render_confirm_modal, ConfirmFriction, ConfirmOutcome, ConfirmSpec};
use ratatui::{
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
    layout::Rect,
    Frame,
};

use crate::ui::{
    app::{AppState, UiState},
    hitmap::{ButtonId, HitMap, HitTarget},
    keymap::Action,
    overlays::OverlayOutcome,
};

#[derive(Debug, Clone)]
pub struct ConfirmDialog {
    pub spec: ConfirmSpec,
    pub on_confirm: Option<Action>,
}

impl ConfirmDialog {
    /// Creates a [`ConfirmFriction::Standard`] confirmation dialog for safe local actions.
    pub fn new(message: impl Into<String>, on_confirm: Option<Action>) -> Self {
        Self {
            spec: ConfirmSpec::standard("Confirm", message),
            on_confirm,
        }
    }

    /// Creates a confirmation dialog directly from a [`ConfirmSpec`].
    pub fn from_spec(spec: ConfirmSpec, on_confirm: Option<Action>) -> Self {
        Self { spec, on_confirm }
    }

    /// Creates a [`ConfirmFriction::DestructiveUppercaseY`] confirmation dialog with
    /// structured blast-radius rows for irreversible remote mutations.
    pub fn destructive(
        title: impl Into<String>,
        summary: impl Into<String>,
        blast_radius: Vec<(String, String)>,
        on_confirm: Option<Action>,
    ) -> Self {
        let mut spec = ConfirmSpec::destructive(title, summary);
        for (k, v) in blast_radius {
            spec = spec.with_blast_radius(k, v);
        }
        Self { spec, on_confirm }
    }

    /// Evaluates a raw [`KeyEvent`] directly through [`ConfirmSpec::handle_key`], honoring
    /// Korean 2-beolsik IME normalization and [`ConfirmFriction::DestructiveUppercaseY`].
    pub fn handle_key(&mut self, key: KeyEvent) -> OverlayOutcome {
        match self.spec.handle_key(key) {
            ConfirmOutcome::Confirmed => match self.on_confirm.clone() {
                Some(act) => OverlayOutcome::CloseAndDispatch(act),
                None => OverlayOutcome::Close,
            },
            ConfirmOutcome::Cancelled => OverlayOutcome::Close,
            ConfirmOutcome::Ignored => OverlayOutcome::Handled,
        }
    }

    pub fn handle(&mut self, action: &Action) -> OverlayOutcome {
        match action {
            Action::ConfirmAcceptClick => match self.on_confirm.clone() {
                Some(act) => OverlayOutcome::CloseAndDispatch(act),
                None => OverlayOutcome::Close,
            },
            Action::Submit | Action::Activate => {
                self.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            }
            Action::ConfirmYes => {
                self.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE))
            }
            Action::Input(ch) => {
                let mods = if ch.is_ascii_uppercase() {
                    KeyModifiers::SHIFT
                } else {
                    KeyModifiers::NONE
                };
                self.handle_key(KeyEvent::new(KeyCode::Char(*ch), mods))
            }
            Action::ConfirmNo | Action::CloseOverlay => {
                self.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
            }
            _ => OverlayOutcome::Handled,
        }
    }

    pub fn draw(
        &self,
        frame: &mut Frame,
        area: Rect,
        _app: &AppState,
        ui: &UiState,
        hitmap: &mut HitMap,
    ) {
        let rect = render_confirm_modal(frame.buffer_mut(), area, &self.spec, &ui.theme.styles);
        if rect.is_empty() {
            return;
        }
        hitmap.add(rect, HitTarget::OverlayBody);

        if rect.height < 4 || rect.width < 8 {
            return;
        }
        let footer_y = rect.bottom().saturating_sub(2);
        let content_x = rect.x.saturating_add(2);
        let content_w = rect.width.saturating_sub(4);

        let ok_w = match self.spec.friction {
            ConfirmFriction::DestructiveUppercaseY => "[Shift+Y] Confirm".len() as u16,
            ConfirmFriction::Standard => "[Enter/y] Confirm".len() as u16,
        };
        let cancel_w = "[Esc/n] Cancel".len() as u16;
        let gap = 3u16;

        if content_w >= ok_w {
            hitmap.add_line(
                content_x,
                footer_y,
                ok_w.min(content_w),
                HitTarget::Button(ButtonId::ConfirmOk),
            );
        }
        let cancel_x = content_x.saturating_add(ok_w).saturating_add(gap);
        let content_right = content_x.saturating_add(content_w);
        if cancel_x < content_right {
            let avail = content_right.saturating_sub(cancel_x);
            hitmap.add_line(
                cancel_x,
                footer_y,
                cancel_w.min(avail),
                HitTarget::Button(ButtonId::ConfirmCancel),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        atlassian::AtlassianClient,
        auth::AuthManager,
        config::{AppConfig, Persona},
        storage::Storage,
        sync,
    };
    use ratatui::{backend::TestBackend, Terminal};
    use tokio::sync::mpsc;

    fn buffer_text(terminal: &Terminal<TestBackend>) -> String {
        terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect()
    }

    fn make_app_ui() -> (AppState, UiState) {
        let cfg = AppConfig::default();
        let auth = AuthManager::new("test");
        let client = AtlassianClient::new(cfg.clone(), auth.clone()).unwrap();
        let storage = Storage::open_in_memory().unwrap();
        let (core_tx, _) = mpsc::unbounded_channel();
        let sync_ctrl =
            sync::spawn_sync_engine(cfg.clone(), client.clone(), storage.clone(), core_tx);
        let (ui_tx, _) = mpsc::unbounded_channel();
        let app = AppState::new_with_persona(
            cfg.clone(),
            Persona::Jira,
            auth,
            client,
            storage,
            sync_ctrl,
            ui_tx,
        );
        let ui = UiState::from_config_with_persona(&cfg, Persona::Jira);
        (app, ui)
    }

    #[test]
    fn confirm_dispatches_and_cancel_closes() {
        let mut dialog = ConfirmDialog::new("Quit Atlassian TUI?", Some(Action::Quit));
        assert_eq!(dialog.spec.friction, ConfirmFriction::Standard);
        assert_eq!(
            dialog.handle(&Action::Activate),
            OverlayOutcome::CloseAndDispatch(Action::Quit)
        );
        assert_eq!(
            dialog.handle(&Action::ConfirmYes),
            OverlayOutcome::CloseAndDispatch(Action::Quit)
        );
        assert_eq!(dialog.handle(&Action::ConfirmNo), OverlayOutcome::Close);
        assert_eq!(dialog.handle(&Action::CloseOverlay), OverlayOutcome::Close);
    }

    #[test]
    fn destructive_confirm_rejects_enter_and_lowercase_y_and_accepts_shift_y_and_korean_shift_yo() {
        let delete_action = Action::DeleteIssue {
            site_id: Some("acme-cloud".into()),
            key: "ENG-101".into(),
        };
        let mut dialog = ConfirmDialog::destructive(
            "Delete Jira Issue",
            "Permanently delete this Jira issue from the remote site.",
            vec![
                ("Site".into(), "acme-cloud".into()),
                ("Issue".into(), "ENG-101 — Cutover".into()),
                ("Action".into(), "Delete issue permanently".into()),
            ],
            Some(delete_action.clone()),
        );
        assert_eq!(dialog.spec.friction, ConfirmFriction::DestructiveUppercaseY);

        // Muscle-memory Enter, lowercase 'y', and unshifted Korean 'ㅛ' MUST be ignored.
        assert_eq!(dialog.handle(&Action::Activate), OverlayOutcome::Handled);
        assert_eq!(dialog.handle(&Action::ConfirmYes), OverlayOutcome::Handled);
        assert_eq!(dialog.handle(&Action::Input('y')), OverlayOutcome::Handled);
        assert_eq!(
            dialog.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            OverlayOutcome::Handled
        );
        assert_eq!(
            dialog.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE)),
            OverlayOutcome::Handled
        );
        assert_eq!(
            dialog.handle_key(KeyEvent::new(KeyCode::Char('ㅛ'), KeyModifiers::NONE)),
            OverlayOutcome::Handled
        );

        // Shift+Y and Korean Shift+ㅛ confirm!
        assert_eq!(
            dialog.handle(&Action::Input('Y')),
            OverlayOutcome::CloseAndDispatch(delete_action.clone())
        );
        assert_eq!(
            dialog.handle_key(KeyEvent::new(KeyCode::Char('Y'), KeyModifiers::SHIFT)),
            OverlayOutcome::CloseAndDispatch(delete_action.clone())
        );
        assert_eq!(
            dialog.handle_key(KeyEvent::new(KeyCode::Char('ㅛ'), KeyModifiers::SHIFT)),
            OverlayOutcome::CloseAndDispatch(delete_action)
        );

        // Esc / n cancel
        assert_eq!(dialog.handle(&Action::CloseOverlay), OverlayOutcome::Close);
        assert_eq!(dialog.handle(&Action::ConfirmNo), OverlayOutcome::Close);
    }

    #[tokio::test]
    async fn renders_standard_and_destructive_modals_with_hitmap_targets() {
        let (app, ui) = make_app_ui();
        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).unwrap();

        let std_dialog = ConfirmDialog::new("Discard local filter?", None);
        let mut hitmap = HitMap::new();
        terminal
            .draw(|frame| std_dialog.draw(frame, frame.area(), &app, &ui, &mut hitmap))
            .unwrap();
        let std_text = buffer_text(&terminal);
        assert!(std_text.contains("[Enter/y] Confirm"), "text:\n{std_text}");
        assert!(std_text.contains("[Esc/n] Cancel"), "text:\n{std_text}");
        assert!(hitmap
            .region_of(HitTarget::Button(ButtonId::ConfirmOk))
            .is_some());
        assert!(hitmap
            .region_of(HitTarget::Button(ButtonId::ConfirmCancel))
            .is_some());

        let dest_dialog = ConfirmDialog::destructive(
            "Delete Confluence Page",
            "Permanently delete this Confluence page.",
            vec![
                ("Space".into(), "ENG".into()),
                ("Page".into(), "[40211] Migration Runbook".into()),
            ],
            None,
        );
        let mut hitmap2 = HitMap::new();
        terminal
            .draw(|frame| dest_dialog.draw(frame, frame.area(), &app, &ui, &mut hitmap2))
            .unwrap();
        let dest_text = buffer_text(&terminal);
        assert!(
            dest_text.contains("Delete Confluence Page"),
            "text:\n{dest_text}"
        );
        assert!(
            dest_text.contains("Migration Runbook"),
            "text:\n{dest_text}"
        );
        assert!(
            dest_text.contains("[Shift+Y] Confirm"),
            "text:\n{dest_text}"
        );
        assert!(dest_text.contains("[Esc/n] Cancel"), "text:\n{dest_text}");
        assert!(hitmap2
            .region_of(HitTarget::Button(ButtonId::ConfirmOk))
            .is_some());
        assert!(hitmap2
            .region_of(HitTarget::Button(ButtonId::ConfirmCancel))
            .is_some());
    }
}
