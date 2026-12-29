//! The playback controls: clip marks (while there are any), the seek bar, and
//! the buttons, on one wide island or on a bar of their own.

use gpui::{prelude::*, *};

use super::measure;
use crate::engine::Status;
use crate::family::focus;
use crate::family::kit::{self, ISLAND_GAP, icon, icon_button, menu, menu_heading, menu_row, menu_separator, mono, popover, tip};
use crate::player::{Drag, Menu, Player, SPEEDS};
use crate::theme::{self, fs, mono_width, r};
use crate::times::format_rate;

impl Player {
    pub(super) fn render_controls(&self, cx: &mut Context<Self>) -> AnyElement {
        if let Some(edit) = self.crop_edit {
            return self.render_crop_bar(edit, cx);
        }
        let clip = self.clip_row_shown().then(|| self.render_clip_row(cx).into_any_element());
        let rows = clip
            .into_iter()
            .chain([self.render_seek_row(cx).into_any_element(), self.render_buttons(cx).into_any_element()]);

        if theme::islands() {
            let island = kit::island()
                .relative()
                .w_full()
                .max_w(px(theme::CONTROLS_W))
                .child(self.measure_controls(cx))
                .child(div().flex_1().min_w_0().flex().flex_col().children(rows));
            let around = div().absolute().left(px(ISLAND_GAP)).right(px(ISLAND_GAP)).bottom(px(ISLAND_GAP));
            return around.flex().justify_center().child(self.fade("controls", island)).into_any_element();
        }
        let bar = div().flex().flex_col().px(px(8.)).py(px(5.)).border_t_1().border_color(theme::border()).children(rows);
        if !self.fullscreen {
            return bar.flex_none().into_any_element();
        }
        let over = bar.absolute().left_0().right_0().bottom_0().occlude().bg(theme::elevated());
        self.fade("controls", over.child(self.measure_controls(cx)))
    }

