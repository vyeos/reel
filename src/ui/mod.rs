//! Everything that draws. Each file renders one region of the window:
//!
//! ```text
//! ┌──────────────────────── titlebar ────────────────────────┐
//! │                                                          │
//! │  stage: the picture, or what shows instead of it         │
//! │                                                          │
//! │    ╭─ controls: clipbar, seekbar, then the buttons ─╮    │
//! │    ╰──── (cropbar takes their place while cropping) ╯    │
//! └──────────────────────────────────────────────────────────┘
//! ```
//!
//! The controls float over the stage (an island, or full screen) or take a bar
//! of their own below it. The shared widgets are in [`crate::family::kit`] and
//! the colors in [`crate::theme`]; the rules behind them are in docs/DESIGN.md.

mod ask;
mod clipbar;
mod controls;
mod cropbar;
mod seekbar;
mod stage;
mod titlebar;

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui::{prelude::*, *};

use crate::engine::{Command, Status};
use crate::family::{kit, panel::Page};
use crate::keys::*;
use crate::player::{Answer, Player, VOLUME_STEP};
use crate::theme;

impl Render for Player {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.prepare_frame(window, cx);

        let fullscreen = self.fullscreen;
        let hide_cursor = fullscreen && !self.chrome_visible;
        // A bar of their own, unless nothing is open to control.
        let bar = !self.floating() && !matches!(self.snap.status, Status::Idle);
        let this = cx.entity().downgrade();

        let searching = self.settings_open && self.settings.read(cx).typing();
        kit::window_root("player", &self.focus_handle, window)
            // Under a question or Settings the player's keys are off, but for a few.
            .key_context(if !self.asks.is_empty() {
                "Dialog"
            } else if searching {
                "Searching"
            } else if self.settings_open {
                "Settings"
            } else {
                "Player"
            })
            .when(hide_cursor, |d| d.cursor(CursorStyle::None))
            .on_action(cx.listener(|this, _: &Open, _, cx| this.prompt_open(cx)))
            .on_action(cx.listener(|this, _: &TogglePlay, _, cx| this.toggle_play(cx)))
            .on_action(cx.listener(|this, _: &SeekBack, _, cx| this.seek_step(-1.0, cx)))
            .on_action(cx.listener(|this, _: &SeekForward, _, cx| this.seek_step(1.0, cx)))
            .on_action(cx.listener(|this, _: &VolumeUp, window, cx| {
                if !this.step_menu(-1, window, cx) {
                    this.nudge_volume(VOLUME_STEP, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &VolumeDown, window, cx| {
                if !this.step_menu(1, window, cx) {
                    this.nudge_volume(-VOLUME_STEP, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleMute, _, cx| this.toggle_mute(cx)))
            .on_action(cx.listener(|_, _: &ToggleFullscreen, window, _| window.toggle_fullscreen()))
            .on_action(cx.listener(|this, _: &Escape, window, cx| this.escape(window, cx)))
            .on_action(cx.listener(|this, _: &SpeedUp, _, cx| this.step_rate(1, cx)))
            .on_action(cx.listener(|this, _: &SpeedDown, _, cx| this.step_rate(-1, cx)))
            .on_action(cx.listener(|this, _: &SpeedReset, _, cx| this.set_rate(1.0, cx)))
            .on_action(cx.listener(|this, _: &RotateCw, _, cx| this.rotate(90, cx)))
            .on_action(cx.listener(|this, _: &RotateCcw, _, cx| this.rotate(270, cx)))
            .on_action(cx.listener(|this, _: &ToggleClip, _, cx| this.toggle_clip(cx)))
            .on_action(cx.listener(|this, _: &MarkStart, _, cx| this.mark(false, cx)))
            .on_action(cx.listener(|this, _: &MarkEnd, _, cx| this.mark(true, cx)))
            .on_action(cx.listener(|this, _: &SaveClip, _, cx| this.save_clip(cx)))
            .on_action(cx.listener(|this, _: &TrimFile, _, cx| this.trim_file(cx)))
            .on_action(cx.listener(|this, _: &Confirm, _, cx| this.answer(Answer::First, cx)))
            .on_action(cx.listener(|this, _: &SaveFrame, _, cx| this.save_frame(cx)))
            .on_action(cx.listener(|this, _: &CopyFrame, _, cx| this.copy_frame(cx)))
            .on_action(cx.listener(|this, _: &ToggleCrop, _, cx| this.toggle_crop(cx)))
            .on_action(cx.listener(|this, _: &ApplyCrop, _, cx| this.apply_crop(cx)))
            .on_action(cx.listener(|this, _: &CycleAspect, _, cx| this.cycle_aspect(cx)))
            .on_action(cx.listener(|this, _: &SwapAspect, _, cx| this.swap_aspect(cx)))
            .on_action(cx.listener(|this, _: &FrameStep, _, cx| {
                if this.ready() {
                    this.engine.send(Command::FrameStep);
                    this.snap.paused = true;
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &FrameBack, _, cx| {
                if this.ready() {
                    this.engine.send(Command::FrameBack);
                    this.snap.paused = true;
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &Restart, _, cx| this.restart(cx)))
            .on_action(cx.listener(|this, _: &CloseWindow, window, cx| {
                if this.should_close(window, cx) {
                    window.remove_window();
                }
            }))
            .on_action(cx.listener(|this, _: &NextFile, _, cx| this.step_file(1, cx)))
            .on_action(cx.listener(|this, _: &PreviousFile, _, cx| this.step_file(-1, cx)))
            .on_action(cx.listener(|this, _: &LoadSubtitles, _, cx| this.prompt_subtitles(cx)))
            .on_action(cx.listener(|this, _: &NextSubtitles, _, cx| this.step_subtitles(cx)))
            .on_action(cx.listener(|this, _: &ToggleHelp, _, cx| this.toggle_settings(Page::Shortcuts, cx)))
            .on_action(cx.listener(|this, _: &ToggleSettings, _, cx| this.toggle_settings(Page::Look, cx)))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                // Not under a question: it would be about another file.
                if this.asks.is_empty() {
                    this.open_all(paths.paths(), cx);
                }
            }))
            // Window-wide pointer tracking: drags keep working outside their element.
            .child(
                canvas(
                    |_, _, _| {},
                    move |_, _, window, _| {
                        let on_move = this.clone();
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                            if phase == DispatchPhase::Bubble {
                                on_move.update(cx, |player, cx| player.pointer_moved(event, cx)).ok();
                            }
                        });
                        let on_up = this.clone();
                        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                            if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                                on_up
                                    .update(cx, |player, cx| {
                                        if player.drag.is_some() {
                                            player.end_drag(cx)
                                        }
                                        if player.crop_drag.take().is_some() {
                                            cx.notify();
                                        }
                                    })
                                    .ok();
                            }
                        });
                    },
                )
                .absolute()
                .size_0(),
            )
            .when(!fullscreen, |d| d.child(self.render_titlebar(window, cx)))
            .child(self.render_stage(cx))
            .when(bar, |d| d.child(self.render_controls(cx)))
            .when(self.info_open || self.menu.is_some(), |d| {
                d.child(kit::dismiss_layer().on_any_mouse_down(cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.info_open = false;
                    this.menu = None;
                    cx.notify();
                })))
            })
            .when(self.settings_open, |d| d.child(self.settings.clone()))
            .when_some(self.render_ask(cx), |d, dialog| d.child(dialog))
    }
}

