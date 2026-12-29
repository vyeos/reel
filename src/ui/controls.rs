//! The playback controls: clip marks (while there are any), the seek bar, and
//! the buttons. Three ways to have them, picked in Settings:
//!
//! - Islands: three of them over the seek bar, which runs along the window's edge
//! - One bar: both rows on a bar of their own
//! - Cinema: both rows right on the picture, which darkens under them

use std::time::Duration;

use gpui::{prelude::*, *};

use super::measure;
use super::seekbar::{bubble, faint};
use crate::engine::Status;
use crate::family::focus;
use crate::family::kit::{
    self, ISLAND_GAP, icon, icon_button, island, menu, menu_heading, menu_row, menu_separator, mono, popover, tip,
};
use crate::family::look::round;
use crate::player::{Drag, Menu, Player, SPEEDS};
use crate::theme::{self, SEEK_H, fs, mono_width, r};
use crate::times::format_rate;

/// Between the window's bottom and the seek bar's hit area, so that the track
/// itself is as far from it as from the sides.
pub(super) const EDGE: f32 = 4.;
/// Between the islands and the seek bar's hit area under them.
pub(super) const SEEK_GAP: f32 = 4.;
/// Between the window's sides and the controls in Cinema.
const CINEMA_SIDE: f32 = 20.;
/// Cinema's volume slider, open.
const VOLUME_W: f32 = 64.;
/// How the speeds lie in their menu.
pub(super) const SPEEDS_IN_ROW: isize = 3;

/// How Play looks.
#[derive(Clone, Copy, PartialEq)]
enum Play {
    /// Wider than the buttons beside it, and filled at rest.
    Wide,
    /// A solid disc.
    Disc,
    /// Only the shape, but large.
    Large,
}

impl Player {
    pub(super) fn render_controls(&self, cx: &mut Context<Self>) -> AnyElement {
        if let Some(edit) = self.crop_edit {
            return self.render_crop_bar(edit, cx);
        }
        if theme::cinema() {
            return self.render_cinema(cx);
        }
        if theme::islands() {
            return self.render_islands(cx);
        }
        let clip = self.clip_row_shown().then(|| self.render_clip_row(cx).mb(px(8.)).into_any_element());
        let rows = clip
            .into_iter()
            .chain([self.render_seek_row(cx).into_any_element(), self.render_buttons(cx).into_any_element()]);
        let bar = div()
            .id("controls")
            .flex()
            .flex_col()
            .px(px(8.))
            .pt(px(4.))
            .pb(px(6.))
            // Over the picture the stage hears it.
            .when(!self.fullscreen, |d| d.on_scroll(cx.listener(|this, event, _, cx| this.scroll_volume(event, cx))))
            .children(rows);
        if !self.fullscreen {
            return bar.flex_none().into_any_element();
        }
        let over = div().absolute().left_0().right_0().bottom_0().occlude().bg(theme::elevated());
        self.fade("controls", over.child(bar).child(self.measure_controls(cx)))
    }

    /// Sound and time, playing, and the tools, each on an island, over a seek
    /// bar as wide as the window. The picture shows, and takes clicks, between them.
    fn render_islands(&self, cx: &mut Context<Self>) -> AnyElement {
        let side = || div().flex_1().flex().min_w_0();
        let sound = island()
            .min_w_0()
            .child(self.render_mute(cx))
            .child(
                div()
                    .id("sound")
                    .w(px(80.))
                    .min_w(px(24.))
                    .flex()
                    .on_hover(cx.listener(|this, on: &bool, _, cx| this.hover_volume(*on, cx)))
                    .child(self.render_volume_slider(cx)),
            )
            .child(self.render_time().ml(px(12.)).mr(px(9.)));
        let tools = island().child(self.render_speed(cx)).children(self.render_tools(cx));
        let row = div()
            .flex()
            .items_center()
            .gap(px(if self.narrow { 6. } else { 8. }))
            .child(side().child(sound))
            .child(island().child(self.render_transport(Play::Disc, cx)))
            // As wide as its buttons at least: the sound gives way first.
            .child(side().min_w(auto()).justify_end().child(tools));
        let seek = theme::over_picture(|| div().h(px(SEEK_H + EDGE)).flex().child(self.render_seek_bar(true, cx)));
        let all = div()
            .absolute()
            .left(px(ISLAND_GAP))
            .right(px(ISLAND_GAP))
            .bottom_0()
            .flex()
            .flex_col()
            .child(self.measure_controls(cx))
            .children(self.render_clip_island(cx))
            .child(row)
            .child(seek.mt(px(SEEK_GAP)).mx(px(-ISLAND_GAP)).occlude());
        self.fade("controls", all)
    }

