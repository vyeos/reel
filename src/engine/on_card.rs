//! Frames that stay on the graphics card (Windows): the engine draws each into a
//! texture that other Direct3D devices can open, and the window draws it from there.
//! Reading every frame back and sending it to the card again took most of the
//! processor time of playing.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::S_OK;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{IDXGIKeyedMutex, IDXGIResource};
use windows::core::Interface;

use super::{Frame, copy_rotated};

/// As many frames as there are at once: one on screen, one about to be, one waiting to
/// be picked up, and one being made. A window that is late needs no more: a new frame
/// takes the place of the one that waits.
const MOST: usize = 4;
/// How long a texture is kept without being needed: mostly the window is quick, and
/// fewer do.
const SPARE_FOR: Duration = Duration::from_secs(10);
/// How long the window may still be busy drawing from a texture it let go of.
const PATIENCE_MS: u32 = 100;

/// A display-ready frame in a texture. The texture isn't used for another frame while
/// this, or a [`CardFrame::keep`] of it, is around.
#[derive(Clone)]
pub struct CardFrame {
    texture: Arc<CardTexture>,
    rotation: u16,
}

struct CardTexture {
    /// Tells it from all others there have been.
    id: u64,
    width: u32,
    height: u32,
    context: ID3D11DeviceContext,
    texture: ID3D11Texture2D,
    mutex: IDXGIKeyedMutex,
    handle: isize,
}

#[allow(dead_code)] // The tests and examples use only some of it.
impl CardFrame {
    pub fn id(&self) -> u64 {
        self.texture.id
    }

    /// What another device opens the texture with.
    pub fn handle(&self) -> isize {
        self.texture.handle
    }

    /// The size of the texture, before turning.
    pub fn texture_size(&self) -> (u32, u32) {
        (self.texture.width, self.texture.height)
    }

    /// Degrees clockwise to turn it by for showing.
    pub fn rotation(&self) -> u16 {
        self.rotation
    }

    /// The size it is shown at.
    pub fn size(&self) -> (u32, u32) {
        let (w, h) = self.texture_size();
        if self.rotation % 180 == 90 { (h, w) } else { (w, h) }
    }

    pub fn keep(&self) -> Arc<dyn std::any::Any + Send + Sync> {
        self.texture.clone()
    }

    /// The frame as pixels, turned.
    pub fn read(&self) -> Option<Frame> {
        let CardTexture { width, height, context, texture, .. } = &*self.texture;
        unsafe {
            let staging = create_staging(&context.GetDevice().ok()?, *width, *height).ok()?;
            self.texture.locked(|| context.CopyResource(&staging, texture)).ok()?;
            let mut frame = read_back(context, &staging, *width, *height, self.rotation)?;
            frame.data.chunks_exact_mut(4).for_each(|px| px[3] = 255);
            Some(frame)
        }
    }
}

impl CardTexture {
    fn new(context: &ID3D11DeviceContext, width: u32, height: u32) -> windows::core::Result<Self> {
        static LAST: AtomicU64 = AtomicU64::new(0);
        let mut desc = description(width, height);
        desc.BindFlags = (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32;
        desc.MiscFlags = D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX.0 as u32;
        unsafe {
            let mut texture = None;
            context.GetDevice()?.CreateTexture2D(&desc, None, Some(&mut texture))?;
            let texture = texture.unwrap();
            let mutex = texture.cast()?;
            let handle = texture.cast::<IDXGIResource>()?.GetSharedHandle()?.0 as isize;
            let id = LAST.fetch_add(1, Ordering::Relaxed);
            Ok(Self { id, width, height, context: context.clone(), texture, mutex, handle })
        }
    }

    /// Does something with the texture while no other device does.
    fn locked<T>(&self, work: impl FnOnce() -> T) -> windows::core::Result<T> {
        unsafe {
            // A timeout is a success to `AcquireSync`, so its own answer is needed.
            let hr = (Interface::vtable(&self.mutex).AcquireSync)(Interface::as_raw(&self.mutex), 0, PATIENCE_MS);
            if hr != S_OK {
                return Err(windows::core::Error::new(hr, "the texture is still in use"));
            }
            let done = work();
            self.mutex.ReleaseSync(0)?;
            Ok(done)
        }
    }
}

/// The textures frames are left in, used over and over.
#[derive(Default)]
pub(super) struct CardTextures(Vec<Left>);

struct Left {
    texture: Arc<CardTexture>,
    /// When a frame was last left in it.
    at: Instant,
}

impl Left {
    /// Nobody holds on to the frame in it.
    fn is_free(&self) -> bool {
        Arc::strong_count(&self.texture) == 1
    }
}

impl CardTextures {
    /// Leaves a frame for the window, which `draw` puts into the texture it is given.
    /// The frame is `None` when the window still holds on to all the textures there
    /// may be; the whole is when `draw` had nothing to put there.
    pub(super) fn leave(
        &mut self,
        context: &ID3D11DeviceContext,
        (width, height): (u32, u32),
        rotation: u16,
        draw: impl FnOnce(&ID3D11Texture2D) -> Option<()>,
    ) -> Option<windows::core::Result<Option<CardFrame>>> {
        let now = Instant::now();
        self.0.retain(|t| (t.texture.width, t.texture.height) == (width, height));
        // The first that is free, so that the last ones are left alone when fewer do.
        let at = match self.0.iter().position(Left::is_free) {
            Some(at) => at,
            None if self.0.len() < MOST => {
                let texture = match CardTexture::new(context, width, height) {
                    Ok(texture) => Arc::new(texture),
                    Err(err) => return Some(Err(err)),
                };
                self.0.push(Left { texture, at: now });
                self.0.len() - 1
            }
            None => return Some(Ok(None)),
        };
        self.0[at].at = now;
        let texture = self.0[at].texture.clone();
        self.free_spares(now, SPARE_FOR);
        match texture.locked(|| draw(&texture.texture)) {
            Ok(drawn) => drawn.map(|()| Ok(Some(CardFrame { texture, rotation }))),
            Err(err) => Some(Err(err)),
        }
    }

