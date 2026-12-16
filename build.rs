//! Turns the logo SVGs into the app icon.
//!
//! - Every system: `OUT_DIR/icon-512.png`, used as the window icon on Linux (X11)
//!   and the Dock icon on macOS (see `src/platform.rs`).
//!   The empty screen shows it too.
//! - Every system: `OUT_DIR/mark-<size>.png`, the mark in the title bar.
//! - Windows: a multi-size `.ico` embedded as icon resource 1, which gpui loads
//!   for the window, title bar and taskbar. Small sizes use the simplified mark,
//!   which stays legible at 16-32 px.

use std::{env, fs, path::PathBuf};

const FULL_LOGO: &str = "assets/brand/logo.svg";
const SMALL_LOGO: &str = "assets/brand/logo-small.svg";
/// 16 px at 100 to 300 % scaling. `src/assets.rs` lists the same sizes.
const MARK_SIZES: [u32; 7] = [16, 20, 24, 28, 32, 40, 48];

fn main() {
    println!("cargo:rerun-if-changed={FULL_LOGO}");
    println!("cargo:rerun-if-changed={SMALL_LOGO}");
    println!("cargo:rerun-if-changed=build.rs");

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let png = render(FULL_LOGO, 512).encode_png().expect("encode the icon PNG");
    fs::write(out_dir.join("icon-512.png"), png).expect("write the icon PNG");

    // The mark in the title bar, at each size a display scale needs.
    for size in MARK_SIZES {
        let png = render(SMALL_LOGO, size).encode_png().expect("encode the mark PNG");
        fs::write(out_dir.join(format!("mark-{size}.png")), png).expect("write the mark PNG");
    }

    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_windows_icon(&out_dir);
    }
}

fn embed_windows_icon(out_dir: &std::path::Path) {
    let ico_path = out_dir.join("reel.ico");

    let mut icon = ico::IconDir::new(ico::ResourceType::Icon);
    for (size, svg) in [
        (16, SMALL_LOGO),
        (20, SMALL_LOGO),
        (24, SMALL_LOGO),
        (32, SMALL_LOGO),
        (40, FULL_LOGO),
        (48, FULL_LOGO),
        (64, FULL_LOGO),
        (128, FULL_LOGO),
        (256, FULL_LOGO),
    ] {
        let rgba = rasterize(svg, size);
        let image = ico::IconImage::from_rgba_data(size, size, rgba);
        icon.add_entry(ico::IconDirEntry::encode(&image).expect("encode icon image"));
    }
    icon.write(fs::File::create(&ico_path).expect("create .ico")).expect("write .ico");

    let rc_path = out_dir.join("reel.rc");
    let ico_literal = ico_path.display().to_string().replace('\\', "\\\\");
    fs::write(&rc_path, format!("1 ICON \"{ico_literal}\"\n")).expect("write .rc");
    embed_resource::compile(&rc_path, embed_resource::NONE)
        .manifest_optional()
        .expect("embed the app icon");
}

/// Renders an SVG at `size`x`size` (premultiplied alpha).
fn render(path: &str, size: u32) -> resvg::tiny_skia::Pixmap {
    use resvg::{tiny_skia, usvg};

    let data = fs::read(path).unwrap_or_else(|e| panic!("read {path}: {e}"));
    let tree = usvg::Tree::from_data(&data, &usvg::Options::default()).unwrap_or_else(|e| panic!("parse {path}: {e}"));
    let mut pixmap = tiny_skia::Pixmap::new(size, size).expect("pixmap");
    let scale = size as f32 / tree.size().width().max(tree.size().height());
    resvg::render(&tree, tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());
    pixmap
}

/// Renders an SVG to straight (non-premultiplied) RGBA at `size`x`size`.
fn rasterize(path: &str, size: u32) -> Vec<u8> {
    render(path, size)
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        })
        .collect()
}