    /// The seek bar and one row of buttons, with nothing around them.
    fn render_cinema(&self, cx: &mut Context<Self>) -> AnyElement {
        let rows = theme::over_picture(|| {
            let left = div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .child(self.render_transport(Play::Large, cx))
                .child(self.render_cinema_volume(cx))
                .child(self.render_time().min_w_0().overflow_hidden().ml(px(8.)));
            let right = kit::group().child(self.render_speed(cx)).children(self.render_tools(cx));
            div()
                .occlude()
                .text_color(theme::text())
                .child(div().h(px(SEEK_H)).px(px(6.)).flex().child(self.render_seek_bar(true, cx)))
                .child(div().h(px(theme::CINEMA_H)).flex().items_center().gap(px(8.)).child(left).child(right))
        });
        let all = div()
            .absolute()
            .left(px(CINEMA_SIDE))
            .right(px(CINEMA_SIDE))
            .bottom(px(8.))
            .child(self.measure_controls(cx))
            .children(self.render_clip_island(cx))
            .child(rows);
        // The shade reaches higher than the controls and lets clicks through to the picture.
        let height = SEEK_H + theme::CINEMA_H + 110.;
        let shade = div().absolute().left_0().right_0().bottom_0().h(px(height)).bg(shade(180.));
        self.fade("controls", div().absolute().left_0().right_0().bottom_0().child(shade).child(all))
    }

    /// The clip's row, on an island of its own over the other controls.
    fn render_clip_island(&self, cx: &mut Context<Self>) -> Option<Div> {
        let row = self.clip_row_shown().then(|| self.render_clip_row(cx))?;
        let island = island().relative().min_w_0().max_w(px(theme::CLIP_W)).child(row.flex_1().min_w_0());
        Some(div().mb(px(8.)).flex().justify_center().child(island))
    }

    /// "0:15 / 0:30", or only the first where there is little room.
    fn render_time(&self) -> Div {
        let length = self.length();
        // Never narrower than the length, so nothing moves while the time runs.
        let missing = length.chars().count().saturating_sub(self.clock_parts(self.position()).0.chars().count());
        self.render_time_at(self.position())
            .pl(mono_width(missing, 12.) - px(1.))
            .when(!self.folded, |d| d.child(faint(format!("\u{a0}/\u{a0}{length}"))))
    }

    /// What is at the right after the speed: the tracks, the tools and full
    /// screen. The tools are in a menu where there is no room for them.
    fn render_tools(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let tracks = self.has_tracks().then(|| self.render_tracks(cx).into_any_element());
        let tools = if self.folded { vec![self.render_tools_menu(cx).into_any_element()] } else { self.tool_buttons(cx) };
        // What plays, what is done to it, and the window are apart from each other.
        let apart = || kit::divider().into_any_element();
        let screen = self.render_fullscreen(cx).into_any_element();
        tracks.into_iter().chain([apart()]).chain(tools).chain([apart(), screen]).collect()
    }

    fn render_buttons(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let left =
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .child(self.render_volume(cx))
                .child(self.render_speed(cx))
                .when(self.has_tracks(), |d| d.child(self.render_tracks(cx)));
        let right = div()
            .flex_1()
            .flex()
            .justify_end()
            .gap(px(2.))
            .children(self.tool_buttons(cx))
            .child(kit::divider())
            .child(self.render_fullscreen(cx));
        div()
            .h(px(theme::BUTTONS_H))
            .flex()
            .items_center()
            .gap(px(8.))
            .child(left)
            .child(self.render_transport(Play::Wide, cx))
            .child(right)
    }

