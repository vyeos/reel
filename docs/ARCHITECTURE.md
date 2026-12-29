# Architecture

How Reel works inside. How it looks is in [DESIGN.md](DESIGN.md).

Reel is one binary. The window is drawn with [GPUI](https://gpui.rs) on the
graphics card. Decoding, sound and keeping the two in step are left to the
system. What Reel does itself is everything around that: reading what is in a
file, subtitles, cutting without encoding, and the window.

```text
 keys, pointer ──► Player ── Command ──► Engine (Media Foundation, AVFoundation, GStreamer)
                     ▲                      │
                     └── Snapshot, frame ◄──┘
                     │
                     ├──► ui: draws the window
                     └──► clip: writes a file, on a thread of its own
```

## The engine

`src/engine/mod.rs` is the same for every system: `Command`s go in (open, play,
seek, speed, crop, a size to draw at), and out come a `Snapshot` (state,
position, tracks, the subtitle that is due) and the newest frame. There is no
queue of frames: one that wasn't picked up is replaced by the next.

| System | With | Runs on | A frame arrives as |
| --- | --- | --- | --- |
| Windows (`windows.rs`) | Media Foundation's Media Engine | a thread of its own, awake at every vblank while a video plays | a texture on the graphics card (`on_card.rs`), or pixels when the window can't draw that |
| macOS (`macos.rs`) | AVFoundation's `AVPlayer` | the UI thread, at the pace it asks for, since its objects allow no other | pixels |
| Linux (`linux.rs`) | GStreamer's `playbin` | a thread of its own | pixels |

Every backend scales the frame to the size it is shown at before Reel gets it, so
a 4K file in a small window costs little more than a small video. The Media
Engine misses things now and then (a seek that comes to nothing, a picture that
is never handed over); most of what is subtle in `windows.rs` is about noticing
that and asking again. Say in a comment what such a line is for.

Tracks and subtitles are read by Reel (`subtitles.rs`, `src/media`), on a thread
of their own, so they are the same everywhere.

### Small pictures of other moments

`engine/peek` opens a file a second time, without sound, for the previews over the
seek bar and the pictures under Continue watching. It has a thread of its own and
answers only the newest question: a pointer that runs along the bar asks for many
and wants the last. It decodes in software and at the small size, so that it takes
nothing from the video that plays, and settles for the nearest picture it has when
the exact one takes longer than 120 ms. The file is closed 5 s after the last
question. A file that is only in the cloud isn't opened for it.

## Frames to the screen

1. The engine wakes the UI thread through a channel that holds one message.
2. `Player::pull` takes the snapshot and the frame.
3. If only the time went on, and what the controls show would look the same, the
   new texture is swapped into the picture that was drawn last
   (`show_picture_only`). That is most frames. The clock and the seek bar are
   drawn again when the second changes, and for the bar at most 15 times a
   second.
4. Otherwise the window is drawn again as a whole, as GPUI does it.

Step 3 needs a frame on the graphics card, so it is only for Windows; macOS and
Linux draw the window for every frame. GPUI doesn't offer it: see
[patches/README.md](../patches/README.md).

When the window stops drawing (it is minimized or covered), the engine notices
from frames that were never painted, and makes only a few a second. The sound
goes on. Paused, nothing is drawn and the engine sleeps.

## Clips

`src/clip` writes a range of a file into a new one, on a thread that reports its
progress and can be cancelled.

- **Exact** decodes and encodes again (H.264 and AAC in an MP4) with the system's
  codecs, a backend for each system. Turning is written as the MP4's rotation; a
  crop is cut out of the picture.
- **Fast** copies packets, which `src/media` does alike on every system, for MP4
  and MOV (`mp4.rs`) and MKV and WebM (`mkv.rs`). It starts on the keyframe at or
  before the mark.

Either way the file is written under another name, opened again and checked, and
only then renamed. `clip::plan` says beforehand what a clip would lose.

Trimming is a clip that takes the original's place. `src/replace.rs` does that so
that both files exist whatever fails: the original goes to the bin first, then
the copy takes the free name.

A crop is kept on the picture's own orientation (`crop::Region`), not on the
turned one, so that turning, playing and clips agree on it.

## The code

| | |
| --- | --- |
| `main.rs` | start, one running copy, windows |
| `player.rs`, `player/` | what is open and what it is doing: every key and click ends here. `export.rs` has clips, trims and questions, `previews.rs` the small pictures |
| `ui/` | drawing only, a file for each part of the window |
| `engine/`, `media/`, `clip/` | see above |
| `crop.rs`, `times.rs`, `folder.rs` | crop geometry, times as text, the files beside the open one |
| `frame.rs`, `clipboard.rs` | saving and copying a frame |
| `shown.rs` | the frame on screen, pixels or texture |
| `memory.rs`, `prefs.rs` | the volume and where long files were left; Reel's own settings |
| `awake.rs` | keeps the screen on |
| `replace.rs` | puts a trimmed file in its original's place |
| `keys.rs`, `theme.rs`, `platform.rs`, `assets.rs` | keys and the list of them; Reel's own colors and sizes; what differs by system; embedded files |
| `family/` | the shared look, widgets, Settings and updates. It has [rules of its own](../src/family/README.md) |

Nothing slow runs on the UI thread: files are listed, planned, written and read
in the background.

## Performance

Measured on a laptop with integrated graphics at 200%, playing a 1080p file
of 24 frames a second in the window the README shows, release build:

| | |
| --- | --- |
| Playing, controls shown | 175 million processor cycles a second (about 4% of one core), 1 or 2 redraws of the window a second |
| Playing, controls hidden | 165 million, no redraws |
| Paused | 28 million, no redraws |
| Memory | 170 MB of its own |
| From start to a window | about 0.17 s |

Cycles say more than percent here: a laptop slows its cores down when there is
little to do. Short files redraw more often while the controls are shown, since
their seek bar moves faster.

What keeps it there, and has to stay true:

- At most six frames exist at once on Windows (`MOST` in `on_card.rs`), and one
  or two elsewhere. Memory doesn't grow while playing.
- While a video plays, nothing in the window is animated, and only the clock and
  the seek bar change.
- At most 40 small pictures of the open file are kept (about 10 MB), and none
  before the pointer is on the seek bar.
- A frame isn't read back from the graphics card, unless someone saves or copies it.

## Tests

```sh
cargo test --bins          # cutting, containers, subtitles, crops, times, trims
cargo test --test engine   # plays small files with the system's engine
```

The second one plays real files, and so do the `clip::` tests of the first. They
make their videos themselves (`src/media/sample.rs`): each frame spells its own
number in black and white squares, so a test can tell which one it is looking at.
`REEL_CHECK=sound` runs only the engine checks with that in their name. CI runs
all of it on the three systems.

`examples/` has small tools: `make_demo_video` writes the clip in the README's
pictures, `make_test_video` one to check rotation and sync by eye, and
`engine_probe` and `clip_probe` try the engine and the export without a window.
