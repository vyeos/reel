# Design

How Reel looks and why. It follows the house design, the same in
[Still](https://github.com/vyeos/still), Reel and
[Leaf](https://github.com/vyeos/leaf): soft panels, thin borders, quiet fills,
islands floating over the content, and one accent. The first part of this file
is what all three share; the second, from [Reel's window](#reels-window) on, is
Reel's own.

## Principles

1. **The content is the interface.** The window is mostly the video. The
   controls float over it on an island and get out of the way while it plays.
2. **Quiet.** Everything is a thin veil of the foreground over the
   background. The accent is the only color, and it means something: this is
   on, this is selected, this is the one thing to do.
3. **Soft, not decorated.** Rounded panels, one hairline border, one shadow
   under what floats. No gradients, glows or tracked capitals. The app icon is
   the one thing with depth, and Cinema's shade the one gradient: it is what
   makes controls right on the picture readable.
4. **Everything has a key.** Every action has a shortcut, tooltips name it,
   and `?` lists them all. Tab goes through the controls, Enter or Space
   presses the one with the ring, and Esc goes back to the content.
5. **Few settings.** Settings offers what most people would look for; the
   theme file has the rest.

## Shared keys

The apps answer the same keys for the actions they share. On macOS, Ctrl is
Cmd.

| Action | Keys |
| --- | --- |
| Full screen | `F` or `F11` |
| Leave full screen | `Esc`, once nothing else is open to close |
| Shortcuts | `?` |
| Settings | `Ctrl ,` |

A shared action gets one key (two at most), not a key for every habit.

## The theme file

One file sets the look of every app: `theme.toml` in the folder the apps share
(`%APPDATA%\vyeos`, `~/Library/Application Support/vyeos`,
`~/.config/vyeos`). Open apps pick up a change within two seconds.

```toml
[look]                   # every app
background = "#141417"
foreground = "#fafafa"   # every grey, border and fill is mixed from these two
accent = ""              # "" = each app's own
corners = "soft"         # sharp, soft, round
bars = "islands"         # islands, bar, cinema (Reel)
font = ""                # "" = Segoe UI Variable on Windows
mono_font = ""           # "" = JetBrains Mono
text_size = 100          # percent, 80 to 130

[reel]                   # only what is different in Reel
bars = "bar"
```

Settings > Look changes the same file, for all apps or only this one: the
fonts too, from what is installed, and the text size. Any other color is for
the file. Everything drawn has to
work in all of it: light and dark, each kind of corners, 80 to 130% text,
islands, one bar and Cinema, and a change between them while the app runs.

## Color

Worked out in `src/family/look.rs` from the background, the foreground and the
accent. Drawing code calls `theme::*` and never names a color itself.

| Function | What it is | Use |
| --- | --- | --- |
| `window` | the background | title bar, empty and error screens |
| `stage` | background toward black, solid | behind the picture |
| `elevated` | a step above the background, solid | islands, messages, menus, dialogs, tooltips |
| `scrim` | black at 50% | behind a dialog |
| `border`, `border_strong` | foreground at 8%, 14% | dividers and controls; things that float |
| `fill`, `hover`, `active` | foreground at 6%, 9%, 14% | at rest; under the pointer; selected, open or pressed |
| `track` | foreground at 18% | the seek bar, the volume, progress |
| `text`, `text_muted`, `text_faint` | foreground, 30% and up to 48% toward the background, `text_faint` never below 4.5 to 1 | main text; labels and idle icons; details and hints |
| `accent`, `accent_hover` | Reel's is `#e8853d`, a warm orange | what is on, the primary button, what has played |
| `accent_subtle` | accent at 16% | behind something that is on |
| `on_accent` | near-black or white, whichever reads | text on the accent |
| `danger`, `on_danger` | `#f87171`, and what reads on it | errors; the close button under the pointer |

On a light background the accent is darkened until it reads. Something that is
on has the accent on `accent_subtle`; one choice among several has `active`
behind it and plain text.

## Type

| Role | Size | Weight |
| --- | --- | --- |
| Interface text | 13 | Regular; Medium for names and buttons |
| Buttons, tooltips, messages | 12.5 | Medium |
| Group heading | 12.5 | SemiBold, `text_muted` |
| Times, numbers that change, paths, keys | 11–12, mono | Regular |
| Page or dialog title | 16–17 | SemiBold |
| Empty screen headline | 22 | SemiBold |

- Windows' own Segoe UI Variable, and JetBrains Mono for numbers and keys, as in
  Hull, until other fonts are chosen in Settings. macOS and Linux get Barlow Semi
  Condensed for Segoe. The apps carry JetBrains Mono and Barlow (`assets/fonts`,
  SIL Open Font License).
- Every size goes through `fs()`, which applies the theme's text size.
- Sentence case everywhere. Short, plain copy: "Open a video". An error says
  what happened and stops.

## Shape and spacing

| Element | Size | Radius |
| --- | --- | --- |
| Dialog, Settings | 20 px inside | 16 |
| Island, on-screen message | 42 px tall, 5 px inside | 14 |
| Menu, file info | 5 px inside | 12 |
| Title bar cluster | 32 px tall | 10 |
| Button, icon button, field, segments | 30 px tall | 9 |
| Menu row, chip | 30, 28 px tall | 8 |
| Key cap | 20 px tall | 5 |

- Every radius goes through `r()`, which applies the theme's corners; full
  rounds through `pill()`.
- Spacing steps: 2, 4, 6, 8, 10, 14, 20 px. Islands stand 14 px from the edge
  and 8 px apart.

## Icons

- 24 × 24 view box, shown at 16 px. Strokes 1.7, round caps and joins, 2–3 px
  corners on boxes. Only the transport (play, pause, back, forward) is filled.
- They are in `src/family/icons`, the same files in every app, and Hull draws
  the same shapes. The same action has the same icon everywhere.
- Color comes from the element, never from the SVG.
- The window's buttons are drawn like the rest: 31 px boxes with the same
  hover, in the title bar's row. Close turns `danger`, with `on_danger` on it.
- **The app icon** (`assets/brand/logo.svg`) is a film reel in metal with a
  white hub, the wound film showing through its holes, on a near-black tile lit
  from above. `logo-small.svg` is a simpler drawing for 16–32 px. `build.rs` renders both.

## Motion

- Ease-out, 180 ms for what appears, 160 ms for a switch. What a key opens
  many times a day (Settings, dialogs) doesn't animate, and hover is instant.
- With Windows' animation effects off, nothing moves (`theme::still()`).

## Keys and focus

- What is open over the content has the keys: a menu, a dialog or Settings.
  Behind Settings only its own keys, `?` and `Esc` still work; behind a dialog
  or a menu nothing does. A picture never turns because someone typed in Settings.
- A dialog takes the keys as it opens, Tab stays inside it, and what had them
  gets them back.
- The ring is 2 px of the accent (of the text on an accent button), inside the
  control, so nothing moves. It shows only after Tab: a click presses a button
  but leaves the keys with the content.
- A right click opens a menu of what can be done there, the shortcut beside
  each row. What can't be done now is dimmed, not left out.
- In the speed and tracks menus the arrows go from row to row, as in that one,
  and the volume stays as it is.

The widgets that follow all this are in `src/family/kit.rs`. Use them before
drawing something new, and change them in every app or in none.

## Reel's window

**Title bar.** At the left, the file's name. It is a button: the panel under
it has the full path, the picture's size and the length, Copy path and Show in
folder. At the right, the update button when there is an update, then Open,
Shortcuts and Settings.

**The controls** come in three styles (Settings > Look > Controls, `bars` in the
theme file):

| Style | |
| --- | --- |
| Islands | three islands over a seek bar that runs along the window's bottom edge, 14 px from the sides: mute, volume and the time at the left; previous file, back, play, forward, next file in the middle; speed, tracks, clip, rotate, crop, save frame, full screen at the right |
| One bar | two rows on a bar under the picture: the time, the seek bar and the length; then mute, volume and its number, speed, tracks at the left, playing in the middle, the tools at the right |
| Cinema | no panel: the picture darkens toward the bottom, and the seek bar and one row of buttons stand right on it, playing, mute and the time at the left, the rest at the right |

- Play is the one that stands out: a solid disc on its island, wider and filled
  on the bar, the largest shape in Cinema. On islands and on the bar it stands
  in the middle of the window.
- With islands the picture shows between the parts and takes clicks there.
- What is right on the picture (the seek bar with islands, everything in Cinema)
  has the same colors on every theme, light on dark (`theme::over_picture`), and
  the seek bar has a dark edge, for bright scenes.
- In Cinema the volume slider opens while the pointer is on mute, and for a
  moment when a key changes the volume.
- Under 800 px, islands and Cinema put clip, rotate, crop and save frame in a
  menu, lit while one of them is on, and leave out the length. On the bar the
  volume slider gives way first, then its number.
- `cinema` is Reel's alone. Picked for all apps, the others stay on islands.
- Times are `m:ss` (`h:mm:ss` in a file over an hour) while a video plays,
  which is what people read them for. They go to the frame, `m:ss:ff`
  (hundredths when the frame rate isn't known), while a frame is being looked
  for: paused, stepping or with clip marks. The time under the pointer reads
  the same way. Times never run past the length, and always have room for the
  longest one, so the bar doesn't move while they run or when frames appear.
- Previous and next file (`P`, `N`) are there only when the folder has more
  than one, and their tooltips say which this is. Files go by name with numbers
  by value, videos with videos and sound with sound, around the end. Nothing
  opens by itself when a file ends.
- The tracks button is there only when there is a choice: a second sound track,
  or subtitles in the file or in an `.srt` named after it. Its menu has the
  sound tracks, the subtitles with Off, and Load subtitles… Subtitles that are
  pictures are listed, dimmed, with why they can't be shown.
- The seek bar's track is 4 px and its hit area 24. What has played is in the
  accent. The white knob shows under the pointer and while dragging, and the
  time under the pointer stands above it, and above the islands.
- Rotate, crop, clip, mute and a speed other than normal are lit while they
  are on.
- There are none on the empty screen: nothing to control.

**Clipping** (`C`) adds a row above the controls, on an island of its own (at
most 880 px) unless there is one bar: Start and End, which set the
marks to the playhead, the clip's length, Exact or Fast, then Trim file, the
primary Save clip and close. Exact starts and ends on the marked frames and is
encoded again; Fast copies the file's own data, so it is quick and loses
nothing, but it starts on the whole picture before the mark. The row says where
that is, or why Fast can't be done. On the seek bar the clip is a band behind the track with a post at
each end, which can be dragged and is drawn over everything else. Progress and
how it went show in the same row, a long reason on two lines. In a narrow
window the buttons wrap onto a row of their own.

**Trimming** takes the file's place, so it asks first: a dialog with the file's
name in the title, what is kept, that the original goes to the Recycle Bin
(Trash), which tracks or quality are lost, Cancel (Esc) and the primary Trim
(Enter). The original is only touched once the new file is written and checked
(`src/replace.rs`). It carries on if another file is opened, and doesn't bring
the first one back.

**Questions** are dialogs (`src/ui/ask.rs`), asked only when something could be
lost: before a trim; when Reel completes a name in the save dialog and that
file exists; when the original can't go to the bin; when Reel is closed or
updated while a clip is being saved. Enter is always the answer that loses
nothing. The one that can't be undone has no key.

**Remembered** from one launch to the next (`src/memory.rs`): the volume and
mute, and where files of 5 minutes and up were left, unless that was in the
first seconds or the last. Such a file goes on from there and says so at the
top, with Start over (`Home`), for 8 s. The newest 100 are kept. Speed,
rotation, crop and the subtitles chosen are not remembered.

**The picture** runs to the window's edges, under the controls: it isn't fitted
above them, since they go away. With one bar it has what the bar leaves.

**The screen** stays on while a video plays (`src/awake.rs`), and not for a file
that is only sound, nor once the video is paused or over. There is no setting for it.

**When the controls hide.** Only what floats over the picture hides: islands and
Cinema in a window, and in full screen the controls and the title with them, in
any style (in Cinema the picture darkens under the title too). One bar in a
window never does.

- They fade out while a video plays and the pointer has rested for about 2 s,
  or has left the window. In full screen the cursor goes with them; in a window
  the title bar and the cursor stay.
- They stay while the video is paused, has ended or can't be played; while the
  pointer is over them; while a menu, a dialog or Settings is open; during a
  drag, crop mode or an export. In a window they also stay over a file that is
  only sound, where they cover nothing.
- Moving the pointer brings them back, and so does any key whose effect they
  show.

**Right click** on the picture opens a menu with what the controls do, for when
they are hidden, and with Copy frame (`Ctrl C`), Load subtitles… and Show in folder.

**Windows.** A file opened from elsewhere while Reel runs plays in the window in
front: two videos at once would talk over each other. Starting Reel by itself
opens another window, for who wants two side by side.

**Don't say it twice.** Volume, mute, speed, seeking and clip marks show on the
controls, so they get no message over the picture: the controls come up
instead. Messages are for what the controls don't show (the rotation, a saved
frame). They stay 1.2 s, and 4.5 s when something went wrong.

**Subtitles** are white on 60% black, one box a line, at the bottom of the
picture and above the controls while those show. Their size follows the
picture's.

**Crop mode** (`Shift C`) replaces the controls with the aspect ratios and the
orientation swap, the crop's size in pixels with Full frame, and Cancel and
Apply, on islands in Cinema too; keys still play and seek. The picture keeps 28 px clear of the edges and
stays clear of the controls and the full-screen title, so every handle can be
reached. It is dimmed outside the crop; inside are rule-of-thirds lines. The
frame is a hairline, with a round handle at each corner and a short bar on each
edge, the same as Still's. These colors (`src/theme.rs`) sit on the picture, so
they are the same on every theme: the accent is kept light even where a light
theme darkens it.

**Playing and pausing** show in the middle of the picture: a play badge that
grows and fades (560 ms), and a pause badge that stays until playback goes on.

**Settings** has a Playback page (`src/prefs.rs`): how far Left, Right and the
buttons beside Play jump (5, 10, 15 or 30 s), and Resume long videos. That one
is a setting because it keeps a list of what was watched, which not everybody
wants: turning it off also deletes the list.

**States.** Empty: the app's icon, "Open a video", one sentence, Open file and
Shortcuts, the formats. Loading: a line along the top edge, and the file's name
in the middle when it takes a moment. Only sound: a speaker and the file's name.
Error: a red mark, what happened, the file's name, the reason, and Open another
file. All are centered above the controls.

**Drag and drop.** A file dropped anywhere opens; an `.srt` goes with the video
that is open. While it is held over the
picture, that has an accent border and `accent_subtle` over it.
