# Design

How Reel looks and behaves, and why. The rules for color, type, corners,
motion and the shared widgets are in
[src/family/README.md](../src/family/README.md), with the theme file; this is
what Reel does with them. How it works inside is in
[ARCHITECTURE.md](ARCHITECTURE.md).

Reel's accent is a warm orange, `#e8853d`.

## The window

The window is the video. It runs to the edges, under the controls: the picture
isn't fitted above them, since they go away. Only One bar has room of its own.

**Title bar.** At the left, the file's name. It is a button: under it are the
folder, the picture's size and the length, Copy path and Show in folder. At
the right, the update button when there is an update, then Open, Shortcuts and
Settings. In full screen the same two parts float over the picture.

## The controls

Three styles, picked in Settings > Look > Controls (`bars` in the theme file):

| Style | |
| --- | --- |
| Islands | three small islands over a seek bar as wide as the window: sound and time at the left, playing in the middle, everything else at the right. The picture shows between them and takes clicks there |
| One bar | a bar under the picture: the time, the seek bar and the length; under them sound, speed and tracks, playing, and the tools |
| Cinema | no panel: the picture darkens toward the bottom, and the seek bar and one row of buttons stand right on it |

- Play is the one that stands out: a solid disc on its island, wider and filled
  on the bar, the largest shape in Cinema.
- The buttons at the right are in three groups, parted by room: what plays
  (speed, tracks), what is done to it (clip, rotate, crop, save frame), and the
  window (full screen). One that is on is lit: a clip, a turn, a crop, a speed
  that isn't normal.
- What is right on the picture has the same colors on every theme, light on dark
  (`theme::over_picture`). The seek bar has a soft shadow there, for bright scenes.
- Cinema's shade is the one gradient in Reel. It is what makes it readable.
- Under 840 px, islands and Cinema put the four tools in a menu and leave out
  the length.
- With nothing open, or a file that can't be played, there are no controls.

**The seek bar** is a line of 4 px in a hit area of 24. Under the pointer and
while dragging it grows to 8, with a knob, and the time there stands over it,
clear of the islands and the clip's row. Over the time is a small picture of that
moment, turned and cropped like the video, once it is there: the time doesn't wait
for it, and the last picture stays until the next one is ready, so that nothing
blinks. What has played is in the accent. With
the islands it is the lowest thing in the window, and listens down to the edge and
out to both sides: in full screen, a pointer thrown into the bottom is on it.

**Times** are `m:ss`, or `h:mm:ss` in a file over an hour. While a frame is being
looked for (paused, or with clip marks) they go on to the frame, `m:ss:ff`, or
to hundredths when the frame rate isn't known. That last part is fainter, so
that `0:14:23` doesn't read as fourteen minutes. The length stays at seconds. A
time never runs past the length, and keeps the width of the longest one.

**Volume** shows as a number while it changes: beside the slider on the bar, over
it elsewhere. In Cinema the slider opens while the pointer is on Mute, and for a
moment when a key changes the volume. A notch of the wheel is 5%; a touchpad
changes it as smoothly as it scrolls.

**Speed** is a small grid, slowest to fastest, so that all nine are within a
short move. The arrows go around in it.

**Tracks** are there only when there is a choice: a second sound track, or
subtitles in the file or in an `.srt` named after it. Subtitles that are pictures
are listed, dimmed, with why they can't be shown.

**Previous and next file** are there only when the folder has more than one, and
their tooltips say which this is. Files go by name with numbers by value, videos
with videos and sound with sound, around the end. Nothing opens by itself when a
file ends.

## When the controls hide

Only what floats over the picture hides: islands and Cinema, and in full screen
every style, with the title.

- They fade once a video plays and the pointer has rested for about 2 s, or has
  left the window. In full screen the pointer goes with them.
- They stay while the video is paused, over or only sound; while the pointer is
  on them; while a menu, a dialog or Settings is open; during a drag, a crop or
  an export.
