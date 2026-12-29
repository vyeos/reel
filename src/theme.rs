//! The shared look ([`crate::family::look`]), and what is Reel's own: its
//! accent, the colors drawn over a picture, and the sizes of its controls.

use gpui::{BoxShadow, Hsla, Pixels, black, point, px, rgba, white};

pub use crate::family::look::*;

/// Reel's accent: a warm, slightly desaturated orange.
pub const ACCENT: u32 = 0xe8853d;

/// The island over the controls while clipping is never wider than this.
pub const CLIP_W: f32 = 880.;
/// The controls' rows: the seek bar and the buttons.
pub const SEEK_H: f32 = 24.;
/// The seek bar's line at rest, and under the pointer or with clip marks on it.
pub const LINE: f32 = 4.;
pub const LINE_USED: f32 = 8.;
pub const BUTTONS_H: f32 = 34.;
/// The buttons right on the picture: as tall as Play is there.
pub const CINEMA_H: f32 = 42.;

// Over the picture, which is the same on every theme.

/// Dims the picture outside a crop being drawn.
pub fn crop_shade() -> Hsla {
    rgba(0x0b0c0fb8).into()
}
/// The crop's frame and handles: the accent, kept light where a light theme darkens it.
pub fn crop_frame() -> Hsla {
    let accent = accent();
    Hsla { l: accent.l.max(0.58), ..accent }
}
/// The rule-of-thirds lines.
pub fn crop_guide() -> Hsla {
    white().opacity(0.28)
}
/// Around the handles, so they stand out on any picture.
pub fn crop_handle_edge() -> Hsla {
    rgba(0x0b0c0fcc).into()
}

/// Behind each line of subtitles, so white text reads on any picture.
pub fn subtitle_backing() -> Hsla {
    black().opacity(0.6)
}

/// The seek bar's track right on the picture, and the shadow around it that
/// makes it stand out on a bright one.
pub fn picture_track() -> Hsla {
    white().opacity(0.36)
}
pub fn picture_shadow() -> Vec<BoxShadow> {
    let shadow = BoxShadow {
        color: black().opacity(0.45),
        offset: point(px(0.), px(0.)),
        blur_radius: px(5.),
        spread_radius: px(0.),
        inset: false,
    };
    vec![shadow]
}
/// The disc behind Play and Pause in the middle of the picture, and what is on it.
pub fn badge() -> Hsla {
    black().opacity(0.5)
}
pub fn on_badge() -> Hsla {
    white()
}
/// The darkest the picture gets under the controls and the title in Cinema.
pub fn cinema_shade() -> Hsla {
    rgba(0x09090ce6).into()
}

/// Around a slider's white knob, so it stands out on a light island too.
pub fn knob_edge() -> Hsla {
    black().opacity(0.3)
}

/// The width of `chars` characters of the mono font at `size`, so a number
/// that changes doesn't move what is next to it.
pub fn mono_width(chars: usize, size: f32) -> Pixels {
    fs(size * 0.6) * chars as f32 + px(1.)
}
