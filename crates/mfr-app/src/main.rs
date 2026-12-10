mod modals;
mod theme;
mod workspace;

use gpui::{App, Bounds, KeyBinding, WindowBounds, WindowOptions, prelude::*, px, size};

use crate::modals::export_sign::OpenExport;
use crate::workspace::WorkspaceView;

fn main() {
    gpui_platform::application().run(|cx: &mut App| {
        // Cmd+E on macOS, Ctrl+E elsewhere.
        let export_keys = if cfg!(target_os = "macos") { "cmd-e" } else { "ctrl-e" };
        cx.bind_keys([KeyBinding::new(export_keys, OpenExport, Some("Workspace"))]);

        let bounds = Bounds::centered(None, size(px(1280.0), px(820.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            |window, cx| {
                let view = cx.new(WorkspaceView::new);
                let focus = view.read(cx).focus_handle.clone();
                window.focus(&focus, cx);
                view
            },
        )
        .detach();
    });
}
