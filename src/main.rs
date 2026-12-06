//! Reel: a minimal, fast video player.
//!
//! - [`engine`]: playback, one native backend per OS (Media Foundation,
//!   AVFoundation, GStreamer) behind one API
//! - [`player`]: the GPUI view (title bar, stage, controls, menus, shortcuts)
//! - [`clip`]: saving a range of the file as a new clip, or trimming it
//! - [`theme`]: colors and fonts, from the theme in use
//! - [`prefs`]: Reel's own settings (seek step), shown in the Settings panel
//! - [`family`]: what Reel shares with Still and Leaf: themes, updates, the Settings panel
//! - [`platform`]: app id, macOS menu bar and Dock icon, "Open with" paths
//! - [`assets`]: embedded icons and fonts

// Release builds on Windows are GUI apps: no console window.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod assets;
mod clip;
mod crop;
mod engine;
mod family;
mod info;
mod platform;
mod player;
mod prefs;
mod theme;

use std::path::PathBuf;

use gpui::{
    App, AppContext, Application, Bounds, TitlebarOptions, WindowBounds, WindowDecorations, WindowOptions, point, px,
    size,
};

use crate::assets::Assets;
use crate::player::Player;

/// Reel as the shared code ([`family`]) knows it.
pub static APP: family::AppInfo =
    family::AppInfo { name: "Reel", slug: "reel", repo: "vyeos/reel", accent: theme::ACCENT };

fn main() {
    let initial = std::env::args_os().nth(1).map(PathBuf::from);

    let app = Application::new().with_assets(Assets);

    // On macOS, "Open with Reel" and double-clicking a video arrive as an
    // event, not as an argument. Queue them until the window is there.
    let (open_tx, open_rx) = flume::unbounded::<Vec<String>>();
    app.on_open_urls(move |urls| {
        let _ = open_tx.send(urls);
    });

    app.run(move |cx: &mut App| {
        if let Err(err) =
            cx.text_system().add_fonts(assets::FONTS.iter().map(|bytes| std::borrow::Cow::Borrowed(*bytes)).collect())
        {
            eprintln!("reel: could not load the bundled fonts: {err}");
        }
        player::bind_keys(cx);
        platform::init(cx);
        cx.on_action(|_: &player::Quit, cx| cx.quit());
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        let bounds = Bounds::centered(None, size(px(1120.), px(700.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("Reel".into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(13.), px(13.))),
            }),
            window_min_size: Some(size(px(560.), px(360.))),
            app_id: Some(platform::APP_ID.into()),
            // Linux: let the window manager draw the frame where it can; the
            // title bar falls back to its own buttons where it can't.
            window_decorations: Some(WindowDecorations::Server),
            ..Default::default()
        };

        let window = cx
            .open_window(options, |window, cx| {
                let view = cx.new(|cx| Player::new(initial, cx));
                let focus = view.read(cx).focus_handle.clone();
                window.focus(&focus);
                view
            })
            .expect("failed to open window");
        cx.activate(true);

        cx.spawn(async move |cx| {
            while let Ok(urls) = open_rx.recv_async().await {
                let Some(path) = urls.iter().find_map(|url| platform::file_url_to_path(url)) else {
                    continue;
                };
                let _ = window.update(cx, |player, _, cx| player.open(path, cx));
            }
        })
        .detach();
    });
}
