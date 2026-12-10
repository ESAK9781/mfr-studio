use gpui::{Hsla, rgb};

/// Minimalist UI color tokens (Dark & Light).
#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub is_dark: bool,
    pub bg_app: Hsla,
    pub bg_panel: Hsla,
    pub bg_elevated: Hsla,
    pub bg_hover: Hsla,
    pub border: Hsla,
    pub text_primary: Hsla,
    pub text_muted: Hsla,
    pub accent: Hsla,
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
            bg_panel: rgb(0x151820).into(),
            bg_elevated: rgb(0x1c202a).into(),
            bg_hover: rgb(0x252a37).into(),
            border: rgb(0x262b36).into(),
            text_primary: rgb(0xe6e9ef).into(),
            text_muted: rgb(0x8b93a6).into(),
            accent: rgb(0x38bdf8).into(),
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
            bg_app: rgb(0xf4f5f7).into(),
            bg_panel: rgb(0xfafbfc).into(),
            bg_elevated: rgb(0xffffff).into(),
            bg_hover: rgb(0xebedf0).into(),
            border: rgb(0xe2e5ea).into(),
            text_primary: rgb(0x111827).into(),
            text_muted: rgb(0x6b7280).into(),
            accent: rgb(0x0284c7).into(),
            error: rgb(0xdc2626).into(),
            warning: rgb(0xd97706).into(),
            success: rgb(0x059669).into(),
            paper_bg: rgb(0xffffff).into(),
            paper_ink: rgb(0x111111).into(),
        }
    }
}
