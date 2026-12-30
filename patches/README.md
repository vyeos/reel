# Patched dependencies

- `gpui_renderer_d3d11` 0.3.0, which draws on Windows:
  - Pictures go to the graphics card through a few buffers of its own
    (`src/staging.rs`) instead of the driver's, and `release_upload_memory`
    gives back what they and freed pictures took. GPUI's own way left hundreds
    of megabytes behind after showing many frames. Changed: `upload`
    and `remove` in `directx_atlas.rs`.
  - Large pictures without any color, like a scan, are stored at one
    byte a pixel instead of four (`is_gray` in `directx_atlas.rs`), with a
    shader of their own (`gray_sprite` in `shaders.hlsl` and `build.rs`).
  - No depth buffer, and no pass of its own for opaque rectangles
    (`directx_renderer.rs`, `shaders.hlsl`): they are drawn in order like
    everything else, as in GPUI 0.2. It took four bytes for every pixel of the
    window.
  - `start_graphics` makes the Direct3D device on a thread of its own while the
    rest of the app starts (`directx_devices.rs`). The driver takes 130 to
    160 ms for it.
  - It draws textures of another Direct3D device (`src/shared_texture.rs`,
    `draw_surfaces` in `directx_renderer.rs`, `shared_sprite` in `shaders.hlsl`
    and `build.rs`), for the patch below. `release_upload_memory` closes those
    the other device let go of, too, so that a paused or hidden window doesn't
    keep them.

  The copy is the same as in Leaf and Still, but for the shared textures.
- `gpui` 0.3.0, so that a window can be given such a texture:
  `Window::paint_shared_texture` draws one (`src/shared_texture.rs`,
  `PaintSurface` in `src/scene.rs`, `src/window.rs`). Video frames stay on the
  graphics card with it (`src/engine/on_card.rs`), which was much of what
  playing cost the processor. `swap_shared_texture` shows the next one without
  drawing the window around it again. The examples, tests and docs are left out.

Drop them once GPUI does this itself.
