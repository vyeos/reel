//! `theme.toml`, the one theme file every app reads, in the folder the apps
//! share ([`super::dir`]). It is written by the Settings window and meant to be
//! edited by hand too; every running app picks a change up by itself.
//!
//! ```toml
//! [look]                    # every app
//! background = "#141417"
//! material = "mica"
//!
//! [leaf]                    # only what is different in Leaf
//! material = "solid"
//! ```
//!
//! Only a small part of TOML is read: `[section]` headers and `key = value`
//! lines with strings and numbers. Anything unknown or unreadable is skipped,
//! and changing a value rewrites its own line only, so comments stay.

use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// How much corners are rounded.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Corners {
    Sharp,
    Soft,
    Round,
}

/// What the window is made of behind the bars, the sidebar and the empty screen.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Material {
    /// The wallpaper's colors, faintly.
    Mica,
    /// More of them.
    MicaAlt,
    /// What is behind the window, blurred.
    Acrylic,
    Solid,
}

/// How the controls sit in the window.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Bars {
    /// Rounded islands floating over the content.
    Islands,
    /// One bar along the window's edge.
    Bar,
}

/// The values one key can have, in the order Settings shows them.
pub trait Choice: Copy + PartialEq + 'static {
    /// (value, how the file spells it, how Settings shows it)
    const ALL: &'static [(Self, &'static str, &'static str)];

    fn parse(text: &str) -> Option<Self> {
        Self::ALL.iter().find(|c| c.1.eq_ignore_ascii_case(text)).map(|c| c.0)
    }

    fn id(self) -> &'static str {
        Self::ALL.iter().find(|c| c.0 == self).map_or("", |c| c.1)
    }
}

impl Choice for Corners {
    const ALL: &'static [(Self, &'static str, &'static str)] =
        &[(Self::Sharp, "sharp", "Sharp"), (Self::Soft, "soft", "Soft"), (Self::Round, "round", "Round")];
}

impl Choice for Material {
    const ALL: &'static [(Self, &'static str, &'static str)] = &[
        (Self::Mica, "mica", "Mica"),
        (Self::MicaAlt, "mica-alt", "Mica Alt"),
        (Self::Acrylic, "acrylic", "Acrylic"),
        (Self::Solid, "solid", "Solid"),
    ];
}

impl Choice for Bars {
    const ALL: &'static [(Self, &'static str, &'static str)] =
        &[(Self::Islands, "islands", "Islands"), (Self::Bar, "bar", "One bar")];
}

/// The two backdrops Settings offers; the file takes any two colors.
pub const DARK: (u32, u32) = (0x141417, 0xfafafa);
pub const LIGHT: (u32, u32) = (0xf4f4f5, 0x18181b);

/// What the theme file says, for one app.
#[derive(Clone, PartialEq, Debug)]
pub struct Theme {
    /// Every grey, border and fill is worked out from these two.
    pub background: u32,
    pub foreground: u32,
    /// `None`: each app keeps its own.
    pub accent: Option<u32>,
    /// Font families; empty for the app's own (see [`super::look`]).
    pub font: String,
    pub mono_font: String,
    /// Percent, 80 to 130.
    pub text_size: u32,
    pub corners: Corners,
    pub material: Material,
    pub bars: Bars,
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            background: DARK.0,
            foreground: DARK.1,
            accent: None,
            font: String::new(),
            mono_font: String::new(),
            text_size: 100,
            corners: Corners::Soft,
            material: Material::Mica,
            bars: Bars::Islands,
        }
    }
}

impl Theme {
    /// Every key and its value, as the file spells them.
    pub fn entries(&self) -> [(&'static str, String); 9] {
        [
            ("background", hex(self.background)),
            ("foreground", hex(self.foreground)),
            ("accent", self.accent.map(hex).unwrap_or_default()),
            ("font", self.font.clone()),
            ("mono_font", self.mono_font.clone()),
            ("text_size", self.text_size.to_string()),
            ("corners", self.corners.id().into()),
            ("material", self.material.id().into()),
            ("bars", self.bars.id().into()),
        ]
    }

    /// Reads one key; a value that makes no sense leaves things as they were.
    pub fn set(&mut self, key: &str, value: &str) {
        match key {
            "background" => self.background = parse_hex(value).unwrap_or(self.background),
            "foreground" => self.foreground = parse_hex(value).unwrap_or(self.foreground),
            // Empty is a choice of its own: back to the app's accent.
            "accent" if value.is_empty() => self.accent = None,
            "accent" => self.accent = parse_hex(value).or(self.accent),
            "font" => self.font = value.to_string(),
            "mono_font" => self.mono_font = value.to_string(),
            "text_size" => self.text_size = value.parse().map_or(self.text_size, |v: u32| v.clamp(80, 130)),
            "corners" => self.corners = Choice::parse(value).unwrap_or(self.corners),
            "material" => self.material = Choice::parse(value).unwrap_or(self.material),
            "bars" => self.bars = Choice::parse(value).unwrap_or(self.bars),
            _ => {}
        }
    }
}

/// The file as one app sees it.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct State {
    pub theme: Theme,
    /// The app's own section says something: it differs from the others.
    pub own: bool,
}

