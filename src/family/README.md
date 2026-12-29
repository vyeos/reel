# The shared folder

What [Still](https://github.com/vyeos/still), [Reel](https://github.com/vyeos/reel)
and [Leaf](https://github.com/vyeos/leaf) have in common: the look, the
widgets, Settings, the keys and the updates. The look follows
[Hull](https://github.com/vyeos/hull), the desktop shell.

The folder is **copied, not linked**, so each repository builds on its own. It
is the same, byte for byte, in all three: change it in one app, copy it to the
other two, and build and test all three. Nothing in it names an app, which
passes itself in as `family::AppInfo` (`main.rs`). What only one app needs
belongs in that app.

## The look

1. **The content is the interface.** The window is mostly the picture, the
   pages or the video. Controls float over it and get out of the way in full
   screen.
2. **Calm.** A panel is nearly one color. What stands on it (a card, a
   button, a field, a group) is a plain fill, `theme::fill()`.
3. **No outlines, no lines.** Only what floats has an edge, and the field that
   is typed into. Space parts things: `divider()` and `menu_separator()` are
   room, not lines.
4. **The accent means "on".** A tool or a mode that is on has the accent on
   `accent_subtle`; the one thing to do is a `Primary` button. One choice among
   several (a segment, a tab, a page in Settings) has `active` behind it and
   plain text. Nothing is colored for decoration.
5. **Solid.** No Mica, no blur, no gradients or glows. The app icon is the one
   thing with depth.
6. **Everything has a key.** Tooltips name it and `?` lists them all.
7. **Few settings, no theme gallery.** What is rare is for the theme file.

### Color

`look.rs` works everything out from a background, a foreground and an accent.
Drawing code calls `theme::*` and never names a color of its own.

| Function | Use |
| --- | --- |
| `window`, `stage`, `elevated` | the window; behind the content, darker; what floats, lighter |
| `scrim` | over the window, behind a dialog |
| `fill`, `hover`, `active` | at rest; under the pointer; selected, open or pressed |
| `border_strong` | the edge of what floats |
| `track` | sliders and progress |
| `text`, `text_muted`, `text_faint` | main text; labels and idle icons; details and hints (at least 4.5 to 1 wherever it stands) |
| `accent`, `accent_hover`, `accent_subtle`, `on_accent` | what is on, and the primary button |
| `danger`, `on_danger` | errors, and the close button under the pointer |

The accents: Still `#55b4d4`, Reel `#e8853d`, Leaf `#ebb83c`. A light
background darkens them until they can be read.

### Shape

Every radius goes through `r()`, which applies the theme's corners, with a
size from `look::round`. What lies in something else is less round than it.

| Size | | For |
| --- | --- | --- |
| `PANEL` | 22 | dialogs, Settings |
| `SMALL` | 16 | islands, menus, messages |
| `CARD` | 14 | a card on a panel |
| `ROW` | 10 | a button, a field, a row under the pointer |
| `CHIP` | 7 | a key, a choice in a row of them |

Controls are 30 px high, the title bar 42. Islands stand 14 px from the edge
and 8 px apart. `overflow_hidden` clips to rectangles in GPUI: what touches a
rounded corner needs a radius of its own.

### Type

Segoe UI Variable on Windows, the bundled Barlow Semi Condensed elsewhere, and
JetBrains Mono for numbers that change, paths and keys. Text is 13, buttons
and headings 12.5, details 12, a dialog's title 16. Every size goes through
`fs()`, and every box that holds text has to live with 80 to 130%. Sentence
case, short and plain; an error says what happened and stops.

### Motion

Ease-out, 180 ms for what appears, 160 ms for a switch, nothing over 300.
Hover is instant, and what a key opens many times a day (Settings, dialogs,
find) doesn't animate. With Windows' animation effects off nothing moves:
ask `theme::still()`.

### Icons

One set in `icons/`: a 24 px view box, strokes of 1.7 with round ends, no color
of their own (tests check it). Hull draws the same shapes. A new one is a file
there and its name in `icons.rs`.

## Shared keys

An action the apps share has the same key in all of them. On macOS, Ctrl is
Cmd.

| Action | Keys |
| --- | --- |
| Full screen | `F` or `F11`; `Esc` leaves, once nothing else is open |
| Shortcuts | `?` |
| Settings | `Ctrl ,` |
| Sidebar | `Ctrl B` |
| Zoom in, out | `Ctrl =`, `Ctrl -` |
| Fit, actual size, fit width | `Ctrl 0`, `Ctrl 1`, `Ctrl 2` |

Tab goes through the controls, Enter or Space presses the one with the ring,
Esc goes back to the content.

## The theme file

`theme.toml` in the folder the apps share (`%APPDATA%\vyeos`,
`~/Library/Application Support/vyeos`, `~/.config/vyeos`). Open apps pick up a
change within two seconds. `[look]` is for every app; `[still]`, `[reel]` and
`[leaf]` hold what is different in one. Settings changes single lines and keeps
the rest, comments too; what makes no sense is skipped.

```toml
[look]
background = "#141417"
foreground = "#fafafa"   # every grey, border and fill is mixed from these two
accent = ""              # "" = each app's own
corners = "soft"         # sharp, soft, round
bars = "islands"         # islands, bar, cinema (Reel)
font = ""
mono_font = ""
text_size = 100          # percent, 80 to 130
```

## The files

| File | What it does |
| --- | --- |
| `file.rs` | reads and writes `theme.toml` |
| `look.rs` | colors, corners, fonts and text size, worked out from it. Drawing code reads them on every call, so a change is `look::set` and a redraw |
| `kit.rs` | the widgets: title bar, dock, islands, cards, buttons, segments, menus, dialogs, tooltips, messages, the empty and error screens |
| `focus.rs` | which part of the window has the keys; dialogs that keep them |
| `menu.rs` | the right-click menu |
| `input.rs` | the text input |
| `fonts.rs` | the list of installed fonts in Settings |
| `panel.rs` | Settings and the title bar's update button. An app adds a page of its own with `Settings::set_app_page`, made of `kit::card()` and `panel::row` |
| `update.rs` | release checks, downloads and installs |
| `quit.rs` | asks every window before the app quits or restarts |
| `instance.rs` | one running app: a later start hands over its files and ends |

## Starting another app

Copy Still's skeleton: `Cargo.toml`, `build.rs`, `main.rs`, `platform.rs`,
`assets.rs`, `theme.rs`, this folder, `patches/`, `ui/titlebar.rs` and the
release setup. Pick an accent clearly apart from the others, and not red. Write
the engine first, with tests and without a window, then `viewer/` (behavior)
and `ui/` (drawing) around it.
