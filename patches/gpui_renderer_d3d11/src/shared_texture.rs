//! Opens the textures of [`SharedTexture`]s, pictures that another Direct3D 11
//! device made, to draw them here.

use std::any::Any;
use std::cell::RefCell;
use std::mem::ManuallyDrop;
use std::sync::Weak;
use std::sync::atomic::Ordering;

use anyhow::{Context, Result};
use windows::Win32::Foundation::{HANDLE, S_OK};
use windows::Win32::Graphics::{
    Direct3D11::{ID3D11Device, ID3D11DeviceContext, ID3D11ShaderResourceView, ID3D11Texture2D},
    Dxgi::IDXGIKeyedMutex,
};
use windows::core::Interface;

use gpui::SharedTexture;

use crate::staging;

/// How long the other device may still be busy with a picture it handed over.
const PATIENCE_MS: u32 = 100;

// Not in the renderer, so that they can be let go of while no window draws. Not
// dropped with the thread: at the end of the program the driver may be gone already.
thread_local! {
    /// The textures the windows' device has opened, for as long as they exist.
    static OPENED: RefCell<ManuallyDrop<Vec<Opened>>> = const { RefCell::new(ManuallyDrop::new(Vec::new())) };
}

struct Opened {
    id: u64,
    alive: Weak<dyn Any + Send + Sync>,
    view: [Option<ID3D11ShaderResourceView>; 1],
    mutex: IDXGIKeyedMutex,
}

/// Calls `draw` with the texture while the other device keeps its hands off it.
pub(crate) fn with(
    device: &ID3D11Device,
    texture: &SharedTexture,
    draw: impl FnOnce(&[Option<ID3D11ShaderResourceView>]) -> Result<()>,
) -> Result<()> {
    OPENED.with_borrow_mut(|all| {
        if !all.iter().any(|opened| opened.id == texture.id) {
            match Opened::new(device, texture) {
                Ok(opened) => all.push(opened),
                Err(error) => {
                    // Whoever made it can send its pictures another way.
                    if !texture.failed.swap(true, Ordering::Relaxed) {
                        log::warn!("can't open a shared texture: {error:?}");
                    }
                    return Ok(());
                }
            }
        }
        let opened = all.iter().find(|opened| opened.id == texture.id).context("just opened")?;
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
    })
}

/// Lets go of those whose maker has. Their memory is only free once nobody has them
/// open. Returns where they were, if there were any.
pub(crate) fn tidy() -> Option<ID3D11DeviceContext> {
    OPENED.with_borrow_mut(|all| {
        let gone = all.iter().find(|opened| opened.alive.strong_count() == 0)?;
        let device = gone.view[0].as_ref().and_then(|view| unsafe { view.GetDevice() }.ok());
        all.retain(|opened| opened.alive.strong_count() > 0);
        let context = unsafe { device?.GetImmediateContext() }.ok()?;
        // The driver keeps some of it until it is asked.
        staging::used(&context);
        Some(context)
    })
}

pub(crate) fn clear() {
    OPENED.with_borrow_mut(|all| all.clear());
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
