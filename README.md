<p align="center"><img src="assets/brand/logo.svg" width="96" alt="Reel logo"></p>

# Reel

A minimal, fast video player for Windows, macOS and Linux. The window is the
video: the controls float over it and get out of the way, and everything has a
key. It can also cut a clip out of a file, crop, turn, and copy a frame.
Written in Rust with [GPUI](https://gpui.rs).

<p align="center">
  <img src="docs/screenshots/playing.png" alt="Reel paused on a dusk landscape, with a small picture of a later moment over the seek bar" width="900">
</p>

## What it does

**Playing**

- Open a file with `Ctrl O`, by dropping it on the window, with Open with, or as
  `reel clip.mp4`. It plays in the window that is there; start Reel again for a
  second one.
- Seek by 5, 10, 15 or 30 seconds, drag the seek bar with a small picture and the
  time over the pointer, or go frame by frame (`.` and `,`). Paused, times read to
  the frame.
- Files of 5 minutes and up go on where you stopped, with **Start over** one key
  away (`Home`). **Continue watching** has them ready when Reel starts, with
  pictures or only names. Each of these can be turned off.
- Next and previous file in the folder (`N`, `P`), 0.25× to 3× speed, and the
  volume on the mouse wheel.
- Choose the sound track and the subtitles, or load an `.srt`: drop it on the
  window, or name it like the video. `S` steps through them.
- The screen stays on while a video plays.

**Clips and pictures**

- **Clip** (`C`): set the start and the end (`I`, `O`, or drag them), then save the
  part as a new file, or trim the file down to it. *Exact* cuts on the marked
  frames and keeps the turn and crop you set. *Fast* copies without encoding,
  from the whole picture before the mark. A trimmed file's original goes to the
  Recycle Bin (Trash).
- **Crop** (`Shift C`) by dragging a frame or with an aspect ratio, and **rotate**
  (`R`).
- **Copy the frame** on screen (`Ctrl C`) or save it as a PNG (`Shift S`), at the
  video's own size.

<p align="center">
  <img src="docs/screenshots/clip.png" alt="Marking a clip: the start and the end on the seek bar, and Save clip" width="900">
</p>

**The look**

- Controls on small islands, on one bar, or right on the picture (*Cinema*). Dark
  or light, the accent, the corners, the fonts and the text size, all in Settings
  (`Ctrl ,`). One [theme file](src/family/README.md#the-theme-file) holds it, for
  any other color, and other apps of the same family share it if you like.
- `?` lists every key. On macOS, Ctrl is ⌘.

| Shortcuts | Speed |
| --- | --- |
| <img src="docs/screenshots/shortcuts.png" alt="The keyboard shortcuts over a paused video" width="440"> | <img src="docs/screenshots/speed.png" alt="The speed menu with 1.5x selected" width="440"> |

**Light on the computer.** The system decodes, in hardware where it can: Media
Foundation on Windows, AVFoundation on macOS, GStreamer on Linux. Frames are made
at the size they are shown at, on Windows they never leave the graphics card, and
only a few exist at a time. [How it works](docs/ARCHITECTURE.md).

**Updates.** Reel looks for a new release when it starts and every six hours, and
installs it when you click **Update** in the title bar. Can be turned off.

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

Everything works on Windows, macOS and Linux, and CI plays, seeks and saves clips
on all three. Windows has had the most real-world use; issues are welcome.

| | |
| --- | --- |
| [DESIGN.md](docs/DESIGN.md) | how it looks and behaves, and why |
| [ARCHITECTURE.md](docs/ARCHITECTURE.md) | how it works inside |
| [RELEASE.md](docs/RELEASE.md) | how releases are built |

Reel is MIT licensed, and its icons are its own. It bundles
[JetBrains Mono](https://github.com/JetBrains/JetBrainsMono) and, on macOS and
Linux, [Barlow Semi Condensed](https://github.com/jpt/barlow) (on Windows it uses
the system's Segoe UI Variable), both under the SIL Open Font
License (see `assets/fonts`).
