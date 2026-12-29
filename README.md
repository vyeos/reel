<p align="center"><img src="assets/brand/logo.svg" width="96" alt="Reel logo"></p>

# Reel

A minimal, fast video player for the desktop, written in Rust with
[GPUI](https://gpui.rs). Runs on Windows, macOS and Linux.

<p align="center">
  <img src="docs/screenshots/playing.png" alt="Reel paused on a dusk landscape, with the seek bar and controls below" width="900">
</p>

## Features

| Feature | Details |
| --- | --- |
| Open | File picker, drag and drop, `reel clip.mp4`, Open with. A file opened while Reel runs plays in the window in front; start Reel again for a second window |
| Playback | Play/pause, seek by a step you pick in Settings (5, 10, 15 or 30 s), frame step, scrubbing with the time under the pointer. Times read to the frame (`m:ss:ff`) while paused or marking a clip |
| Resume | Files of 5 minutes and up go on where you stopped, with **Start over** one click (`Home`) away. Can be turned off in Settings. The volume is remembered too |
| Folder | Next and previous file in the folder (`N` / `P`) |
| Subtitles and sound | Choose among the file's sound tracks and subtitles, or load an `.srt`: drop it on the window, pick it, or name it like the video. `S` steps through the subtitles |
| Speed | 0.25× to 3× |
| View | Controls that get out of the way while a video plays, full screen (`F` or `F11`; `Esc` leaves it), a right-click menu, rotate in 90° steps |
| Crop | Drag a frame on the picture or pick an aspect ratio (`Shift C`), then Apply. Kept in saved clips, trims and frames |
| Frames | Copy the frame on screen (`Ctrl C`) to paste it into notes or a message, or save it as a PNG (`Shift S`, or the camera button), turned and cropped as shown, at the video's own size |
| Audio | Volume (shown as a number beside its slider), mute, mouse-wheel volume |
| Clips | Mark a start and end (`I` / `O`, or drag the marks on the seek bar), then save that part as a new file or trim the file down to it. **Exact** cuts on the marked frames and keeps the rotation and crop you set; **Fast** copies without encoding, starting on the whole picture before the mark. A trimmed file's original goes to the Recycle Bin (Trash), and Reel asks before it replaces anything |
| Screen | Stays on while a video plays, and may go off again once it is paused or over |
| Shortcuts | Press `?` in the app for the full list |
| Look | Dark or light, the accent, the fonts, the text size, the corners, and the controls on floating islands, on one bar, or right on the picture (**Cinema**) (`Ctrl ,`), for Still, Reel and Leaf together or just this one. One [theme file](docs/DESIGN.md#the-theme-file) holds it all, with any other color |
| Updates | Looks for a new release when it starts and every six hours, downloads it in the background, and installs it when you click **Update** in the title bar. Can be turned off in Settings |

On macOS, Ctrl is ⌘. Full screen, shortcuts and Settings use the same keys in
Still, Reel and Leaf.

| Shortcuts | Speed |
| --- | --- |
| <img src="docs/screenshots/shortcuts.png" alt="The keyboard shortcuts over a paused video" width="440"> | <img src="docs/screenshots/speed.png" alt="The playback speed menu with 1.5x selected" width="440"> |

Decoding is done by the system, in hardware where it can: Media Foundation on
Windows, AVFoundation on macOS and GStreamer on Linux. Frames are scaled on
the GPU to the size they're shown at before Reel reads them, so a 4K file in
a small window costs what a small video does. Reel holds only a couple of
frames in memory: the one on screen and the next on its way.

## Install

Download the installer for your system from the
[latest release](https://github.com/vyeos/reel/releases/latest):

| System | Download | |
| --- | --- | --- |
| Windows (x64) | [reel-windows-x64-setup.exe](https://github.com/vyeos/reel/releases/latest/download/reel-windows-x64-setup.exe) | Run it. No admin rights needed. |
| macOS (Apple Silicon and Intel) | [reel-macos.dmg](https://github.com/vyeos/reel/releases/latest/download/reel-macos.dmg) | Open it and drag Reel to Applications. |
| Ubuntu, Debian | [reel-linux-x64.deb](https://github.com/vyeos/reel/releases/latest/download/reel-linux-x64.deb) | `sudo apt install ./reel-linux-x64.deb` |
| Fedora, openSUSE | [reel-linux-x64.rpm](https://github.com/vyeos/reel/releases/latest/download/reel-linux-x64.rpm) | `sudo dnf install ./reel-linux-x64.rpm` |

Or from a terminal (run again to update):

```powershell
irm https://raw.githubusercontent.com/vyeos/reel/main/scripts/install.ps1 | iex
```

```sh
curl -fsSL https://raw.githubusercontent.com/vyeos/reel/main/scripts/install.sh | sh
```

The macOS app isn't notarized, so the first time, open **System Settings →
Privacy & Security** and click **Open Anyway** next to Reel (the terminal
install skips this).

**Formats.** Whatever the system can decode. Windows plays MP4, MKV, MOV, AVI
and WMV out of the box; HEVC, VP9 and AV1 need their free extensions from the
Microsoft Store. macOS plays MP4, MOV and M4V. On Linux it depends on the
GStreamer plugins that are installed. The packages above ask for the ones that
play most files and save clips; if yours were left out, install
`gstreamer1.0-plugins-good`, `-bad`, `-ugly` and `gstreamer1.0-libav` (Fedora:
`gstreamer1-plugins-good`, `gstreamer1-plugins-bad-free`,
`gstreamer1-plugin-openh264` and `gstreamer1-plugin-libav`).

**Clips.** An exact clip is encoded anew as an MP4 (H.264 and AAC) and works for
any file that plays. A fast one is copied as it is, from MP4, MOV, MKV and WebM
files. Every clip is opened again and checked before it gets its name.

## Build

```sh
cargo run --release -- path/to/video.mp4
```

Linux needs the GStreamer development packages
(`libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev`) and GPUI's usual
X11/Wayland ones; see [`release.yml`](.github/workflows/release.yml).

## Status

Every feature works on Windows, macOS and Linux, and CI plays, seeks and saves
clips on all three. Windows has had the most real-world use; issues welcome.

[DESIGN.md](docs/DESIGN.md) has the design rules and
[RELEASE.md](docs/RELEASE.md) how releases are built.

Reel is MIT licensed, and its icons are its own. It bundles
[JetBrains Mono](https://github.com/JetBrains/JetBrainsMono) and, on macOS and
Linux, [Barlow Semi Condensed](https://github.com/jpt/barlow) (on Windows it uses
the system's Segoe UI Variable), both under the SIL Open Font
License (see `assets/fonts`).
