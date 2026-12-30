//! The seek bar, the clip drawn on it, and the time under the pointer.

use std::time::Duration;

use gpui::{prelude::*, *};

use super::controls::{EDGE, SEEK_GAP, knob};
use super::measure;
use crate::family::kit::{ISLAND_GAP, ISLAND_H, mono};
use crate::family::look::round;
use crate::player::{Drag, Player};
use crate::theme::{self, LINE, LINE_USED, SEEK_H, fs, mono_width, r};

const KNOB: f32 = 14.;

impl Player {
    /// The bar between the time and the length (One bar).
    pub(super) fn render_seek_row(&self, cx: &mut Context<Self>) -> impl IntoElement {
        // As wide as the length to the frame, so the bar stays put while the
        // time runs, and when a pause brings the frames.
        let width = mono_width(self.exact(self.snap.duration).chars().count(), 12.);
        let length = mono(12.).flex_none().text_color(theme::text_faint()).child(self.length());
        div()
            .h(px(SEEK_H))
            .px(px(7.))
            .flex()
            .items_center()
            .gap(px(12.))
            .child(self.render_time_at(self.position()).w(width))
            .child(self.render_seek_bar(false, cx))
            .child(length)
    }

    /// `on_picture`: with nothing behind it but the video.
    pub(super) fn render_seek_bar(&self, on_picture: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let duration = self.snap.duration;
        let at = |seconds: f64| (seconds / duration).clamp(0.0, 1.0) as f32;
        let fraction = if duration > 0.0 { at(self.position()) } else { 0.0 };
        let held = matches!(self.drag, Some(Drag::Seek | Drag::ClipStart | Drag::ClipEnd));
        let hover = self.seek_hover.filter(|_| duration > 0.0);
        let clip = self.clip.filter(|_| duration > 0.0).map(|range| (at(range.start), at(range.end)));
        let part = |to: f32, color: Hsla| {
            div().absolute().left_0().top_0().h_full().w(relative(to)).rounded(theme::pill()).bg(color)
        };
        // The accent is the clip's while there is one: what has played is only a line then.
        let played = if clip.is_some() { theme::text_muted() } else { theme::accent() };

        let line = div()
            .relative()
            .w_full()
            .rounded(theme::pill())
            .bg(if on_picture { theme::picture_track() } else { theme::track() })
            .when(on_picture, |d| d.shadow(theme::picture_shadow()))
            .when_some(hover.filter(|_| !held), |d, h| d.child(part(h, theme::active())))
            .child(part(fraction, played));

        let bar = div()
            .relative()
            .size_full()
            .flex()
            .items_center()
            .child(measure(&self.seek_bounds))
            .when_some(clip, |d, (start, end)| {
                // The marked part: a band around the line.
                d.child(
                    div()
                        .absolute()
                        .top(px(2.))
                        .bottom(px(2.))
                        .left(relative(start))
                        .w(relative(end - start))
                        .rounded(r(round::CHIP))
                        .bg(theme::accent().opacity(0.3)),
                )
            })
            .child(self.thicken(line))
            .child(knob(fraction, SEEK_H, KNOB, self.seek_used || clip.is_some()))
            .when_some(clip, |d, (start, end)| {
                // A post at each end of it, over the line and the knob so it can always be grabbed.
                let post = |at: f32, drag: Drag| {
                    let color = if self.drag == Some(drag) { theme::accent_hover() } else { theme::accent() };
                    div()
                        .absolute()
                        .top(px(2.))
                        .bottom(px(2.))
                        .left(relative(at))
                        .ml(px(-3.))
                        .w(px(6.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(r(3.))
                        .bg(color)
                        // Something to hold it by.
                        .child(div().w(px(1.5)).h(px(8.)).bg(theme::on_accent().opacity(0.55)))
                };
                d.child(post(start, Drag::ClipStart)).child(post(end, Drag::ClipEnd))
            })
            .when_some(if held { Some(fraction) } else { hover }, |d, h| {
                d.child(self.render_time_bubble(h, on_picture, cx))
            });

        div()
            .id("seek")
            .flex_1()
            .min_w_0()
            .h_full()
            .cursor_pointer()
            // On its own at the bottom it reaches the edges of the window, so that
            // a pointer thrown into a side or a corner is on it.
            .when(on_picture && !theme::cinema(), |d| d.px(px(ISLAND_GAP)).pb(px(EDGE)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.press_seek_bar(event.position.x, cx);
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                let f = Player::fraction_in(this.seek_bounds.get(), event.position.x) as f32;
                if this.seek_hover.is_none_or(|h| (h - f).abs() > 0.001) {
                    this.seek_hover = Some(f);
                    cx.notify();
                }
            }))
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if !*hovered {
                    this.seek_hover = None;
                    cx.notify();
                }
            }))
            .child(bar)
    }

    /// The line as thick as it should be now, growing or shrinking to it for a moment.
    fn thicken(&self, line: Div) -> AnyElement {
        const TURN: Duration = Duration::from_millis(120);
        if self.clip.is_some() {
            return line.h(px(LINE_USED)).into_any_element();
        }
        let used = self.seek_used;
        let (from, to) = if used { (LINE, LINE_USED) } else { (LINE_USED, LINE) };
        if theme::still() || self.seek_turned.is_none_or(|since| since.elapsed() > TURN * 2) {
            return line.h(px(to)).into_any_element();
        }
        line.with_animation(
            ("seek-line", usize::from(used)),
            Animation::new(TURN).with_easing(ease_out_quint()),
            move |el, t| el.h(px(from + (to - from) * t)),
        )
        .into_any_element()
    }

    /// The time at `h` (0 to 1) of the bar, over it, and what the video shows there:
    /// centered on that place, but never out of the window, and clear of the islands
    /// and of the clip's row.
    fn render_time_bubble(&self, h: f32, on_picture: bool, cx: &App) -> Div {
        const PAD: f32 = 5.;
        let (time, frames) = self.clock_parts(f64::from(h) * self.snap.duration);
        let picture = self.preview_size(cx);
        let text = f32::from(mono_width(time.chars().count() + frames.chars().count(), 12.)) + 20.;
        let half = picture.map_or(text, |size| text.max(f32::from(size.width) + PAD * 2. + 2.)) / 2.;
        let bar = self.seek_bounds.get();
        let width = f32::from(bar.size.width);
        let at = (h * width).min(width + 8. - half).max(half - 8.);

        let mut up = if on_picture && !theme::cinema() { SEEK_H + SEEK_GAP + ISLAND_H + 8. } else { SEEK_H + 2. };
        let row = self.clip_bounds.get();
        let (left, right) = (f32::from(row.left() - bar.left()), f32::from(row.right() - bar.left()));
        if self.clip_row_shown() && at + half > left && at - half < right {
            // The row, the island around it, and the space under that.
            up += f32::from(row.size.height) + if theme::islands() { 20. } else { 8. };
        }
        let time = div().flex().child(time).child(faint(frames));
        let said = match picture {
            None => bubble().child(time),
            Some(size) => {
                // Its place is there before it is, so that nothing jumps.
                let corners = r(round::ROW - 2.);
                let still = div().w(size.width).h(size.height).rounded(corners).bg(theme::fill());
                let still = still.children(self.preview(h).map(|picture| {
                    let paint = move |bounds, _, window: &mut Window, _: &mut App| {
                        picture.paint(bounds, Corners::all(corners), window);
                    };
                    canvas(|_, _, _| {}, paint).size_full()
                }));
                bubble()
                    .flex_col()
                    .items_center()
                    .p(px(PAD))
                    .gap(px(3.))
                    .rounded(r(round::CARD))
                    .shadow(theme::float_shadow())
                    .child(still)
                    .child(time)
            }
        };
        let around = div().absolute().bottom(px(up)).left(px(at - half - 30.)).w(px(half * 2. + 60.));
        around.flex().justify_center().child(said)
    }

    /// `seconds` as the clock has them, the frames fainter than the rest.
    pub(super) fn render_time_at(&self, seconds: f64) -> Div {
        let (time, frames) = self.clock_parts(seconds);
        mono(12.).flex().flex_none().whitespace_nowrap().font_weight(FontWeight::MEDIUM).child(time).child(faint(frames))
    }
}

/// The part of a time that is only a detail.
pub(super) fn faint(text: String) -> Div {
    div().flex_none().text_color(theme::text_faint()).font_weight(FontWeight::NORMAL).child(text)
}

/// A value over the slider it belongs to.
pub(super) fn bubble() -> Div {
    div()
        .flex()
        .flex_none()
        .px(px(9.))
        .py(px(3.))
        .rounded(r(round::ROW))
        .bg(theme::elevated())
        .border_1()
        .border_color(theme::border_strong())
        .text_color(theme::text())
        .font_family(theme::mono_font())
        .text_size(fs(12.))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
}
