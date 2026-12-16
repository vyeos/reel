# Design

How Reel looks and why. It's written as a portable guide: follow it to give
another desktop app the same feel, and change only the parts marked as
per-app.

## Principles

1. **The content is the interface.** The window is mostly the user's video,
   document or canvas. Chrome sits in two thin bars, top and bottom, and
   disappears in full screen.
2. **Small and quiet.** 16 px icons in 30 px hit areas, 14 px text. Nothing
   competes with the content for attention. One accent color, used sparingly.
3. **Made, not generated.** No stock icon set, no system font, no default
   radius. The fonts are bundled and the icons are drawn for the app, so it
   doesn't look like every other new app.
4. **Hardware, not web.** Think camera menus and broadcast gear: narrow type,
   thin lines, square corners, numbers in a mono with a fixed width. No
   gradients, glows, glass or bouncy motion.
5. **Everything has a key.** Every action has a shortcut. Tooltips name the
   shortcut, and `?` opens the full list. Keys shared with the sibling apps
   are the same in all of them (see Shared keys).
6. **One self-contained binary.** Icons and fonts are compiled in. The app
   looks the same on every machine and needs no installed fonts.

## Shared keys

Still, Reel and Leaf answer the same keys for the actions they share, so
moving between them needs no relearning. A new app binds these too, for
whichever of the actions it has. On macOS, Ctrl is Cmd.

| Action | Keys | Apps |
| --- | --- | --- |
| Full screen | `F` or `F11` | All |
| Leave full screen | `Esc`, once nothing else is open to close | All |
| Shortcuts panel | `?` | All |
| Zoom in / out | `Ctrl =` / `Ctrl -` | Still, Leaf |
| Fit (to window, or the page) | `Ctrl 0` | Still, Leaf |
| Actual size | `Ctrl 1` | Still, Leaf |
| Fit width | `Ctrl 2` | Leaf |

Tooltips and the shortcuts panel show these keys. Keep this list short: a
shared action gets one key (two at most), not a key for every habit.

## Type

| Role | Face | Size | Notes |
| --- | --- | --- | --- |
| Interface text | Barlow Semi Condensed | 14 px | Regular. Medium on buttons, SemiBold for headings. |
| Numbers, file details, keys | Azeret Mono | 11.5–12 px | Timecodes, resolution, keyboard keys, file formats, the volume. Timecodes read to the frame, `m:ss:ff` (hundredths when the frame rate isn't known), and never run past the file's length. |
| Small labels | Barlow Semi Condensed | 12 px SemiBold, capitals, tracked | "NO MEDIA", group headings. |
| Headline | Barlow Semi Condensed | 26–28 px SemiBold | At most one per screen. |

- Both fonts are under the SIL Open Font License, bundled in `assets/fonts`
  and registered at startup with `cx.text_system().add_fonts(...)`.
- Barlow is narrow, so it runs a size larger than a typical UI face (14 px,
  not 13).
- **Windows quirk:** DirectWrite lists the semi-condensed cut under the
  family "Barlow" with a narrower stretch, and GPUI looks fonts up at normal
  stretch. Ask for `"Barlow"` on Windows and `"Barlow Semi Condensed"`
  elsewhere (see `src/theme.rs`).
- GPUI has no letter spacing, so tracked capitals are built letter by letter
  (`label()` in `src/player.rs`: 1.5 px between letters, 6 px between words).
- Use sentence case everywhere except small labels. Write short, plain
  copy: "Open a video to start watching", not "Get started with your media
  journey".

## Icons

Drawn for Reel in a hairline style. Don't reach for Lucide, Heroicons,
Material or similar: the house look relies on these rules.

- 24 × 24 view box, shown at 16 px (18 px for transport controls).
- `stroke-width="1.5"`, `stroke-linecap="square"`, `stroke-linejoin="miter"`,
  `fill="none"`. Corners are sharp. Curves only where the object is round
  (sound waves, a dial).
- One `<path>` per icon where possible. Keep the shapes geometric: straight
  lines on whole or half pixels.
- Play is an outlined triangle. Pause is two plain lines. Skip is two
  outlined triangles.
- Colors come from the element (`text_color`), never from the SVG.
- The window caption buttons (minimize, maximize, close) are thinner still
  (1 px) and follow the platform's look.
- The app icon (`assets/brand/logo.svg`) is the one place with gradients and
  depth: the same reel in metal, with a white hub and the wound film showing
  through its holes, lit from above on a dark tile. Still and Leaf are drawn
  the same way: a glass sun on still water, and a folded leaf.
  `logo-small.svg` is a simpler drawing for 16–32 px. The same icon is the mark
  in the title bar, at 16 px, and fills the empty screen beside the text, at
  240 px. Both are rendered from the SVGs by `build.rs`.

## Color

Cool charcoal surfaces with one warm accent. Per app, change only the accent
(and the brand mark); keep the neutrals.

| Token | Hex | Use |
| --- | --- | --- |
| stage | `#111317` | Behind the content |
| chrome | `#1d2026` | Title bar and control bar |
| elevated | `#262a32` | Menus, panels, tooltips |
| border | `#30353e` | Bar edges, dividers |
| border strong | `#3d434e` | Popover and button outlines |
| hover | `#2a2e36` | Hover fill |
| active | `#343a44` | Pressed or open fill |
| text | `#dce0e5` | Main text |
| text muted | `#a2a8b5` | Secondary text, idle icons |
| text faint | `#6b7280` | Details, separators, hints |
| track | `#3a3f4a` | Slider and seek tracks |
| **accent** | `#e8853d` | Progress, selected items, primary button, labels. **Per app.** |
| accent hover | `#f09a5a` | |
| accent subtle | accent at 14% | Selected row fill |
| on accent | `#1a1410` | Text on the accent |
| danger | `#c42b1c` | Close button hover only |

The accent marks state ("this is on", "this is selected", "you are here").
Don't use it for decoration.

### Themes

The values above are **Charcoal**, the default theme. The Settings panel
(`Ctrl ,`, the sliders button in the title bar) offers three more built in
(Midnight, Graphite and the light Paper) and an accent on top of any of
them: the app's own, or one of seven shared ones (Cyan, Blue, Violet, Rose,
Orange, Amber, Green). A theme can apply to all three apps or to this one
only.

