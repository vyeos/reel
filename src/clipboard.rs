//! Copying a frame. GPUI's own clipboard takes only text on Linux, so this has
//! its own, as Still does.

use std::sync::Mutex;

use arboard::{Clipboard, Error, ImageData};

use crate::frame::Picture;

/// Kept open: on Linux what was copied lives only as long as this.
static BOARD: Mutex<Option<Clipboard>> = Mutex::new(None);

/// Not quick for a large frame: not for the UI thread.
pub fn copy(picture: Picture) -> Result<(), String> {
    let (width, height) = (picture.width as usize, picture.height as usize);
    let image = ImageData { width, height, bytes: picture.into_rgba().into() };
    let mut board = BOARD.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let set = |board: &mut Option<Clipboard>| -> Result<(), Error> {
        let open = match board.as_mut() {
            Some(open) => open,
            None => board.insert(Clipboard::new()?),
        };
        open.set_image(image)
    };
    set(&mut board).map_err(|err| format!("Couldn't copy the frame ({err})."))
}

/// Hands what was copied to the system before Reel ends, where it can.
pub fn close() {
    if let Ok(mut board) = BOARD.lock() {
        board.take();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Through the system's clipboard. A machine without a screen has none.
    #[test]
    fn a_frame_arrives_in_its_own_colors() {
        if cfg!(target_os = "linux") && std::env::var_os("DISPLAY").is_none() {
            eprintln!("no display: the clipboard wasn't tried");
            return;
        }
        copy(Picture { width: 2, height: 1, bgra: vec![1, 2, 3, 255, 4, 5, 6, 255] }).unwrap();
        // Windows can refuse a read while another app looks at the new copy.
        let back = (0..20)
            .find_map(|_| {
                let back = BOARD.lock().unwrap().as_mut().unwrap().get_image();
                back.inspect_err(|_| std::thread::sleep(std::time::Duration::from_millis(50))).ok()
            })
            .expect("the picture can be read back");
        assert_eq!((back.width, back.height), (2, 1));
        assert_eq!(back.bytes[..], [3, 2, 1, 255, 6, 5, 4, 255]);
        close();
    }
}
