//! Colors and metrics. Zed-style cool charcoal surfaces with one warm accent.

use gpui::{Hsla, Rgba, rgb, rgba};

// Each system's own UI and monospace faces.
#[cfg(windows)]
pub const UI_FONT: &str = "Segoe UI";
#[cfg(windows)]
pub const MONO_FONT: &str = "Cascadia Mono";
#[cfg(target_os = "macos")]
pub const UI_FONT: &str = ".SystemUIFont";
#[cfg(target_os = "macos")]
pub const MONO_FONT: &str = "Menlo";
#[cfg(target_os = "linux")]
pub const UI_FONT: &str = "Noto Sans";
#[cfg(target_os = "linux")]
pub const MONO_FONT: &str = "DejaVu Sans Mono";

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
