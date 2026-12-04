//! Colors and metrics. Zed-style cool charcoal surfaces with one warm accent.

use gpui::{Hsla, Rgba, rgb, rgba};

// Bundled faces (see assets::FONTS): a semi-condensed grotesk for words, a mono for timecodes.
// DirectWrite files the semi-condensed cut under the family "Barlow" with a narrower
// stretch, and GPUI looks fonts up at normal stretch, so Windows asks for "Barlow".
#[cfg(windows)]
pub const UI_FONT: &str = "Barlow";
#[cfg(not(windows))]
pub const UI_FONT: &str = "Barlow Semi Condensed";
pub const MONO_FONT: &str = "Azeret Mono";

/// Base text size. Barlow is narrow, so it runs a size up from a typical UI face.
pub const UI_SIZE: f32 = 14.;

pub fn hsla(c: Rgba) -> Hsla {
    c.into()
}

/// Off-black stage behind the picture.
pub fn stage() -> Hsla {
    hsla(rgb(0x111317))
}
/// Title bar and control bar.
pub fn chrome() -> Hsla {
    hsla(rgb(0x1d2026))
}
/// Popovers and overlays.
pub fn elevated() -> Hsla {
    hsla(rgb(0x262a32))
}
pub fn border() -> Hsla {
    hsla(rgb(0x30353e))
}
pub fn border_strong() -> Hsla {
    hsla(rgb(0x3d434e))
}
pub fn hover() -> Hsla {
    hsla(rgb(0x2a2e36))
}
pub fn active() -> Hsla {
    hsla(rgb(0x343a44))
}
pub fn text() -> Hsla {
    hsla(rgb(0xdce0e5))
}
pub fn text_muted() -> Hsla {
    hsla(rgb(0xa2a8b5))
}
pub fn text_faint() -> Hsla {
    hsla(rgb(0x6b7280))
}
/// The accent: a warm, slightly desaturated orange.
pub fn accent() -> Hsla {
    hsla(rgb(0xe8853d))
}
pub fn accent_hover() -> Hsla {
    hsla(rgb(0xf09a5a))
}
pub fn accent_subtle() -> Hsla {
    hsla(rgba(0xe8853d24))
}
/// Text on top of the accent.
pub fn on_accent() -> Hsla {
    hsla(rgb(0x1a1410))
}
pub fn track() -> Hsla {
    hsla(rgb(0x3a3f4a))
}
pub fn danger() -> Hsla {
    hsla(rgb(0xc42b1c))
}
pub fn scrim() -> Hsla {
    hsla(rgba(0x111317e6))
}