    fn render_fullscreen(&self, cx: &mut Context<Self>) -> impl IntoElement {
        icon_button("fullscreen", if self.fullscreen { "fullscreen-exit" } else { "fullscreen" }, false, true)
            .tooltip(tip(if self.fullscreen { "Exit full screen" } else { "Full screen" }, Some("F")))
            .on_click(cx.listener(|_, _, window, _| window.toggle_fullscreen()))
    }

    fn rotated(&self) -> String {
        if self.rotation == 0 { "Rotate".to_string() } else { format!("Rotated {}°", self.rotation) }
    }

    /// Clip, rotate, crop and save frame.
    fn tool_buttons(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        vec![
            icon_button("clip", "scissors", self.clip_row_shown(), self.ready())
                .tooltip(tip("Clip", Some("C")))
                .on_click(cx.listener(|this, _, _, cx| this.toggle_clip(cx)))
                .into_any_element(),
            icon_button("rotate", "rotate", self.rotation != 0, true)
                .tooltip(tip(self.rotated(), Some("R")))
                .on_click(cx.listener(|this, _, _, cx| this.rotate(90, cx)))
                .into_any_element(),
            icon_button("crop", "crop", self.crop.is_some(), self.crop_available())
                .tooltip(tip(if self.crop.is_some() { "Cropped" } else { "Crop" }, Some("Shift C")))
                .on_click(cx.listener(|this, _, _, cx| this.toggle_crop(cx)))
                .into_any_element(),
            icon_button("save-frame", "camera", false, self.frame_available())
                .tooltip(tip("Save frame as image", Some("Shift S")))
                .on_click(cx.listener(|this, _, _, cx| this.save_frame(cx)))
                .into_any_element(),
        ]
    }

