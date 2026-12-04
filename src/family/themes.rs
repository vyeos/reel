//! The theme library and which theme each app uses.
//!
//! In the shared folder ([`super::dir`]):
//!
//! ```text
//! themes/<name>.theme   saved themes: every app lists them
//! theme.txt             the theme for all apps
//! apps/<app>.txt        an app's own theme, and whether it uses it
//! ```
//!
//! A choice names a theme by id ("charcoal" for a built-in one, "saved:<file
//! name>" for a saved one) plus an accent picked on top of it. Choosing an
//! accent doesn't make a new theme: saving does, and only saved themes show up
//! in the other apps' lists.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, anyhow};

use super::palette::{self, BUILT_IN, Palette, Theme};

/// The accent on top of the chosen theme.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Accent {
    /// Whatever the theme says.
    #[default]
    Theme,
    /// The app's own accent.
    App,
    Color(u32),
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Choice {
    pub theme: String,
    pub accent: Accent,
}

impl Default for Choice {
    fn default() -> Self {
        Self { theme: BUILT_IN[0].0.into(), accent: Accent::Theme }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct Entry {
    pub id: String,
    pub theme: Theme,
    /// A file in the library, which can be deleted; built-in themes can't.
    pub saved: bool,
}

/// Everything the Settings panel shows about themes, as read from disk.
#[derive(Clone, PartialEq, Debug)]
pub struct State {
    /// Built-in themes, then saved ones by name.
    pub entries: Vec<Entry>,
    pub global: Choice,
    /// This app's own choice; kept while the app follows the global one.
    pub own: Choice,
    /// This app uses `own` rather than `global`.
    pub per_app: bool,
}

fn global_file(dir: &Path) -> PathBuf {
    dir.join("theme.txt")
}

fn app_file(dir: &Path, slug: &str) -> PathBuf {
    dir.join("apps").join(format!("{slug}.txt"))
}

fn library(dir: &Path) -> PathBuf {
    dir.join("themes")
}

fn parse_choice(text: &str) -> Option<Choice> {
    let mut choice = None::<Choice>;
    for (key, value) in super::pairs(text) {
        match key {
            "theme" if !value.is_empty() => choice.get_or_insert_with(Choice::default).theme = value.to_string(),
            "accent" => {
                choice.get_or_insert_with(Choice::default).accent = match value {
                    "app" => Accent::App,
                    other => palette::parse_hex(other).map(Accent::Color).unwrap_or(Accent::Theme),
                }
            }
            _ => {}
        }
    }
    choice
}

fn choice_text(choice: &Choice) -> String {
    let accent = match choice.accent {
        Accent::Theme => "theme".to_string(),
        Accent::App => "app".to_string(),
        Accent::Color(color) => palette::hex(color),
    };
    format!("theme = {}\naccent = {accent}\n", choice.theme)
}

impl State {
    /// Reads the library and both choices. Missing or unreadable files mean
    /// defaults: Charcoal for everything, each app in its own accent.
    pub fn load(slug: &str) -> State {
        let mut entries: Vec<Entry> = BUILT_IN
            .iter()
            .map(|(id, name, palette)| Entry {
                id: id.to_string(),
                theme: Theme { name: name.to_string(), palette: *palette },
                saved: false,
            })
            .collect();
        let Some(dir) = super::dir() else {
            return State { entries, global: Choice::default(), own: Choice::default(), per_app: false };
        };

        let mut saved: Vec<Entry> = std::fs::read_dir(library(&dir))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("theme")))
            .filter_map(|path| {
                let stem = path.file_stem()?.to_string_lossy().into_owned();
                let theme = Theme::parse(&std::fs::read_to_string(&path).ok()?)?;
                Some(Entry { id: format!("saved:{stem}"), theme, saved: true })
            })
            .collect();
        saved.sort_by_key(|e| e.theme.name.to_lowercase());
        entries.extend(saved);

        let read = |path: PathBuf| std::fs::read_to_string(path).unwrap_or_default();
        let global = parse_choice(&read(global_file(&dir))).unwrap_or_default();
        let app_text = read(app_file(&dir, slug));
        let per_app = super::pairs(&app_text).any(|(k, v)| k == "scope" && v == "app");
        // Never set its own: start from the global one, so switching scope changes nothing.
        let own = parse_choice(&app_text).unwrap_or_else(|| global.clone());
        State { entries, global, own, per_app }
    }

    pub fn choice(&self) -> &Choice {
        if self.per_app { &self.own } else { &self.global }
    }

    pub fn choice_mut(&mut self) -> &mut Choice {
        if self.per_app { &mut self.own } else { &mut self.global }
    }

    pub fn entry(&self, id: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.id == id)
    }

    /// The chosen theme, or Charcoal if it has been deleted.
    pub fn current(&self) -> &Entry {
        self.entry(&self.choice().theme).unwrap_or(&self.entries[0])
    }

    /// The colors in use: the chosen theme with the chosen accent on top.
    pub fn palette(&self) -> Palette {
        let mut palette = self.current().theme.palette;
        match self.choice().accent {
            Accent::Theme => {}
            Accent::App => palette.accent = None,
            Accent::Color(color) => palette.accent = Some(color),
        }
        palette
    }

    /// The accent picked on top of the theme makes this a look the library
    /// doesn't have yet.
    pub fn unsaved(&self) -> bool {
        self.palette() != self.current().theme.palette
    }

    /// The look in use as a theme to save or export: "Midnight Rose".
    pub fn as_theme(&self) -> Theme {
        let base = &self.current().theme.name;
        let name = if !self.unsaved() {
            base.clone()
        } else {
            match self.palette().accent {
                Some(color) => {
                    format!("{base} {}", palette::accent_name(color).unwrap_or("Custom"))
                }
                None => format!("{base} App Accent"),
            }
        };
        Theme { name, palette: self.palette() }
    }

    /// Saves which theme this app uses (and, following the global choice,
    /// the global choice too).
    pub fn save_choice(&self, slug: &str) -> io::Result<()> {
        let dir = super::dir().ok_or_else(|| io::Error::other("no settings folder"))?;
        if !self.per_app {
            super::write_file(&global_file(&dir), &choice_text(&self.global))?;
        }
        let scope = if self.per_app { "app" } else { "all" };
        super::write_file(&app_file(&dir, slug), &format!("scope = {scope}\n{}", choice_text(&self.own)))
    }
}

