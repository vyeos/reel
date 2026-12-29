//! Small pictures of moments that aren't playing: over the seek bar, and of the
//! files to go on with on the welcome page. They come from [`Peek`], which has a
//! thread of its own; the files are never read on the UI thread.

use std::path::Path;
use std::sync::Arc;

use gpui::{prelude::*, *};

use super::Player;
use crate::engine::{Frame, Peek, View};
use crate::memory::Unfinished;
use crate::platform;
use crate::prefs::Offer;

/// The most room a picture over the seek bar has.
const ROOM: (f32, f32) = (184., 124.);
/// This much of the seek bar shares a picture.
const APART: f32 = 4.;
/// Pictures kept, so that going back over the bar shows them at once: some 10 MB.
const KEPT: usize = 40;
/// Files to go on with that are offered at once.
const OFFERED: usize = 6;

/// The pictures over the seek bar, of the open file.
#[derive(Default)]
pub(crate) struct Previews {
    peek: Option<Peek>,
    view: View,
    /// The newest last.
    kept: Vec<(u32, Arc<RenderImage>)>,
    /// What is asked for, and who waits for it.
    asked: Option<(u32, Task<()>)>,
    /// The file has none to give.
    none: bool,
}

impl Previews {
    fn peek(&mut self) -> &Peek {
        self.peek.get_or_insert_with(Peek::new)
    }

    /// Forgets the pictures, and lets go of the file.
    pub(super) fn clear(&mut self) {
        self.kept.clear();
        self.asked = None;
        self.none = false;
        if let Some(peek) = &self.peek {
            peek.close();
        }
    }
}

/// A long file that was left in the middle, as the welcome page shows it.
pub(crate) struct GoingOn {
    pub(crate) file: Unfinished,
    pub(crate) picture: Option<Arc<RenderImage>>,
}

impl Player {
    /// The size of the picture over the seek bar, in logical pixels: the video's shape
    /// as it is shown. `None` when there are no pictures.
    pub(crate) fn preview_size(&self, cx: &App) -> Option<Size<Pixels>> {
        let there = self.snap.has_video && self.ready() && self.snap.duration > 0. && !self.previews.none;
        if !(there && self.playback.read(cx).previews) {
            return None;
        }
        let (w, h) = self.shown_bounds();
        // Cropping, the whole picture shows.
        let part = self.crop.filter(|_| self.crop_edit.is_none()).map(|crop| crop.to_shown((w, h), self.rotation));
        let (w, h) = part.map_or((w, h), |part| (part.w.max(1.), part.h.max(1.)));
        let scale = (ROOM.0 / w).min(ROOM.1 / h);
        Some(size(px((w * scale).max(40.)), px((h * scale).max(24.))))
    }

    /// Asks for the picture of where the pointer is on the seek bar, unless it is there.
    pub(crate) fn look_ahead(&mut self, scale: f32, cx: &mut Context<Self>) {
        let fraction = match self.drag {
            Some(super::Drag::Volume) | None => self.seek_hover,
            Some(_) => Some((self.position() / self.snap.duration.max(0.001)) as f32),
        };
        let (Some(fraction), Some(_)) = (fraction, self.preview_size(cx)) else { return };
        let Some(source) = self.source.clone() else { return };
        let view = View {
            room: ((ROOM.0 * scale) as u32, (ROOM.1 * scale) as u32),
            crop: self.crop.filter(|_| self.crop_edit.is_none()),
            rotation: self.rotation,
            ..View::default()
        };
        if view != self.previews.view {
            self.previews.view = view;
            self.previews.kept.clear();
            self.previews.asked = None;
        }
        let slots = (f32::from(self.seek_bounds.get().size.width) / APART).max(1.);
        let slot = (fraction.clamp(0., 1.) * slots) as u32;
        let asked = self.previews.asked.as_ref().is_some_and(|(there, _)| *there == slot);
        if asked || self.previews.kept.iter().any(|(there, _)| *there == slot) {
            return;
        }
        let at = f64::from((slot as f32 + 0.5) / slots) * self.snap.duration;
        let answer = self.previews.peek().ask(&source, at, view);
        let task = cx.spawn(async move |this, cx| {
            let frame = answer.recv_async().await.ok().and_then(render_image);
            this.update(cx, |player, cx| {
                let previews = &mut player.previews;
                match frame {
                    Some(image) => {
                        if previews.kept.len() >= KEPT {
                            previews.kept.remove(0);
                        }
                        previews.kept.push((slot, image));
                    }
                    // Not even one: the format can't be read this way.
                    None => previews.none = previews.kept.is_empty(),
                }
                cx.notify();
            })
            .ok();
        });
        self.previews.asked = Some((slot, task));
    }

