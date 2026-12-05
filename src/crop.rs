//! Crop geometry: the same rectangle handling as Still's (`still/src/crop.rs`),
//! plus [`Region`], the form a crop is kept in once it is applied.
//!
//! While the crop is being drawn, rectangles are in video pixels as the picture
//! is shown (turned by Reel's rotation) unless a function says otherwise;
//! `bounds` is that size.

/// Smallest crop side, in video pixels.
const MIN_SIDE: f32 = 1.0;

/// Whether this build can crop: the engine crops each frame on the GPU, and
/// only the Windows engine does so for now.
pub const SUPPORTED: bool = cfg!(windows);

/// An applied crop: the part of the picture kept, as fractions (0 to 1) of the
/// picture as the engine decodes it, before Reel's own rotation. Kept that way,
/// it stays on the same part of the picture when the view is turned.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Region {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl Region {
    /// Whole pixels of a `size` picture, even on every side (NV12 and H.264
    /// need even sizes) and at least 2 each way: (x, y, w, h).
    pub fn pixels(&self, size: (u32, u32)) -> (u32, u32, u32, u32) {
        let even = |v: f32, max: u32| (v.max(0.).round() as u32).min(max) & !1;
        let (w, h) = (size.0 & !1, size.1 & !1);
        let x = even(self.left * size.0 as f32, w.saturating_sub(2));
        let y = even(self.top * size.1 as f32, h.saturating_sub(2));
        let right = even(self.right * size.0 as f32, w).max(x + 2);
        let bottom = even(self.bottom * size.1 as f32, h).max(y + 2);
        (x, y, right - x, bottom - y)
    }

    /// The same part of the picture after the picture turns `degrees` clockwise.
    pub fn turned(&self, degrees: u32) -> Self {
        let mut r = *self;
        for _ in 0..(degrees / 90) % 4 {
            r = Region { left: 1. - r.bottom, top: r.left, right: 1. - r.top, bottom: r.right };
        }
        r
    }

    /// A rectangle drawn on the picture as shown (`bounds`, turned `rotation`
    /// degrees clockwise) as a region of the unturned picture.
    pub fn from_shown(rect: Rect, bounds: (f32, f32), rotation: u16) -> Self {
        let (w, h) = (bounds.0.max(1.), bounds.1.max(1.));
        let shown = Region { left: rect.x / w, top: rect.y / h, right: rect.right() / w, bottom: rect.bottom() / h };
        // Turning back by `rotation` is turning on by the rest of the circle.
        shown.turned((360 - u32::from(rotation) % 360) % 360)
    }

    /// The region as a rectangle on the picture as shown (see [`Region::from_shown`]).
    pub fn to_shown(&self, bounds: (f32, f32), rotation: u16) -> Rect {
        let r = self.turned(u32::from(rotation));
        Rect::new(r.left * bounds.0, r.top * bounds.1, (r.right - r.left) * bounds.0, (r.bottom - r.top) * bounds.1)
    }

    /// Whether the region keeps the whole picture, give or take a hair.
    pub fn is_full(&self) -> bool {
        const HAIR: f32 = 0.002;
        self.left < HAIR && self.top < HAIR && self.right > 1. - HAIR && self.bottom > 1. - HAIR
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn full(bounds: (f32, f32)) -> Self {
        Self::new(0., 0., bounds.0, bounds.1)
    }

    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    pub fn center(&self) -> (f32, f32) {
        (self.x + self.w / 2., self.y + self.h / 2.)
    }

    /// Keeps the rectangle inside `bounds`, moving it before shrinking it.
    fn clamped(mut self, bounds: (f32, f32)) -> Self {
        self.w = self.w.clamp(MIN_SIDE.min(bounds.0), bounds.0);
        self.h = self.h.clamp(MIN_SIDE.min(bounds.1), bounds.1);
        self.x = self.x.clamp(0., bounds.0 - self.w);
        self.y = self.y.clamp(0., bounds.1 - self.h);
        self
    }
}

/// The part of the crop rectangle under the pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Handle {
    Move,
    N,
    S,
    E,
    W,
    NE,
    NW,
    SE,
    SW,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Aspect {
    Free,
    Original,
    Square,
    R4x3,
    R3x2,
    R16x9,
}

impl Aspect {
    pub const ALL: [Aspect; 6] = [Aspect::Free, Aspect::Original, Aspect::Square, Aspect::R4x3, Aspect::R3x2, Aspect::R16x9];