- Moving the pointer brings them back, and so does a key whose effect they show.

## Over the picture

**Play and Pause** flash in the middle for half a second, as an answer to a click
there. Nothing stays: a video is often paused to look at the picture.

**Messages** are for what the controls don't show (a turn, a saved frame), at the
top, for 1.2 s, or 4.5 s when something went wrong. Volume, speed, seeking and
marks show on the controls, which come up instead: nothing is said twice.

**A seek with a key** also shows how far, at the side it goes to: presses in the
same direction add up while they follow each other ("15 s"), which the seek bar
can't tell. Nothing shows at the very start or end, where nothing moves.

**Subtitles** are white on 60% black, a box for each line, at the bottom of the
picture and above the controls while those show. Their size follows the
picture's.

**A right click** opens a menu with what the controls do, for when they are
hidden, and with Copy frame, Load subtitles and Show in folder. What can't be
done now is dimmed, not left out.

**A file held over the window** gets a frame in the accent and "Drop to open". An
`.srt` goes with the video that is open.

## Clipping

`C` puts the marks on the seek bar and a row over the controls.

- On the bar the clip is a band in the accent with a post at each end to drag.
  What has played is grey meanwhile: the accent is the clip's.
- The row reads as the bar does: Start, how long, End. Pressing Start or End
  sets it to where the video is. Then Exact or Fast, and Trim file, Save clip.
- **Exact** starts and ends on the marked frames and is encoded again. **Fast**
  copies the file's own data: quick and nothing lost, but from the whole picture
  before the mark. The row says where that is, or why it can't be done.
- Progress and how it went show in the same row.
- In a narrow window the row takes two lines.

**Trimming** puts the clip in the file's place, so it asks first: what is kept,
what is lost, and that the original goes to the Recycle Bin (Trash). The original
is touched only once the new file is written and checked.

## Crop mode

`Shift C` puts the crop's controls in place of the others: the aspect ratios and
turning them, the size in pixels with Full frame, Cancel and Apply. The keys
still play and seek.

The picture moves clear of the edges and the controls, so that every handle can
be reached. It is dimmed outside the crop, with lines at the thirds inside. The
frame's colors are the same on every theme (`src/theme.rs`): the accent is kept
light even where a light theme darkens it.

## Questions

A dialog only when something could be lost: before a trim; when Reel completes a
name in the save dialog and that file exists; when the original can't go to the
bin; when Reel is to close while a clip is being saved. Enter is always the
answer that loses nothing. The one that can't be undone has no key.

## Other states

- **Empty:** the app's icon, "Open a video", two buttons, the formats. When long
  videos were left in the middle, Continue watching instead: up to six of them,
  the last watched first, each a picture of where it was left with how much of it
  is done and how long is left. Files that are gone are left out. A right click
  takes one off the list.
- **Opening:** a line along the top edge, and the file's name when it takes a
  moment.
- **Only sound:** a speaker, the file's name and its length.
- **Can't be played:** what happened, which file, why, and Open another file, or
  Next file when the folder has more.

## Settings of its own

The Playback page (`src/prefs.rs`) has four:

- **Seek step:** how far the arrows go.
- **Previews:** the small pictures over the seek bar.
- **Resume long videos.** A setting because it keeps a list of what was watched,
  which not everybody wants; turning it off deletes the list.
- **Continue watching,** while that is on: with pictures, with names only, or not
  at all, for who shares a screen.

What is remembered otherwise is the volume. Files of 5 minutes and up go on
where they were left, unless that was in the first seconds or the last, and say
so at the top with Start over for 8 s. Speed, turn, crop and the chosen subtitles
start fresh with every file or launch.

## Windows

A file opened from elsewhere while Reel runs plays in the window in front: two
videos at once would talk over each other. Starting Reel by itself opens another
window, for who wants two side by side.

The screen stays on while a video plays, and may go off once it is paused, over
or only sound.
