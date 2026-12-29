//! What Still, Reel and Leaf share: one theme file, one look, one set of
//! widgets, and one way of updating.
//!
//! This folder is the same in all three apps. Each repository has to build on
//! its own, so it is a copy, not a crate: change it in one app, then copy the
//! folder to the other two. Nothing in it names the app; that comes in through
//! [`AppInfo`].
//!
//! - [`file`]: `theme.toml`, the one theme file every app reads
//! - [`look`]: the colors, corners and fonts worked out from it
//! - [`kit`]: the building blocks every app draws with (docs/DESIGN.md)
//! - [`focus`]: which part of the window has the keys; Tab, dialogs
//! - [`menu`]: the right-click menu
//! - [`icons`]: the icons, one set for every app
//! - [`input`]: a text box
//! - [`panel`]: the Settings window, and the title bar's update button
//! - [`fonts`]: the list of fonts it opens
//! - [`update`]: finding, downloading and installing a newer release
//! - [`quit`]: asking every window before the app leaves
//! - [`instance`]: one running app, which later launches hand their files to

/// A shortcut with the system's main modifier, Cmd on a Mac and Ctrl elsewhere:
/// `secondary!("a")`.
macro_rules! secondary {
    ($key:literal) => {
        if cfg!(target_os = "macos") { concat!("cmd-", $key) } else { concat!("ctrl-", $key) }
    };
}
pub(crate) use secondary;

pub mod file;
#[allow(dead_code)] // Not every app draws clickable boxes of its own.
pub mod focus;
mod fonts;
pub mod icons;
#[allow(dead_code)] // Not every app has text boxes of its own.
pub mod input;
pub mod instance;
#[allow(dead_code)] // Not every app draws with all of it.
pub mod kit;
pub mod look;
#[allow(dead_code)] // Not every menu needs all of it.
pub mod menu;
pub mod panel;
pub mod quit;
pub mod update;

use std::io;
use std::path::{Path, PathBuf};

/// The app that is running, as the shared code needs to know it.
pub struct AppInfo {
    /// Display name: "Still".
    pub name: &'static str,
    /// Binary, package and release-asset name: "still".
    pub slug: &'static str,
    /// GitHub repository the releases come from: "vyeos/still".
    pub repo: &'static str,
    /// The app's own accent (docs/DESIGN.md), used unless the theme file sets one.
    pub accent: u32,
    /// A library that comes with the app in every release and is updated with
    /// it, without the system's prefix and ending: "pdfium".
    pub library: Option<&'static str>,
}

/// The keys of what is in here. Call it once, as the app starts.
pub fn bind_keys(cx: &mut gpui::App) {
    focus::bind_keys(cx);
    input::bind_input_keys(cx);
    fonts::bind_keys(cx);
}

/// The folder the apps share:
///
/// - Windows: `%APPDATA%\vyeos`
/// - macOS: `~/Library/Application Support/vyeos`
/// - Linux and others: `$XDG_CONFIG_HOME/vyeos`, or `~/.config/vyeos`
pub fn dir() -> Option<PathBuf> {
    let home = || std::env::var_os("HOME").map(PathBuf::from);
    if cfg!(target_os = "windows") {
        std::env::var_os("APPDATA").map(|d| PathBuf::from(d).join("vyeos"))
    } else if cfg!(target_os = "macos") {
        home().map(|h| h.join("Library/Application Support/vyeos"))
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|d| d.is_absolute())
            .or_else(|| home().map(|h| h.join(".config")))
            .map(|d| d.join("vyeos"))
    }
}

/// Gives large buffers (a picture, a page) back to the system as soon as they
/// are let go of. glibc stops doing that by itself: after the first few it
/// keeps blocks of up to 32 MB for later. Call it first thing in `main`. Not
/// for an app that takes and lets go of such buffers all the time, as Reel does
/// with its frames: each one would have to be mapped anew.
pub fn free_large_buffers_at_once() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        unsafe extern "C" {
            fn mallopt(param: i32, value: i32) -> i32;
        }
        const M_MMAP_THRESHOLD: i32 = -3;
        // SAFETY: only sets a number, before there is any other thread.
        unsafe { mallopt(M_MMAP_THRESHOLD, 1 << 20) };
    }
}

/// `app`'s own folder in it.
pub fn app_dir(app: &AppInfo) -> Option<PathBuf> {
    Some(dir()?.join(app.slug))
}

/// `key = value` lines, skipping blanks and `#` comments.
pub(crate) fn pairs(text: &str) -> impl Iterator<Item = (&str, &str)> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| (key.trim(), value.trim()))
}

/// Writes through a temporary file and a rename, so another app reading the
/// shared folder never sees half a file.
pub(crate) fn write_file(path: &Path, contents: &str) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = path.with_file_name(format!(".{name}.tmp"));
    std::fs::write(&tmp, contents)?;
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::AppInfo;

    /// Not any of the apps, so tests never touch what those have on this machine.
    pub static APP: AppInfo =
        AppInfo { name: "Testing", slug: "testing", repo: "vyeos/testing", accent: 0x7c8cff, library: Some("extra") };

    /// An empty folder of a test's own, gone when the test is over.
    pub struct Folder(PathBuf);

    impl Folder {
        pub fn new(name: &str) -> Folder {
            let path = std::env::temp_dir().join(format!("vyeos-test-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Folder(path)
        }

        pub fn path(&self) -> PathBuf {
            self.0.clone()
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}
