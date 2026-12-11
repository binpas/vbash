// SPDX-License-Identifier: GPL-3.0-only

mod clip_pads;
mod controls;
mod images;
mod library;
mod media_transport;
mod menus;
mod output_window;
mod palette;
mod patch_view;
#[cfg(test)]
mod tests;
mod timeline;
mod window;

use std::path::PathBuf;

use gpui_kit::{px, size, App, AppContext, Bounds, TitlebarOptions, WindowBounds, WindowOptions};
use gpui_kit::component::{Theme, ThemeMode};
use vbash_engine::{registry, Engine, Format};

use crate::session::{Command, Session};
use menus::{bind_keys, LeaveFullscreen, ToggleFullscreen};
use window::VbashWindow;

const APP_ID: &str = "io.github.binpas.vbash";

/// The dark theme with vbash's accents.
fn apply_appearance(cx: &mut App) {
    Theme::change(ThemeMode::Dark, None, cx);
    Theme::update(cx, palette::apply);
}

/// Opens the main window; `patch` opens at start.
pub fn run(patch: Option<PathBuf>) {
    gpui_kit::application().with_assets(gpui_kit::assets::Assets).run(move |cx| {
        gpui_kit::init(cx);
        bind_keys(cx);
        apply_appearance(cx);
        let config = dirs::config_dir().map(|d| d.join("vbash"));
        let modules_dir = registry::user_dir().unwrap_or_else(|| std::env::temp_dir().join("vbash-modules"));
        let (engine, failure) = match Engine::spawn(Format::default()) {
            Ok(engine) => (Some(engine), None),
            Err(error) => {
                eprintln!("vbash: {error}");
                (None, Some(error))
            }
        };
        let mut session = Session::new(config.map(|d| d.join("settings.json")), modules_dir, engine);
        // Windows hides stderr: the status line is where a GPU or GStreamer failure shows.
        if let Some(error) = failure { session.status = error; }
        if let Some(path) = patch {
            if let Err(error) = session.apply(Command::Open(path)) { session.status = error; }
        }
        let options = WindowOptions {
            titlebar: Some(TitlebarOptions { title: Some("vbash".into()), ..Default::default() }),
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(1440.), px(900.)), cx))),
            window_min_size: Some(size(px(760.), px(500.))),
            app_id: Some(APP_ID.into()),
            ..Default::default()
        };
        let opened = gpui_kit::open_window(options, cx, |window, cx| {
            let main = cx.new(|cx| {
                let mut main = VbashWindow::new(session, window, cx);
                main.start(window, cx);
                main
            });
            // Closing the window quits, once unsaved changes were dealt with.
            let view = main.downgrade();
            window.on_window_should_close(cx, move |window, cx| {
                view.update(cx, |main, cx| main.close_requested(window, cx)).unwrap_or(true)
            });
            main
        });
        if let Err(error) = opened {
            eprintln!("vbash: cannot open the main window: {error}");
            cx.quit();
        }
    });
}
