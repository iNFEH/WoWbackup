//! Desktop backup tool for World of Warcraft addons and settings.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::{cell::Cell, process::ExitCode, rc::Rc};

use gpui_kit::{
    AppContext, Bounds, QuitMode, TitlebarOptions, WindowBounds, WindowOptions,
    assets::Assets, px, size,
};

mod archives;
mod backup;
mod settings;
mod ui;

const APP_NAME: &str = "WoW Backup";
const APP_ID: &str = "io.github.wow-backup";

fn main() -> ExitCode {
    let exit_code = Rc::new(Cell::new(ExitCode::SUCCESS));
    let startup_exit_code = exit_code.clone();
    gpui_kit::application()
        .with_assets(Assets)
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx| {
            gpui_kit::init(cx);
            cx.set_app_identity(APP_ID, APP_NAME);
            let bounds = Bounds::centered(None, size(px(1170.), px(620.)), cx);
            let options = WindowOptions {
                titlebar: Some(TitlebarOptions {
                    title: Some(APP_NAME.into()),
                    ..Default::default()
                }),
                app_id: Some(APP_ID.into()),
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(760.), px(420.))),
                ..Default::default()
            };
            match gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| ui::BackupWindow::new(window, cx))
            }) {
                Ok(_) => cx.activate(true),
                Err(error) => {
                    eprintln!("Could not open {APP_NAME}: {error:#}");
                    startup_exit_code.set(ExitCode::FAILURE);
                    cx.quit();
                }
            }
        });
    exit_code.get()
}
