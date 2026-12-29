//! The frame on screen: as pixels, or on Windows in a texture on the graphics card.

use std::sync::Arc;

use gpui::{Bounds, Corners, DevicePixels, Pixels, RenderImage, Size, Window};

#[cfg(windows)]
use crate::engine::CardFrame;
use crate::frame::Picture;

#[derive(Clone)]
pub enum Shown {
    Pixels(Arc<RenderImage>),
    #[cfg(windows)]
    Card {
        frame: CardFrame,
        /// Set when the window turned out not to be able to draw it.
        failed: Arc<std::sync::atomic::AtomicBool>,
    },
}

impl Shown {
    pub fn size(&self) -> Size<DevicePixels> {
        match self {
            Self::Pixels(image) => image.size(0),
            #[cfg(windows)]
            Self::Card { frame, .. } => device_size(frame.size()),
        }
    }

    pub fn paint(self, bounds: Bounds<Pixels>, window: &mut Window) {
        match self {
            Self::Pixels(image) => {
                let _ = window.paint_image(bounds, bounds, Corners::default(), image, 0, false);
            }
            #[cfg(windows)]
            Self::Card { frame, failed } => window.paint_shared_texture(bounds, shared(&frame, failed)),
        }
    }

    /// Shows this in place of the frame that was painted last, without drawing the rest
    /// of the window again. False when that can't be done.
    pub fn swap_in(&self, window: &mut Window) -> bool {
        match self {
            Self::Pixels(_) => false,
            #[cfg(windows)]
            Self::Card { frame, failed } => window.swap_shared_texture(shared(frame, failed.clone())),
        }
    }

    pub fn picture(&self) -> Option<Picture> {
        match self {
            Self::Pixels(image) => {
                let size = image.size(0);
                let bgra = image.as_bytes(0)?.to_vec();
                Some(Picture { width: size.width.0 as u32, height: size.height.0 as u32, bgra })
            }
            #[cfg(windows)]
            Self::Card { frame, .. } => {
                let frame = frame.read()?;
                Some(Picture { width: frame.width, height: frame.height, bgra: frame.data })
            }
        }
    }
}

#[cfg(windows)]
fn shared(frame: &CardFrame, failed: Arc<std::sync::atomic::AtomicBool>) -> gpui::SharedTexture {
    gpui::SharedTexture {
        id: frame.id(),
        handle: frame.handle(),
        size: device_size(frame.texture_size()),
        turns: u32::from(frame.rotation() / 90),
        keep: frame.keep(),
        failed,
    }
}

#[cfg(windows)]
fn device_size((width, height): (u32, u32)) -> Size<DevicePixels> {
    gpui::size(DevicePixels(width as i32), DevicePixels(height as i32))
}