    /// Short name; `portrait` flips the fixed ratios (4:3 becomes 3:4).
    pub fn label(self, portrait: bool) -> &'static str {
        match (self, portrait) {
            (Aspect::Free, _) => "Free",
            (Aspect::Original, _) => "Original",
            (Aspect::Square, _) => "1:1",
            (Aspect::R4x3, false) => "4:3",
            (Aspect::R4x3, true) => "3:4",
            (Aspect::R3x2, false) => "3:2",
            (Aspect::R3x2, true) => "2:3",
            (Aspect::R16x9, false) => "16:9",
            (Aspect::R16x9, true) => "9:16",
        }
    }

    /// Width over height, or `None` for a free crop. `Original` uses the image's own
    /// proportions, and flips with `portrait` like the others.
    pub fn ratio(self, portrait: bool, bounds: (f32, f32)) -> Option<f32> {
        let landscape = match self {
            Aspect::Free => return None,
            Aspect::Square => return Some(1.),
            Aspect::Original => {
                let (w, h) = (bounds.0.max(1.), bounds.1.max(1.));
                return Some(if portrait { h / w } else { w / h });
            }
            Aspect::R4x3 => 4. / 3.,
            Aspect::R3x2 => 3. / 2.,
            Aspect::R16x9 => 16. / 9.,
        };
        Some(if portrait { 1. / landscape } else { landscape })
    }

    pub fn next(self) -> Self {
        let i = Self::ALL.iter().position(|a| *a == self).unwrap_or(0);
        Self::ALL[(i + 1) % Self::ALL.len()]
    }
}

/// Which part of `rect` is at `point`, all in screen pixels. Edges and corners
/// catch the pointer within `tolerance`; `None` means outside.
pub fn hit(rect: Rect, point: (f32, f32), tolerance: f32) -> Option<Handle> {
    let (px, py) = point;
    if px < rect.x - tolerance || px > rect.right() + tolerance || py < rect.y - tolerance || py > rect.bottom() + tolerance {
        return None;
    }
    let pick = |low: f32, high: f32, p: f32, a: Handle, b: Handle| {
        let (dl, dh) = ((p - low).abs(), (p - high).abs());
        match (dl <= tolerance, dh <= tolerance) {
            (true, true) => Some(if dl <= dh { a } else { b }),
            (true, false) => Some(a),
            (false, true) => Some(b),
            _ => None,
        }
    };
    let horizontal = pick(rect.x, rect.right(), px, Handle::W, Handle::E);
    let vertical = pick(rect.y, rect.bottom(), py, Handle::N, Handle::S);
    Some(match (horizontal, vertical) {
        (Some(Handle::W), Some(Handle::N)) => Handle::NW,
        (Some(Handle::E), Some(Handle::N)) => Handle::NE,
        (Some(Handle::W), Some(Handle::S)) => Handle::SW,
        (Some(Handle::E), Some(Handle::S)) => Handle::SE,
        (Some(h), None) => h,
        (None, Some(v)) => v,
        _ => {
            if px > rect.x && px < rect.right() && py > rect.y && py < rect.bottom() {
                Handle::Move
            } else {
                return None;
            }
        }
    })
}

/// A rectangle with one corner fixed at `anchor` and the other following `to`,
/// held to `ratio` (width over height) when there is one.
pub fn from_corners(anchor: (f32, f32), to: (f32, f32), ratio: Option<f32>, bounds: (f32, f32)) -> Rect {
    let (ax, ay) = (anchor.0.clamp(0., bounds.0), anchor.1.clamp(0., bounds.1));
    let (tx, ty) = (to.0.clamp(0., bounds.0), to.1.clamp(0., bounds.1));
    let right = tx >= ax;
    let down = ty >= ay;
    let max_w = if right { bounds.0 - ax } else { ax };
    let max_h = if down { bounds.1 - ay } else { ay };
    let (mut w, mut h) = ((tx - ax).abs(), (ty - ay).abs());
    match ratio {
        Some(r) => {
            // Follow whichever side the pointer pulls further, then fit the image.
            if w < h * r {
                w = h * r;
            } else {
                h = w / r;
            }
            if w > max_w {
                w = max_w;
                h = w / r;
            }
            if h > max_h {
                h = max_h;
                w = h * r;
            }
        }
        None => {
            w = w.min(max_w);
            h = h.min(max_h);
        }
    }
    let x = if right { ax } else { ax - w };
    let y = if down { ay } else { ay - h };
    Rect::new(x, y, w, h).clamped(bounds)
}