impl State {
    pub fn parse(text: &str, slug: &str) -> State {
        let mut state = State::default();
        for (_, key, value) in entries(text).filter(|e| e.0 == "look") {
            state.theme.set(key, value);
        }
        for (_, key, value) in entries(text).filter(|e| e.0 == slug) {
            state.own = true;
            state.theme.set(key, value);
        }
        state
    }

    /// Missing or unreadable means the look as it comes.
    pub fn load(slug: &str) -> State {
        let text = path().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
        State::parse(&text, slug)
    }
}

pub fn path() -> Option<PathBuf> {
    Some(super::dir()?.join("theme.toml"))
}

/// When the file was last written: compared on a timer to notice changes.
pub fn stamp() -> Option<(SystemTime, u64)> {
    let meta = std::fs::metadata(path()?).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

/// A change to the file. `section` is "look" for every app, or an app's slug.
#[derive(Clone, Debug)]
pub enum Edit {
    Set { section: &'static str, key: &'static str, value: String },
    /// Takes everything out of a section.
    Clear { section: &'static str },
}

/// Applies `edits` to the file as it is now, making it first if there is none.
pub fn edit(edits: &[Edit]) -> io::Result<()> {
    let path = path().ok_or_else(|| io::Error::other("there is no settings folder"))?;
    let mut text = read_or_new(&path)?;
    for edit in edits {
        text = apply(&text, edit);
    }
    super::write_file(&path, &text)
}

/// Writes the file as it comes if there is none yet, for opening it.
pub fn ensure() -> io::Result<PathBuf> {
    let path = path().ok_or_else(|| io::Error::other("there is no settings folder"))?;
    if !path.exists() {
        super::write_file(&path, TEMPLATE)?;
    }
    Ok(path)
}

/// Only a missing file starts over: one that can't be read is left alone.
fn read_or_new(path: &Path) -> io::Result<String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(TEMPLATE.to_string()),
        Err(err) => Err(err),
    }
}

const TEMPLATE: &str = r##"# The look of Still, Reel and Leaf. Edit freely: open apps change as soon as
# this file is saved.

[look]
background = "#141417"
foreground = "#fafafa"   # every grey, border and fill is mixed from these two
accent = ""              # "" = each app's own
material = "mica"        # mica, mica-alt, acrylic, solid (Windows 11; solid elsewhere)
corners = "soft"         # sharp, soft, round
bars = "islands"         # islands, bar
font = ""                # "" = Segoe UI Variable on Windows
mono_font = ""           # "" = Cascadia Mono on Windows
text_size = 100          # percent, 80 to 130

# To change one app only, give it a section with just what differs:
#
# [leaf]
# material = "solid"
"##;

fn section_of(line: &str) -> Option<&str> {
    let line = line.trim();
    let end = line.find(']')?;
    line.strip_prefix('[').map(|_| line[1..end].trim())
}

/// `key = value`, without quotes and whatever comment follows.
fn pair(line: &str) -> Option<(&str, &str)> {
    let line = line.trim();
    if line.starts_with('#') || line.starts_with('[') {
        return None;
    }
    let (key, rest) = line.split_once('=')?;
    let rest = rest.trim();
    let value = match rest.strip_prefix('"') {
        Some(quoted) => &quoted[..quoted.find('"')?],
        None => rest.split('#').next().unwrap_or("").trim(),
    };
    Some((key.trim(), value))
}

/// Every (section, key, value) in the file.
fn entries(text: &str) -> impl Iterator<Item = (&str, &str, &str)> {
    let mut section = "";
    text.lines().filter_map(move |line| {
        if let Some(name) = section_of(line) {
            section = name;
            return None;
        }
        pair(line).map(|(key, value)| (section, key, value))
    })
}

/// The comment after a value, with the space before it.
fn comment(line: &str) -> &str {
    let after = line.find('=').map_or(line.len(), |i| i + 1);
    let rest = &line[after..];
    let value_end = match rest.trim_start().strip_prefix('"') {
        Some(quoted) => rest.len() - quoted.len() + quoted.find('"').map_or(quoted.len(), |i| i + 1),
        None => 0,
    };
    match rest[value_end..].find('#') {
        Some(i) => {
            let at = after + value_end + i;
            let start = line[..at].trim_end().len();
            &line[start..]
        }
        None => "",
    }
}

