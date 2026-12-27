//! Frames that stay on the graphics card (Windows): the engine copies each into a
//! texture that other Direct3D devices can open, and the window draws it from there.
//! Reading every frame back and sending it to the card again took most of the
//! processor time of playing.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use windows::Win32::Foundation::S_OK;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{IDXGIKeyedMutex, IDXGIResource};
use windows::core::Interface;

use super::{Frame, copy_rotated};

/// As many frames as there are at once: one on screen, one about to be, one waiting to
/// be picked up, one being made, and two for when the window is late.
const MOST: usize = 6;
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
    fn locked(&self, work: impl FnOnce()) -> windows::core::Result<()> {
        unsafe {
            // A timeout is a success to `AcquireSync`, so its own answer is needed.
            let hr = (Interface::vtable(&self.mutex).AcquireSync)(Interface::as_raw(&self.mutex), 0, PATIENCE_MS);
            if hr != S_OK {
                return Err(windows::core::Error::new(hr, "the texture is still in use"));
            }
            work();
            self.mutex.ReleaseSync(0)
        }
    }
}

/// The textures frames are left in, used over and over.
#[derive(Default)]
pub(super) struct CardTextures(Vec<Arc<CardTexture>>);

impl CardTextures {
    /// Leaves a copy of `picture` for the window. `None` when it still holds on to all
    /// the textures there may be.
    pub(super) fn leave(
        &mut self,
        context: &ID3D11DeviceContext,
        picture: &ID3D11Texture2D,
        (width, height): (u32, u32),
        rotation: u16,
    ) -> windows::core::Result<Option<CardFrame>> {
        self.0.retain(|t| (t.width, t.height) == (width, height));
        let free = self.0.iter().find(|t| Arc::strong_count(t) == 1).cloned();
        let texture = match free {
            Some(texture) => texture,
            None if self.0.len() < MOST => {
                let texture = Arc::new(CardTexture::new(context, width, height)?);
                self.0.push(texture.clone());
                texture
            }
            None => return Ok(None),
        };
        texture.locked(|| unsafe { context.CopyResource(&texture.texture, picture) })?;
        Ok(Some(CardFrame { texture, rotation }))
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

/// What the engine draws a frame into.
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