/// `start` after dragging `handle` by `delta` image pixels.
pub fn drag(start: Rect, handle: Handle, delta: (f32, f32), ratio: Option<f32>, bounds: (f32, f32)) -> Rect {
    let (dx, dy) = delta;
    match handle {
        Handle::Move => Rect::new(start.x + dx, start.y + dy, start.w, start.h).clamped(bounds),
        Handle::NW => from_corners((start.right(), start.bottom()), (start.x + dx, start.y + dy), ratio, bounds),
        Handle::NE => from_corners((start.x, start.bottom()), (start.right() + dx, start.y + dy), ratio, bounds),
        Handle::SW => from_corners((start.right(), start.y), (start.x + dx, start.bottom() + dy), ratio, bounds),
        Handle::SE => from_corners((start.x, start.y), (start.right() + dx, start.bottom() + dy), ratio, bounds),
        Handle::E | Handle::W => {
            let (anchor, edge) = if handle == Handle::E { (start.x, start.right()) } else { (start.right(), start.x) };
            let to = (edge + dx).clamp(0., bounds.0);
            let grows_right = to >= anchor;
            let mut w = (to - anchor).abs().min(if grows_right { bounds.0 - anchor } else { anchor });
            let (y, h) = match ratio {
                None => (start.y, start.h),
                Some(r) => {
                    // Keep the vertical center; shrink both sides if the height won't fit.
                    let cy = start.center().1;
                    let mut h = w / r;
                    let max_h = 2. * cy.min(bounds.1 - cy);
                    if h > max_h {
                        h = max_h;
                        w = h * r;
                    }
                    (cy - h / 2., h)
                }
            };
            Rect::new(if grows_right { anchor } else { anchor - w }, y, w, h).clamped(bounds)
        }
        Handle::N | Handle::S => {
            let (anchor, edge) = if handle == Handle::S { (start.y, start.bottom()) } else { (start.bottom(), start.y) };
            let to = (edge + dy).clamp(0., bounds.1);
            let grows_down = to >= anchor;
            let mut h = (to - anchor).abs().min(if grows_down { bounds.1 - anchor } else { anchor });
            let (x, w) = match ratio {
                None => (start.x, start.w),
                Some(r) => {
                    let cx = start.center().0;
                    let mut w = h * r;
                    let max_w = 2. * cx.min(bounds.0 - cx);
                    if w > max_w {
                        w = max_w;
                        h = w / r;
                    }
                    (cx - w / 2., w)
                }
            };
            Rect::new(x, if grows_down { anchor } else { anchor - h }, w, h).clamped(bounds)
        }
    }
}

/// The largest rectangle with `ratio` that fits the image, centered as close to
/// `around`'s center as the image allows.
pub fn fit(ratio: f32, around: Rect, bounds: (f32, f32)) -> Rect {
    let w = bounds.0.min(bounds.1 * ratio);
    let h = w / ratio;
    let (cx, cy) = around.center();
    Rect::new(cx - w / 2., cy - h / 2., w, h).clamped(bounds)
}

#[cfg(test)]
mod tests {
    use super::*;

    const B: (f32, f32) = (400., 300.);

    fn close(a: Rect, b: Rect) -> bool {
        [(a.x, b.x), (a.y, b.y), (a.w, b.w), (a.h, b.h)].iter().all(|(p, q)| (p - q).abs() < 0.01)
    }

    #[test]
    fn hit_finds_corners_edges_and_inside() {
        let r = Rect::new(100., 100., 200., 100.);
        assert_eq!(hit(r, (101., 99.), 8.), Some(Handle::NW));
        assert_eq!(hit(r, (298., 203.), 8.), Some(Handle::SE));
        assert_eq!(hit(r, (200., 104.), 8.), Some(Handle::N));
        assert_eq!(hit(r, (305., 150.), 8.), Some(Handle::E));
        assert_eq!(hit(r, (200., 150.), 8.), Some(Handle::Move));
        assert_eq!(hit(r, (20., 20.), 8.), None);
    }

    #[test]
    fn free_corner_drag_stays_in_bounds() {
        let start = Rect::full(B);
        let r = drag(start, Handle::SE, (-100., -50.), None, B);
        assert!(close(r, Rect::new(0., 0., 300., 250.)));
        // Dragging past the image edge stops at the edge.
        let r = drag(r, Handle::SE, (500., 500.), None, B);
        assert!(close(r, Rect::full(B)));
    }

