//! Sending pictures to the graphics card through memory of our own, and giving
//! memory back.
//!
//! `UpdateSubresource` copies them through memory of the driver's, which grows
//! with the busiest moment and is kept whatever one does. Here they go through a
//! few staging textures, used over and over. The driver keeps what those and
//! freed pictures took, too, but gives that back when asked to
//! ([`release_upload_memory`]). Measured on a Radeon 880M after sending 1.2 GB,
//! 61 MB of it still shown: 500 MB the first way, 200 MB if asked, 86 MB here.
//!
//! It only gives back when asked, though, and a video has a new picture 30 times a
//! second with no pause to ask in. So the textures of freed pictures are kept for
//! the next ones of the same size ([`keep`], [`reuse`]).

use std::cell::RefCell;
use std::mem::ManuallyDrop;

use anyhow::{Context, Result};
use windows::Win32::Graphics::{
    Direct3D11::{
        D3D11_BOX, D3D11_CPU_ACCESS_WRITE, D3D11_MAP_WRITE, D3D11_MAPPED_SUBRESOURCE,
        D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING, ID3D11Device, ID3D11DeviceContext,
        ID3D11ShaderResourceView, ID3D11Texture2D,
    },
    Dxgi::{
        Common::{DXGI_FORMAT, DXGI_SAMPLE_DESC},
        IDXGIDevice3,
    },
};
use windows::core::Interface;

/// Smaller pictures (glyphs, icons, thumbnails) don't make the driver's memory grow.
const LARGE: usize = 256 << 10;
/// Pixels of one staging texture, 4 MB. Larger pictures go in blocks of this.
const BLOCK: (usize, usize) = (2048, 512);
/// How many there are, as many as two page tiles take. Once all are on their
/// way, the next picture waits for the graphics card: with half as many, longer
/// than copying it takes.
const BLOCKS: usize = 8;
const BYTES_PER_PIXEL: usize = 4;
/// Textures kept for the next pictures: a video frees one for each it shows.
const SPARES: usize = 2;

struct Staging {
    context: ID3D11DeviceContext,
    format: DXGI_FORMAT,
    blocks: Vec<ID3D11Texture2D>,
    next: usize,
}

/// The texture of a freed picture, and the size in pixels it was made for.
struct Spare {
    device: ID3D11Device,
    size: (i32, i32),
    texture: ID3D11Texture2D,
    view: ID3D11ShaderResourceView,
}

// Not dropped with the thread: at the end of the program the driver may be gone
// already.
thread_local! {
    static STAGING: RefCell<ManuallyDrop<Option<Staging>>> = const { RefCell::new(ManuallyDrop::new(None)) };
    static SPARE: RefCell<ManuallyDrop<Vec<Spare>>> = const { RefCell::new(ManuallyDrop::new(Vec::new())) };
    /// Where pictures were sent to or freed since the last release.
    static USED: RefCell<ManuallyDrop<Option<ID3D11DeviceContext>>> = const { RefCell::new(ManuallyDrop::new(None)) };
}

/// There is something for [`release_upload_memory`] to give back.
pub(crate) fn used(context: &ID3D11DeviceContext) {
    USED.with_borrow_mut(|used| **used = Some(context.clone()));
}

/// Keeps a freed picture's texture for [`reuse`], until the next
/// [`release_upload_memory`].
pub(crate) fn keep(
    device: &ID3D11Device,
    size: (i32, i32),
    texture: ID3D11Texture2D,
    view: ID3D11ShaderResourceView,
) {
    SPARE.with_borrow_mut(|spares| {
        if spares.len() < SPARES {
            spares.push(Spare { device: device.clone(), size, texture, view });
        }
    });
}

/// A kept texture made for a picture of exactly this size. When there is none, the
/// pictures have changed size, and what was kept for the old one is let go of.
pub(crate) fn reuse(device: &ID3D11Device, size: (i32, i32)) -> Option<(ID3D11Texture2D, ID3D11ShaderResourceView)> {
    SPARE.with_borrow_mut(|spares| {
        spares.retain(|spare| spare.device == *device && spare.size == size);
        spares.pop().map(|spare| (spare.texture, spare.view))
    })
}

