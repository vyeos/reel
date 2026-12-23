//! Icons and fonts compiled into the binary, so the player is a single self-contained exe.

use std::borrow::Cow;

use anyhow::Result;
use gpui::{AssetSource, SharedString};

use crate::family::icons::ICONS;

/// The whole app icon, for the empty screen: rendered from `assets/brand` by `build.rs`.
pub const LOGO: &str = "brand/logo.png";

const BRAND: &[(&str, &[u8])] = &[(LOGO, include_bytes!(concat!(env!("OUT_DIR"), "/icon-512.png")))];

/// Icons only Reel has.
const OWN_ICONS: &[(&str, &[u8])] = &[
    ("icons/file-next.svg", include_bytes!("../assets/icons/file-next.svg")),
    ("icons/file-prev.svg", include_bytes!("../assets/icons/file-prev.svg")),
    ("icons/subtitles.svg", include_bytes!("../assets/icons/subtitles.svg")),
];

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(ICONS.iter().chain(OWN_ICONS).chain(BRAND).find(|(p, _)| *p == path).map(|(_, bytes)| Cow::Borrowed(*bytes)))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(ICONS
            .iter()
            .chain(OWN_ICONS)
            .chain(BRAND)
            .filter(|(p, _)| p.starts_with(path))
            .map(|(p, _)| SharedString::from(*p))
            .collect())
    }
}

/// Fonts compiled into the binary (SIL Open Font License, see assets/fonts).
/// Windows brings the one for text itself (see `family::look`).
pub const FONTS: &[&[u8]] = &[
    #[cfg(not(windows))]
    include_bytes!("../assets/fonts/BarlowSemiCondensed-Regular.ttf"),
    #[cfg(not(windows))]
    include_bytes!("../assets/fonts/BarlowSemiCondensed-Medium.ttf"),
    #[cfg(not(windows))]
    include_bytes!("../assets/fonts/BarlowSemiCondensed-SemiBold.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-Medium.ttf"),
];
