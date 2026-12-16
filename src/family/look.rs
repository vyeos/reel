//! The look every app draws with, worked out from the theme file
//! ([`super::file`]): a background, a foreground and an accent become every
//! grey, border and fill; the corners, fonts and text size apply to all of it.
//! The same rules as Hull's, so the apps and the shell look like one family.
//!
//! Drawing code reads it through the functions here on every paint, so a
//! change is [`set`] plus a redraw.

use std::cell::{Cell, RefCell};

use gpui::{App, BoxShadow, Hsla, Pixels, Rgba, SharedString, Window, hsla, point, px, rgb};

use super::file::{Bars, Corners, Material, Theme};

#[derive(Clone, Copy, Debug)]
struct Look {
    light: bool,
    bg: Rgba,
    fg: Rgba,
    accent: Rgba,
    on_accent: Rgba,
    corners: Corners,
    material: Material,
    bars: Bars,
    text_scale: f32,
}

thread_local! {
    // Read on every paint, written when the theme changes: the UI thread's own copy.
    static LOOK: Cell<Look> = Cell::new(Look::new(&Theme::default(), 0x7c8cff));
    static FONTS: RefCell<(SharedString, SharedString)> = RefCell::new((FALLBACK_UI.into(), FALLBACK_MONO.into()));
    /// Windows takes the material asked for (Windows 11 does).
    static SEE_THROUGH: Cell<bool> = const { Cell::new(false) };
    /// The app's own accent, whatever the file says.
    static OWN_ACCENT: Cell<u32> = const { Cell::new(0x7c8cff) };
    static TRANSPARENCY: Cell<bool> = const { Cell::new(false) };
    static STILL: Cell<bool> = const { Cell::new(false) };
}

/// Windows comes with these; elsewhere the apps carry their own.
#[cfg(windows)]
const UI_FONTS: &[&str] = &["Segoe UI Variable Text", "Segoe UI Variable", "Segoe UI"];
#[cfg(windows)]
const MONO_FONTS: &[&str] = &["Cascadia Mono", "Consolas"];
#[cfg(not(windows))]
const UI_FONTS: &[&str] = &[FALLBACK_UI];
#[cfg(not(windows))]
const MONO_FONTS: &[&str] = &[FALLBACK_MONO];
const FALLBACK_UI: &str = if cfg!(windows) { "Segoe UI" } else { "Barlow Semi Condensed" };
const FALLBACK_MONO: &str = if cfg!(windows) { "Consolas" } else { "Azeret Mono" };

