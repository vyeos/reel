//! Icons and fonts compiled into the binary, so the player is a single self-contained exe.

use std::borrow::Cow;

use anyhow::Result;
use gpui::{AssetSource, SharedString};

macro_rules! icons {
    ($($name:literal),* $(,)?) => {
        const ICONS: &[(&str, &[u8])] = &[
            $((concat!("icons/", $name, ".svg"), include_bytes!(concat!("../assets/icons/", $name, ".svg")))),*
        ];
    };
}

icons!(
    "alert", "back", "camera", "check", "close", "crop", "down", "folder", "forward", "fullscreen", "fullscreen-exit",
    "keyboard", "pause", "play", "replay", "rotate", "scissors", "settings", "speed", "swap", "volume", "volume-low", "volume-off",
    "win-close", "win-max", "win-min", "win-restore",
);

macro_rules! marks {
    ($($size:literal),* $(,)?) => {
        /// The app icon for the title bar: each size in pixels, and its path.
        pub const MARKS: &[(u32, &str)] = &[$(($size, concat!("brand/mark-", $size, ".png"))),*];
        /// The app icon in colour, rendered from `assets/brand` by `build.rs`.
        const BRAND: &[(&str, &[u8])] = &[
            (LOGO, include_bytes!(concat!(env!("OUT_DIR"), "/icon-512.png"))),
            $((concat!("brand/mark-", $size, ".png"), include_bytes!(concat!(env!("OUT_DIR"), "/mark-", $size, ".png")))),*
        ];
    };
}

/// The whole app icon, for the empty screen.
pub const LOGO: &str = "brand/logo.png";

marks!(16, 20, 24, 28, 32, 40, 48);

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(ICONS.iter().chain(BRAND).find(|(p, _)| *p == path).map(|(_, bytes)| Cow::Borrowed(*bytes)))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(ICONS
            .iter()
            .chain(BRAND)
            .filter(|(p, _)| p.starts_with(path))
            .map(|(p, _)| SharedString::from(*p))
            .collect())
    }
}

/// Fonts compiled into the binary (SIL Open Font License, see assets/fonts).
pub const FONTS: &[&[u8]] = &[
    include_bytes!("../assets/fonts/BarlowSemiCondensed-Regular.ttf"),
    include_bytes!("../assets/fonts/BarlowSemiCondensed-Medium.ttf"),
    include_bytes!("../assets/fonts/BarlowSemiCondensed-SemiBold.ttf"),
    include_bytes!("../assets/fonts/AzeretMono-Regular.ttf"),
    include_bytes!("../assets/fonts/AzeretMono-Medium.ttf"),
];
