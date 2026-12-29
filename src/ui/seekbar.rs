//! The seek bar between the time and the length, with the clip drawn on it.

use gpui::{prelude::*, *};

use super::controls::{SEEK_GAP, knob};
use super::measure;
use crate::family::kit::{ISLAND_H, mono};
use crate::player::{Drag, Player};
use crate::theme::{self, SEEK_H, mono_width, r};

impl Player {
    pub(super) fn render_seek_row(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (now, length) = (self.clock(self.position()), self.clock(self.snap.duration));
        // As wide as the length to the frame, so the bar stays put while the
        // time runs, and when a pause brings the frames.
        let widest = self.exact(self.snap.duration).chars().count();
        let width = mono_width(widest.max(now.chars().count()), 11.5);
        let time = |text: String| mono(11.5).flex_none().w(width).child(text);
        div()
            .h(px(SEEK_H))
            .px(px(7.))
            .flex()
            .items_center()
            .gap(px(12.))
            .child(time(now))
            .child(self.render_seek_bar(false, cx))
            .child(time(length).text_color(theme::text_faint()).text_right())
    }

    /// `on_picture`: with nothing behind it but the video.
    pub(super) fn render_seek_bar(&self, on_picture: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let duration = self.snap.duration;
        let at = |seconds: f64| (seconds / duration).clamp(0.0, 1.0) as f32;
        let fraction = if duration > 0.0 { at(self.position()) } else { 0.0 };
        let held = self.drag == Some(Drag::Seek);
        let hover = self.seek_hover.filter(|_| duration > 0.0);
        let clip = self.clip.filter(|_| duration > 0.0).map(|range| (at(range.start), at(range.end)));
        let part = |to: f32, color: Hsla| {
            div().absolute().left_0().top_0().h_full().w(relative(to)).rounded(theme::pill()).bg(color)
        };

        div()
            .id("seek")
            .group("seek")
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .items_center()
            .cursor_pointer()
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
            .child(measure(&self.seek_bounds))
            .when_some(clip, |d, (start, end)| {
                // The marked part: a band behind the track.
                d.child(
                    div()
                        .absolute()
                        .top(px(4.))
                        .bottom(px(4.))
                        .left(relative(start))
                        .w(relative(end - start))
                        .rounded(r(4.))
                        .bg(theme::accent().opacity(0.26)),
                )
            })
            .when(on_picture, |d| {
                let edge = div().absolute().left(px(-1.)).right(px(-1.)).top(px(SEEK_H / 2. - 3.)).h(px(6.));
                d.child(edge.rounded(theme::pill()).bg(theme::picture_edge()))
            })
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px(4.))
                    .rounded(theme::pill())
                    .bg(if on_picture { theme::picture_track() } else { theme::track() })
                    .when_some(hover, |d, h| d.child(part(h, theme::active())))
                    .child(part(fraction, theme::accent())),
            )
            .child(knob(fraction, SEEK_H, held).group_hover("seek", |s| s.opacity(1.0)))
            .when_some(clip, |d, (start, end)| {
                // A post at each end of it, over the track and the knob so it can always be grabbed.
                let post = |id: &'static str, at: f32, drag: Drag| {
                    let color = if self.drag == Some(drag) { theme::accent_hover() } else { theme::accent() };
                    div()
                        .id(id)
                        .absolute()
                        .top(px(3.))
                        .bottom(px(3.))
                        .left(relative(at))
                        .ml(px(-2.))
                        .w(px(4.))
                        .rounded(r(2.))
                        .bg(color)
                };
                d.child(post("clip-start-post", start, Drag::ClipStart)).child(post("clip-end-post", end, Drag::ClipEnd))
            })
            .when_some(hover.filter(|_| !held), |d, h| {
                // Centered on the pointer, but never out of the window: the bar may
                // reach nearly to its sides.
                let text = self.clock(h as f64 * duration);
                let half = f32::from(mono_width(text.chars().count(), 11.)) / 2. + 8.;
                let bar = f32::from(self.seek_bounds.get().size.width);
                let at = (h * bar).min(bar + 8. - half).max(half - 8.);
                let time = mono(11.)
                    .px(px(7.))
                    .py(px(2.))
                    .rounded(r(7.))
                    .bg(theme::elevated())
                    .border_1()
                    .border_color(theme::border_strong())
                    .child(text);
                // Over the islands, not on them.
                let up = if on_picture && !theme::cinema() { SEEK_H + SEEK_GAP + ISLAND_H + 6. } else { SEEK_H };
                let around = div().absolute().bottom(px(up)).left(px(at - 50.)).w(px(100.));
                d.child(around.flex().justify_center().child(time))
            })
    }
}
