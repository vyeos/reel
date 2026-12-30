//! Small pictures of moments that aren't playing: over the seek bar, and of the
//! files to go on with on the welcome page. They come from [`Peek`], which has a
//! thread of its own; the files are never read on the UI thread.

use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{prelude::*, *};

use super::Player;
use crate::engine::{Frame, Peek, View};
use crate::gpu_image::GpuImage;
use crate::memory::Unfinished;
use crate::platform;
use crate::prefs::Offer;

/// The most room a picture over the seek bar has.
const ROOM: (f32, f32) = (184., 124.);
/// This much of the seek bar shares a picture.
const APART: f32 = 4.;
/// What the pictures that are kept may take, so that going back over the bar shows them
/// at once: some 80 of a wide video, or 20 on a screen at 200%.
const KEPT_BYTES: usize = 6 << 20;
/// How long they stay once the pointer has left the bar.
const KEPT_FOR: Duration = Duration::from_secs(10);
/// Files to go on with that are offered at once.
const OFFERED: usize = 6;

/// The pictures over the seek bar, of the open file.
#[derive(Default)]
pub(crate) struct Previews {
    peek: Option<Peek>,
    view: View,
    kept: Kept<Rc<GpuImage>>,
    /// What is asked for, and who waits for it.
    asked: Option<(u32, Task<()>)>,
    /// The file has none to give.
    none: bool,
    /// The bar isn't used: they go when this is done.
    leaving: Option<Task<()>>,
}

/// Pictures by their place on the seek bar, the newest last.
struct Kept<T>(Vec<(u32, usize, T)>);

impl<T> Default for Kept<T> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<T> Kept<T> {
    /// Adds one that takes `bytes`. The oldest go once all together take more than
    /// `room`, but never the new one.
    fn add(&mut self, slot: u32, bytes: usize, picture: T, room: usize) {
        self.0.push((slot, bytes, picture));
        let mut all: usize = self.0.iter().map(|(_, bytes, _)| bytes).sum();
        let mut gone = 0;
        while all > room && gone + 1 < self.0.len() {
            all -= self.0[gone].1;
            gone += 1;
        }
        self.0.drain(..gone);
    }

    fn has(&self, slot: u32) -> bool {
        self.0.iter().any(|(there, ..)| *there == slot)
    }

    /// The one for a place, or the nearest to it.
    fn nearest(&self, slot: f32) -> Option<&T> {
        let away = |at: u32| (at as f32 + 0.5 - slot).abs();
        self.0.iter().min_by(|a, b| away(a.0).total_cmp(&away(b.0))).map(|(_, _, picture)| picture)
    }
}

impl Previews {
    fn peek(&mut self) -> &Peek {
        self.peek.get_or_insert_with(Peek::new)
    }

    /// Forgets the pictures, and lets go of the file.
    pub(super) fn clear(&mut self) {
        self.forget();
        self.none = false;
        if let Some(peek) = &self.peek {
            peek.close();
        }
    }

    fn forget(&mut self) {
        self.kept.0.clear();
        self.asked = None;
        self.leaving = None;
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

    /// Lets go of the pictures a while after the seek bar was used last.
    pub(crate) fn look_away(&mut self, cx: &mut Context<Self>) {
        if self.previews.kept.0.is_empty() || self.previews.leaving.is_some() {
            return;
        }
        self.previews.leaving = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(KEPT_FOR).await;
            this.update(cx, |player, cx| {
                player.previews.forget();
                // With its thread. The next picture starts another.
                player.previews.peek = None;
                // Their textures go with the next frame.
                cx.notify();
            })
            .ok();
        }));
    }

    /// Keeps the pictures on the graphics card that this frame doesn't show. Part of
    /// every frame.
    pub(crate) fn hold_previews(&self) -> Option<impl IntoElement + use<>> {
        let kept: Vec<_> = self.previews.kept.0.iter().map(|(_, _, picture)| picture.clone()).collect();
        let hold = move |_, _, window: &mut Window, _: &mut App| kept.iter().for_each(|picture| picture.hold(window));
        (!self.previews.kept.0.is_empty()).then(|| canvas(|_, _, _| {}, hold).absolute().size_0())
    }

    /// Asks for the picture of where the pointer is on the seek bar, unless it is there.
    pub(crate) fn look_ahead(&mut self, scale: f32, cx: &mut Context<Self>) {
        self.previews.leaving = None;
        self.previews.kept.0.retain(|(_, _, picture)| !picture.is_lost());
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
            self.previews.kept.0.clear();
            self.previews.asked = None;
        }
        let slots = (f32::from(self.seek_bounds.get().size.width) / APART).max(1.);
        let slot = (fraction.clamp(0., 1.) * slots) as u32;
        let asked = self.previews.asked.as_ref().is_some_and(|(there, _)| *there == slot);
        if asked || self.previews.kept.has(slot) {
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
                        let picture = GpuImage::new(image);
                        previews.kept.add(slot, picture.bytes, Rc::new(picture), KEPT_BYTES);
                    }
                    // Not even one: the format can't be read this way.
                    None => previews.none = previews.kept.0.is_empty(),
                }
                cx.notify();
            })
            .ok();
        });
        self.previews.asked = Some((slot, task));
    }

    /// The picture for a place on the seek bar (0 to 1), or while that is on its way
    /// the nearest there is.
    pub(crate) fn preview(&self, fraction: f32) -> Option<Rc<GpuImage>> {
        let slot = fraction * f32::from(self.seek_bounds.get().size.width) / APART;
        self.previews.kept.nearest(slot).cloned()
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

#[cfg(test)]
mod tests {
    use super::Kept;

    #[test]
    fn pictures_are_kept_by_what_they_take() {
        let mut kept = Kept::default();
        assert_eq!(kept.nearest(3.), None);
        for slot in 0..5 {
            kept.add(slot, 10, slot, 30);
        }
        assert_eq!(kept.0.iter().map(|(slot, ..)| *slot).collect::<Vec<_>>(), [2, 3, 4], "the newest");
        assert!(kept.has(4) && !kept.has(1));
        // A larger one takes the place of several.
        kept.add(9, 20, 9, 30);
        assert_eq!(kept.0.iter().map(|(slot, ..)| *slot).collect::<Vec<_>>(), [4, 9]);
        // The new one stays, however large.
        kept.add(7, 100, 7, 30);
        assert_eq!(kept.0.len(), 1);
        kept.add(20, 10, 20, 200);
        assert_eq!((kept.nearest(8.), kept.nearest(15.)), (Some(&7), Some(&20)));
    }
}
