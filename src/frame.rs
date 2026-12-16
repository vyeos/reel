//! Saving the frame on screen: its file name, and the PNG.

use std::path::{Path, PathBuf};

/// Default file for a saved frame: next to the video, named for where it is,
/// `name (frame 0-12-05).png`, then `name (frame 0-12-05 2).png` if that is taken.
pub fn frame_path(source: &Path, stamp: &str) -> PathBuf {
    let dir = source.parent().unwrap_or(Path::new(""));
    let stem = source.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "frame".into());
    // `:` and `.` don't belong in file names.
    let stamp = stamp.replace([':', '.'], "-");
    (1..)
        .map(|n| {
            let name = if n == 1 { format!("{stem} (frame {stamp}).png") } else { format!("{stem} (frame {stamp} {n}).png") };
            dir.join(name)
        })
        .find(|path| !path.exists())
        .unwrap()
}

/// Frames are saved as PNG whatever name the dialog was given.
pub fn with_png_extension(path: PathBuf) -> PathBuf {
    if path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("png")) {
        path
    } else {
        let mut name = path.file_name().unwrap_or_default().to_os_string();
        name.push(".png");
        path.with_file_name(name)
    }
}

/// Writes BGRA pixels (as the engine hands them out) to a PNG.
pub fn write_png(path: &Path, width: u32, height: u32, mut pixels: Vec<u8>) -> Result<(), String> {
    for px in pixels.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    let image = image::RgbaImage::from_raw(width, height, pixels).ok_or("The frame couldn't be read.")?;
    image
        .save_with_format(path, image::ImageFormat::Png)
        .map_err(|err| format!("Couldn't save the frame ({err})."))
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{frame_path, with_png_extension, write_png};

    #[test]
    fn frame_files() {
        let dir = std::env::temp_dir().join(format!("reel-frame-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("holiday.mkv");
        let first = frame_path(&source, "0:12:05");
        assert_eq!(first, dir.join("holiday (frame 0-12-05).png"));

        // BGRA in, RGBA PNG out.
        write_png(&first, 1, 1, vec![10, 20, 30, 255]).unwrap();
        let back = image::open(&first).unwrap().to_rgba8();
        assert_eq!(back.get_pixel(0, 0).0, [30, 20, 10, 255]);
        assert_eq!(frame_path(&source, "0:12:05"), dir.join("holiday (frame 0-12-05 2).png"));
        std::fs::remove_dir_all(&dir).unwrap();

        assert_eq!(with_png_extension("a/b".into()), PathBuf::from("a/b.png"));
        assert_eq!(with_png_extension("a/b.PNG".into()), Path::new("a/b.PNG"));
        assert_eq!(with_png_extension("a/b.jpg".into()), PathBuf::from("a/b.jpg.png"));
    }
}
