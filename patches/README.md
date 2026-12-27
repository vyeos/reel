# Patched dependencies

- `xattr` 0.2.3 (pulled in by GPUI's HTTP client through `zed-async-tar`)
  uses `libc::ENOATTR`, which libc 0.2.190 removed on Linux and Android.
  This copy uses `ENODATA` there, the value `ENOATTR` always aliased. The only
  change is in `src/sys/mod.rs`. Drop the patch once GPUI moves to xattr 1.x.
- `gpui` 0.2.2, only its Windows part (`src/platform/windows/`):
  - Pictures go to the graphics card through a few buffers of its own
    (`staging.rs`) instead of the driver's, and `release_upload_memory` gives
    back what they and freed pictures took. GPUI's own way left hundreds of
    megabytes behind after showing many frames. A freed picture's texture is
    kept for the next one of the same size, or a playing video grew without
    end. Changed: `upload`, `remove` and `push_texture` in `directx_atlas.rs`.
  - The textures curves are drawn in (`directx_renderer.rs`) are made for the
    first curve. Reel draws none, and they took 65 MB of graphics memory.
  - The Direct3D device is made once instead of twice, and `start_graphics`
    makes it on a thread of its own while the rest of the app starts
    (`directx_devices.rs`, `platform.rs`). The driver takes 130 to 160 ms for it.
  - The list of system fonts isn't checked for changes at the start
    (`direct_write.rs`), which took 50 ms.
  - `Window::paint_shared_texture` draws a texture of another Direct3D device
    (`shared_texture.rs`, `draw_surfaces` in `directx_renderer.rs`, the
    polychrome sprite in `shaders.hlsl`, `PaintSurface` in `scene.rs`). Video
    frames stay on the graphics card with it (`src/engine/on_card.rs`), which
    was much of what playing cost the processor. `swap_shared_texture` shows
    the next one without drawing the window around it again.

  Also: the two functions are exported, two numbers in `taffy.rs` have their
  type written out, and the examples, tests and docs are left out. Drop the
  patch with GPUI 0.3, which does the second and the fourth, and takes the
  first and `start_graphics` as Leaf has them.

  The copy is the same as in Still, but for the shared textures.
