//! The colors a theme sets, the built-in themes, and the `.theme` file format.
//!
//! A theme sets the house's neutrals (docs/DESIGN.md) and, optionally, the
//! accent. One that leaves the accent out lets each app keep its own. The
//! rest (the subtle accent fill, the scrim, the hover step) are worked out
//! from those in [`Look::new`].
//!
//! A `.theme` file is plain text, so it can be shared, read and edited by hand:
//!
//! ```text
//! name = Midnight Rose
//! base = dark
//! accent = #e0708f
//! stage = #0a0d14
//! chrome = #131826
//! ...
//! ```
//!
//! Colors it leaves out come from Charcoal (or Paper, for `base = light`).

use std::cell::Cell;

use gpui::{Hsla, rgb, rgba};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Palette {
    /// Dark text on light surfaces: the accent is darkened to stay readable.
    pub light: bool,
    pub stage: u32,
    pub chrome: u32,
    pub elevated: u32,
    pub border: u32,
    pub border_strong: u32,
    pub hover: u32,
    pub active: u32,
    pub text: u32,
    pub text_muted: u32,
    pub text_faint: u32,
    pub track: u32,
    pub danger: u32,
    /// `None`: each app keeps its own accent.
    pub accent: Option<u32>,
}

/// The house look: cool charcoal neutrals.
pub const CHARCOAL: Palette = Palette {
    light: false,
    stage: 0x111317,
    chrome: 0x1d2026,
    elevated: 0x262a32,
    border: 0x30353e,
    border_strong: 0x3d434e,
    hover: 0x2a2e36,
    active: 0x343a44,
    text: 0xdce0e5,
    text_muted: 0xa2a8b5,
    text_faint: 0x6b7280,
    track: 0x3a3f4a,
    danger: 0xc42b1c,
    accent: None,
};

/// Deeper and bluer than Charcoal, for dark rooms.
pub const MIDNIGHT: Palette = Palette {
    light: false,
    stage: 0x0a0d14,
    chrome: 0x131826,
    elevated: 0x1b2131,
    border: 0x242b3d,
    border_strong: 0x2f3850,
    hover: 0x1d2435,
    active: 0x273047,
    text: 0xd8def0,
    text_muted: 0x9aa4c0,
    text_faint: 0x5f6a88,
    track: 0x2c3448,
    danger: 0xc42b1c,
    accent: None,
};

/// Plain neutral greys, no tint, so colors in the content read true.
pub const GRAPHITE: Palette = Palette {
    light: false,
    stage: 0x141414,
    chrome: 0x1f1f1f,
    elevated: 0x292929,
    border: 0x333333,
    border_strong: 0x404040,
    hover: 0x2b2b2b,
    active: 0x363636,
    text: 0xe0e0e0,
    text_muted: 0xa8a8a8,
    text_faint: 0x707070,
    track: 0x3d3d3d,
    danger: 0xc42b1c,
    accent: None,
};

/// Light: warm off-white surfaces, dark text.
pub const PAPER: Palette = Palette {
    light: true,
    stage: 0xe8e6e1,
    chrome: 0xf6f5f2,
    elevated: 0xffffff,
    border: 0xdcd9d2,
    border_strong: 0xc9c5bc,
    hover: 0xebe9e4,
    active: 0xe0ddd6,
    text: 0x23252a,
    text_muted: 0x555a63,
    text_faint: 0x868b94,
    track: 0xcfcbc3,
    danger: 0xc42b1c,
    accent: None,
};

/// The themes every app has without saving anything: (id, name, colors).
pub const BUILT_IN: &[(&str, &str, Palette)] = &[
    ("charcoal", "Charcoal", CHARCOAL),
    ("midnight", "Midnight", MIDNIGHT),
    ("graphite", "Graphite", GRAPHITE),
    ("paper", "Paper", PAPER),
];

/// Accents to pick from, tuned for dark surfaces (light themes darken them).
/// The family's own three are among them.
pub const ACCENTS: &[(&str, u32)] = &[
    ("Cyan", 0x55b4d4),
    ("Blue", 0x6f9cf2),
    ("Violet", 0xa48cf0),
    ("Rose", 0xe0708f),
    ("Orange", 0xe8853d),
    ("Amber", 0xe5a34b),
    ("Green", 0x6cc38a),
];