    /// The picture for a place on the seek bar (0 to 1), or while that is on its way
    /// the nearest there is.
    pub(crate) fn preview(&self, fraction: f32) -> Option<Arc<RenderImage>> {
        let slot = fraction * f32::from(self.seek_bounds.get().size.width) / APART;
        let away = |at: u32| (at as f32 + 0.5 - slot).abs();
        let nearest = self.previews.kept.iter().min_by(|a, b| away(a.0).total_cmp(&away(b.0)));
        nearest.map(|(_, image)| image.clone())
    }

    // ----- files to go on with ------------------------------------------------

    /// Makes that list anew when Settings has it another way.
    pub(super) fn offer_changed(&mut self, cx: &mut Context<Self>) {
        let playback = self.playback.read(cx);
        let offer = if playback.resume { playback.offer } else { Offer::Nothing };
        if self.source.is_none() && self.offered != offer {
            self.offered = offer;
            self.list_unfinished(cx);
        }
    }

    /// Lists the long files that were left in the middle, and gets a picture of each:
    /// one after the other, once it is clear that no file is opened right away.
    fn list_unfinished(&mut self, cx: &mut Context<Self>) {
        let (offer, scale) = (self.offered, self.scale);
        self.unfinished_task = None;
        if offer == Offer::Nothing {
            self.unfinished.clear();
            return;
        }
        let there = self.memory.unfinished();
        self.unfinished_task = Some(cx.spawn(async move |this, cx| {
            // Not on this thread: a drive may be asleep, or gone.
            let there = cx.background_executor().spawn(async move {
                let there = there.into_iter().filter(|file| file.path.is_file());
                there.take(OFFERED).collect::<Vec<_>>()
            });
            let there = there.await;
            let listed = this.update(cx, |player, cx| {
                player.unfinished = there.iter().map(|file| GoingOn { file: file.clone(), picture: None }).collect();
                cx.notify();
            });
            if listed.is_err() || offer != Offer::Pictures {
                return;
            }
            for file in there {
                let path = file.path.clone();
                let near = cx.background_executor().spawn(async move { platform::is_at_hand(&path) });
                if !near.await {
                    continue;
                }
                let answer = this.update(cx, |player, _| {
                    let room = ((CARD_PICTURE.0 * scale) as u32, (CARD_PICTURE.1 * scale) as u32);
                    let view = View { room, fill: true, ..View::default() };
                    let nothing_open = player.source.is_none();
                    nothing_open.then(|| player.previews.peek().ask(&file.path, file.seconds, view))
                });
                let Ok(Some(answer)) = answer else { return };
                let Some(image) = answer.recv_async().await.ok().and_then(render_image) else { continue };
                let added = this.update(cx, |player, cx| {
                    if let Some(shown) = player.unfinished.iter_mut().find(|shown| shown.file.path == file.path) {
                        shown.picture = Some(image);
                        cx.notify();
                    }
                });
                if added.is_err() {
                    return;
                }
            }
        }));
    }

    /// Takes a file off the welcome page. It starts from the beginning then.
    pub(crate) fn forget_unfinished(&mut self, path: &Path, cx: &mut Context<Self>) {
        self.memory.forget(path);
        self.unfinished.retain(|shown| shown.file.path != path);
        cx.notify();
    }
}

/// The picture on a card of the welcome page, in logical pixels.
pub(crate) const CARD_PICTURE: (f32, f32) = (256., 144.);

fn render_image(frame: Frame) -> Option<Arc<RenderImage>> {
    let buffer = image::RgbaImage::from_raw(frame.width, frame.height, frame.data)?;
    Some(Arc::new(RenderImage::new([image::Frame::new(buffer)])))
}