- **Saving** a theme puts it in the shared library, so Still, Reel and Leaf
  all list it. An accent picked on top of a theme isn't saved until you
  save it.
- **Export** writes the theme as a plain-text `.theme` file to send to
  someone; **Import** adds one to the library. The format is in
  `src/family/palette.rs`.
- Light themes darken the accent to keep it readable on light surfaces.
  Code never names a color itself: it calls `theme::*`, which reads the
  theme in use, so a new color goes in `Palette` (or is worked out in
  `Look::new`) for every app at once.
- Reel adds its own **Playback** section between Theme and Updates
  (`src/prefs.rs`, handed to the panel with `Settings::set_app_section`): the
  seek step for Left / Right and the back and forward buttons, as a row of
  segments (5, 10, 15 or 30 s, default 5). It is drawn with the panel's own
  `section`, `label` and `segment`, so it matches the shared sections.

## Shape and spacing

- **The main window keeps the system's corner radius.** Don't draw your own
  outer frame.
- Everything inside is nearly square:

  | Element | Radius |
  | --- | --- |
  | Panels and menus | 4 px |
  | Buttons, tooltips, on-screen messages | 3 px |
  | Menu rows, keyboard keys, small tooltips | 2 px |
  | Slider tracks and knobs | fully round |

- Title bar 34 px (38 px on macOS for the traffic lights). Icon buttons are
  30 × 30 with a 16 px icon. Primary and secondary buttons are 32 px tall
  with 12 px padding.
- Spacing steps: 2, 4, 6, 8, 10, 12, 16 px. The empty state is one column
  centered in the window (at most 880 px): the text left, the mark right.
- One shadow, for things that float (menus): 24 px blur, 8 px down, dark and
  soft. Nothing else has a shadow.

## Layout

- **Top bar:** brand mark, the file name, then app actions (open,
  shortcuts), then caption buttons. The name is a button: it opens the
  file-info panel (full path; resolution, length; Copy path, Show in
  folder).
- **Bottom bar:** full-width progress line on top. Under it, primary
  controls on the left and view controls on the right (rotate, crop, save
  frame). The volume shows as a number beside its slider, faint while muted.
  Clip marks are posts drawn over the seek track, so the clip reads as one
  solid line.
- **Don't repeat the bars over the picture.** Volume, mute, speed and clip
  marks show in the control bar, so they get no on-screen message; in full
  screen the bar comes up instead. On-screen messages are for what the bars
  don't show (the rotation, a saved file, an error).
- **Crop** works as in Still: drag a frame on the picture or pick an aspect
  ratio (`A`, `X` turns it), then Apply with `Enter`.
- **Empty state:** small accent label, one headline, one sentence, a primary
  button with its shortcut inside, a secondary button, and a large faint
  icon to the right.
- **Panels** (shortcuts) slide over the content from the right edge, with a
  scrim behind. Menus open above the control that opened them.
- In full screen, both bars hide after a moment of no mouse movement, and
  the cursor hides with them.

## Motion

- Short and functional: 140 ms ease-out for on-screen messages, 560 ms for
  the play flash in the middle of the picture. Pausing fades a pause badge
  in there (180 ms), and it stays until playback resumes.
- Hover changes are instant (color only). No scaling, sliding or bouncing.
- One indeterminate loading line along the top edge while a file opens.

## States to design for every app

Empty, loading, error, and the main working state. Each uses the same
pattern: accent label in capitals, a headline, one line of explanation and
one action.
