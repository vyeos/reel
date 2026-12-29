//! The stage: the picture, or what shows instead of it (nothing open, opening,
//! an error, only sound), and what floats over it.

use std::time::Duration;

use gpui::{prelude::*, *};

use super::cropbar::{crop_area, handle_cursor, paint_crop};
use crate::crop::Handle;
use crate::engine::{Command, Status};
use crate::family::kit::{self, ISLAND_GAP, ISLAND_H, Kind, button, hint, icon, mono};
use crate::family::look::round;
use crate::family::menu;
use crate::keys::{
    COPY_KEYS, CopyFrame, LoadSubtitles, NextFile, OPEN_KEYS, Open, PreviousFile, RotateCw, SETTINGS_KEYS, SaveFrame,
    ToggleClip, ToggleCrop, ToggleFullscreen, ToggleHelp, TogglePlay, ToggleSettings,
};
use crate::player::{CropDrag, FLASH_FOR, Player, SOUGHT_FOR, Sought, crop_to_screen};
use crate::theme::{self, fs, r};
use crate::times::format_time;

impl Player {
    pub(super) fn render_stage(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let commands = self.commands.clone();
        let viewport = self.viewport.clone();
        let image = self.image.clone();
        let picture = self.picture.clone();
        let editing = self.crop_edit.map(|e| (e.rect, self.shown_bounds()));
        let controls = self.controls_bounds.clone();
        let (floating, fullscreen) = (self.floating(), self.fullscreen);
        let cursor = match (self.crop_drag, self.crop_edit) {
            (Some(CropDrag::Resize { handle: Handle::Move, .. }), _) => CursorStyle::ClosedHand,
            (Some(CropDrag::Resize { handle, .. }), _) => handle_cursor(handle),
            (Some(CropDrag::New { .. }), _) => CursorStyle::Crosshair,
            (None, Some(_)) => self.crop_hover.map_or(CursorStyle::Crosshair, handle_cursor),
            (None, None) => CursorStyle::Arrow,
        };

        div()
            .id("stage")
            .group("stage")
            // Only here while cropping: it would win over the hidden cursor of full screen.
            .when(editing.is_some(), |d| d.cursor(cursor))
            // Not under Settings: Enter there doesn't mean Apply.
            .when(editing.is_some() && !self.settings_open, |d| d.key_context("Crop"))
            // Focus lives on the stage, not the window root: GPUI marks mouse-downs inside a
            // focusable element as handled, which on Windows would swallow the title bar's
            // non-client press and stop the OS from dragging the window.
            .track_focus(&self.focus_handle)
            .relative()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            // With no picture to show, the window's own background.
            .when(!matches!(self.snap.status, Status::Idle | Status::Error(_)), |d| d.bg(theme::stage()))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    if this.crop_edit.is_some() {
                        this.crop_press(event, cx);
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    // Cropping, a press belongs to the crop.
                    if this.crop_edit.is_none() {
                        menu::show(event.position, this.menu_items(), window, cx);
                    }
                }),
            )
            .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                // GPUI also "clicks" a focused element on Space/Enter key-up. Space
                // already toggles playback through its binding; don't toggle twice.
                // In crop mode a click belongs to the crop.
                if event.is_keyboard() || !this.ready() || this.crop_edit.is_some() {
                    return;
                }
                this.toggle_play(cx);
                if event.click_count() == 2 {
                    window.toggle_fullscreen();
                }
            }))
            .on_scroll(cx.listener(|this, event, _, cx| this.scroll_volume(event, cx)))
            // The picture is painted straight into a letterboxed rect: no image element, no
            // layout pass per frame. Prepaint also reports the on-screen size so the decoder
            // scales frames to exactly what is shown.
            .child(
                canvas(
                    move |bounds, window, _| {
                        let scale = window.scale_factor();
                        let w = (f32::from(bounds.size.width) * scale).round() as u32;
                        let h = (f32::from(bounds.size.height) * scale).round() as u32;
                        if viewport.get() != (w, h) {
                            viewport.set((w, h));
                            commands.send(Command::SetViewport(w, h));
                        }
                    },
                    move |bounds, _, window, _| {
                        if let Some(image) = image {
                            let area = if editing.is_some() {
                                // The controls were measured in this frame's prepaint, before this paints.
                                crop_area(bounds, floating.then(|| controls.get()), fullscreen)
                            } else {
                                bounds
                            };
                            let rect = letterbox(area, image.size());
                            picture.set(rect);
                            image.paint(rect, window);
                            if let Some((crop, shown)) = editing {
                                paint_crop(window, rect, crop_to_screen(crop, rect, shown));
                            }
                        }
                    },
                )
                .absolute()
                .size_full(),
            )
            .map(|d| match &self.snap.status {
                Status::Idle => d.child(self.render_welcome(window, cx)),
                Status::Loading => d.child(self.render_loading()),
                Status::Error(message) => d.child(self.render_error(message.clone(), cx)),
                Status::Ready if !self.snap.has_video => d.child(self.render_audio_only()),
                Status::Ready => d,
            })
            .when_some(self.flash, |d, name| d.child(render_flash(name, self.flash_gen)))
            .when_some(self.sought.filter(|_| editing.is_none()), |d, sought| {
                d.child(self.render_sought(sought))
            })
            .when_some(self.snap.subtitle.clone().filter(|_| editing.is_none() && self.ready()), |d, text| {
                d.child(self.render_subtitle(&text))
            })
            .map(|d| {
                // Below the title in full screen, and one below the other.
                let top = if fullscreen { ISLAND_GAP + ISLAND_H } else { 0. };
                let below = if self.resumed.is_some() { ISLAND_GAP + ISLAND_H } else { 0. };
                let at = |top: f32| div().absolute().top(px(top)).left_0().right_0();
                d.when_some(self.resumed, |d, from| d.child(at(top).child(self.render_resumed(from, cx))))
                    .when_some(self.osd.clone(), |d, text| d.child(at(top + below).child(kit::osd(text, self.osd_gen))))
            })
            .when(fullscreen, |d| d.child(self.render_title_overlay(cx)))
            .when(floating && self.has_controls(), |d| d.child(self.render_controls(cx)))
            .child(
                // A file held over the window.
                div()
                    .absolute()
                    .inset_0()
                    .p(px(ISLAND_GAP))
                    .opacity(0.)
                    .group_drag_over::<ExternalPaths>("stage", |s| s.opacity(1.))
                    .child(
                        div()
                            .size_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(r(round::PANEL))
                            .border_2()
                            .border_color(theme::accent())
                            .bg(theme::accent_subtle())
                            .child(kit::island().px(px(16.)).font_weight(FontWeight::MEDIUM).child("Drop to open")),
                    ),
            )
    }

    /// The right-click menu: what the controls do, for when they are hidden.
    fn menu_items(&self) -> Vec<menu::Item> {
        let open = menu::action("Open file", Open).keys(OPEN_KEYS);
        let settings = menu::action("Settings", ToggleSettings).keys(SETTINGS_KEYS);
        let shortcuts = menu::action("Shortcuts", ToggleHelp).keys("?");
        let Some(path) = self.source.clone() else { return vec![open, settings, shortcuts] };
        let (ready, video) = (self.ready(), self.frame_available());
        let mut items = vec![
            menu::action(if self.playing() { "Pause" } else { "Play" }, TogglePlay).keys("Space").enabled(ready),
        ];
        if self.files.len() > 1 {
            items.push(menu::action("Next file", NextFile).keys("N"));
            items.push(menu::action("Previous file", PreviousFile).keys("P"));
        }
        items.extend([
            menu::separator(),
            menu::action("Load subtitles…", LoadSubtitles).enabled(ready),
            menu::action("Clip", ToggleClip).keys("C").enabled(ready && !self.busy()),
            menu::action("Crop", ToggleCrop).keys("Shift C").enabled(self.crop_available()),
            menu::action("Rotate", RotateCw).keys("R").enabled(video),
            menu::action("Copy frame", CopyFrame).keys(COPY_KEYS).enabled(video),
            menu::action("Save frame as image", SaveFrame).keys("Shift S").enabled(video),
            menu::separator(),
            menu::action(if self.fullscreen { "Exit full screen" } else { "Full screen" }, ToggleFullscreen).keys("F"),
            menu::item(kit::SHOW_IN_FOLDER, move |_, cx| cx.reveal_path(&path)),
            menu::separator(),
            open,
            settings,
            shortcuts,
        ]);
        items
    }

    /// The stage less what the floating controls cover.
    fn clear_of_controls(&self) -> Div {
        let gap = px(if theme::islands() { ISLAND_GAP } else { 0. });
        let bottom = if self.floating() && self.has_controls() { self.controls_bounds.get().size.height + gap } else { px(0.) };
        div().absolute().top_0().left_0().right_0().bottom(bottom)
    }

    /// Says that a long video goes on where it was left, and offers the start.
    fn render_resumed(&self, from: f64, cx: &mut Context<Self>) -> impl IntoElement {
        let said = format!("Resumed at {}", format_time(from, self.snap.duration));
        let island = kit::island()
            .occlude()
            .gap(px(4.))
            .child(div().px(px(8.)).text_size(fs(12.5)).font_weight(FontWeight::MEDIUM).child(said))
            .child(
                button("start-over", "Start over", Kind::Plain, true)
                    .child(hint("Home", Kind::Plain))
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.restart(cx);
                    })),
            );
        div().absolute().top(px(ISLAND_GAP)).left_0().right_0().flex().justify_center().child(island)
    }

    /// How far the arrow keys went and where that is, at the side they went to.
    fn render_sought(&self, sought: Sought) -> impl IntoElement {
        let back = sought.by < 0.;
        let arrow = icon(if back { "back" } else { "forward" }, 26., theme::on_badge());
        let far = div()
            .text_size(fs(15.))
            .line_height(fs(20.))
            .font_weight(FontWeight::SEMIBOLD)
            .child(format!("{} s", sought.by.abs().round()));
        let place = mono(11.5)
            .line_height(fs(16.))
            .text_color(theme::on_badge().opacity(0.72))
            .child(format_time(sought.to, self.snap.duration));
        let badge = div()
            .min_w(fs(96.))
            .px(px(16.))
            .pt(px(12.))
            .pb(px(12.))
            .flex()
            .flex_col()
            .items_center()
            .rounded(r(round::PANEL))
            .bg(theme::badge())
            .text_color(theme::on_badge())
            .child(arrow.mb(px(3.)))
            .child(far)
            .child(place);
        let badge = if theme::still() {
            badge.into_any_element()
        } else {
            // There at once and for as long as it takes to read, then gone.
            const FADE: f32 = 0.25;
            let fade = Animation::new(SOUGHT_FOR);
            badge
                .with_animation(("sought", self.sought_gen), fade, |el, t| el.opacity(((1. - t) / FADE).min(1.)))
                .into_any_element()
        };
        // Clear of the middle, where Play and Pause show, and of what is looked at there.
        let side = div().absolute().top_0().bottom_0().w(relative(0.36)).flex().items_center().justify_center();
        if back { side.left_0().child(badge) } else { side.right_0().child(badge) }
    }

    /// What is said, at the bottom of the picture, and over the controls while they show.
    fn render_subtitle(&self, text: &str) -> impl IntoElement {
        let height = f32::from(self.picture.get().size.height);
        let size = (height * 0.045).clamp(15., 44.);
        let controls = self.floating() && self.chrome_visible;
        let above = if controls { f32::from(self.controls_bounds.get().size.height) + ISLAND_GAP * 2. } else { 0. };
        let lines = text.lines().map(|line| {
            div()
                .px(px(size * 0.4))
                .text_center()
                .bg(theme::subtitle_backing())
                .rounded(r(size * 0.2))
                .text_color(gpui::white())
                .child(SharedString::from(line.to_string()))
        });
        div()
            .absolute()
            .left_0()
            .right_0()
            .bottom(px(above.max(height * 0.05)))
            .px(px(24.))
            .flex()
            .flex_col()
            .items_center()
            .text_size(px(size))
            .line_height(relative(1.3))
            .font_weight(FontWeight::MEDIUM)
            .children(lines)
    }

    /// The line along the top, and words only when it takes a while.
    fn render_loading(&self) -> impl IntoElement {
        const WORDS_AFTER: f32 = 0.6;
        let words = kit::one_line(format!("Opening {}", self.title))
            .text_color(theme::text_muted())
            .with_animation("opening", Animation::new(Duration::from_millis(900)), |el, t| {
                el.opacity(((t - WORDS_AFTER) / (1. - WORDS_AFTER)).max(0.))
            });
        div()
            .absolute()
            .inset_0()
            .child(kit::loading_line())
            .child(self.clear_of_controls().flex().items_center().justify_center().p(px(24.)).child(words))
    }

    fn render_error(&self, message: String, cx: &mut Context<Self>) -> impl IntoElement {
        let open = button("open-other", "Open another file", Kind::Primary, true)
            .child(hint(OPEN_KEYS, Kind::Primary))
            .on_click(cx.listener(|this, _, _, cx| this.prompt_open(cx)));
        // The one after it may well play.
        let next = (self.files.len() > 1).then(|| {
            button("skip-file", "Next file", Kind::Plain, true)
                .child(hint("N", Kind::Plain))
                .on_click(cx.listener(|this, _, _, cx| this.step_file(1, cx)))
        });
        let actions = div().flex().gap(px(8.)).child(open).children(next);
        kit::error_state("Can't play this file", self.title.clone(), message, actions)
    }

    fn render_audio_only(&self) -> impl IntoElement {
        let mark = div()
            .size(px(104.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(r(round::PANEL))
            .bg(theme::fill())
            .child(icon("volume", 40., theme::text_muted()));
        let name = kit::one_line(self.title.clone())
            .mt(px(14.))
            .max_w_full()
            .text_size(fs(18.))
            .line_height(px(26.))
            .font_weight(FontWeight::SEMIBOLD);
        self.clear_of_controls().flex().items_center().justify_center().p(px(24.)).child(
            div()
                .w_full()
                .max_w(px(460.))
                .flex()
                .flex_col()
                .items_center()
                .child(mark)
                .child(name)
                .child(div().mt(px(2.)).text_color(theme::text_faint()).child(format!("Sound only  ·  {}", self.length()))),
        )
    }
}

/// Play or Pause for a moment in the middle of the picture, as an answer to a click
/// there. It doesn't stay: a video is often paused to look at the picture.
fn render_flash(name: &'static str, generation: usize) -> impl IntoElement {
    let badge = div()
        .size(px(72.))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(theme::badge())
        .child(icon(name, 30., theme::on_badge()));
    let badge = if theme::still() {
        badge.into_any_element()
    } else {
        // There at once, and gone slowly.
        let fade = Animation::new(FLASH_FOR).with_easing(ease_in_out);
        badge
            .with_animation(("flash", generation), fade, |el, t| el.size(px(72. + 12. * t)).opacity(1. - t * t))
            .into_any_element()
    };
    div().absolute().inset_0().flex().items_center().justify_center().child(badge)
}

/// The largest rect with the frame's aspect ratio that fits in `bounds`, centered.
fn letterbox(bounds: Bounds<Pixels>, frame: Size<DevicePixels>) -> Bounds<Pixels> {
    let (fw, fh) = (frame.width.0.max(1) as f32, frame.height.0.max(1) as f32);
    let (bw, bh) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    let scale = (bw / fw).min(bh / fh);
    let (w, h) = (fw * scale, fh * scale);
    Bounds::new(
        point(bounds.origin.x + px((bw - w) / 2.0), bounds.origin.y + px((bh - h) / 2.0)),
        size(px(w), px(h)),
    )
}
