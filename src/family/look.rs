//! The look every app draws with, worked out from the theme file
//! ([`super::file`]): a background, a foreground and an accent become every
//! grey, border and fill; the corners, fonts and text size apply to all of it.
//! The same rules as Hull's, so the apps and the shell look like one family: a
//! panel is calm and nearly one color, and what stands on it is a plain fill.
//! Nothing has an outline but the panel itself and the field that is typed
//! into; space parts things, not lines. The accent means "on", and only that.
//!
//! Drawing code reads it through the functions here on every paint, so a
//! change is [`set`] plus a redraw.

use std::cell::{Cell, RefCell};

use gpui::{App, BoxShadow, Hsla, Pixels, Rgba, SharedString, Window, hsla, point, px, rgb};

use super::file::{Bars, Corners, DARK, Theme};

#[derive(Clone, Copy, Debug)]
struct Look {
    light: bool,
    bg: Rgba,
    fg: Rgba,
    accent: Rgba,
    /// The accent before a light background darkened it.
    bright_accent: Rgba,
    on_accent: Rgba,
    /// How far [`text_muted`] goes toward the background.
    muted: f32,
    /// How far [`text_faint`] goes toward the background.
    faint: f32,
    corners: Corners,
    bars: Bars,
    text_scale: f32,
}

thread_local! {
    // Read on every paint, written when the theme changes: the UI thread's own copy.
    static LOOK: Cell<Look> = Cell::new(Look::new(&Theme::default(), 0x7c8cff));
    static FONTS: RefCell<(SharedString, SharedString)> = RefCell::new((FALLBACK_UI.into(), OWN_MONO.into()));
    /// The app's own accent, whatever the file says.
    static OWN_ACCENT: Cell<u32> = const { Cell::new(0x7c8cff) };
    static STILL: Cell<bool> = const { Cell::new(false) };
}

/// Windows comes with these; elsewhere the apps carry one (`assets/fonts`).
#[cfg(windows)]
const UI_FONTS: &[&str] = &["Segoe UI Variable Text", "Segoe UI Variable", "Segoe UI"];
#[cfg(not(windows))]
const UI_FONTS: &[&str] = &[FALLBACK_UI];
const FALLBACK_UI: &str = if cfg!(windows) { "Segoe UI" } else { "Barlow Semi Condensed" };
/// The apps carry this one on every system, and Hull does too.
const OWN_MONO: &str = "JetBrains Mono";

impl Look {
    /// See [`over_picture`].
    fn over_picture(self) -> Look {
        let mut accent = self.bright_accent;
        while contrast(accent, rgb(DARK.0)) < 4.0 {
            accent = mix(accent, rgb(0xffffff), 0.08);
        }
        let on_accent = if luminance(accent) > 0.5 { rgb(0x09090b) } else { rgb(0xffffff) };
        Look { light: false, bg: rgb(DARK.0), fg: rgb(DARK.1), accent, on_accent, muted: 0.1, faint: 0.28, ..self }
    }

    fn new(theme: &Theme, app_accent: u32) -> Look {
        let (bg, fg) = (rgb(theme.background), rgb(theme.foreground));
        let light = luminance(bg) > 0.5;
        let bright_accent = rgb(theme.accent.unwrap_or(app_accent));
        let mut accent = bright_accent;
        // The accents are made for dark backgrounds: on a light one they are
        // darkened until they can be read.
        if light {
            for _ in 0..20 {
                if contrast(accent, bg) >= 4.0 {
                    break;
                }
                accent = mix(accent, rgb(0), 0.08);
            }
        }
        let on_accent = if luminance(accent) > 0.5 { rgb(0x09090b) } else { rgb(0xffffff) };
        // Nearly half way, but never so far that it is hard to read on
        // anything it is drawn on.
        let elevated = elevated_on(bg, fg, light);
        let grounds = [stage_on(bg, light), mix(bg, fg, HOVER), mix(elevated, fg, HOVER)];
        let mut faint = 0.48;
        while faint > 0. && grounds.iter().any(|&g| contrast(mix(fg, bg, faint), g) < 4.5) {
            faint -= 0.02;
        }
        Look {
            light,
            bg,
            fg,
            accent,
            bright_accent,
            on_accent,
            muted: 0.3,
            faint: faint.max(0.),
            corners: theme.corners,
            bars: theme.bars,
            text_scale: theme.text_size as f32 / 100.,
        }
    }
}

