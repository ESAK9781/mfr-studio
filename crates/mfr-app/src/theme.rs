use gpui::{Hsla, rgb};

/// Minimalist UI color tokens (Dark & Light).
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
            bg_app: rgb(0x0f1115).into(),
            bg_panel: rgb(0x14171d).into(),
            bg_elevated: rgb(0x191c24).into(),
            bg_input: rgb(0x111318).into(),
            bg_canvas: rgb(0x0b0c10).into(),
            bg_hover: rgb(0x232833).into(),
            border: rgb(0x262b35).into(),
            text_primary: rgb(0xe6e9ef).into(),
            text_muted: rgb(0x8b93a6).into(),
            accent: rgb(0x38bdf8).into(),
            on_accent: rgb(0x07131c).into(),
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
            bg_app: rgb(0xf6f7f9).into(),
            bg_panel: rgb(0xfbfbfc).into(),
            bg_elevated: rgb(0xffffff).into(),
            bg_input: rgb(0xf8f9fb).into(),
            bg_canvas: rgb(0xe8eaee).into(),
            bg_hover: rgb(0xeceef2).into(),
            border: rgb(0xe1e4ea).into(),
            text_primary: rgb(0x111827).into(),
            text_muted: rgb(0x6b7280).into(),
            accent: rgb(0x0284c7).into(),
            on_accent: rgb(0xffffff).into(),
            error: rgb(0xdc2626).into(),
            warning: rgb(0xd97706).into(),
            success: rgb(0x059669).into(),
            paper_bg: rgb(0xffffff).into(),
            paper_ink: rgb(0x111111).into(),
        }
    }
}