/// Copies a picture of `size` pixels, four bytes each, to `at` in `texture`.
/// Returns whether it did: small ones, and any that fail, are left to the caller.
pub(crate) fn send(
    context: &ID3D11DeviceContext,
    texture: &ID3D11Texture2D,
    format: DXGI_FORMAT,
    at: (u32, u32),
    size: (usize, usize),
    bytes: &[u8],
) -> bool {
    let row = size.0 * BYTES_PER_PIXEL;
    if row * size.1 < LARGE || bytes.len() < row * size.1 {
        return false;
    }
    used(context);
    STAGING.with_borrow_mut(|staging| {
        // Another device, after the graphics card was reset, or another format.
        if staging.as_ref().is_none_or(|s| s.context != *context || s.format != format) {
            **staging = Some(Staging { context: context.clone(), format, blocks: Vec::new(), next: 0 });
        }
        let staging = staging.as_mut().expect("just set");
        for y in (0..size.1).step_by(BLOCK.1) {
            for x in (0..size.0).step_by(BLOCK.0) {
                let block = (BLOCK.0.min(size.0 - x), BLOCK.1.min(size.1 - y));
                let from = &bytes[y * row + x * BYTES_PER_PIXEL..];
                if let Err(error) = staging.send(texture, (at.0 + x as u32, at.1 + y as u32), block, from, row) {
                    log::error!("sending a picture through staging memory: {error:?}");
                    return false;
                }
            }
        }
        true
    })
}

impl Staging {
    fn send(
        &mut self,
        texture: &ID3D11Texture2D,
        at: (u32, u32),
        size: (usize, usize),
        from: &[u8],
        row: usize,
    ) -> Result<()> {
        if self.blocks.len() < BLOCKS {
            self.next = self.blocks.len();
            let device = unsafe { self.context.GetDevice() }?;
            self.blocks.push(create_block(&device, self.format)?);
        }
        let block = &self.blocks[self.next];
        self.next = (self.next + 1) % BLOCKS;
        let width = size.0 * BYTES_PER_PIXEL;
        unsafe {
            let mut to = D3D11_MAPPED_SUBRESOURCE::default();
            // Waits until what was in it before has been copied.
            self.context.Map(block, 0, D3D11_MAP_WRITE, 0, Some(&mut to))?;
            for y in 0..size.1 {
                let line = &from[y * row..][..width];
                let to = to.pData.cast::<u8>().add(y * to.RowPitch as usize);
                std::ptr::copy_nonoverlapping(line.as_ptr(), to, width);
            }
            self.context.Unmap(block, 0);
            let area = D3D11_BOX { left: 0, top: 0, front: 0, right: size.0 as u32, bottom: size.1 as u32, back: 1 };
            self.context.CopySubresourceRegion(texture, 0, at.0, at.1, 0, block, 0, Some(&area));
        }
        Ok(())
    }
}

fn create_block(device: &ID3D11Device, format: DXGI_FORMAT) -> Result<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: BLOCK.0 as u32,
        Height: BLOCK.1 as u32,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
        MiscFlags: 0,
    };
    let mut block = None;
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut block)) }?;
    block.context("no staging texture")
}

/// Gives back the memory that sending and freeing pictures left behind, for when
/// nothing has been drawn for a while. Returns whether to call it again in a
/// tenth of a second: the graphics card has to be done with it first. Takes
/// about a millisecond. Call it on the thread that draws.
pub fn release_upload_memory() -> bool {
    SPARE.with_borrow_mut(|spares| spares.clear());
    if let Some(staging) = STAGING.with_borrow_mut(|staging| staging.take()) {
        let context = staging.context.clone();
        drop(staging);
        // What was let go of is only freed with the next commands sent.
        unsafe { context.Flush() };
        return true;
    }
    let Some(context) = USED.with_borrow_mut(|used| used.take()) else { return false };
    let device = unsafe { context.GetDevice() }.ok().and_then(|device| device.cast::<IDXGIDevice3>().ok());
    if let Some(device) = device {
        unsafe { device.Trim() };
    }
    false
}
