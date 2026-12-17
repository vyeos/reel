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
//! - [`icons`]: the icons, one set for every app
//! - [`input`]: a text box
//! - [`panel`]: the Settings window, and the title bar's update button
//! - [`fonts`]: the list of fonts it opens
//! - [`update`]: finding, downloading and installing a newer release

pub mod file;
mod fonts;
pub mod icons;
#[allow(dead_code)] // Not every app has text boxes of its own.
pub mod input;
#[allow(dead_code)] // Not every app draws with all of it.
pub mod kit;
pub mod look;
pub mod panel;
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
}

/// The keys of what is in here. Call it once, as the app starts.
pub fn bind_keys(cx: &mut gpui::App) {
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
