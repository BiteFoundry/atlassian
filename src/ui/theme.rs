//! Semantic multi-depth color & style tokens for the Atlassian Jira + Confluence TUI.
//!
//! Embeds [`bitefoundry_theme::SemanticStyles`] via `Deref` for all shared palette tokens and
//! base style helpers, keeping only Atlassian Jira/Confluence brand pills, status lozenges,
//! issue/priority badges, and legacy preset compatibility overrides locally.

use std::{ops::Deref, path::Path};

use bitefoundry_theme::{
    BrandAccent, NamedThemeResolution, SemanticStyles, TerminalColorTier, ThemeTokens,
};
use ratatui::{
    style::{Color, Modifier, Style},
    text::Span,
};

use crate::{
    config::{Persona, ThemePreset},
    models::{IssuePriority, IssueType, PanelKind, StatusCategory},
};

/// Native Atlassian Jira & Confluence Cobalt Blue brand DNA overlay.
///
/// Overlays neutral editorial presets (`editorial-light`, `editorial-dark`, `default`)
/// with Jira Cobalt Blue (`#0052CC` light / `#4C9AFF` dark), Confluence Teal
/// (`#008DA6` / `#00B8D9`), and Epic Purple (`#6554C0` / `#9F6BFF`), while preserving
/// full colored presets verbatim.
pub const ATLASSIAN_BRAND: BrandAccent = BrandAccent {
    primary_light: Color::Rgb(0, 82, 204),
    primary_dark: Color::Rgb(76, 154, 255),
    secondary_light: Color::Rgb(0, 141, 166),
    secondary_dark: Color::Rgb(0, 184, 217),
    tertiary_light: Color::Rgb(101, 84, 192),
    tertiary_dark: Color::Rgb(159, 107, 255),
    pill_fg_light: Color::Rgb(0, 82, 204),
    pill_bg_light: Color::Rgb(222, 235, 255),
    pill_fg_dark: Color::Rgb(179, 212, 255),
    pill_bg_dark: Color::Rgb(24, 43, 77),
    pill_hover_fg_light: Color::Rgb(255, 255, 255),
    pill_hover_bg_light: Color::Rgb(0, 82, 204),
    pill_hover_fg_dark: Color::Rgb(9, 30, 66),
    pill_hover_bg_dark: Color::Rgb(76, 154, 255),
    selected_fg_light: Color::Rgb(7, 71, 166),
    selected_bg_light: Color::Rgb(222, 235, 255),
    selected_fg_dark: Color::Rgb(222, 235, 255),
    selected_bg_dark: Color::Rgb(29, 53, 94),
};

/// Atlassian brand palette & TUI semantic tokens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Theme {
    pub styles: SemanticStyles,
    // Atlassian brand & semantic tokens
    pub jira_cobalt: Color,
    pub jira_pill_fg: Color,
    pub confluence_teal: Color,
    pub confluence_pill_fg: Color,
    pub note: Color,
    pub purple: Color,
    pub orange: Color,
    pub amber: Color,
    pub slate: Color,
    pub chip_bg: Color,
    pub chip_fg: Color,
    pub wiki_chip_bg: Color,
    pub mention_bg: Color,
    pub mention_fg: Color,
    // Status lozenge tokens adapted per palette
    pub lozenge_todo_bg: Color,
    pub lozenge_todo_fg: Color,
    pub lozenge_progress_bg: Color,
    pub lozenge_progress_fg: Color,
    pub lozenge_done_bg: Color,
    pub lozenge_done_fg: Color,
    // Actively-used legacy-compatible aliases across TUI views & overlays
    pub fg: Color,
    pub muted: Color,
    pub card_bg: Color,
    pub card_selected_bg: Color,
    pub code_bg: Color,
    pub toast: Color,
}

impl Deref for Theme {
    type Target = SemanticStyles;

    fn deref(&self) -> &Self::Target {
        &self.styles
    }
}

impl Default for Theme {
    fn default() -> Self {
        Self::midnight_dark()
    }
}