    fn render_buttons(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let ready = self.ready();
        let left =
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .child(self.render_volume(cx))
                .child(self.render_speed(cx))
                .when(self.has_tracks(), |d| d.child(self.render_tracks(cx)));
        let rotated = if self.rotation == 0 { "Rotate".to_string() } else { format!("Rotated {}°", self.rotation) };
        let right = div()
            .flex_1()
            .flex()
            .justify_end()
            .gap(px(2.))
            .child(
                icon_button("clip", "scissors", self.clip_row_shown(), ready)
                    .tooltip(tip("Clip", Some("C")))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_clip(cx))),
            )
            .child(
                icon_button("rotate", "rotate", self.rotation != 0, true)
                    .tooltip(tip(rotated, Some("R")))
                    .on_click(cx.listener(|this, _, _, cx| this.rotate(90, cx))),
            )
            .child(
                icon_button("crop", "crop", self.crop.is_some(), self.crop_available())
                    .tooltip(tip(if self.crop.is_some() { "Cropped" } else { "Crop" }, Some("Shift C")))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_crop(cx))),
            )
            .child(
                icon_button("save-frame", "camera", false, self.frame_available())
                    .tooltip(tip("Save frame as image", Some("Shift S")))
                    .on_click(cx.listener(|this, _, _, cx| this.save_frame(cx))),
            )
            .child(
                icon_button("fullscreen", if self.fullscreen { "fullscreen-exit" } else { "fullscreen" }, false, true)
                    .tooltip(tip(if self.fullscreen { "Exit full screen" } else { "Full screen" }, Some("F")))
                    .on_click(cx.listener(|_, _, window, _| window.toggle_fullscreen())),
            );
        div()
            .h(px(theme::BUTTONS_H))
            .flex()
            .items_center()
            .gap(px(8.))
            .child(left)
            .child(self.render_transport(ready, cx))
            .child(right)
    }

    fn render_transport(&self, ready: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let step = self.playback.read(cx).seek;
        let (name, label) = if self.snap.ended {
            ("rotate-ccw", "Play again")
        } else if self.playing() {
            ("pause", "Pause")
        } else {
            ("play", "Play")
        };
        let opening = matches!(self.snap.status, Status::Loading);
        // Only in a folder with more than one.
        let place = self.source.as_ref().and_then(|p| self.files.iter().position(|f| f == p));
        let place = place.filter(|_| self.files.len() > 1).map(|at| format!("({} of {})", at + 1, self.files.len()));
        let file = |id: &'static str, label: &str, key: &'static str, direction: isize, cx: &mut Context<Self>| {
            place.as_ref().map(|place| {
                icon_button(id, id, false, true)
                    .tooltip(tip(format!("{label} file {place}"), Some(key)))
                    .on_click(cx.listener(move |this, _, _, cx| this.step_file(direction, cx)))
            })
        };
        kit::group()
            .gap(px(4.))
            .children(file("file-prev", "Previous", "P", -1, cx))
            .child(
                icon_button("back", "back", false, ready)
                    .tooltip(tip(format!("Back {step} s"), Some("Left")))
                    .on_click(cx.listener(|this, _, _, cx| this.seek_step(-1.0, cx))),
            )
            .child(
                // The main one: wider, and filled at rest.
                icon_button("play", name, false, !opening)
                    .w(px(44.))
                    .bg(theme::fill())
                    .tooltip(tip(label, Some("Space")))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_play(cx))),
            )
            .child(
                icon_button("forward", "forward", false, ready)
                    .tooltip(tip(format!("Forward {step} s"), Some("Right")))
                    .on_click(cx.listener(|this, _, _, cx| this.seek_step(1.0, cx))),
            )
            .children(file("file-next", "Next", "N", 1, cx))
    }

    /// Mute, the slider, and the level as a number: faint while muted, so it
    /// says what unmuting gives back.
    fn render_volume(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let name = if self.muted || self.volume == 0.0 {
            "volume-off"
        } else if self.volume < 0.5 {
            "volume-low"
        } else {
            "volume"
        };
        let level = mono(11.5)
            .flex_none()
            .w(mono_width(4, 11.5))
            .mx(px(8.))
            .text_color(if self.muted { theme::text_faint() } else { theme::text_muted() })
            .child(format!("{}%", (self.volume * 100.0).round()));
        div()
            .flex_1()
            .max_w(px(180.))
            .min_w_0()
            .flex()
            .items_center()
            .child(
                icon_button("mute", name, self.muted, true)
                    .tooltip(tip(if self.muted { "Unmute" } else { "Mute" }, Some("M")))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_mute(cx))),
            )
            .child(self.render_volume_slider(cx))
            .when(!self.narrow, |d| d.child(level))
    }

    fn render_volume_slider(&self, cx: &mut Context<Self>) -> impl IntoElement {
        const H: f32 = 24.;
        let level = if self.muted { 0.0 } else { self.volume as f32 };
        let held = self.drag == Some(Drag::Volume);
        let part = div().absolute().left_0().top_0().h_full().w(relative(level)).rounded(theme::pill());
        div()
            .id("volume")
            .group("volume")
            .relative()
            .flex_1()
            .min_w(px(36.))
            .ml(px(6.))
            .h(px(H))
            .flex()
            .items_center()
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.begin_drag(Drag::Volume, event.position.x, cx);
                }),
            )
            .child(measure(&self.volume_bounds))
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px(4.))
                    .rounded(theme::pill())
                    .bg(theme::track())
                    .child(part.bg(theme::text_muted())),
            )
            .child(knob(level, H, held).group_hover("volume", |s| s.opacity(1.0)))
    }

    fn render_speed(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (rate, open) = (self.rate, self.menu == Some(Menu::Speed));
        let changed = (rate - 1.0).abs() > 1e-6;
        let color = if changed { theme::accent() } else { theme::text_muted() };
        let current = focus::control(div().id("speed"), focus::ring(0., 8.))
            .h(px(30.))
            .px(px(8.))
            .flex()
            .items_center()
            .gap(px(6.))
            .rounded(r(9.))
            .cursor_pointer()
            .font_family(theme::mono_font())
            .text_size(fs(11.5))
            .text_color(color)
            .map(|d| match (open, changed) {
                (true, _) => d.bg(theme::active()),
                (false, true) => d.bg(theme::accent_subtle()),
                (false, false) => d.hover(|s| s.bg(theme::hover()).text_color(theme::text())),
            })
            .when(!open, |d| d.tooltip(tip("Playback speed", Some("[ / ]"))))
            .on_click(cx.listener(|this, _, _, cx| {
                this.toggle_menu(Menu::Speed, cx);
            }))
            .child(icon("speed", 16., color))
            .child(format_rate(rate));

        div().relative().flex_none().child(current).when(open, |d| {
            let menu = Self::menu_keys(menu("speed-menu"), cx);
            let choices = SPEEDS.iter().rev().enumerate().map(|(i, &speed)| {
                let label = if speed == 1.0 { "1× Normal".to_string() } else { format_rate(speed) };
                let row = menu_row(("speed", i), label, Some((speed - rate).abs() < 1e-6), true, None);
                self.menu_choice(1 + i, row).on_click(cx.listener(move |this, _, _, cx| {
                    this.menu = None;
                    this.set_rate(speed, cx);
                }))
            });
            let menu = menu.min_w(px(170.)).child(menu_heading("Playback speed")).children(choices);
            d.child(popover(Anchor::TopLeft, Anchor::BottomLeft, menu))
        })
    }

    /// The sound and subtitle tracks, when there are any to choose from.
    fn render_tracks(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let open = self.menu == Some(Menu::Tracks);
        let shown = self.snap.subtitle_track.is_some();
        let label = if self.snap.subtitle_tracks.is_empty() { "Sound track" } else { "Subtitles and sound" };
        let current = icon_button("tracks", "subtitles", shown || open, true)
            .when(!open, |d| d.tooltip(tip(label, Some("S"))))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_menu(Menu::Tracks, cx)));
        div().relative().flex_none().child(current).when(open, |d| {
            d.child(popover(Anchor::TopLeft, Anchor::BottomLeft, self.render_tracks_menu(cx)))
        })
    }

    fn render_tracks_menu(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let snap = &self.snap;
        let first = subtitles_from(snap.audio_tracks.len());
        let sounds = snap.audio_tracks.iter().enumerate().filter(|_| snap.audio_tracks.len() > 1);
        let sounds: Vec<_> = sounds
            .map(|(i, track)| {
                self.menu_choice(1 + i, menu_row(("sound", i), track.name.clone(), Some(i == snap.audio_track), true, None))
                    .on_click(cx.listener(move |this, _, _, cx| this.set_audio_track(i, cx)))
            })
            .collect();
        let subtitles: Vec<_> = snap
            .subtitle_tracks
            .iter()
            .enumerate()
            .map(|(i, track)| {
                let row = |name: String| menu_row(("subtitles", i), name, Some(snap.subtitle_track == Some(i)), track.readable, None);
                if track.readable {
                    self.menu_choice(first + 2 + i, row(track.name.clone())).on_click(cx.listener(move |this, _, _, cx| this.set_subtitle_track(Some(i), cx)))
                } else {
                    row(format!("{} (pictures, can't be shown)", track.name))
                }
            })
            .collect();
        Self::menu_keys(menu("tracks-menu"), cx)
            .min_w(px(220.))
            .max_w(px(360.))
            .max_h(px(380.))
            .overflow_y_scroll()
            .track_scroll(&self.menu_scroll)
            .when(!sounds.is_empty(), |d| d.child(menu_heading("Sound")).children(sounds).child(menu_separator()))
            .child(menu_heading("Subtitles"))
            .child(
                self.menu_choice(first + 1, menu_row("subtitles-off", "Off", Some(snap.subtitle_track.is_none()), true, None))
                    .on_click(cx.listener(|this, _, _, cx| this.set_subtitle_track(None, cx))),
            )
            .children(subtitles)
            .child(menu_separator())
            .child(
                self.menu_choice(first + 3 + snap.subtitle_tracks.len(), menu_row("subtitles-load", "Load subtitles…", Some(false), true, None))
                    .on_click(cx.listener(|this, _, _, cx| this.prompt_subtitles(cx))),
            )
    }

    fn toggle_menu(&mut self, menu: Menu, cx: &mut Context<Self>) {
        self.menu = (self.menu != Some(menu)).then_some(menu);
        self.menu_at = None;
        cx.notify();
    }

    /// The row at `at` of the open menu: it has the keys while the arrows are on it.
    fn menu_choice(&self, at: usize, row: Stateful<Div>) -> Stateful<Div> {
        if self.menu_at == Some(at) { row.track_focus(&self.menu_focus) } else { row }
    }

    /// While the arrows are in a menu, Tab goes on in it and Esc closes it.
    fn menu_keys(menu: Stateful<Div>, cx: &mut Context<Self>) -> Stateful<Div> {
        menu.on_action(cx.listener(|this, _: &focus::Next, window, cx| _ = this.step_menu(1, window, cx)))
            .on_action(cx.listener(|this, _: &focus::Previous, window, cx| _ = this.step_menu(-1, window, cx)))
            .on_action(cx.listener(|this, _: &focus::Back, _, cx| {
                this.menu = None;
                cx.notify();
            }))
    }

    /// Goes to the next (1) or previous (-1) row of the open menu, round at the
    /// ends. False without a menu: the arrows are the player's then.
    pub(super) fn step_menu(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let rows = match self.menu {
            None => return false,
            Some(Menu::Speed) => (1..=SPEEDS.len()).collect(),
            Some(Menu::Tracks) => {
                let readable: Vec<bool> = self.snap.subtitle_tracks.iter().map(|t| t.readable).collect();
                track_rows(self.snap.audio_tracks.len(), &readable)
            }
        };
        let from = self.menu_at.filter(|_| self.menu_focus.is_focused(window));
        let at = next_row(&rows, from, step);
        self.menu_at = Some(at);
        if self.menu == Some(Menu::Tracks) {
            self.menu_scroll.scroll_to_item(at);
        }
        self.menu_focus.focus(window, cx);
        cx.notify();
        true
    }
}

