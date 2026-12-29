//! Opens the textures of [`SharedTexture`]s, pictures that another Direct3D 11
//! device made, to draw them here.

use std::any::Any;
use std::sync::Weak;
use std::sync::atomic::Ordering;

use anyhow::{Context, Result};
use windows::Win32::Foundation::{HANDLE, S_OK};
use windows::Win32::Graphics::{
    Direct3D11::{ID3D11Device, ID3D11ShaderResourceView, ID3D11Texture2D},
    Dxgi::IDXGIKeyedMutex,
};
use windows::core::Interface;

use gpui::SharedTexture;

/// How long the other device may still be busy with a picture it handed over.
const PATIENCE_MS: u32 = 100;

/// The textures this window's device has opened, for as long as they exist.
#[derive(Default)]
pub(crate) struct OpenedTextures(Vec<Opened>);

struct Opened {
    id: u64,
    alive: Weak<dyn Any + Send + Sync>,
    view: [Option<ID3D11ShaderResourceView>; 1],
    mutex: IDXGIKeyedMutex,
}

impl OpenedTextures {
    /// Calls `draw` with the texture while the other device keeps its hands off it.
    pub(crate) fn with(
        &mut self,
        device: &ID3D11Device,
        texture: &SharedTexture,
        draw: impl FnOnce(&[Option<ID3D11ShaderResourceView>]) -> Result<()>,
    ) -> Result<()> {
        if !self.0.iter().any(|opened| opened.id == texture.id) {
            match Opened::new(device, texture) {
                Ok(opened) => self.0.push(opened),
                Err(error) => {
                    // Whoever made it can send its pictures another way.
                    if !texture.failed.swap(true, Ordering::Relaxed) {
                        log::warn!("can't open a shared texture: {error:?}");
                    }
                    return Ok(());
                }
            }
        }
        let opened = self.0.iter().find(|opened| opened.id == texture.id).context("just opened")?;
        // A timeout is a success to `AcquireSync`, so its own answer is needed.
        let locked = unsafe {
            (Interface::vtable(&opened.mutex).AcquireSync)(Interface::as_raw(&opened.mutex), 0, PATIENCE_MS)
        };
        if locked != S_OK {
            texture.failed.store(true, Ordering::Relaxed);
            return Ok(());
        }
        let drawn = draw(&opened.view);
        unsafe { opened.mutex.ReleaseSync(0) }.context("Releasing a shared texture")?;
        drawn
    }

    /// Lets go of those whose maker has.
    pub(crate) fn tidy(&mut self) {
        self.0.retain(|opened| opened.alive.strong_count() > 0);
    }

    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }
}

impl Opened {
    fn new(device: &ID3D11Device, texture: &SharedTexture) -> Result<Self> {
        let mut opened: Option<ID3D11Texture2D> = None;
        unsafe { device.OpenSharedResource(HANDLE(texture.handle as _), &mut opened) }?;
        let opened = opened.context("no texture")?;
        let mutex = opened.cast::<IDXGIKeyedMutex>()?;
        let mut view = None;
        unsafe { device.CreateShaderResourceView(&opened, None, Some(&mut view)) }?;
        Ok(Self { id: texture.id, alive: std::sync::Arc::downgrade(&texture.keep), view: [view], mutex })
    }
}
