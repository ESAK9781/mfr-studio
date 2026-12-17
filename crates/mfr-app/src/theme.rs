use gpui::{Div, FontWeight, Hsla, SharedString, div, hsla, prelude::*, px, rgb};

/// Minimalist UI color tokens (Dark & Light).
///
/// Designed around a calm, paper-first studio aesthetic: neutral low-glare chrome
/// with crisp 1px hairlines so the pure white US Letter sheet remains the visual hero.
#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub is_dark: bool,
    /// Window / editor canvas.
    pub bg_app: Hsla,
    /// Chrome: top bar, rail, status bar, toolbars.
    pub bg_panel: Hsla,
    /// Cards, dialogs, popovers.
    pub bg_elevated: Hsla,
    /// Text fields.
    pub bg_input: Hsla,
    /// Backdrop behind the paper sheets in the live preview.
    pub bg_canvas: Hsla,
    pub bg_hover: Hsla,
    pub border: Hsla,
    pub text_primary: Hsla,
    pub text_muted: Hsla,
    pub accent: Hsla,
    /// Text drawn on top of `accent` fills.
    pub on_accent: Hsla,
    pub error: Hsla,
    pub warning: Hsla,
    pub success: Hsla,
    pub paper_bg: Hsla,
    pub paper_ink: Hsla,
}

impl Theme {
    pub fn dark() -> Self {
        Self {
            is_dark: true,
            bg_app: rgb(0x101216).into(),
            bg_panel: rgb(0x15181e).into(),
            bg_elevated: rgb(0x1b1f27).into(),
            bg_input: rgb(0x11141a).into(),
            bg_canvas: rgb(0x0b0c10).into(),
            bg_hover: rgb(0x232834).into(),
            border: rgb(0x272d39).into(),
            text_primary: rgb(0xedf0f5).into(),
            text_muted: rgb(0x8c95a6).into(),
            accent: rgb(0x4da6f7).into(),
            on_accent: rgb(0x07131f).into(),
            error: rgb(0xf87171).into(),
            warning: rgb(0xfbbf24).into(),
            success: rgb(0x34d399).into(),
            paper_bg: rgb(0xffffff).into(),
            paper_ink: rgb(0x111111).into(),
        }
    }

    pub fn light() -> Self {
        Self {
            is_dark: false,
            bg_app: rgb(0xf4f5f8).into(),
            bg_panel: rgb(0xf9fafb).into(),
            bg_elevated: rgb(0xffffff).into(),
            bg_input: rgb(0xf3f5f8).into(),
            bg_canvas: rgb(0xe4e7ed).into(),
            bg_hover: rgb(0xebedf2).into(),
            border: rgb(0xdce0e8).into(),
            text_primary: rgb(0x111827).into(),
            text_muted: rgb(0x616b7c).into(),
            accent: rgb(0x0284c7).into(),
            on_accent: rgb(0xffffff).into(),
            error: rgb(0xdc2626).into(),
            warning: rgb(0xd97706).into(),
            success: rgb(0x059669).into(),
            paper_bg: rgb(0xffffff).into(),
            paper_ink: rgb(0x111111).into(),
        }
    }

    /// Translucent scrim behind floating modals.
    pub fn backdrop(&self) -> Hsla {
        if self.is_dark {
            hsla(220.0 / 360.0, 0.25, 0.03, 0.62)
        } else {
            hsla(220.0 / 360.0, 0.22, 0.14, 0.28)
        }
    }

    /// Ultra-fine inner hairline divider (e.g., modal header/footer separators).
    pub fn border_subtle(&self) -> Hsla {
        if self.is_dark {
            rgb(0x212631).into()
        } else {
            rgb(0xe8ebf0).into()
        }
    }

    /// Crisp elevated dialog outer border.
    pub fn border_strong(&self) -> Hsla {
        if self.is_dark {
            rgb(0x323949).into()
        } else {
            rgb(0xcfd5e0).into()
        }
    }

    /// Subtle keyboard shortcut keycap surface.
    pub fn bg_keycap(&self) -> Hsla {
        if self.is_dark {
            rgb(0x202530).into()
        } else {
            rgb(0xf0f2f6).into()
        }
    }