impl Theme {
    /// Builds an Atlassian `Theme` from shared `bitefoundry-theme` [`ThemeTokens`],
    /// deriving Jira/Confluence brand pills, status lozenges, and priority/callout tokens
    /// cleanly for light, dark, terminal-inherit, ANSI-256, ANSI-16, and `NO_COLOR` palettes.
    pub fn from_tokens(t: &ThemeTokens) -> Self {
        if t.no_color {
            return Self::no_color_from_tokens(t);
        }
        let styles = SemanticStyles::with_brand_accent(t.clone(), ATLASSIAN_BRAND);
        let t = styles.tokens();
        let is_indexed = matches!(t.accent, Color::Indexed(_));
        let (
            jira_cobalt,
            jira_pill_fg,
            confluence_teal,
            confluence_pill_fg,
            wiki_chip_bg,
            mention_bg,
            mention_fg,
            lozenge_todo_bg,
            lozenge_todo_fg,
            lozenge_progress_bg,
            lozenge_progress_fg,
            lozenge_done_bg,
            lozenge_done_fg,
            orange,
            toast,
        ) = if t.ansi16_only {
            (
                Color::Blue,
                Color::White,
                Color::Cyan,
                Color::Black,
                Color::Cyan,
                Color::Blue,
                Color::LightCyan,
                Color::DarkGray,
                Color::White,
                Color::Blue,
                Color::White,
                Color::Green,
                Color::Black,
                t.warning,
                t.accent_soft,
            )
        } else if t.is_terminal_inherit() {
            (
                Color::Blue,
                Color::White,
                Color::Cyan,
                Color::Black,
                Color::Reset,
                Color::Reset,
                t.accent_soft,
                Color::DarkGray,
                Color::White,
                Color::Blue,
                Color::White,
                Color::Green,
                Color::Black,
                t.warning,
                t.accent_soft,
            )
        } else if is_indexed {
            (
                Color::Indexed(26),
                Color::Indexed(255),
                Color::Indexed(38),
                Color::Indexed(17),
                Color::Indexed(23),
                Color::Indexed(24),
                t.accent_soft,
                Color::Indexed(240),
                Color::Indexed(254),
                Color::Indexed(26),
                Color::Indexed(195),
                Color::Indexed(29),
                Color::Indexed(194),
                Color::Indexed(209),
                t.accent_soft,
            )
        } else if t.is_light {
            (
                Color::Rgb(0, 82, 204),
                Color::Rgb(255, 255, 255),
                Color::Rgb(0, 141, 166),
                Color::Rgb(255, 255, 255),
                t.bg_elevated,
                t.bg_selected,
                t.info,
                t.bg_elevated,
                t.fg_secondary,
                Color::Rgb(222, 235, 255),
                Color::Rgb(7, 71, 166),
                Color::Rgb(227, 252, 239),
                Color::Rgb(0, 102, 68),
                t.code_fg,
                t.accent,
            )
        } else {
            (
                Color::Rgb(0, 82, 204),
                Color::Rgb(240, 245, 255),
                Color::Rgb(0, 184, 217),
                Color::Rgb(9, 30, 66),
                t.bg_elevated,
                t.bg_selected,
                t.accent_soft,
                Color::Rgb(66, 82, 110),
                Color::Rgb(223, 225, 230),
                Color::Rgb(0, 82, 204),
                Color::Rgb(222, 235, 255),
                Color::Rgb(0, 135, 90),
                Color::Rgb(227, 252, 239),
                t.code_fg,
                t.accent_soft,
            )
        };

        let note = t.tag_fg;
        let purple = t.tag_fg;
        let amber = t.warning;
        let slate = t.fg_muted;
        let chip_bg = t.tag_bg;
        let chip_fg = t.tag_fg;
        let fg = t.fg_primary;
        let muted = t.fg_muted;
        let card_bg = t.bg_card;
        let card_selected_bg = t.bg_selected;
        let code_bg = t.bg_code;

        Self {
            styles,
            jira_cobalt,
            jira_pill_fg,
            confluence_teal,
            confluence_pill_fg,
            note,
            purple,
            orange,
            amber,
            slate,
            chip_bg,
            chip_fg,
            wiki_chip_bg,
            mention_bg,
            mention_fg,
            lozenge_todo_bg,
            lozenge_todo_fg,
            lozenge_progress_bg,
            lozenge_progress_fg,
            lozenge_done_bg,
            lozenge_done_fg,
            fg,
            muted,
            card_bg,
            card_selected_bg,
            code_bg,
            toast,
        }
    }