pub fn accent_name(color: u32) -> Option<&'static str> {
    ACCENTS.iter().find(|(_, c)| *c == color).map(|(name, _)| *name)
}

/// A named palette: a built-in theme, a saved one, or one read from a file.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Theme {
    pub name: String,
    pub palette: Palette,
}

impl Palette {
    fn colors(&self) -> [(&'static str, u32); 12] {
        [
            ("stage", self.stage),
            ("chrome", self.chrome),
            ("elevated", self.elevated),
            ("border", self.border),
            ("border_strong", self.border_strong),
            ("hover", self.hover),
            ("active", self.active),
            ("text", self.text),
            ("text_muted", self.text_muted),
            ("text_faint", self.text_faint),
            ("track", self.track),
            ("danger", self.danger),
        ]
    }

    fn color_mut(&mut self, key: &str) -> Option<&mut u32> {
        Some(match key {
            "stage" => &mut self.stage,
            "chrome" => &mut self.chrome,
            "elevated" => &mut self.elevated,
            "border" => &mut self.border,
            "border_strong" => &mut self.border_strong,
            "hover" => &mut self.hover,
            "active" => &mut self.active,
            "text" => &mut self.text,
            "text_muted" => &mut self.text_muted,
            "text_faint" => &mut self.text_faint,
            "track" => &mut self.track,
            "danger" => &mut self.danger,
            _ => return None,
        })
    }
}

impl Theme {
    /// Reads a `.theme` file. `None` if it sets no name and no colors at all,
    /// which means it isn't a theme.
    pub fn parse(text: &str) -> Option<Theme> {
        let pairs: Vec<(&str, &str)> = super::pairs(text).collect();
        let light = pairs.iter().any(|(k, v)| *k == "base" && v.eq_ignore_ascii_case("light"));
        let mut palette = if light { PAPER } else { CHARCOAL };
        let mut name = None;
        let mut recognised = false;
        for (key, value) in pairs {
            match key {
                "name" if !value.is_empty() => {
                    name = Some(value.chars().take(48).collect::<String>());
                    recognised = true;
                }
                "accent" => {
                    palette.accent = parse_hex(value);
                    recognised = true;
                }
                _ => {
                    if let (Some(slot), Some(color)) = (palette.color_mut(key), parse_hex(value)) {
                        *slot = color;
                        recognised = true;
                    }
                }
            }
        }
        recognised.then(|| Theme { name: name.unwrap_or_else(|| "Untitled".into()), palette })
    }

