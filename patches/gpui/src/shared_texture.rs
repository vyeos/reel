//! A picture that another Direct3D 11 device made, to be drawn without copying
//! it through memory: a video player's frames, say.

use std::any::Any;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use crate::{DevicePixels, Size};

/// A picture in a texture of another Direct3D 11 device on the same graphics
/// card. The texture must be `BGRA8`, made for shader use and with
/// `D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX`, whose key is always 0. See
/// [`crate::Window::paint_shared_texture`].
#[derive(Clone)]
pub struct SharedTexture {
    /// Tells the texture from all others there have ever been.
    pub id: u64,
    /// What `IDXGIResource::GetSharedHandle` gave.
    pub handle: isize,
    /// The size of the texture.
    pub size: Size<DevicePixels>,
    /// Quarter turns clockwise it is shown with.
    pub turns: u32,
    /// Keeps the texture alive, and unchanged, while it may be drawn.
    pub keep: Arc<dyn Any + Send + Sync>,
    /// Set when it can't be drawn here.
    pub failed: Arc<AtomicBool>,
}

impl std::fmt::Debug for SharedTexture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SharedTexture({}, {:?}, turned {})", self.id, self.size, self.turns)
    }
}