    fn no_color_from_tokens(t: &ThemeTokens) -> Self {
        Self {
            styles: SemanticStyles::with_brand_accent(t.clone(), ATLASSIAN_BRAND),
            jira_cobalt: Color::Reset,
            jira_pill_fg: Color::Reset,
            confluence_teal: Color::Reset,
            confluence_pill_fg: Color::Reset,
            note: Color::Reset,
            purple: Color::Reset,
            orange: Color::Reset,
            amber: Color::Reset,
            slate: Color::Reset,
            chip_bg: Color::Reset,
            chip_fg: Color::Reset,
            wiki_chip_bg: Color::Reset,
            mention_bg: Color::Reset,
            mention_fg: Color::Reset,
            lozenge_todo_bg: Color::Reset,
            lozenge_todo_fg: Color::Reset,
            lozenge_progress_bg: Color::Reset,
            lozenge_progress_fg: Color::Reset,
            lozenge_done_bg: Color::Reset,
            lozenge_done_fg: Color::Reset,
            fg: Color::Reset,
            muted: Color::Reset,
            card_bg: Color::Reset,
            card_selected_bg: Color::Reset,
            code_bg: Color::Reset,
            toast: Color::Reset,
        }
    }

    /// Exports this `Theme` as shared [`ThemeTokens`] for `bitefoundry-theme` widgets such as `draw_theme_picker`.
    pub fn to_tokens(&self) -> ThemeTokens {
        self.styles.tokens().clone()
    }

    /// Resolves the active TUI theme with precedence:
    /// 1. `NO_COLOR` environment variable
    /// 2. `--theme <name>` CLI session override
    /// 3. `config.theme_name` (built-in or drop-in `.toml` under `<config_dir>/themes/` or shared themes)
    /// 4. Legacy `config.theme` [`ThemePreset`]
    pub fn resolve_theme(
        preset: ThemePreset,
        theme_name: Option<&str>,
        cli_override: Option<&str>,
        config_dir: &Path,
    ) -> Self {
        Self::resolve_theme_inner(
            preset,
            theme_name,
            cli_override,
            config_dir,
            bitefoundry_theme::is_no_color_env(),
        )
    }

    pub(crate) fn resolve_theme_inner(
        preset: ThemePreset,
        theme_name: Option<&str>,
        cli_override: Option<&str>,
        config_dir: &Path,
        no_color_env: bool,
    ) -> Self {
        match bitefoundry_theme::resolve_named_theme_with_no_color(
            cli_override,
            theme_name,
            config_dir,
            no_color_env,
        ) {
            NamedThemeResolution::NoColor => Self::no_color(),
            NamedThemeResolution::Auto => Self::from_preset(ThemePreset::Auto),
            NamedThemeResolution::Resolved(tokens) => Self::from_tokens(&tokens),
            NamedThemeResolution::Unresolved => Self::from_preset(preset),
        }
    }

    /// Detects terminal color capabilities when `preset == ThemePreset::Auto`, or applies explicit preset.
    pub fn detect(preset: ThemePreset) -> Self {
        if bitefoundry_theme::is_no_color_env() {
            return Self::no_color();
        }
        Self::from_preset(preset)
    }

    fn from_preset(preset: ThemePreset) -> Self {
        match preset {
            ThemePreset::Dark => Self::midnight_dark(),
            ThemePreset::Light => Self::daylight_light(),
            ThemePreset::Ansi256 => Self::ansi256(),
            ThemePreset::Ansi16 => Self::ansi16(),
            ThemePreset::NoColor => Self::no_color(),
            ThemePreset::Auto => match bitefoundry_theme::detect_terminal_tier() {
                TerminalColorTier::TrueColor => Self::midnight_dark(),
                TerminalColorTier::Ansi256 => Self::ansi256(),
                TerminalColorTier::Ansi16 => Self::ansi16(),
                TerminalColorTier::NoColor => Self::no_color(),
            },
        }
    }

