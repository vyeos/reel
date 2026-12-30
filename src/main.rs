//! Reel: a minimal, fast video player.
//!
//! - [`engine`]: playback, one native backend per OS (Media Foundation,
//!   AVFoundation, GStreamer) behind one API
//! - [`player`]: the player itself: what is open, and what keys and the pointer do
//! - [`ui`]: everything that draws, one file per region of the window
//! - [`keys`]: the actions and their keys
//! - [`media`]: reading and writing MP4 and MKV files without the system's help: tracks,
//!   subtitles, and cutting without encoding
//! - [`clip`]: saving a range of the file as a new clip, or trimming it;
//!   [`replace`]: putting the trimmed file in the original's place
//! - [`crop`]: crop geometry; [`frame`]: saving a frame as a picture; [`times`]: times as text
//! - [`shown`]: the frame on screen, in memory or on the graphics card;
//!   [`gpu_image`]: small pictures that are only on the graphics card
//! - [`clipboard`]: copying a frame; [`awake`]: keeping the screen on while a video plays
//! - [`theme`]: the shared look, and Reel's own colors and sizes
//! - [`prefs`]: Reel's own settings, a page of the Settings window
//! - [`memory`]: the volume, and where long videos were left; [`folder`]: the files next to the open one
//! - [`family`]: what Reel shares with Still and Leaf: the look, the widgets, Settings, updates
//! - [`platform`]: app id, macOS menu bar and Dock icon, "Open with" paths
//! - [`assets`]: embedded icons and fonts

// Release builds on Windows are GUI apps: no console window.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod assets;
mod awake;
mod clip;
mod clipboard;
mod crop;
mod engine;
#[allow(dead_code)] // Shared with the other apps: Reel uses most of it.
mod family;
mod folder;
mod frame;
mod gpu_image;
mod keys;
mod media;
mod memory;
mod platform;
mod player;
mod prefs;
mod replace;
mod shown;
mod theme;
mod times;
mod ui;

use std::path::PathBuf;

use gpui::{
    App, AppContext, AsyncApp, Bounds, Global, QuitMode, Task, TitlebarOptions, WindowBounds, WindowDecorations,
    WindowHandle, WindowOptions, point, px, size,
};

use crate::assets::Assets;
use crate::family::instance::{self, Launch};
use crate::family::quit;
use crate::player::Player;

/// Reel as the shared code ([`family`]) knows it.
pub static APP: family::AppInfo =
    family::AppInfo { name: "Reel", slug: "reel", repo: "vyeos/reel", accent: theme::ACCENT, library: None };

fn main() {
    // The slowest part of coming up, so it goes first (see patches/README.md).
    #[cfg(windows)]
    gpui_renderer_d3d11::start_graphics();
    // Files opened while Reel runs go to the one running.
    let launch = Launch::from_args();
    let (open_tx, open_rx) = flume::unbounded();
    if !instance::claim(&APP, family::app_dir(&APP), &launch, open_tx.clone()) {
        return;
    }

    // Reel says itself when to quit: see `quit_without_windows`.
    let app = gpui_platform::application().with_assets(Assets).with_quit_mode(QuitMode::Explicit);

    // On macOS, "Open with Reel" and double-clicking a video arrive as an
    // event, not as an argument.
    app.on_open_urls(move |urls| {
        let paths: Vec<_> = urls.iter().filter_map(|url| platform::file_url_to_path(url)).collect();
        if !paths.is_empty() {
            let _ = open_tx.send(paths);
        }
    });

    app.run(move |cx: &mut App| {
        if let Err(err) =
            cx.text_system().add_fonts(assets::FONTS.iter().map(|bytes| std::borrow::Cow::Borrowed(*bytes)).collect())
        {
            eprintln!("reel: could not load the bundled fonts: {err}");
        }
        family::bind_keys(cx);
        keys::bind_keys(cx);
        platform::init(cx);
        cx.on_action(|_: &keys::Quit, cx| quit::quit(cx));
        cx.on_app_quit(|_| async { clipboard::close() }).detach();
        cx.set_global(WindowToCome(false));
        cx.on_window_closed(|cx, _| quit_without_windows(cx)).detach();

        cx.spawn(async move |cx| {
            open(launch.paths, cx).await;
            while let Ok(paths) = open_rx.recv_async().await {
                open(paths, cx).await;
            }
        })
        .detach();
    });
}

/// Plays `paths` in the window in front, as players do: two at once would talk
/// over each other. Without any, or without a window, opens a new one.
async fn open(paths: Vec<PathBuf>, cx: &mut AsyncApp) {
    let window = cx.update(|cx| {
        let windows: Vec<WindowHandle<Player>> = cx.windows().iter().filter_map(|w| w.downcast()).collect();
        let front = cx.active_window().and_then(|w| w.downcast()).or(windows.last().copied());
        // One with nothing in it does for a new one.
        let empty = windows.iter().find(|w| w.read(cx).is_ok_and(|p| p.source.is_none())).copied();
        let there = if paths.is_empty() { empty } else { front };
        there.map_or_else(|| new_window(windows.len(), cx), |window| Task::ready(Ok(window)))
    });
    let window = window.await;
    cx.update(|cx| {
        cx.set_global(WindowToCome(false));
        match window {
            Ok(window) => {
                let _ = window.update(cx, |player, window, cx| {
                    window.activate_window();
                    player.open_all(&paths, cx);
                });
                cx.activate(true);
            }
            Err(err) => eprintln!("reel: could not open a window: {err}"),
        }
        quit_without_windows(cx);
    });
}

/// Whether a window was asked for and isn't there yet: GPUI opens it a moment
/// later. Another one may be closed meanwhile.
struct WindowToCome(bool);

impl Global for WindowToCome {}

/// Closing the last window quits, on macOS too.
fn quit_without_windows(cx: &mut App) {
    if cx.windows().is_empty() && !cx.global::<WindowToCome>().0 {
        cx.quit();
    }
}

fn new_window(others: usize, cx: &mut App) -> Task<anyhow::Result<WindowHandle<Player>>> {
    let mut bounds = Bounds::centered(None, size(px(1120.), px(700.)), cx);
    // Not exactly over the others.
    let step = px(28.) * (others % 6) as f32;
    bounds.origin += point(step, step);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some("Reel".into()),
            appears_transparent: true,
            traffic_light_position: Some(point(px(13.), px(15.))),
        }),
        window_min_size: Some(size(px(560.), px(360.))),
        app_id: Some(platform::APP_ID.into()),
        // Linux: let the window manager draw the frame where it can; the
        // title bar falls back to its own buttons where it can't.
        window_decorations: Some(WindowDecorations::Server),
        ..Default::default()
    };
    cx.set_global(WindowToCome(true));
    cx.open_window(options, |window, cx| {
        let view = cx.new(|cx| Player::new(window, cx));
        let focus = view.read(cx).focus_handle.clone();
        window.focus(&focus, cx);
        // The close button and Alt F4 ask about a clip that is still being
        // saved, and so do quitting and an update.
        let player = view.downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            player.update(cx, |player, cx| player.should_close(window, cx)).unwrap_or(true)
        });
        let player = view.downgrade();
        quit::guard(window, cx, move |leave, _, cx| {
            let _ = player.update(cx, |player, cx| player.leave_then(cx, move |cx| leave.go(cx)));
        });
        view
    })
}
