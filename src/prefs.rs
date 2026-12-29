//! Reel's own settings: the Playback page of the shared Settings window
//! ([`crate::family::panel::Settings::set_app_page`]).

use std::path::PathBuf;

use gpui::{prelude::*, *};

use crate::family::{self, kit, panel};
use crate::memory::Memory;

/// How far Left / Right and the back and forward buttons jump, in seconds.
pub const SEEK_STEPS: [u32; 4] = [5, 10, 15, 30];
const DEFAULT_SEEK: u32 = 5;

/// What the welcome page offers to go on with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Offer {
    /// The files that were left in the middle, each with the picture it was left at.
    #[default]
    Pictures,
    /// Only their names.
    Names,
    Nothing,
}

impl Offer {
    const ALL: [(Self, &str, &str); 3] =
        [(Self::Pictures, "pictures", "Pictures"), (Self::Names, "names", "Names"), (Self::Nothing, "off", "Off")];
}

pub struct Playback {
    /// Seconds per seek.
    pub seek: u32,
    /// Long files go on where they were left.
    pub resume: bool,
    /// Pictures over the seek bar.
    pub previews: bool,
    pub offer: Offer,
    /// The switch that was just flipped: its knob slides.
    moved: Option<&'static str>,
}

/// The one all of Reel's windows use.
struct Shared(Entity<Playback>);

impl Global for Shared {}

impl Playback {
    /// The same for all windows, as Settings is. The first call adds the page.
    pub fn shared(settings: &Entity<panel::Settings>, cx: &mut App) -> Entity<Self> {
        if let Some(shared) = cx.try_global::<Shared>() {
            return shared.0.clone();
        }
        let playback = cx.new(|_| Self::load());
        settings.update(cx, |s, cx| {
            s.offer_cinema();
            s.set_app_page("Playback", "play", playback.clone().into(), cx)
        });
        cx.set_global(Shared(playback.clone()));
        playback
    }

    fn load() -> Self {
        Self::parse(&file().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default())
    }

    fn parse(text: &str) -> Self {
        let value = |key: &str| family::pairs(text).find(|(k, _)| *k == key).map(|(_, v)| v);
        Self {
            seek: value("seek")
                .and_then(|v| v.parse().ok())
                .filter(|s| SEEK_STEPS.contains(s))
                .unwrap_or(DEFAULT_SEEK),
            resume: value("resume") != Some("false"),
            previews: value("previews") != Some("false"),
            offer: Offer::ALL.iter().find(|(_, key, _)| value("welcome") == Some(*key)).map_or_else(Offer::default, |o| o.0),
            moved: None,
        }
    }

    fn text(&self) -> String {
        let offer = Offer::ALL.iter().find(|(offer, ..)| *offer == self.offer).map_or("", |o| o.1);
        format!("seek = {}\nresume = {}\npreviews = {}\nwelcome = {offer}\n", self.seek, self.resume, self.previews)
    }

    fn save(&self, cx: &mut Context<Self>) {
        let text = self.text();
        cx.background_executor()
            .spawn(async move {
                if let Some(path) = file() {
                    let _ = family::write_file(&path, &text);
                }
            })
            .detach();
        cx.notify();
    }

    fn set_seek(&mut self, seek: u32, cx: &mut Context<Self>) {
        if self.seek != seek {
            self.seek = seek;
            self.save(cx);
        }
    }

    fn flip_resume(&mut self, cx: &mut Context<Self>) {
        self.resume = !self.resume;
        self.moved = Some("resume");
        if !self.resume {
            // Off also means there is no list of what was watched.
            Memory::new().forget_places();
        }
        self.save(cx);
    }

    fn set_offer(&mut self, offer: Offer, cx: &mut Context<Self>) {
        if self.offer != offer {
            self.offer = offer;
            self.save(cx);
        }
    }

    fn flip_previews(&mut self, cx: &mut Context<Self>) {
        self.previews = !self.previews;
        self.moved = Some("previews");
        self.save(cx);
    }
}

/// `reel-playback.txt` in the folder the apps share.
fn file() -> Option<PathBuf> {
    Some(family::dir()?.join(format!("{}-playback.txt", crate::APP.slug)))
}

impl Render for Playback {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let seek = self.seek;
        let switch = |id, on| kit::toggle(id, on, self.moved == Some(id));
        kit::card()
            .child(panel::row(
                "Seek step",
                Some("Left and Right, and the buttons beside Play".into()),
                kit::segments().children(SEEK_STEPS.iter().map(|&step| {
                    kit::segment(("seek-step", step as usize), format!("{step} s"), step == seek)
                        .on_click(cx.listener(move |this, _, _, cx| this.set_seek(step, cx)))
                })),
            ))
            .child(panel::row(
                "Previews",
                Some("A small picture over the seek bar, of where the pointer is".into()),
                switch("previews", self.previews).on_click(cx.listener(|this, _, _, cx| this.flip_previews(cx))),
            ))
            .child(panel::row(
                "Resume long videos",
                Some("Go on where you stopped, from 5 minutes up".into()),
                switch("resume", self.resume).on_click(cx.listener(|this, _, _, cx| this.flip_resume(cx))),
            ))
            // Without the places there is nothing to list.
            .when(self.resume, |d| {
                d.child(panel::row(
                    "Continue watching",
                    Some("Those videos, on the page Reel starts with".into()),
                    kit::segments().children(Offer::ALL.iter().map(|&(offer, key, label)| {
                        kit::segment(key, label, offer == self.offer)
                            .on_click(cx.listener(move |this, _, _, cx| this.set_offer(offer, cx)))
                    })),
                ))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{Offer, Playback};

    #[test]
    fn settings_come_back() {
        let first = Playback::parse("");
        assert_eq!((first.seek, first.resume, first.previews, first.offer), (5, true, true, Offer::Pictures));
        let changed = Playback { seek: 30, resume: false, previews: false, offer: Offer::Names, moved: None };
        let back = Playback::parse(&changed.text());
        assert_eq!((back.seek, back.resume, back.previews, back.offer), (30, false, false, Offer::Names));
        assert_eq!(Playback::parse("seek = 7").seek, 5, "not one of the steps");
        assert!(Playback::parse("seek = 10\n").resume, "a file from before there was a switch");
    }
}