/// Changes whenever a file that [`State::load`] reads changes: compared on a
/// timer, so a theme picked in one app reaches the others.
pub fn fingerprint(slug: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    let Some(dir) = super::dir() else { return 0 };
    let mut stamp = |path: &Path| {
        if let Ok(meta) = std::fs::metadata(path) {
            path.hash(&mut hasher);
            meta.len().hash(&mut hasher);
            meta.modified().ok().hash(&mut hasher);
        }
    };
    stamp(&global_file(&dir));
    stamp(&app_file(&dir, slug));
    let mut files: Vec<PathBuf> =
        std::fs::read_dir(library(&dir)).into_iter().flatten().flatten().map(|e| e.path()).collect();
    files.sort();
    for file in &files {
        stamp(file);
    }
    hasher.finish()
}

/// "Midnight Rose" → "midnight-rose".
fn file_stem(name: &str) -> String {
    let mut stem = String::new();
    for c in name.chars() {
        if c.is_alphanumeric() {
            stem.extend(c.to_lowercase());
        } else if !stem.ends_with('-') && !stem.is_empty() {
            stem.push('-');
        }
    }
    let stem = stem.trim_end_matches('-');
    if stem.is_empty() { "theme".to_string() } else { stem.to_string() }
}

/// Adds a theme to the library and returns its id. A theme already there
/// (same name, same colors) isn't added twice; a different one with the same
/// name gets a number: "Midnight Rose 2".
pub fn save(theme: &Theme) -> Result<String> {
    let dir = library(&super::dir().ok_or_else(|| anyhow!("There is no settings folder on this system"))?);
    let mut theme = theme.clone();
    let base_name = theme.name.clone();
    for n in 1.. {
        if n > 1 {
            theme.name = format!("{base_name} {n}");
        }
        let stem = file_stem(&theme.name);
        let path = dir.join(format!("{stem}.theme"));
        match std::fs::read_to_string(&path).ok().and_then(|text| Theme::parse(&text)) {
            Some(existing) if existing == theme => return Ok(format!("saved:{stem}")),
            Some(_) => continue,
            None if path.exists() => continue,
            None => {
                super::write_file(&path, &theme.to_text()).context("Couldn't save the theme")?;
                return Ok(format!("saved:{stem}"));
            }
        }
    }
    unreachable!()
}

/// Removes a saved theme from the library (built-in ones can't be removed).
pub fn delete(id: &str) -> Result<()> {
    let stem = id.strip_prefix("saved:").ok_or_else(|| anyhow!("Built-in themes can't be deleted"))?;
    let dir = library(&super::dir().ok_or_else(|| anyhow!("There is no settings folder on this system"))?);
    std::fs::remove_file(dir.join(format!("{stem}.theme"))).context("Couldn't delete the theme")
}

/// Reads a `.theme` file someone shared and adds it to the library.
/// Returns its id and name.
pub fn import(path: &Path) -> Result<(String, String)> {
    let text = std::fs::read_to_string(path).context("Couldn't read the file")?;
    let theme = Theme::parse(&text).ok_or_else(|| anyhow!("That file isn't a theme"))?;
    let id = save(&theme)?;
    Ok((id, theme.name))
}

/// Writes a theme to a `.theme` file to share.
pub fn export(theme: &Theme, path: &Path) -> Result<()> {
    std::fs::write(path, theme.to_text()).context("Couldn't write the file")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_stems_are_plain() {
        assert_eq!(file_stem("Midnight Rose"), "midnight-rose");
        assert_eq!(file_stem("  Paper (light) 2 "), "paper-light-2");
        assert_eq!(file_stem("../.."), "theme");
    }

    #[test]
    fn choices_round_trip() {
        let choice = Choice { theme: "saved:midnight-rose".into(), accent: Accent::Color(0xe0708f) };
        assert_eq!(parse_choice(&choice_text(&choice)), Some(choice));
        let choice = Choice { theme: "paper".into(), accent: Accent::App };
        assert_eq!(parse_choice(&choice_text(&choice)), Some(choice));
    }

    #[test]
    fn an_accent_on_top_is_unsaved_and_named_for_it() {
        let mut state = State {
            entries: BUILT_IN
                .iter()
                .map(|(id, name, p)| Entry {
                    id: id.to_string(),
                    theme: Theme { name: name.to_string(), palette: *p },
                    saved: false,
                })
                .collect(),
            global: Choice { theme: "midnight".into(), accent: Accent::Theme },
            own: Choice::default(),
            per_app: false,
        };
        assert!(!state.unsaved());
        assert_eq!(state.as_theme().name, "Midnight");
        state.global.accent = Accent::Color(0xe0708f);
        assert!(state.unsaved());
        assert_eq!(state.as_theme().name, "Midnight Rose");
        state.per_app = true;
        assert_eq!(state.current().id, "charcoal");
        state.global.theme = "deleted".into();
        state.per_app = false;
        assert_eq!(state.current().id, "charcoal");
    }
}