    pub fn midnight_dark() -> Self {
        let tokens = bitefoundry_theme::midnight_dark().with_transparent_canvas();
        let mut theme = Self::from_tokens(&tokens);
        theme.note = Color::Rgb(159, 107, 255);
        theme.orange = Color::Rgb(255, 158, 100);
        theme.slate = Color::Rgb(122, 134, 154);
        theme.chip_bg = Color::Rgb(36, 52, 82);
        theme.chip_fg = Color::Rgb(179, 212, 255);
        theme.wiki_chip_bg = Color::Rgb(18, 56, 68);
        theme.mention_bg = Color::Rgb(42, 60, 88);
        theme.mention_fg = Color::Rgb(121, 226, 242);
        theme
    }

    pub fn daylight_light() -> Self {
        let mut tokens = bitefoundry_theme::daylight_light().with_transparent_canvas();
        tokens.accent = Color::Rgb(0, 82, 204);
        tokens.accent_soft = Color::Rgb(0, 141, 166);
        tokens.success = Color::Rgb(0, 135, 90);
        tokens.info = Color::Rgb(0, 82, 204);
        tokens.border_focus = tokens.accent;
        let mut theme = Self::from_tokens(&tokens);
        theme.note = Color::Rgb(101, 84, 192);
        theme.purple = Color::Rgb(103, 65, 217);
        theme.orange = Color::Rgb(217, 72, 15);
        theme.slate = Color::Rgb(100, 116, 139);
        theme.chip_bg = Color::Rgb(222, 235, 255);
        theme.chip_fg = Color::Rgb(0, 82, 204);
        theme.wiki_chip_bg = Color::Rgb(224, 247, 250);
        theme.mention_bg = Color::Rgb(220, 236, 255);
        theme.mention_fg = Color::Rgb(11, 114, 133);
        theme.lozenge_todo_bg = Color::Rgb(223, 225, 230);
        theme.lozenge_todo_fg = Color::Rgb(66, 82, 110);
        theme
    }

    pub fn ansi256() -> Self {
        let mut theme = Self::from_tokens(&bitefoundry_theme::ansi256());
        theme.slate = Color::Indexed(245);
        theme.chip_bg = Color::Indexed(24);
        theme.chip_fg = Color::Indexed(153);
        theme
    }

    pub fn ansi16() -> Self {
        let mut theme = Self::from_tokens(&bitefoundry_theme::ansi16());
        theme.note = Color::Magenta;
        theme.chip_bg = Color::Blue;
        theme.chip_fg = Color::White;
        theme
    }

    pub fn no_color() -> Self {
        Self::from_tokens(&bitefoundry_theme::no_color())
    }

    /// Non-destructive selection style (`REVERSED | BOLD` in `no_color` and `ansi16_only` modes).
    pub fn selection(&self) -> Style {
        self.styles.accessible_selection_style()
    }

    /// Bold accent style (preserves Atlassian's bold accent emphasis).
    pub fn accent_style(&self) -> Style {
        self.styles.accent_bold_style()
    }