/// Takes a theme into use. `app_accent` is [`super::AppInfo::accent`].
pub fn set(theme: &Theme, app_accent: u32, cx: &App) {
    OWN_ACCENT.set(app_accent);
    LOOK.set(Look::new(theme, app_accent));
    look_at_system();
    let installed = cx.text_system().all_font_names();
    let ui = chosen(&theme.font, &installed).unwrap_or_else(|| own_font(false, &installed));
    let mono = chosen(&theme.mono_font, &installed).unwrap_or_else(|| own_font(true, &installed));
    FONTS.with(|f| *f.borrow_mut() = (ui, mono));
}

/// `name` as the system spells it, when it has that font.
fn chosen(name: &str, installed: &[String]) -> Option<SharedString> {
    installed.iter().find(|f| !name.is_empty() && f.eq_ignore_ascii_case(name)).map(|f| f.clone().into())
}

/// The font used when the theme names none: the same in every app, and Hull's.
pub fn own_font(mono: bool, installed: &[String]) -> SharedString {
    if mono {
        return OWN_MONO.into();
    }
    UI_FONTS.iter().find_map(|name| chosen(name, installed)).unwrap_or_else(|| FALLBACK_UI.into())
}

/// Reads the system's animation switch again; returns whether it changed.
pub fn look_at_system() -> bool {
    let still = animations_off();
    STILL.replace(still) != still
}

fn luminance(c: Rgba) -> f32 {
    0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b
}

