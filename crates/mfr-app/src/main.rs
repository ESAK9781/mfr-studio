mod modals;
mod theme;
mod workspace;

use gpui::{App, Bounds, Focusable, KeyBinding, WindowBounds, WindowOptions, prelude::*, px, size};

use crate::workspace::{OpenPeopleModal, WorkspaceView};

fn main() {
    gpui_platform::application().run(|cx: &mut App| {
        cx.bind_keys([
            KeyBinding::new("cmd-shift-s", OpenPeopleModal, None),
            KeyBinding::new("ctrl-shift-s", OpenPeopleModal, None),
        ]);

        let bounds = Bounds::centered(None, size(px(1280.0), px(820.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            |window, cx| {
                let view = cx.new(WorkspaceView::new);
                let focus_handle = view.read(cx).focus_handle(cx);
                window.focus(&focus_handle, cx);
                view
            },
        )
        .detach();
    });
}