/// Where the "Subtitles" heading is in the tracks menu: after the sound tracks,
/// their heading and a line, which are there only with a choice of them.
fn subtitles_from(sounds: usize) -> usize {
    if sounds > 1 { sounds + 2 } else { 0 }
}

/// The rows of the tracks menu that can be chosen, counted with everything in it.
fn track_rows(sounds: usize, readable: &[bool]) -> Vec<usize> {
    let first = subtitles_from(sounds);
    let sounds = if sounds > 1 { 1..sounds + 1 } else { 0..0 };
    let subtitles = readable.iter().enumerate().filter(|(_, readable)| **readable).map(|(i, _)| first + 2 + i);
    // "Off" before them; a line and "Load subtitles" after.
    sounds.chain([first + 1]).chain(subtitles).chain([first + 3 + readable.len()]).collect()
}

/// The row after or before `from`, round at the ends. `rows` has at least one.
fn next_row(rows: &[usize], from: Option<usize>, step: isize) -> usize {
    let count = rows.len() as isize;
    let next = match from.and_then(|from| rows.iter().position(|row| *row == from)) {
        Some(at) => at as isize + step,
        None if step > 0 => 0,
        None => count - 1,
    };
    rows[next.rem_euclid(count) as usize]
}

/// A slider's round white knob at `at` (0 to 1) of a slider `height` tall:
/// shown while `held`, and by the caller under the pointer.
pub(super) fn knob(at: f32, height: f32, held: bool) -> Div {
    const SIZE: f32 = 12.;
    div()
        .absolute()
        .top(px((height - SIZE) / 2.))
        .left(relative(at))
        .ml(px(-SIZE / 2.))
        .size(px(SIZE))
        .rounded(theme::pill())
        .bg(gpui::white())
        .border_1()
        .border_color(theme::knob_edge())
        .opacity(if held { 1.0 } else { 0.0 })
}

#[cfg(test)]
mod tests {
    use super::{next_row, track_rows};

    #[test]
    fn arrows_stop_at_what_can_be_chosen() {
        // Sound, A, B, line, Subtitles, Off, 0, 1 (pictures), 2, line, Load.
        let rows = track_rows(2, &[true, false, true]);
        assert_eq!(rows, [1, 2, 5, 6, 8, 10]);
        // One sound track is no choice: Subtitles, Off, line, Load.
        assert_eq!(track_rows(1, &[]), [1, 3]);
        assert_eq!((next_row(&rows, None, 1), next_row(&rows, None, -1)), (1, 10));
        assert_eq!((next_row(&rows, Some(6), 1), next_row(&rows, Some(5), -1)), (8, 2));
        assert_eq!((next_row(&rows, Some(10), 1), next_row(&rows, Some(1), -1)), (1, 10));
    }
}