    /// Low-contrast helper text (separators, faint placeholders).
    pub fn text_faint(&self) -> Hsla {
        if self.is_dark {
            rgb(0x636c7e).into()
        } else {
            rgb(0x8c95a6).into()
        }
    }

    /// Subtle translucent accent surface for selected pills and highlights.
    pub fn accent_soft(&self) -> Hsla {
        self.accent.opacity(if self.is_dark { 0.14 } else { 0.10 })
    }

    /// Subtle translucent error surface for lint banners and error badges.
    pub fn error_soft(&self) -> Hsla {
        self.error.opacity(if self.is_dark { 0.13 } else { 0.09 })
    }

    /// Subtle translucent warning surface for warning badges.
    pub fn warning_soft(&self) -> Hsla {
        self.warning.opacity(if self.is_dark { 0.14 } else { 0.11 })
    }

    /// Subtle translucent success surface for compliant / default badges.
    pub fn success_soft(&self) -> Hsla {
        self.success.opacity(if self.is_dark { 0.14 } else { 0.10 })
    }

    /// Subtle tinted border for semantic surfaces.
    pub fn accent_border(&self) -> Hsla {
        self.accent.opacity(if self.is_dark { 0.42 } else { 0.35 })
    }

    pub fn error_border(&self) -> Hsla {
        self.error.opacity(if self.is_dark { 0.42 } else { 0.32 })
    }

    pub fn success_border(&self) -> Hsla {
        self.success.opacity(if self.is_dark { 0.40 } else { 0.32 })
    }
}

/// Formats a cross-platform keyboard shortcut label using native symbols on macOS
/// (e.g., `"Cmd/Ctrl+Shift+D"` -> `"⇧⌘D"` on macOS, `"Ctrl+Shift+D"` elsewhere).
pub fn format_shortcut(raw: &str) -> String {
    if crate::platform::is_mac() {
        raw.replace("Cmd/Ctrl+Shift+", "⇧⌘")
            .replace("Cmd/Ctrl+", "⌘")
            .replace("⌘/Ctrl+", "⌘")
            .replace("Shift+", "⇧")
    } else {
        raw.replace("Cmd/Ctrl+", "Ctrl+")
            .replace("⌘/Ctrl+", "Ctrl+")
    }
}

/// Renders a crisp, narrow-chrome keyboard shortcut keycap badge.
pub fn render_keycap(label: impl Into<SharedString>, theme: Theme) -> Div {
    div()
        .px(px(5.0))
        .py(px(1.5))
        .rounded_sm()
        .bg(theme.bg_keycap())
        .border_1()
        .border_color(theme.border)
        .text_size(px(10.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme.text_muted)
        .child(label.into())
}

/// Renders a compact footer hint pairing a keycap with a short action label.
pub fn render_footer_hint(key: impl Into<SharedString>, action: &'static str, theme: Theme) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(5.0))
        .child(render_keycap(key, theme))
        .child(
            div()
                .text_size(px(11.0))
                .text_color(theme.text_muted)
                .child(action),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dark_and_light_themes_preserve_distinct_surfaces() {
        let dark = Theme::dark();
        let light = Theme::light();
        assert!(dark.is_dark);
        assert!(!light.is_dark);
        assert_ne!(dark.bg_canvas, dark.paper_bg);
        assert_ne!(light.bg_canvas, light.paper_bg);
        assert_ne!(dark.bg_panel, dark.bg_elevated);
        assert_ne!(light.bg_panel, light.bg_elevated);
        assert_ne!(dark.accent, dark.on_accent);
        assert_ne!(light.accent, light.on_accent);
    }

    #[test]
    fn format_shortcut_normalizes_platform_prefix() {
        let formatted = format_shortcut("Cmd/Ctrl+Shift+D");
        if cfg!(target_os = "macos") {
            assert_eq!(formatted, "⇧⌘D");
        } else {
            assert_eq!(formatted, "Ctrl+Shift+D");
        }
    }
}