    /// Clean minimal-chrome persona pill (` JIRA ` / ` CONFLUENCE `), no emoji glyphs.
    pub fn persona_badge(&self, persona: Persona) -> Span<'static> {
        let (label, fg, bg) = match persona {
            Persona::Jira => (" JIRA ", self.jira_pill_fg, self.jira_cobalt),
            Persona::Confluence => (
                " CONFLUENCE ",
                self.confluence_pill_fg,
                self.confluence_teal,
            ),
        };
        Span::styled(label, self.styles.badge_style(fg, bg))
    }

    /// Native Jira status category lozenge colors adapted across all 5 palettes.
    pub fn status_lozenge_style(&self, category: StatusCategory) -> Style {
        if self.no_color {
            return match category {
                StatusCategory::Todo => Style::default().add_modifier(Modifier::BOLD),
                StatusCategory::InProgress | StatusCategory::Done => {
                    Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
                }
            };
        }
        match category {
            StatusCategory::Todo => self
                .styles
                .badge_style(self.lozenge_todo_fg, self.lozenge_todo_bg),
            StatusCategory::InProgress => self
                .styles
                .badge_style(self.lozenge_progress_fg, self.lozenge_progress_bg),
            StatusCategory::Done => self
                .styles
                .badge_style(self.lozenge_done_fg, self.lozenge_done_bg),
        }
    }

    pub fn status_lozenge_span(
        &self,
        status_name: &str,
        category: StatusCategory,
    ) -> Span<'static> {
        let label = if status_name.trim().is_empty() {
            category.badge_label().to_string()
        } else {
            status_name.trim().to_ascii_uppercase()
        };
        Span::styled(format!(" {label} "), self.status_lozenge_style(category))
    }

    /// Issue Type icon & color: Epic `⚡`, Story `◆`, Task `☑`, Bug `●`, Subtask `↳`.
    pub fn issue_type_badge(&self, issue_type: &IssueType) -> (&'static str, Color) {
        let lower = issue_type.name.trim().to_ascii_lowercase();
        let (icon, color) = if issue_type.epic || lower.contains("epic") {
            ("⚡", self.purple)
        } else if issue_type.subtask || lower.contains("sub") {
            ("↳", self.confluence_teal)
        } else if lower.contains("bug") || lower.contains("defect") {
            ("🐞", self.error)
        } else if lower.contains("story") {
            ("◆", self.success)
        } else {
            ("☑", self.accent)
        };
        (icon, if self.no_color { Color::Reset } else { color })
    }

    /// Priority icon & color: `⇈` Highest, `↑` High, `=` Medium, `↓` Low, `⇊` Lowest.
    pub fn priority_badge(&self, priority: Option<&IssuePriority>) -> (&'static str, Color) {
        let Some(p) = priority else {
            return ("=", self.fg_muted);
        };
        let lower = p.name.trim().to_ascii_lowercase();
        let (icon, color) =
            if lower.contains("highest") || lower.contains("blocker") || lower.contains("critical")
            {
                ("⇈", self.error)
            } else if lower.contains("high") || lower.contains("major") {
                ("↑", self.orange)
            } else if lower.contains("lowest") || lower.contains("trivial") {
                ("⇊", self.slate)
            } else if lower.contains("low") || lower.contains("minor") {
                ("↓", self.accent)
            } else {
                ("=", self.amber)
            };
        (icon, if self.no_color { Color::Reset } else { color })
    }

    /// ADF callout panel accent color, header glyph, and default English label.
    pub fn panel_meta(&self, kind: PanelKind) -> (Color, &'static str, &'static str) {
        let (color, icon, label) = match kind {
            PanelKind::Info => (self.info, "ℹ", "Info"),
            PanelKind::Note => (self.note, "✎", "Note"),
            PanelKind::Warning => (self.warning, "⚠", "Warning"),
            PanelKind::Success => (self.success, "✓", "Tip"),
            PanelKind::Error => (self.error, "✕", "Error"),
        };
        (
            if self.no_color { Color::Reset } else { color },
            icon,
            label,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_lozenge_colors_match_atlassian_spec() {
        let theme = Theme::midnight_dark();
        assert_eq!(
            theme.status_lozenge_style(StatusCategory::Todo).bg,
            Some(Color::Rgb(66, 82, 110))
        );
        assert_eq!(
            theme.status_lozenge_style(StatusCategory::InProgress).bg,
            Some(Color::Rgb(0, 82, 204))
        );
        assert_eq!(
            theme.status_lozenge_style(StatusCategory::Done).bg,
            Some(Color::Rgb(0, 135, 90))
        );

        let span = theme.status_lozenge_span("In Review", StatusCategory::InProgress);
        assert_eq!(span.content.as_ref(), " IN REVIEW ");
    }

    #[test]
    fn persona_badges_are_clean_pills_without_emoji() {
        for preset in [
            ThemePreset::Dark,
            ThemePreset::Light,
            ThemePreset::Ansi256,
            ThemePreset::Ansi16,
            ThemePreset::NoColor,
        ] {
            let theme = Theme::detect(preset);
            assert_eq!(
                theme.persona_badge(Persona::Jira).content.as_ref(),
                " JIRA "
            );
            assert_eq!(
                theme.persona_badge(Persona::Confluence).content.as_ref(),
                " CONFLUENCE "
            );
        }
    }

    #[test]
    fn issue_type_and_priority_badges_map_correctly() {
        let theme = Theme::default();
        assert_eq!(
            theme
                .issue_type_badge(&IssueType {
                    id: "1".into(),
                    name: "Bug".into(),
                    subtask: false,
                    epic: false,
                })
                .0,
            "🐞"
        );
        assert_eq!(
            theme
                .issue_type_badge(&IssueType {
                    id: "2".into(),
                    name: "Epic".into(),
                    subtask: false,
                    epic: true,
                })
                .0,
            "⚡"
        );
        assert_eq!(
            theme
                .priority_badge(Some(&IssuePriority {
                    id: "1".into(),
                    name: "Highest".into(),
                }))
                .0,
            "⇈"
        );
        assert_eq!(
            theme
                .priority_badge(Some(&IssuePriority {
                    id: "5".into(),
                    name: "Lowest".into(),
                }))
                .0,
            "⇊"
        );
    }

    #[test]
    fn all_five_presets_construct_cleanly_with_distinct_palettes() {
        let dark = Theme::midnight_dark();
        let light = Theme::daylight_light();
        let a256 = Theme::ansi256();
        let a16 = Theme::ansi16();
        let nc = Theme::no_color();

        assert!(!dark.no_color && !dark.ansi16_only);
        assert!(!light.no_color && !light.ansi16_only);
        assert!(!a256.no_color && !a256.ansi16_only);
        assert!(!a16.no_color && a16.ansi16_only);
        assert!(nc.no_color && nc.ansi16_only);

        assert_ne!(dark.bg_sidebar, light.bg_sidebar);
        assert_eq!(dark.selection().fg, None);
        assert_eq!(dark.selection().bg, Some(dark.bg_selected));
        assert_eq!(nc.author("alice"), Color::Reset);
        assert_eq!(dark.author("alice"), dark.author("alice"));
    }

    #[test]
    fn from_tokens_and_to_tokens_preserve_core_palette_for_all_builtins() {
        let catalog = bitefoundry_theme::discover_themes(&[]);
        assert_eq!(catalog.len(), 16);

        for entry in catalog.entries() {
            let theme = Theme::from_tokens(&entry.tokens);
            let expected_accent = if matches!(
                entry.id.as_str(),
                "default" | "editorial-light" | "editorial-dark"
            ) {
                ATLASSIAN_BRAND.primary(entry.tokens.is_light)
            } else {
                entry.tokens.accent
            };
            assert_eq!(theme.styles.brand_accent(), Some(&ATLASSIAN_BRAND));
            assert_eq!(theme.is_light, entry.tokens.is_light);
            assert_eq!(theme.bg_canvas, entry.tokens.bg_canvas);
            assert_eq!(theme.bg_sidebar, entry.tokens.bg_sidebar);
            assert_eq!(theme.fg_primary, entry.tokens.fg_primary);
            assert_eq!(theme.accent, expected_accent);
            assert_eq!(theme.success, entry.tokens.success);
            assert_eq!(theme.warning, entry.tokens.warning);
            assert_eq!(theme.error, entry.tokens.error);
            assert_eq!(theme.info, entry.tokens.info);

            let exported = theme.to_tokens();
            assert_eq!(exported.is_light, entry.tokens.is_light);
            assert_eq!(exported.bg_canvas, entry.tokens.bg_canvas);
            assert_eq!(exported.bg_sidebar, entry.tokens.bg_sidebar);
            assert_eq!(exported.fg_primary, entry.tokens.fg_primary);
            assert_eq!(exported.accent, expected_accent);
        }

        // Editorial neutral presets adopt Atlassian Cobalt Blue BrandAccent (#0052CC / #4C9AFF).
        let ed_light = Theme::from_tokens(&bitefoundry_theme::editorial_light());
        assert_eq!(ed_light.accent, Color::Rgb(0, 82, 204));
        assert_eq!(ed_light.border_focus, Color::Rgb(0, 82, 204));
        let ed_dark = Theme::from_tokens(&bitefoundry_theme::editorial_dark());
        assert_eq!(ed_dark.accent, Color::Rgb(76, 154, 255));
        assert_eq!(ed_dark.border_focus, Color::Rgb(76, 154, 255));

        // Terminal-inherit `default` keeps canvas & sidebar as Color::Reset while applying BrandAccent.
        let default_tokens = bitefoundry_theme::terminal_default();
        let default_theme = Theme::from_tokens(&default_tokens);
        assert_eq!(default_theme.bg_canvas, Color::Reset);
        assert_eq!(default_theme.bg_sidebar, Color::Reset);
        assert_eq!(default_theme.fg_primary, Color::Reset);
        assert_eq!(default_theme.accent, ATLASSIAN_BRAND.primary_dark);
        assert!(!default_theme.no_color);
        assert!(default_theme.to_tokens().is_terminal_inherit());
    }

    #[test]
    fn resolve_theme_handles_builtin_default_custom_toml_cli_override_and_no_color() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let themes_dir = tmp.path().join("themes");
        std::fs::create_dir_all(&themes_dir).expect("create themes dir");
        std::fs::write(
            themes_dir.join("solar-flare.toml"),
            "name = \"Solar Flare\"\nbase = \"dracula\"\naccent = \"#ff9900\"\nbg-sidebar = \"#112233\"\n",
        )
        .expect("write custom theme");

        // Built-in theme via config theme_name
        let cat = Theme::resolve_theme_inner(
            ThemePreset::Dark,
            Some("catppuccin-mocha"),
            None,
            tmp.path(),
            false,
        );
        assert_eq!(cat.accent, bitefoundry_theme::catppuccin_mocha().accent);
        assert!(!cat.is_light);

        // Terminal inherit `default`
        let term =
            Theme::resolve_theme_inner(ThemePreset::Dark, Some("default"), None, tmp.path(), false);
        assert_eq!(term.bg_canvas, Color::Reset);
        assert_eq!(term.bg_sidebar, Color::Reset);
        assert_eq!(term.fg_primary, Color::Reset);
        assert!(!term.no_color);

        // Custom user `.toml` theme from `<config_dir>/themes/`
        let custom = Theme::resolve_theme_inner(
            ThemePreset::Dark,
            Some("solar-flare"),
            None,
            tmp.path(),
            false,
        );
        assert_eq!(custom.accent, Color::Rgb(255, 153, 0));
        assert_eq!(custom.bg_sidebar, Color::Rgb(17, 34, 51));

        // `--theme` CLI override takes precedence over `config.theme_name`
        let overridden = Theme::resolve_theme_inner(
            ThemePreset::Dark,
            Some("catppuccin-mocha"),
            Some("nord"),
            tmp.path(),
            false,
        );
        assert_eq!(overridden.accent, bitefoundry_theme::nord().accent);

        // `NO_COLOR` wins over everything (including CLI override and custom theme)
        let nc = Theme::resolve_theme_inner(
            ThemePreset::Dark,
            Some("solar-flare"),
            Some("dracula"),
            tmp.path(),
            true,
        );
        assert!(nc.no_color);
        assert_eq!(nc.accent, Color::Reset);
        assert_eq!(nc.bg_sidebar, Color::Reset);

        // Legacy fallback when theme_name and cli_override are None
        let legacy_light =
            Theme::resolve_theme_inner(ThemePreset::Light, None, None, tmp.path(), false);
        assert!(legacy_light.is_light);
        assert_eq!(legacy_light.bg_sidebar, Theme::daylight_light().bg_sidebar);
    }
}