impl Look {
    fn new(theme: &Theme, app_accent: u32) -> Look {
        let (bg, fg) = (rgb(theme.background), rgb(theme.foreground));
        let light = luminance(bg) > 0.5;
        let mut accent = rgb(theme.accent.unwrap_or(app_accent));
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
        Look {
            light,
            bg,
            fg,
            accent,
            on_accent,
            corners: theme.corners,
            material: theme.material,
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
    let pick = |wanted: &str, ours: &[&str], last: &str| -> SharedString {
        std::iter::once(wanted)
            .chain(ours.iter().copied())
            .filter(|name| !name.is_empty())
            .find_map(|name| installed.iter().find(|f| f.eq_ignore_ascii_case(name)))
            .map_or_else(|| last.to_string().into(), |name| name.clone().into())
    };
    let ui = pick(&theme.font, UI_FONTS, FALLBACK_UI);
    let mono = pick(&theme.mono_font, MONO_FONTS, FALLBACK_MONO);
    FONTS.with(|f| *f.borrow_mut() = (ui, mono));
}

/// Reads the system's own switches again; returns whether one changed.
pub fn look_at_system() -> bool {
    let (still, transparency) = (animations_off(), transparency_on());
    (STILL.replace(still), TRANSPARENCY.replace(transparency)) != (still, transparency)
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
fn see_through() -> bool {
    look().material != Material::Solid && SEE_THROUGH.get() && transparency()
}
/// The system lets windows be see-through: Windows' "Transparency effects".
/// Without it Windows paints a flat grey of its own, so the window is solid.
pub fn transparency() -> bool {
    TRANSPARENCY.get()
}
/// The window itself: behind the title bar, the sidebar and the empty screen.
/// The theme's background, thinned over the window's material.
pub fn window() -> Hsla {
    let l = look();
    let alpha = match l.material {
        _ if !see_through() => 1.,
        Material::Mica => 0.72,
        Material::MicaAlt => 0.5,
        _ => 0.66,
    };
    Hsla::from(l.bg).opacity(alpha)
}
/// Behind the content (a picture, pages, a video): solid, a step darker, so
/// nothing shines through next to it.
pub fn stage() -> Hsla {
    let l = look();
    mix(l.bg, rgb(0), if l.light { 0.07 } else { 0.4 }).into()
}
/// Islands, menus, dialogs, tooltips: a step above the window. Solid, because
/// nothing inside a window can be blurred, and page text would show through.
pub fn elevated() -> Hsla {
    let l = look();
    mix(l.bg, if l.light { rgb(0xffffff) } else { l.fg }, if l.light { 0.8 } else { 0.045 }).into()
}
/// Over the window behind a dialog.
pub fn scrim() -> Hsla {
    hsla(0., 0., 0., if look().light { 0.28 } else { 0.5 })
}

// Lines and fills

pub fn border() -> Hsla {
    veil(if look().light { 0.12 } else { 0.08 })
}
/// Around things that float, and unchecked controls.
pub fn border_strong() -> Hsla {
    veil(if look().light { 0.18 } else { 0.14 })
}
/// Buttons, fields and groups at rest.
pub fn fill() -> Hsla {
    veil(0.06)
}
pub fn hover() -> Hsla {
    veil(0.09)
}
/// Selected, pressed or open.
pub fn active() -> Hsla {
    veil(0.14)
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
    toward(0.3)
}
/// Details and hints.
pub fn text_faint() -> Hsla {
    toward(0.48)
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
pub fn close_hover() -> Hsla {
    rgb(0xc42b1c).into()
}

// Shape, type and motion

/// A corner's radius with the theme's roundness. Circles use `rounded_full`.
pub fn r(radius: f32) -> Pixels {
    px(radius
        * match look().corners {
            Corners::Sharp => 0.22,
            Corners::Soft => 1.,
            Corners::Round => 1.45,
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
pub fn islands() -> bool {
    look().bars == Bars::Islands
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
            color: hsla(0., 0., 0., 0.42 * k),
            offset: point(px(0.), px(10.)),
            blur_radius: px(30.),
            spread_radius: px(-4.),
        },
        BoxShadow {
            color: hsla(0., 0., 0., 0.22 * k),
            offset: point(px(0.), px(2.)),
            blur_radius: px(6.),
            spread_radius: px(0.),
        },
    ]
}

// The window's material

/// Gives the window the theme's material. Called on every render; it only
/// talks to the system when something changed.
pub fn apply_material(window: &Window) {
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        thread_local! {
            static APPLIED: RefCell<std::collections::HashMap<isize, (Material, bool)>> = RefCell::default();
        }
        let Ok(RawWindowHandle::Win32(handle)) = HasWindowHandle::window_handle(window).map(|h| h.as_raw()) else {
            return;
        };
        let hwnd = handle.hwnd.get();
        let l = look();
        let wanted = (l.material, l.light);
        if APPLIED.with(|a| a.borrow_mut().insert(hwnd, wanted)) != Some(wanted) {
            SEE_THROUGH.set(windows_backdrop(hwnd, l.material, l.light));
        }
    }
    #[cfg(not(windows))]
    let _ = window;
}

/// Windows 11 22H2 draws the material itself, behind whatever the window
/// leaves see-through. Returns whether it took it.
#[cfg(windows)]
fn windows_backdrop(hwnd: isize, material: Material, light: bool) -> bool {
    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmSetWindowAttribute(hwnd: isize, attribute: u32, value: *const i32, size: u32) -> i32;
    }
    const USE_IMMERSIVE_DARK_MODE: u32 = 20;
    const SYSTEMBACKDROP_TYPE: u32 = 38;
    let set = |attribute: u32, value: i32| {
        // SAFETY: the window is alive (it is being drawn) and the value outlives the call.
        unsafe { DwmSetWindowAttribute(hwnd, attribute, &value, size_of::<i32>() as u32) >= 0 }
    };
    set(USE_IMMERSIVE_DARK_MODE, i32::from(!light));
    let kind = match material {
        Material::Mica => 2,
        Material::Acrylic => 3,
        Material::MicaAlt => 4,
        Material::Solid => 1,
    };
    set(SYSTEMBACKDROP_TYPE, kind)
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

#[cfg(windows)]
fn transparency_on() -> bool {
    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegGetValueA(
            key: isize,
            path: *const std::ffi::c_char,
            name: *const std::ffi::c_char,
            flags: u32,
            kind: *mut u32,
            data: *mut u32,
            size: *mut u32,
        ) -> i32;
    }
    const CURRENT_USER: isize = 0x8000_0001_u32 as i32 as isize;
    const DWORD_ONLY: u32 = 0x10;
    let path = c"Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize";
    let (mut on, mut size) = (1u32, 4u32);
    // SAFETY: both strings end in a zero, and `on` has room for the four bytes asked for.
    let read = unsafe {
        let name = c"EnableTransparency";
        RegGetValueA(CURRENT_USER, path.as_ptr(), name.as_ptr(), DWORD_ONLY, std::ptr::null_mut(), &mut on, &mut size)
    };
    read != 0 || on != 0
}

#[cfg(not(windows))]
fn animations_off() -> bool {
    false
}

#[cfg(not(windows))]
fn transparency_on() -> bool {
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
    fn dark_keeps_the_accent_exactly() {
        assert_eq!(to_hex(Look::new(&Theme::default(), 0xe8853d).accent), 0xe8853d);
    }
}
