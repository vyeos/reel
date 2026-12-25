//! The interface icons, compiled into every app: one set, so the same action
//! looks the same everywhere (DESIGN.md, Icons). Hull draws the same shapes.
//!
//! A new icon is a file in `icons/` and its name below. Every app carries all
//! of them, which is some 20 KB.

macro_rules! icons {
    ($($name:literal),* $(,)?) => {
        /// (path, file), as [`super::kit::icon`] asks for them.
        pub const ICONS: &[(&str, &[u8])] = &[
            $((concat!("icons/", $name, ".svg"), include_bytes!(concat!("icons/", $name, ".svg")))),*
        ];
    };
}

icons!(
    "actual-size", "alert", "back", "camera", "check", "close", "crop", "down", "fit", "flip-h",
    "flip-v", "folder", "forward", "fullscreen-exit", "fullscreen", "keyboard", "look", "minus", "more", "next",
    "page-text", "pause", "play", "plus", "prev", "redo", "rotate-ccw", "rotate", "scissors", "search",
    "settings", "sidebar", "skip-back", "skip-forward", "speed", "subtitles", "swap", "undo", "up", "update", "view", "volume-low", "volume-off",
    "volume", "win-max", "win-min", "win-restore", "zoom-in", "zoom-out",
);

#[cfg(test)]
mod tests {
    use super::ICONS;

    /// A 24 px view box, no color of its own, and strokes of 1.7 with round ends.
    #[test]
    fn icons_follow_the_house_rules() {
        for (path, bytes) in ICONS {
            let svg = std::str::from_utf8(bytes).unwrap();
            assert!(svg.contains(r#"viewBox="0 0 24 24""#), "{path}: 24 px view box");
            assert!(svg.contains(r#"fill="none""#), "{path}: no fill but a shape's own");
            if svg.contains("stroke=") {
                assert!(svg.contains(r#"stroke-width="1.7""#), "{path}: 1.7 stroke");
                assert!(svg.contains(r#"stroke-linecap="round""#), "{path}: round caps");
            }
        }
    }

    /// Every file in the folder is in the list.
    #[test]
    fn no_icon_is_left_out() {
        let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/src/family/icons");
        for file in std::fs::read_dir(folder).unwrap() {
            let path = format!("icons/{}", file.unwrap().file_name().to_string_lossy());
            assert!(ICONS.iter().any(|i| i.0 == path), "{path}");
        }
    }
}
