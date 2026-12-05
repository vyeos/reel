//! Reel's own settings, shown in the shared Settings panel between Theme and
//! Updates ([`crate::family::panel::Settings::set_app_section`]).

use std::path::PathBuf;

use gpui::{prelude::*, *};

use crate::family::{self, panel};
use crate::theme;

/// How far Left / Right and the back and forward buttons jump, in seconds.
pub const SEEK_STEPS: [u32; 4] = [5, 10, 15, 30];
const DEFAULT_SEEK: u32 = 5;

pub struct Playback {
    /// Seconds per seek.
    pub seek: u32,
}

impl Playback {
    pub fn load() -> Self {
        let seek = file()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|text| {
                family::pairs(&text).find(|(k, _)| *k == "seek").and_then(|(_, v)| v.parse::<u32>().ok())
            })
            .filter(|s| SEEK_STEPS.contains(s))
            .unwrap_or(DEFAULT_SEEK);
        Self { seek }
    }

    fn set_seek(&mut self, seek: u32, cx: &mut Context<Self>) {
        if self.seek == seek {
            return;
        }
        self.seek = seek;
        cx.background_executor()
            .spawn(async move {
                if let Some(path) = file() {
                    let _ = family::write_file(&path, &format!("seek = {seek}\n"));
                }
            })
            .detach();
        cx.notify();
    }
}

/// `reel-playback.txt` in the folder the apps share.
fn file() -> Option<PathBuf> {
    Some(family::dir()?.join(format!("{}-playback.txt", crate::APP.slug)))
}

impl Render for Playback {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let seek = self.seek;
        panel::section("Playback")
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(panel::label("Seek step"))
                    .child(div().text_size(px(12.5)).text_color(theme::text_muted()).child("Left / Right")),
            )
            .child(
                div()
                    .flex()
                    .gap(px(2.))
                    .p(px(2.))
                    .rounded(px(3.))
                    .border_1()
                    .border_color(theme::border())
                    .children(SEEK_STEPS.iter().map(|&step| {
                        panel::segment(("seek-step", step as usize), format!("{step} s"), step == seek)
                            .on_click(cx.listener(move |this, _, _, cx| this.set_seek(step, cx)))
                    })),
            )
    }
}