impl Player {
    /// Goes on with frames in memory when the window can't draw the ones on the
    /// graphics card. It finds that out while drawing the first, so it is asked right
    /// after that one: paused, nothing else would draw again.
    #[cfg(windows)]
    fn check_card(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use std::sync::atomic::Ordering;

        if self.card_failed.swap(false, Ordering::Relaxed) {
            self.commands.send(Command::LeaveOnCard(false));
        }
        if !self.card_works && matches!(self.image, Some(crate::shown::Shown::Card { .. })) {
            self.card_works = true;
            let player = cx.weak_entity();
            window.on_next_frame(move |window, _| {
                window.on_next_frame(move |_, cx| {
                    let _ = player.update(cx, |player, cx| {
                        if player.card_failed.load(Ordering::Relaxed) {
                            cx.notify();
                        }
                    });
                });
            });
        }
    }

    /// Per-frame bookkeeping before drawing: freeing replaced frames, whether
    /// the controls are up, and keeping the window title in step.
    fn prepare_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Frames that were replaced are no longer in the scene being built: free
        // their GPU memory, but not yet. A key press draws without presenting,
        // so their upload can still be waiting, and on Linux GPUI panics when a
        // picture goes before its upload. The scene being built is presented by
        // the end of the next tick, and the uploads with it; the one after is safe.
        let retired = std::mem::take(&mut self.retired);
        if !retired.is_empty() {
            window.on_next_frame(move |window, _| {
                window.on_next_frame(move |window, cx| {
                    for image in retired {
                        cx.drop_image(image, Some(window));
                    }
                });
            });
        }
        // Nothing drawn for a second, so nothing playing: what frames are sent to
        // the graphics card through can go (see patches/README.md).
        #[cfg(windows)]
        {
            self._still = Some(cx.spawn(async move |_, cx| {
                let mut wait = 1000;
                loop {
                    cx.background_executor().timer(std::time::Duration::from_millis(wait)).await;
                    if !gpui::release_upload_memory() {
                        break;
                    }
                    wait = 100;
                }
            }));
        }
        #[cfg(windows)]
        self.check_card(window, cx);
        self.image_painted = self.image.is_some();
        self.engine.painted();

        self.keep_chrome(window, cx);
        self.narrow = window.viewport_size().width < theme::fs(660.);

        let title = if self.title.is_empty() { SharedString::from("Reel") } else { self.title.clone() };
        if title != self.window_title {
            window.set_window_title(&title);
            self.window_title = title;
        }
    }

    /// Notes where the floating controls are drawn, and draws again when their
    /// height changed, since what shows above them keeps clear of them.
    fn measure_controls(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (into, this) = (self.controls_bounds.clone(), cx.entity().downgrade());
        let note = move |bounds: Bounds<Pixels>, window: &mut Window, _: &mut App| {
            if into.replace(bounds).size.height != bounds.size.height {
                window.on_next_frame(move |_, cx| {
                    this.update(cx, |_, cx| cx.notify()).ok();
                });
            }
        };
        canvas(note, |_, _, _, _| {}).absolute().top_0().left_0().size_full()
    }

    /// What floats comes and goes with the controls.
    fn fade(&self, id: &'static str, el: Div) -> AnyElement {
        let visible = self.chrome_visible;
        if theme::still() {
            return el.opacity(if visible { 1. } else { 0. }).into_any_element();
        }
        el.with_animation(
            (id, self.chrome_gen),
            Animation::new(Duration::from_millis(180)).with_easing(ease_out_quint()),
            move |el, t| el.opacity(if visible { t } else { 1. - t }),
        )
        .into_any_element()
    }
}

/// Notes where its parent (a positioned box) is drawn.
fn measure(into: &Rc<Cell<Bounds<Pixels>>>) -> impl IntoElement + use<> {
    let into = into.clone();
    canvas(move |bounds, _, _| into.set(bounds), |_, _, _, _| {}).absolute().top_0().left_0().size_full()
}
