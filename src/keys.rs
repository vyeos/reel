//! The actions, their keys, and the list the Shortcuts page shows.

use gpui::{App, KeyBinding, actions};

use crate::family::panel::Shortcuts;
use crate::family::secondary;

actions!(
    player,
    [
        Open,
        TogglePlay,
        SeekBack,
        SeekForward,
        VolumeUp,
        VolumeDown,
        ToggleMute,
        ToggleFullscreen,
        Escape,
        SpeedUp,
        SpeedDown,
        SpeedReset,
        RotateCw,
        RotateCcw,
        FrameStep,
        FrameBack,
        Restart,
        ToggleHelp,
        ToggleSettings,
        CloseWindow,
        Quit,
        ToggleClip,
        MarkStart,
        MarkEnd,
        SaveClip,
        TrimFile,
        Confirm,
        SaveFrame,
        CopyFrame,
        ToggleCrop,
        ApplyCrop,
        CycleAspect,
        SwapAspect,
        NextFile,
        PreviousFile,
        NextSubtitles,
        LoadSubtitles,
    ]
);

pub const OPEN_KEYS: &str = if cfg!(target_os = "macos") { "Cmd O" } else { "Ctrl O" };
pub const SAVE_KEYS: &str = if cfg!(target_os = "macos") { "Cmd S" } else { "Ctrl S" };
pub const COPY_KEYS: &str = if cfg!(target_os = "macos") { "Cmd C" } else { "Ctrl C" };
pub const TRIM_KEYS: &str = if cfg!(target_os = "macos") { "Cmd T" } else { "Ctrl T" };
pub const CLOSE_KEYS: &str = if cfg!(target_os = "macos") { "Cmd W" } else { "Ctrl W" };
pub const SETTINGS_KEYS: &str = if cfg!(target_os = "macos") { "Cmd ," } else { "Ctrl ," };

/// Groups of (keys, what they do).
const SHORTCUTS: &[(&str, &[(&str, &str)])] = &[
    (
        "Playback",
        &[
            ("Space / K", "Play or pause"),
            ("Left / Right", "Seek (step in Settings)"),
            (". / ,", "Next / previous frame"),
            ("Home", "Back to start"),
            ("N / P", "Next / previous file in the folder"),
            ("S", "Next subtitles"),
        ],
    ),
    (
        "Audio and speed",
        &[
            ("Up / Down", "Volume"),
            ("M", "Mute"),
            ("] / [", "Faster / slower"),
            ("Backspace", "Normal speed"),
        ],
    ),
    (
        "View",
        &[
            ("F / F11", "Full screen"),
            ("R / Shift R", "Rotate"),
            ("Shift S", "Save frame as image"),
            (COPY_KEYS, "Copy frame"),
            (OPEN_KEYS, "Open file"),
            ("?", "Shortcuts"),
            (SETTINGS_KEYS, "Settings"),
            ("Tab", "Go through the controls"),
            (CLOSE_KEYS, "Close the window"),
        ],
    ),
    (
        "Clip",
        &[
            ("C", "Show clip marks"),
            ("I / O", "Mark start / end"),
            (SAVE_KEYS, "Save clip as new file"),
            (TRIM_KEYS, "Trim file to clip"),
        ],
    ),
    (
        "Crop",
        &[
            ("Shift C", "Crop the picture"),
            ("A / X", "Aspect ratio / turn it"),
            ("Enter / Esc", "Apply / cancel"),
        ],
    ),
];

pub fn bind_keys(cx: &mut App) {
    let ctx = Some("Player");
    // These also work while Settings is open; nothing else reaches the video then.
    let over = Some("Player || Settings");
    cx.bind_keys([
        KeyBinding::new("space", TogglePlay, ctx),
        KeyBinding::new("k", TogglePlay, ctx),
        KeyBinding::new("left", SeekBack, ctx),
        KeyBinding::new("right", SeekForward, ctx),
        KeyBinding::new("up", VolumeUp, ctx),
        KeyBinding::new("down", VolumeDown, ctx),
        KeyBinding::new("m", ToggleMute, ctx),
        KeyBinding::new("f", ToggleFullscreen, ctx),
        KeyBinding::new("f11", ToggleFullscreen, ctx),
        KeyBinding::new("escape", Escape, over),
        KeyBinding::new("]", SpeedUp, ctx),
        KeyBinding::new("[", SpeedDown, ctx),
        KeyBinding::new("backspace", SpeedReset, ctx),
        KeyBinding::new("r", RotateCw, ctx),
        KeyBinding::new("shift-r", RotateCcw, ctx),
        KeyBinding::new(".", FrameStep, ctx),
        KeyBinding::new(",", FrameBack, ctx),
        KeyBinding::new("home", Restart, ctx),
        KeyBinding::new(secondary!("o"), Open, ctx),
        KeyBinding::new("shift-/", ToggleHelp, over),
        KeyBinding::new("?", ToggleHelp, over),
        KeyBinding::new(secondary!(","), ToggleSettings, over),
        KeyBinding::new("c", ToggleClip, ctx),
        KeyBinding::new("i", MarkStart, ctx),
        KeyBinding::new("o", MarkEnd, ctx),
        KeyBinding::new(secondary!("s"), SaveClip, ctx),
        KeyBinding::new(secondary!("t"), TrimFile, ctx),
        KeyBinding::new("n", NextFile, ctx),
        KeyBinding::new("p", PreviousFile, ctx),
        KeyBinding::new("s", NextSubtitles, ctx),
        KeyBinding::new("shift-s", SaveFrame, ctx),
        KeyBinding::new(secondary!("c"), CopyFrame, ctx),
        KeyBinding::new("shift-c", ToggleCrop, ctx),
        // While cropping (the same keys as Still's crop).
        KeyBinding::new("enter", ApplyCrop, Some("Crop")),
        KeyBinding::new("a", CycleAspect, Some("Crop")),
        KeyBinding::new("x", SwapAspect, Some("Crop")),
        // While Reel asks something.
        KeyBinding::new("enter", Confirm, Some("Dialog")),
        KeyBinding::new("escape", Escape, Some("Dialog")),
        KeyBinding::new(secondary!("q"), Quit, None),
        KeyBinding::new(secondary!("w"), CloseWindow, None),
    ]);
}

/// What the Shortcuts page of Settings lists.
pub fn shortcuts() -> Shortcuts {
    SHORTCUTS
        .iter()
        .map(|&(group, rows)| (group.into(), rows.iter().map(|&(keys, what)| (keys.into(), what.into())).collect()))
        .collect()
}