fn apply(text: &str, edit: &Edit) -> String {
    let (Edit::Set { section: wanted, .. } | Edit::Clear { section: wanted }) = edit;
    let mut out: Vec<String> = Vec::new();
    let mut section = String::new();
    let mut done = false;
    // Where a new key goes: after the section's last line that says something.
    let mut end = None;
    for line in text.lines() {
        if let Some(name) = section_of(line) {
            section = name.to_string();
            if matches!(edit, Edit::Clear { .. }) && section == *wanted {
                continue;
            }
            out.push(line.to_string());
            if section == *wanted {
                end = Some(out.len());
            }
            continue;
        }
        let found = (section == *wanted).then(|| pair(line)).flatten();
        match (edit, found) {
            (Edit::Clear { .. }, Some(_)) => continue,
            (Edit::Set { key, value, .. }, Some((k, _))) if k == *key => {
                if done {
                    continue;
                }
                done = true;
                out.push(format!("{key} = {}{}", quoted(value), comment(line)));
            }
            _ => out.push(line.to_string()),
        }
        if found.is_some() {
            end = Some(out.len());
        }
    }
    if let (Edit::Set { section, key, value }, false) = (edit, done) {
        let line = format!("{key} = {}", quoted(value));
        match end {
            Some(at) => out.insert(at, line),
            None => {
                if out.last().is_some_and(|l| !l.trim().is_empty()) {
                    out.push(String::new());
                }
                out.push(format!("[{section}]"));
                out.push(line);
            }
        }
    }
    let mut text = out.join("\n").trim_end().to_string();
    text.push('\n');
    text
}

fn quoted(value: &str) -> String {
    if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) {
        value.to_string()
    } else {
        format!("\"{}\"", value.replace('"', ""))
    }
}

pub fn hex(color: u32) -> String {
    format!("#{color:06x}")
}

pub fn parse_hex(text: &str) -> Option<u32> {
    let digits = text.trim().strip_prefix('#')?;
    if digits.len() != 6 || !digits.is_ascii() {
        return None;
    }
    u32::from_str_radix(digits, 16).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_template_is_the_default() {
        assert_eq!(State::parse(TEMPLATE, "leaf"), State::default());
    }

    #[test]
    fn an_app_changes_only_what_it_names() {
        let text = "[look]\naccent = \"#112233\" # mine\ncorners = \"round\"\n[leaf]\nmaterial = \"solid\"\naccent = \"\"\n";
        let leaf = State::parse(text, "leaf");
        assert_eq!((leaf.theme.accent, leaf.theme.material, leaf.theme.corners), (None, Material::Solid, Corners::Round));
        assert!(leaf.own);
        let still = State::parse(text, "still");
        assert_eq!((still.theme.accent, still.theme.material), (Some(0x112233), Material::Mica));
        assert!(!still.own);
    }

    #[test]
    fn nonsense_is_skipped() {
        let state = State::parse("[look]\nbackground = \"red\"\ntext_size = 900\ncorners = 3\nwhat = \"x\nnope\n[", "leaf");
        assert_eq!(state.theme, Theme { text_size: 130, ..Theme::default() });
    }

    #[test]
    fn edits_keep_the_rest_of_the_file() {
        let set = |section, key, value: &str| Edit::Set { section, key, value: value.into() };
        let text = apply(TEMPLATE, &set("look", "corners", "round"));
        assert!(text.contains("corners = \"round\"         # sharp, soft, round"), "{text}");
        assert_eq!(text.lines().count(), TEMPLATE.lines().count());
        let text = apply(&text, &set("look", "accent", "#aabbcc"));
        assert!(text.contains("accent = \"#aabbcc\"              # \"\" = each app's own"), "{text}");

        let text = apply(&text, &set("leaf", "material", "solid"));
        let text = apply(&text, &set("leaf", "text_size", "110"));
        assert!(text.ends_with("\n[leaf]\nmaterial = \"solid\"\ntext_size = 110\n"), "{text}");
        assert_eq!(State::parse(&text, "leaf").theme.material, Material::Solid);
        assert_eq!(State::parse(&text, "reel").theme.material, Material::Mica);

        let text = apply(&text, &Edit::Clear { section: "leaf" });
        assert!(!State::parse(&text, "leaf").own);
        assert!(text.contains("# [leaf]"));
    }
}