    #[test]
    fn corner_drag_keeps_ratio() {
        let start = Rect::new(0., 0., 200., 200.);
        let r = drag(start, Handle::SE, (100., 10.), Some(1.), B);
        assert!((r.w - r.h).abs() < 0.01);
        assert!(r.bottom() <= B.1 + 0.01 && r.right() <= B.0 + 0.01);
        let r = drag(start, Handle::SE, (0., 0.), Some(16. / 9.), B);
        assert!((r.w / r.h - 16. / 9.).abs() < 0.01);
    }

    #[test]
    fn corner_drag_can_flip_over_the_anchor() {
        let start = Rect::new(100., 100., 50., 50.);
        let r = drag(start, Handle::SE, (-80., -80.), None, B);
        assert!(close(r, Rect::new(70., 70., 30., 30.)));
    }

    #[test]
    fn edge_drag_with_ratio_stays_centered() {
        let start = Rect::new(100., 100., 100., 100.);
        let r = drag(start, Handle::E, (50., 0.), Some(1.), B);
        assert!(close(r, Rect::new(100., 75., 150., 150.)));
    }

    #[test]
    fn move_is_clamped() {
        let start = Rect::new(100., 100., 100., 100.);
        let r = drag(start, Handle::Move, (1000., -1000.), None, B);
        assert!(close(r, Rect::new(300., 0., 100., 100.)));
    }

    #[test]
    fn fit_is_largest_with_ratio() {
        let r = fit(1., Rect::full(B), B);
        assert!(close(r, Rect::new(50., 0., 300., 300.)));
        let r = fit(16. / 9., Rect::full(B), B);
        assert!(close(r, Rect::new(0., 37.5, 400., 225.)));
    }

    fn near(a: Region, b: Region) -> bool {
        [(a.left, b.left), (a.top, b.top), (a.right, b.right), (a.bottom, b.bottom)]
            .iter()
            .all(|(p, q)| (p - q).abs() < 1e-4)
    }

    #[test]
    fn regions_turn_with_the_picture() {
        // The top-left quarter of a picture is its top-right quarter once turned 90 cw.
        let quarter = Region { left: 0., top: 0., right: 0.5, bottom: 0.5 };
        assert!(near(quarter.turned(90), Region { left: 0.5, top: 0., right: 1., bottom: 0.5 }));
        assert!(near(quarter.turned(180), Region { left: 0.5, top: 0.5, right: 1., bottom: 1. }));
        assert!(near(quarter.turned(360), quarter));

        // Drawn on the picture shown turned 90 (300 wide, 400 tall), the top-right
        // quarter is the original's top-left.
        let shown = (B.1, B.0);
        let drawn = Rect::new(150., 0., 150., 200.);
        let region = Region::from_shown(drawn, shown, 90);
        assert!(near(region, quarter));
        assert!(close(region.to_shown(shown, 90), drawn));
        for rotation in [0, 90, 180, 270] {
            let r = Region { left: 0.1, top: 0.2, right: 0.7, bottom: 0.9 };
            assert!(near(Region::from_shown(r.to_shown(shown, rotation), shown, rotation), r));
        }
    }

    #[test]
    fn region_pixels_are_even_and_inside() {
        let (x, y, w, h) = Region { left: 0.1, top: 0.1, right: 0.55, bottom: 0.9 }.pixels((1281, 721));
        assert!([x, y, w, h].iter().all(|v| v % 2 == 0), "{:?}", (x, y, w, h));
        assert!(x + w <= 1280 && y + h <= 720);
        let full = Region { left: 0., top: 0., right: 1., bottom: 1. };
        assert_eq!(full.pixels((1280, 720)), (0, 0, 1280, 720));
        assert!(full.is_full());
        assert_eq!(Region { left: 0.999, top: 0., right: 1., bottom: 1. }.pixels((100, 100)).2, 2, "never empty");
    }

    #[test]
    fn aspect_ratios() {
        assert_eq!(Aspect::R4x3.ratio(true, B), Some(0.75));
        assert_eq!(Aspect::Original.ratio(false, B), Some(4. / 3.));
        assert_eq!(Aspect::Free.ratio(false, B), None);
        assert_eq!(Aspect::R16x9.next(), Aspect::Free);
    }
}