    pub fn to_text(&self) -> String {
        let p = &self.palette;
        let mut out = String::from("# A theme for Still, Reel and Leaf. Colors are #rrggbb;\n");
        out.push_str("# accent = app leaves each app its own accent.\n");
        out.push_str(&format!("name = {}\n", self.name));
        out.push_str(&format!("base = {}\n", if p.light { "light" } else { "dark" }));
        out.push_str(&format!("accent = {}\n", p.accent.map(hex).unwrap_or_else(|| "app".into())));
        for (key, color) in p.colors() {
            out.push_str(&format!("{key} = {}\n", hex(color)));
        }
        out
    }
}

pub fn hex(color: u32) -> String {
    format!("#{color:06x}")
}

pub fn parse_hex(text: &str) -> Option<u32> {
    let digits = text.strip_prefix('#')?;
    if digits.len() != 6 {
        return None;
    }
    u32::from_str_radix(digits, 16).ok()
}

/// `a` moved toward `b` by `t` (0 to 1), per channel.
fn mix(a: u32, b: u32, t: f32) -> u32 {
    let channel = |shift: u32| {
        let (x, y) = (((a >> shift) & 0xff) as f32, ((b >> shift) & 0xff) as f32);
        ((x + (y - x) * t).round() as u32) << shift
    };
    channel(16) | channel(8) | channel(0)
}

/// A theme's colors as the UI draws them, with the accent settled.
#[allow(dead_code)] // Not every app draws every color (Still has no track).
#[derive(Clone, Copy, Debug)]
pub struct Look {
    pub light: bool,
    pub stage: Hsla,
    pub chrome: Hsla,
    pub elevated: Hsla,
    pub border: Hsla,
    pub border_strong: Hsla,
    pub hover: Hsla,
    pub active: Hsla,
    pub text: Hsla,
    pub text_muted: Hsla,
    pub text_faint: Hsla,
    pub track: Hsla,
    pub danger: Hsla,
    pub accent: Hsla,
    pub accent_hover: Hsla,
    /// The accent at 14%: selected rows and chips.
    pub accent_subtle: Hsla,
    pub on_accent: Hsla,
    /// The stage at 90%: behind panels and on-screen messages.
    pub scrim: Hsla,
}

impl Look {
    /// `app_accent` is the app's [`super::AppInfo::accent`]: used, exactly as
    /// designed, when the theme leaves the accent to the app on dark surfaces.
    pub fn new(p: &Palette, app_accent: [u32; 3]) -> Look {
        let [accent, accent_hover, on_accent] = match (p.accent, p.light) {
            (None, false) => app_accent,
            (chosen, light) => {
                let base = chosen.unwrap_or(app_accent[0]);
                let accent = if light { mix(base, 0x000000, 0.22) } else { base };
                let hover = if light { mix(accent, 0x000000, 0.15) } else { mix(accent, 0xffffff, 0.25) };
                [accent, hover, mix(accent, 0x000000, 0.88)]
            }
        };
        let c = |color: u32| -> Hsla { rgb(color).into() };
        Look {
            light: p.light,
            stage: c(p.stage),
            chrome: c(p.chrome),
            elevated: c(p.elevated),
            border: c(p.border),
            border_strong: c(p.border_strong),
            hover: c(p.hover),
            active: c(p.active),
            text: c(p.text),
            text_muted: c(p.text_muted),
            text_faint: c(p.text_faint),
            track: c(p.track),
            danger: c(p.danger),
            accent: c(accent),
            accent_hover: c(accent_hover),
            accent_subtle: rgba((accent << 8) | 0x24).into(),
            on_accent: c(on_accent),
            scrim: rgba((p.stage << 8) | 0xe6).into(),
        }
    }
}

thread_local! {
    // Read on every paint, written when the theme changes: the UI thread's own copy.
    static LOOK: Cell<Option<Look>> = const { Cell::new(None) };
}

/// The colors to draw with now. Before [`set_look`] runs: Charcoal in cyan.
pub fn look() -> Look {
    LOOK.with(|look| look.get()).unwrap_or_else(|| Look::new(&CHARCOAL, [0x55b4d4, 0x7cc6e0, 0x0c1a20]))
}

pub fn set_look(look: Look) {
    LOOK.with(|cell| cell.set(Some(look)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_files_round_trip() {
        let theme = Theme { name: "Midnight Rose".into(), palette: Palette { accent: Some(0xe0708f), ..MIDNIGHT } };
        assert_eq!(Theme::parse(&theme.to_text()), Some(theme));
        let paper = Theme { name: "Paper".into(), palette: PAPER };
        assert_eq!(Theme::parse(&paper.to_text()), Some(paper));
    }

    #[test]
    fn missing_colors_come_from_the_base() {
        let theme = Theme::parse("name = Mine\nbase = light\ntext = #000000\nstage = nonsense\n").unwrap();
        assert_eq!(theme.palette, Palette { text: 0x000000, ..PAPER });
        assert_eq!(theme.palette.accent, None);
    }

    #[test]
    fn other_files_are_not_themes() {
        assert_eq!(Theme::parse("hello world\n"), None);
        assert_eq!(Theme::parse("recent=C:\\a.pdf\nsidebar_open=1\n"), None);
    }

    #[test]
    fn the_house_look_keeps_each_apps_accent_exactly() {
        let app = [0xe5a34b, 0xedb365, 0x1a1409];
        let look = Look::new(&CHARCOAL, app);
        assert_eq!(look.accent, rgb(0xe5a34b).into());
        assert_eq!(look.on_accent, rgb(0x1a1409).into());
    }
}