    /// The same four in a menu, lit while one of them is on.
    fn render_tools_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let open = self.menu == Some(Menu::Tools);
        let on = [self.clip_row_shown(), self.rotation != 0, self.crop.is_some(), false];
        let can = self.tools_available();
        let current = icon_button("tools", "more", open || on.contains(&true), true)
            .when(!open, |d| d.tooltip(tip("Clip, rotate, crop, save frame", None)))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_menu(Menu::Tools, cx)));
        div().relative().flex_none().child(current).when(open, |d| {
            type Act = fn(&mut Player, &mut Context<Player>);
            let tools: [(String, &str, Act); 4] = [
                ("Clip".into(), "C", |this, cx| this.toggle_clip(cx)),
                (self.rotated(), "R", |this, cx| this.rotate(90, cx)),
                ("Crop".into(), "Shift C", |this, cx| this.toggle_crop(cx)),
                ("Save frame as image".into(), "Shift S", |this, cx| this.save_frame(cx)),
            ];
            let rows = tools.into_iter().enumerate().map(|(at, (label, key, act))| {
                let row = menu_row(("tool", at), label, Some(on[at]), can[at], Some(key));
                if !can[at] {
                    return row;
                }
                self.menu_choice(at, row).on_click(cx.listener(move |this, _, _, cx| {
                    this.menu = None;
                    act(this, cx);
                    cx.notify();
                }))
            });
            let rows: Vec<_> = rows.collect();
            let menu = Self::menu_keys(menu("tools-menu"), cx).children(rows);
            d.child(popover(Anchor::TopRight, Anchor::BottomRight, menu))
        })
    }

    /// Which of the tools can be used now, in the order of their menu.
    fn tools_available(&self) -> [bool; 4] {
        [self.ready(), true, self.crop_available(), self.frame_available()]
    }

    fn render_transport(&self, look: Play, cx: &mut Context<Self>) -> impl IntoElement {
        let ready = self.ready();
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
        let play = match look {
            Play::Wide => icon_button("play", name, false, !opening).w(px(44.)).bg(theme::fill()),
            Play::Disc => play_button(name, 30., 16., theme::window(), !opening)
                .rounded_full()
                .mx(px(4.))
                .bg(theme::text())
                .when(!opening, |d| d.hover(|s| s.opacity(0.88))),
            Play::Large => play_button(name, theme::CINEMA_H, 24., theme::text(), !opening)
                .rounded(r(round::CARD))
                .when(!opening, |d| d.hover(|s| s.bg(theme::hover()))),
        };
        let play = play
            .tooltip(tip(label, Some("Space")))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_play(cx)));
        // The large one is the first in its row, the others stand in the middle.
        let (first, middle) = if look == Play::Large { (Some(play), None) } else { (None, Some(play)) };
        kit::group()
            .gap(px(if look == Play::Wide { 4. } else { 2. }))
            .children(first)
            .children(file("file-prev", "Previous", "P", -1, cx))
            .child(
                icon_button("back", "back", false, ready)
                    .tooltip(tip(format!("Back {step} s"), Some("Left")))
                    .on_click(cx.listener(|this, _, _, cx| this.seek_step(-1.0, cx))),
            )
            .children(middle)
            .child(
                icon_button("forward", "forward", false, ready)
                    .tooltip(tip(format!("Forward {step} s"), Some("Right")))
                    .on_click(cx.listener(|this, _, _, cx| this.seek_step(1.0, cx))),
            )
            .children(file("file-next", "Next", "N", 1, cx))
    }

    fn render_mute(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let name = if self.muted || self.volume == 0.0 {
            "volume-off"
        } else if self.volume < 0.5 {
            "volume-low"
        } else {
            "volume"
        };
        icon_button("mute", name, self.muted, true)
            .tooltip(tip(if self.muted { "Unmute" } else { "Mute" }, Some("M")))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_mute(cx)))
    }

    /// Mute, and the slider while the pointer is on them or the volume changes.
    fn render_cinema_volume(&self, cx: &mut Context<Self>) -> impl IntoElement {
        const TURN: Duration = Duration::from_millis(160);
        let open = self.volume_open;
        // `t` is how far open it is. The room around it is for the knob at either end.
        let sized = |el: Div, t: f32| el.w(px((VOLUME_W + 20.) * t)).opacity(t);
        let slider = div().h_full().flex().items_center().overflow_hidden().when(open, |d| {
            d.child(div().flex_none().w(px(VOLUME_W + 12.)).pr(px(6.)).flex().child(self.render_volume_slider(cx)))
        });
        let turning = self.volume_turned.filter(|since| !theme::still() && since.elapsed() < TURN * 2);
        let slider = match turning {
            Some(_) => slider
                .with_animation(
                    ("volume-turn", usize::from(open)),
                    Animation::new(TURN).with_easing(ease_out_quint()),
                    move |el, t| sized(el, if open { t } else { 1. - t }),
                )
                .into_any_element(),
            None => sized(slider, if open { 1. } else { 0. }).into_any_element(),
        };
        div()
            .id("sound")
            .flex_none()
            .ml(px(4.))
            .h(px(30.))
            .flex()
            .items_center()
            .on_hover(cx.listener(|this, on: &bool, _, cx| this.hover_volume(*on, cx)))
            .child(self.render_mute(cx))
            .child(slider)
    }

    /// Mute, the slider, and the level as a number: faint while muted, so it
    /// says what unmuting gives back.
    fn render_volume(&self, cx: &mut Context<Self>) -> impl IntoElement {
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
            .child(self.render_mute(cx))
            .child(self.render_volume_slider(cx))
            .map(|d| if self.narrow { d.pr(px(10.)) } else { d.child(level) })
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
            .min_w(px(if theme::islands() { 18. } else { 36. }))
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
            .on_hover(cx.listener(|this, on: &bool, _, cx| {
                this.slider_hovered = *on;
                cx.notify();
            }))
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
            .child(knob(level, H, 12., held).group_hover("volume", |s| s.opacity(1.0)))
            // One bar has the number beside it.
            .when(self.level_shown() && theme::islands(), |d| {
                let said = if self.muted { "Muted".into() } else { format!("{}%", (self.volume * 100.0).round()) };
                let around = div().w(px(80.)).flex().justify_center().child(bubble().child(said));
                let above = deferred(anchored().anchor(Anchor::BottomCenter).offset(point(px(0.), px(-8.))).child(around));
                d.child(div().absolute().top_0().left(relative(level)).child(above))
            })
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
            .rounded(r(round::ROW))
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
            let choice = |i: usize, speed: f64| {
                let on = (speed - rate).abs() < 1e-6;
                let choice = focus::control(div().id(("speed", i)), focus::ring(0., 0.))
                    .flex_1()
                    .h(px(34.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(r(round::ROW))
                    .cursor_pointer()
                    .font_family(theme::mono_font())
                    .text_size(fs(12.5))
                    .map(|d| match on {
                        true => d.bg(theme::active()).font_weight(FontWeight::MEDIUM),
                        false => d
                            .text_color(theme::text_muted())
                            .hover(|s| s.bg(theme::hover()).text_color(theme::text())),
                    })
                    .active(|s| s.bg(theme::active()))
                    .child(format_rate(speed));
                self.menu_choice(i, choice).on_click(cx.listener(move |this, _, _, cx| {
                    this.menu = None;
                    this.set_rate(speed, cx);
                }))
            };
            let row = SPEEDS_IN_ROW as usize;
            let rows: Vec<_> = SPEEDS
                .chunks(row)
                .enumerate()
                .map(|(at, speeds)| {
                    let speeds = speeds.iter().enumerate().map(|(i, &speed)| choice(at * row + i, speed));
                    div().flex().gap(px(4.)).children(speeds)
                })
                .collect();
            let head = div()
                .flex()
                .items_center()
                .justify_between()
                .pr(px(4.))
                .pb(px(4.))
                .child(menu_heading("Speed"))
                .child(kit::keys("[ / ]"));
            let menu = Self::menu_keys(menu("speed-menu"), cx).w(fs(212.)).gap(px(4.)).child(head).children(rows);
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
            Some(Menu::Speed) => (0..SPEEDS.len()).collect(),
            Some(Menu::Tracks) => {
                let readable: Vec<bool> = self.snap.subtitle_tracks.iter().map(|t| t.readable).collect();
                track_rows(self.snap.audio_tracks.len(), &readable)
            }
            Some(Menu::Tools) => (0..4).filter(|&at| self.tools_available()[at]).collect(),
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

    /// The arrows in the speed menu, which has rows of [`SPEEDS_IN_ROW`]: from the
    /// speed there is now, and no further than the first and the last.
    pub(super) fn step_speeds(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.menu != Some(Menu::Speed) {
            return false;
        }
        let now = SPEEDS.iter().position(|s| (s - self.rate).abs() < 1e-6).unwrap_or(0);
        let from = self.menu_at.filter(|_| self.menu_focus.is_focused(window)).unwrap_or(now);
        let to = from.checked_add_signed(step).filter(|to| *to < SPEEDS.len());
        self.menu_at = Some(to.unwrap_or(from));
        self.menu_focus.focus(window, cx);
        cx.notify();
        true
    }
}

/// Play as a plain square of `size`, with its icon in `color`.
fn play_button(name: &str, size: f32, icon_size: f32, color: Hsla, enabled: bool) -> Stateful<Div> {
    let el = div()
        .id("play")
        .flex_none()
        .size(px(size))
        .flex()
        .items_center()
        .justify_center()
        .child(icon(name, icon_size, color));
    if enabled { focus::control(el, focus::ring(0., 0.)).cursor_pointer() } else { el.opacity(0.35) }
}

/// From nothing to Cinema's darkest, downward at 180° and upward at 0°.
pub(super) fn shade(angle: f32) -> Background {
    let color = theme::cinema_shade();
    linear_gradient(angle, linear_color_stop(color.opacity(0.), 0.), linear_color_stop(color, 1.))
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

/// A slider's round white knob at `at` (0 to 1) of a slider `height` tall.
/// Not `shown`, the caller may still show it under the pointer.
pub(super) fn knob(at: f32, height: f32, size: f32, shown: bool) -> Div {
    div()
        .absolute()
        .top(px((height - size) / 2.))
        .left(relative(at))
        .ml(px(-size / 2.))
        .size(px(size))
        .rounded(theme::pill())
        .bg(gpui::white())
        .border_1()
        .border_color(theme::knob_edge())
        .opacity(if shown { 1.0 } else { 0.0 })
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