    /// Lets go of the textures that no frame was left in for `unused`. The ones the
    /// window holds on to stay. Returns whether there were any.
    pub(super) fn free_spares(&mut self, now: Instant, unused: Duration) -> bool {
        let before = self.0.len();
        self.0.retain(|t| !t.is_free() || now.saturating_duration_since(t.at) < unused);
        self.0.len() < before
    }

    pub(super) fn clear(&mut self) {
        self.0.clear();
    }
}

fn description(width: u32, height: u32) -> D3D11_TEXTURE2D_DESC {
    D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: 0,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    }
}

/// What the engine draws a frame into that is read back.
pub(super) fn create_target(device: &ID3D11Device, width: u32, height: u32) -> windows::core::Result<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC { BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32, ..description(width, height) };
    let mut texture = None;
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture))? };
    Ok(texture.unwrap())
}

/// What a frame is read back through.
pub(super) fn create_staging(device: &ID3D11Device, width: u32, height: u32) -> windows::core::Result<ID3D11Texture2D> {
    let mut desc = description(width, height);
    desc.Usage = D3D11_USAGE_STAGING;
    desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
    let mut texture = None;
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture))? };
    Ok(texture.unwrap())
}

/// The pixels of a staging texture, turned.
pub(super) unsafe fn read_back(
    context: &ID3D11DeviceContext,
    staging: &ID3D11Texture2D,
    width: u32,
    height: u32,
    rotation: u16,
) -> Option<Frame> {
    unsafe {
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        context.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).ok()?;
        let pitch = mapped.RowPitch as usize;
        let src = std::slice::from_raw_parts(mapped.pData as *const u8, pitch * height as usize);
        let frame = copy_rotated(src, pitch, width, height, rotation);
        context.Unmap(staging, 0);
        Some(frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::windows::software_graphics;

    /// Fills a texture with a color, as the engine draws a frame into it.
    fn fill(context: &ID3D11DeviceContext, texture: &ID3D11Texture2D, red: f32) -> Option<()> {
        unsafe {
            let mut view = None;
            context.GetDevice().ok()?.CreateRenderTargetView(texture, None, Some(&mut view)).ok()?;
            context.ClearRenderTargetView(view.as_ref()?, &[red, 0., 0., 1.]);
        }
        Some(())
    }

    #[test]
    fn textures_are_used_again_and_spares_let_go_of() {
        // Windows' own software card: every computer has it.
        let Some((_device, context)) = software_graphics() else { return };
        let mut textures = CardTextures::default();
        let leave = |textures: &mut CardTextures, size| {
            textures.leave(&context, size, 0, |texture| fill(&context, texture, 1.)).expect("drawn").expect("a texture")
        };
        let mut held: Vec<_> = (0..MOST).map(|_| leave(&mut textures, (8, 4)).expect("a frame")).collect();
        assert_eq!(held[0].read().unwrap().data[..4], [0, 0, 255, 255], "what was drawn is in it");
        assert!(leave(&mut textures, (8, 4)).is_none(), "none is free, and no more are made");

        // One that is let go of is the next.
        let id = held.remove(1).id();
        assert_eq!(leave(&mut textures, (8, 4)).expect("a frame").id(), id);

        // Only what is on screen stays once nothing moves.
        let shown = held.remove(0);
        held.clear();
        let now = Instant::now();
        assert!(!textures.free_spares(now, SPARE_FOR), "they may be needed soon");
        assert!(textures.free_spares(now + SPARE_FOR, SPARE_FOR));
        assert_eq!(textures.0.len(), 1);
        assert!(!textures.free_spares(now + SPARE_FOR, SPARE_FOR));
        assert_eq!(shown.read().unwrap().data[..4], [0, 0, 255, 255], "the frame on screen is as it was");
        assert_ne!(leave(&mut textures, (8, 4)).expect("a frame").id(), shown.id());

        // Another size: the old ones go, but not from under the window.
        assert_eq!(leave(&mut textures, (4, 4)).expect("a frame").size(), (4, 4));
        assert!(textures.0.iter().all(|t| t.texture.width == 4));
        assert!(shown.read().is_some());

        // Nothing to draw is no fault of the texture's.
        assert!(textures.leave(&context, (4, 4), 0, |_| None).is_none());
        assert!(leave(&mut textures, (4, 4)).is_some());
    }
}