/// WCAG contrast, 1 to 21.
fn contrast(a: Rgba, b: Rgba) -> f32 {
    let linear = |v: f32| if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
    let l = |c: Rgba| 0.2126 * linear(c.r) + 0.7152 * linear(c.g) + 0.0722 * linear(c.b);
    let (a, b) = (l(a), l(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

fn mix(a: Rgba, b: Rgba, t: f32) -> Rgba {
    let m = |x: f32, y: f32| x + (y - x) * t;
    Rgba { r: m(a.r, b.r), g: m(a.g, b.g), b: m(a.b, b.b), a: 1. }
}

fn look() -> Look {
    LOOK.get()
}

/// Colors what `draw` makes for a place right on a picture or a video: light on
/// dark whatever the theme, and brighter than on a panel, since anything can be
/// behind it. Only for what is colored at once, not in a view of its own.
#[allow(dead_code)] // Not every app draws there.
pub fn over_picture<T>(draw: impl FnOnce() -> T) -> T {
    let before = look();
    LOOK.set(before.over_picture());
    let drawn = draw();
    LOOK.set(before);
    drawn
}

/// The foreground, thinned: how fills and borders are made, so they suit
/// whatever is under them.
fn veil(alpha: f32) -> Hsla {
    Hsla::from(look().fg).opacity(alpha)
}

/// The foreground mixed toward the background: how quieter text is made.
fn toward(t: f32) -> Hsla {
    let l = look();
    mix(l.fg, l.bg, t).into()
}

// Surfaces

pub fn light() -> bool {
    look().light
}
/// The window itself: behind the title bar, the sidebar and the empty screen.
pub fn window() -> Hsla {
    look().bg.into()
}
/// Behind the content (a picture, pages, a video): a step darker.
pub fn stage() -> Hsla {
    let l = look();
    stage_on(l.bg, l.light).into()
}
/// Islands, menus, dialogs, tooltips: a step above the window. Solid, because
/// nothing inside a window can be blurred, and page text would show through.
pub fn elevated() -> Hsla {
    let l = look();
    elevated_on(l.bg, l.fg, l.light).into()
}
/// Over the window behind a dialog.
pub fn scrim() -> Hsla {
    hsla(0., 0., 0., if look().light { 0.28 } else { 0.5 })
}

fn stage_on(bg: Rgba, light: bool) -> Rgba {
    mix(bg, rgb(0), if light { 0.07 } else { 0.4 })
}
fn elevated_on(bg: Rgba, fg: Rgba, light: bool) -> Rgba {
    if light { mix(bg, rgb(0xffffff), 0.8) } else { mix(bg, fg, 0.045) }
}

// Lines and fills

/// The strongest fill that text lies on (see [`Look::new`]).
const HOVER: f32 = 0.12;

pub fn border() -> Hsla {
    veil(if look().light { 0.12 } else { 0.08 })
}
/// Around things that float, and unchecked controls.
pub fn border_strong() -> Hsla {
    veil(if look().light { 0.18 } else { 0.14 })
}
/// What stands on a panel: a card, a button, a field, a group. It has no
/// outline, so the fill alone has to show it.
pub fn fill() -> Hsla {
    veil(if look().light { 0.06 } else { 0.075 })
}
pub fn hover() -> Hsla {
    veil(if look().light { 0.10 } else { HOVER })
}
/// Selected, pressed or open.
pub fn active() -> Hsla {
    veil(if look().light { 0.13 } else { 0.17 })
}
/// Slider and progress tracks.
#[allow(dead_code)]
pub fn track() -> Hsla {
    veil(0.18)
}

// Text

pub fn text() -> Hsla {
    look().fg.into()
}
/// Labels and idle icons.
pub fn text_muted() -> Hsla {
    toward(look().muted)
}
/// Details and hints: quiet, but at least 4.5 to 1 on everything they are on.
pub fn text_faint() -> Hsla {
    toward(look().faint)
}

// The accent: what is on, selected, or the one thing to do

pub fn accent() -> Hsla {
    look().accent.into()
}
pub fn accent_hover() -> Hsla {
    let l = look();
    mix(l.accent, l.fg, 0.14).into()
}
/// Behind something selected.
pub fn accent_subtle() -> Hsla {
    accent().opacity(0.16)
}
pub fn on_accent() -> Hsla {
    look().on_accent.into()
}
/// An accent as it would look on this background.
pub fn accent_shown(color: Option<u32>) -> Hsla {
    let l = look();
    let theme = Theme { background: to_hex(l.bg), accent: color, ..Theme::default() };
    Look::new(&theme, OWN_ACCENT.get()).accent.into()
}

fn to_hex(c: Rgba) -> u32 {
    let b = |v: f32| (v * 255.).round() as u32;
    (b(c.r) << 16) | (b(c.g) << 8) | b(c.b)
}

/// Errors, and the close button under the pointer.
pub fn danger() -> Hsla {
    rgb(if look().light { 0xc42b1c } else { 0xf87171 }).into()
}
/// On top of it.
pub fn on_danger() -> Hsla {
    rgb(if look().light { 0xffffff } else { 0x09090b }).into()
}

// Shape, type and motion

/// How round things are, for [`r`]. What lies in something else is less round
/// than it by about the space between them.
pub mod round {
    /// Dialogs and Settings.
    pub const PANEL: f32 = 22.;
    /// What floats and is small: islands, menus, messages.
    pub const SMALL: f32 = 16.;
    /// A card on a panel.
    pub const CARD: f32 = 14.;
    /// A button, a field, a row under the pointer.
    pub const ROW: f32 = 10.;
    /// A key, a choice in a row of them, what lies in a card.
    pub const CHIP: f32 = 7.;
}

/// A corner's radius with the theme's roundness. Circles use `rounded_full`.
pub fn r(radius: f32) -> Pixels {
    px(match look().corners {
        Corners::Sharp => radius * 0.22,
        Corners::Soft => radius,
        // No more than a panel's contents leave room for.
        Corners::Round => (radius * 1.45).min(radius.max(28.)),
    })
}
/// Switches, sliders and round buttons: full circles, or nearly square when
/// the theme asks for sharp corners.
pub fn pill() -> Pixels {
    px(if look().corners == Corners::Sharp { 2. } else { 999. })
}
/// A font size with the theme's text size.
pub fn fs(size: f32) -> Pixels {
    px(size * look().text_scale)
}
pub fn ui_font() -> SharedString {
    FONTS.with(|f| f.borrow().0.clone())
}
pub fn mono_font() -> SharedString {
    FONTS.with(|f| f.borrow().1.clone())
}
/// The controls float on islands. In [`cinema`] too, for whatever has no way
/// of its own to be drawn on the picture.
pub fn islands() -> bool {
    look().bars != Bars::Bar
}
/// The controls stand right on the picture.
#[allow(dead_code)] // Only for an app that offers it.
pub fn cinema() -> bool {
    look().bars == Bars::Cinema
}
/// The system's animations are turned off: nothing moves.
pub fn still() -> bool {
    STILL.get()
}

/// Under things that float.
pub fn float_shadow() -> Vec<BoxShadow> {
    let k = if look().light { 0.4 } else { 1. };
    vec![
        BoxShadow {
            color: hsla(0., 0., 0., 0.38 * k),
            offset: point(px(0.), px(12.)),
            blur_radius: px(36.),
            spread_radius: px(-4.),
            inset: false,
        },
        BoxShadow {
            color: hsla(0., 0., 0., 0.22 * k),
            offset: point(px(0.), px(2.)),
            blur_radius: px(6.),
            spread_radius: px(0.),
            inset: false,
        },
    ]
}

// The window's frame

/// Windows draws the frame and the title bar's menu to go with the theme,
/// whichever way its own setting is. Called on every render; it only talks to
/// the system when something changed.
pub fn match_frame(window: &Window) {
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        #[link(name = "dwmapi")]
        unsafe extern "system" {
            fn DwmSetWindowAttribute(hwnd: isize, attribute: u32, value: *const i32, size: u32) -> i32;
        }
        const USE_IMMERSIVE_DARK_MODE: u32 = 20;
        thread_local! {
            static APPLIED: RefCell<std::collections::HashMap<isize, bool>> = RefCell::default();
        }
        let Ok(RawWindowHandle::Win32(handle)) = HasWindowHandle::window_handle(window).map(|h| h.as_raw()) else {
            return;
        };
        let hwnd = handle.hwnd.get();
        let light = light();
        if APPLIED.with(|a| a.borrow_mut().insert(hwnd, light)) != Some(light) {
            let dark = i32::from(!light);
            // SAFETY: the window is alive (it is being drawn) and the value outlives the call.
            unsafe { DwmSetWindowAttribute(hwnd, USE_IMMERSIVE_DARK_MODE, &dark, size_of::<i32>() as u32) };
        }
    }
    #[cfg(not(windows))]
    let _ = window;
}

#[cfg(windows)]
fn animations_off() -> bool {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn SystemParametersInfoW(action: u32, param: u32, value: *mut i32, flags: u32) -> i32;
    }
    const GET_CLIENT_AREA_ANIMATION: u32 = 0x1042;
    let mut on = 1;
    // SAFETY: this action writes one BOOL.
    unsafe { SystemParametersInfoW(GET_CLIENT_AREA_ANIMATION, 0, &mut on, 0) != 0 && on == 0 }
}

#[cfg(not(windows))]
fn animations_off() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::super::file::{DARK, LIGHT};
    use super::*;

    #[test]
    fn accents_read_on_both_backdrops() {
        for (background, foreground) in [DARK, LIGHT] {
            for accent in [0x55b4d4, 0xe8853d, 0xebb83c] {
                let look = Look::new(&Theme { background, foreground, ..Theme::default() }, accent);
                assert!(contrast(look.accent, look.bg) >= 4.0, "{accent:06x} on {background:06x}");
                assert!(contrast(look.accent, look.on_accent) >= 4.0, "text on {accent:06x}, {background:06x}");
            }
        }
    }

    #[test]
    fn hints_can_be_read_on_both_backdrops() {
        for (background, foreground) in [DARK, LIGHT] {
            let l = Look::new(&Theme { background, foreground, ..Theme::default() }, 0x7c8cff);
            let hint = mix(l.fg, l.bg, l.faint);
            let menu = mix(elevated_on(l.bg, l.fg, l.light), l.fg, HOVER);
            for ground in [l.bg, stage_on(l.bg, l.light), menu] {
                assert!(contrast(hint, ground) >= 4.5, "{background:06x}: {}", contrast(hint, ground));
            }
            // Still quieter than a label.
            assert!(l.faint > 0.3, "{background:06x}: {}", l.faint);
        }
    }

    #[test]
    fn dark_keeps_the_accent_exactly() {
        assert_eq!(to_hex(Look::new(&Theme::default(), 0xe8853d).accent), 0xe8853d);
    }

    #[test]
    fn on_a_picture_every_theme_is_light_on_dark() {
        for (background, foreground) in [super::super::file::DARK, super::super::file::LIGHT, (0xffffff, 0x000000)] {
            for accent in [0xe8853d, 0x10104a, 0xffffff] {
                let theme = Theme { background, foreground, accent: Some(accent), ..Theme::default() };
                let l = Look::new(&theme, 0xe8853d).over_picture();
                let on = |c: Rgba| contrast(c, rgb(DARK.0));
                assert!(!l.light && on(l.accent) >= 4.0, "{accent:06x} on {background:06x}: {}", on(l.accent));
                assert!(on(mix(l.fg, l.bg, l.faint)) >= 7.0 && on(mix(l.fg, l.bg, l.muted)) >= 10.0);
            }
        }
        let bright = Look::new(&Theme { background: 0xf4f4f5, foreground: 0x18181b, ..Theme::default() }, 0xe8853d);
        assert_eq!(bright.over_picture().accent, rgb(0xe8853d), "not the one a light theme darkens");
    }

    #[test]
    fn a_picture_changes_the_look_only_for_what_is_on_it() {
        let before = (light(), text(), text_muted());
        LOOK.set(Look::new(&Theme { background: 0xf4f4f5, foreground: 0x18181b, ..Theme::default() }, 0xe8853d));
        assert!(light() && !over_picture(light) && light());
        LOOK.set(Look::new(&Theme::default(), 0x7c8cff));
        assert_eq!((light(), text(), text_muted()), before);
        assert!(islands() && !cinema());
        LOOK.set(Look::new(&Theme { bars: Bars::Cinema, ..Theme::default() }, 0x7c8cff));
        assert!(islands() && cinema());
        LOOK.set(Look::new(&Theme::default(), 0x7c8cff));
    }
}
