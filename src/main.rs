#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;

use gpui_kit::component::TitleBar;
use gpui_kit::{AppContext as _, TaskExt as _, WindowBounds, WindowOptions, px, size};
use latex_editor::app::{self, Workspace};

fn main() {
    let mut folder = None;
    for argument in std::env::args_os().skip(1) {
        if argument == "--version" {
            println!("latex-editor {}", env!("CARGO_PKG_VERSION"));
            return;
        }
        folder = Some(PathBuf::from(argument));
    }
    gpui_kit::application().with_assets(gpui_kit::assets::Assets).run(move |cx| {
        gpui_kit::init(cx);
        app::init(cx);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(None, size(px(1440.), px(900.)), cx)),
            window_min_size: Some(size(px(900.), px(560.))),
            app_id: Some("latex-editor".into()),
            ..TitleBar::window_options()
        };
        gpui_kit::open_window(options, cx, move |window, cx| cx.new(|cx| Workspace::new(folder, window, cx)))
            .detach_and_log_err(cx);
        cx.activate(true);
    });
}
