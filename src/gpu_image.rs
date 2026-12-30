//! Pictures that are only kept on the graphics card.

use std::cell::{Cell, RefCell};
use std::sync::Arc;

use gpui::{Bounds, Corners, Pixels, RenderImage, Window, point, px, size};

/// A picture that is only kept on the graphics card once it has been painted.
///
/// GPUI copies a picture's pixels into a texture the first time it is painted and
/// finds that by the picture's id from then on, but keeps the pixels in memory too for
/// as long as the picture exists. So after the first paint this swaps it for an empty
/// one with the same id, and the memory is free.
///
/// GPUI lets go of textures a frame did without: at once, as it takes the picture to be
/// gone, its pixels being so. So every frame has to [`hold`] the pictures that are to
/// stay. Dropped, one is gone with the next frame.
///
/// [`hold`]: GpuImage::hold
pub struct GpuImage {
    image: RefCell<Arc<RenderImage>>,
    /// What it takes.
    pub bytes: usize,
    lost: Cell<bool>,
}

impl GpuImage {
    pub fn new(image: Arc<RenderImage>) -> Self {
        let bytes = image.as_bytes(0).map_or(0, <[u8]>::len);
        Self { image: RefCell::new(image), bytes, lost: Cell::new(false) }
    }

    /// The texture is gone, as the graphics card was reset: it has to be made anew.
    pub fn is_lost(&self) -> bool {
        self.lost.get()
    }

    fn in_memory(&self) -> bool {
        self.image.borrow().as_bytes(0).is_some_and(|bytes| !bytes.is_empty())
    }

    /// Paints it. Only while its window draws.
    pub fn paint(&self, bounds: Bounds<Pixels>, corners: Corners<Pixels>, window: &mut Window) {
        if self.is_lost() {
            return;
        }
        let image = self.image.borrow().clone();
        // Without its texture an empty picture can't be painted: there is no room for
        // nothing in a texture, which GPUI reports.
        if window.paint_image(bounds, bounds, corners, image.clone(), 0, false).is_err() {
            self.lost.set(true);
        } else if self.in_memory() && bounds.size.width > px(0.) && bounds.size.height > px(0.) {
            let mut empty = RenderImage::new([image::Frame::new(image::RgbaImage::new(0, 0))]);
            empty.id = image.id;
            *self.image.borrow_mut() = Arc::new(empty);
        }
    }

    /// Keeps the texture for another frame without showing it. Nothing to do for one
    /// that wasn't painted yet: it still has its pixels.
    pub fn hold(&self, window: &mut Window) {
        if !self.in_memory() {
            // Far outside the window: GPUI counts it as painted, then clips it away.
            let nowhere = Bounds::new(point(px(-9999.), px(-9999.)), size(px(1.), px(1.)));
            self.paint(nowhere, Corners::default(), window);
        }
    }
}
