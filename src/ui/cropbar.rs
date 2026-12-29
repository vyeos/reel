//! Crop mode: its controls, which stand in for the playback ones, and the
//! frame drawn over the picture.

use gpui::{prelude::*, *};

use crate::crop::{Aspect, Handle, Rect};
use crate::family::kit::{self, ISLAND_GAP, ISLAND_H, Kind, button, group, icon_button, mono, segment, segments, tip};
use crate::player::{CropEdit, Player};
use crate::theme::{self, mono_width};

/// Space around the picture, so the handles at its edges stay reachable.
const INSET: f32 = 28.;

impl Player {
    /// Aspect ratios, the crop's size, then Cancel and Apply, as in Still.
    pub(super) fn render_crop_bar(&self, edit: CropEdit, cx: &mut Context<Self>) -> AnyElement {
        let turns = !matches!(edit.aspect, Aspect::Free | Aspect::Square);
        let ratios = group()
            .gap(px(4.))
            .child(segments().children(Aspect::ALL.iter().map(|&aspect| {
                segment(SharedString::from(format!("aspect-{aspect:?}")), aspect.label(edit.portrait), edit.aspect == aspect)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let portrait = this.crop_edit.is_some_and(|e| e.portrait);
                        this.set_aspect(aspect, portrait, cx);
                    }))
            })))
            .child(
                icon_button("aspect-swap", "swap", false, turns)
                    .tooltip(tip("Portrait / landscape", Some("X")))
                    .on_click(cx.listener(|this, _, _, cx| this.swap_aspect(cx))),
            );
        let size = group()
            .child(
                mono(12.)
                    .px(px(6.))
                    .min_w(mono_width(13, 12.))
                    .text_center()
                    .child(format!("{} × {}", edit.rect.w.round(), edit.rect.h.round())),
            )
            .child(
                button("crop-reset", "Full frame", Kind::Quiet, true)
                    .tooltip(tip("Keep the whole picture", None))
                    .on_click(cx.listener(|this, _, _, cx| this.reset_crop(cx))),
            );
        let done = group()
            .gap(px(6.))
            .child(
                button("crop-cancel", "Cancel", Kind::Plain, true)
                    .tooltip(tip("Leave the crop as it was", Some("Esc")))
                    .on_click(cx.listener(|this, _, _, cx| this.cancel_crop(cx))),
            )
            .child(
                button("crop-apply", "Apply", Kind::Primary, true)
                    .tooltip(tip("Crop the picture to the frame", Some("Enter")))
                    .on_click(cx.listener(|this, _, _, cx| this.apply_crop(cx))),
            );
        kit::dock(vec![ratios.into_any_element(), size.into_any_element(), done.into_any_element()], self.fullscreen)
            .when(self.floating(), |d| d.child(self.measure_controls(cx)))
            .into_any_element()
    }
}

/// Where the picture goes in crop mode: clear of the stage's edges, of the
/// `controls` when they float over it, and of the title in full screen.
pub(super) fn crop_area(stage: Bounds<Pixels>, controls: Option<Bounds<Pixels>>, fullscreen: bool) -> Bounds<Pixels> {
    let top = stage.top() + px(if fullscreen { ISLAND_GAP * 2. + ISLAND_H } else { INSET });
    let bottom = match controls {
        Some(controls) => controls.top() - px(INSET - 8.),
        None => stage.bottom() - px(INSET),
    };
    let side = px(INSET);
    Bounds::from_corners(
        point(stage.left() + side, top),
        point((stage.right() - side).max(stage.left() + side + px(40.)), bottom.max(top + px(40.))),
    )
}

pub(super) fn handle_cursor(handle: Handle) -> CursorStyle {
    match handle {
        Handle::Move => CursorStyle::OpenHand,
        Handle::N | Handle::S => CursorStyle::ResizeUpDown,
        Handle::E | Handle::W => CursorStyle::ResizeLeftRight,
        Handle::NW | Handle::SE => CursorStyle::ResizeUpLeftDownRight,
        Handle::NE | Handle::SW => CursorStyle::ResizeUpRightDownLeft,
    }
}

/// The crop over the picture, as in Still: shade outside it, thirds inside, a
/// thin frame in the accent, and a handle at each corner and edge.
pub(super) fn paint_crop(window: &mut Window, picture: Bounds<Pixels>, crop: Rect) {
    let b = |x: f32, y: f32, w: f32, h: f32| Bounds::new(point(px(x), px(y)), size(px(w.max(0.)), px(h.max(0.))));
    let (ix, iy) = (f32::from(picture.origin.x), f32::from(picture.origin.y));
    let (iw, ih) = (f32::from(picture.size.width), f32::from(picture.size.height));
    let shade = theme::crop_shade();
    window.paint_quad(fill(b(ix, iy, iw, crop.y - iy), shade));
    window.paint_quad(fill(b(ix, crop.bottom(), iw, iy + ih - crop.bottom()), shade));
    window.paint_quad(fill(b(ix, crop.y, crop.x - ix, crop.h), shade));
    window.paint_quad(fill(b(crop.right(), crop.y, ix + iw - crop.right(), crop.h), shade));

    for i in 1..3 {
        let t = i as f32 / 3.;
        window.paint_quad(fill(b(crop.x + crop.w * t, crop.y, 1., crop.h), theme::crop_guide()));
        window.paint_quad(fill(b(crop.x, crop.y + crop.h * t, crop.w, 1.), theme::crop_guide()));
    }
    window.paint_quad(outline(b(crop.x, crop.y, crop.w, crop.h), theme::crop_frame(), BorderStyle::Solid));

    // Round at the corners, bars along the edges, shorter where the crop is small.
    const CORNER: f32 = 11.;
    const BAR: f32 = 7.;
    let long = |side: f32| (side / 4.).clamp(BAR, 22.);
    let (cx, cy) = crop.center();
    for (x, y, w, h) in [
        (cx, crop.y, long(crop.w), BAR),
        (cx, crop.bottom(), long(crop.w), BAR),
        (crop.x, cy, BAR, long(crop.h)),
        (crop.right(), cy, BAR, long(crop.h)),
        (crop.x, crop.y, CORNER, CORNER),
        (crop.right(), crop.y, CORNER, CORNER),
        (crop.x, crop.bottom(), CORNER, CORNER),
        (crop.right(), crop.bottom(), CORNER, CORNER),
    ] {
        window.paint_quad(quad(
            b(x - w / 2., y - h / 2., w, h),
            theme::pill().min(px(w.min(h) / 2.)),
            theme::crop_frame(),
            px(1.5),
            theme::crop_handle_edge(),
            BorderStyle::Solid,
        ));
    }
}
