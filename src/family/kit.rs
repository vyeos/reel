//! The building blocks every app draws with, in Hull's manner: calm panels,
//! plain fills without outlines, space in place of lines, and the accent only
//! for what is on or comes next.
//! Sizes and radii are the ones in README.md; nothing outside this file
//! and [`super::panel`] should need to repeat them.

use std::time::Duration;

use gpui::{prelude::*, *};

use super::focus::{self, control, ring};
use super::look as theme;
use super::look::{fs, r, round};
use super::menu;

/// The title bar's height.
pub const TITLEBAR_H: f32 = 42.;
/// One bar along the bottom (with `bars = "bar"`).
pub const BAR_H: f32 = 46.;
/// An island of 30 px controls: 5 px around them and the border.
pub const ISLAND_H: f32 = 42.;
/// Between an island and the window's edge.
pub const ISLAND_GAP: f32 = 14.;
pub const UI_SIZE: f32 = 13.;

/// How much of the content's bottom the islands cover: what content that
/// should be seen whole keeps clear of. Nothing with one bar, which has its
/// own room.
pub fn dock_room() -> f32 {
    if theme::islands() { ISLAND_H + ISLAND_GAP * 2. } else { 0. }
}

// The window

/// The window's root: its background, font and text color, moving between the
/// controls with Tab ([`focus`]) and the right-click menu ([`menu`]). Key
/// context, actions and the regions go on top of it. `home` is the content's
/// focus handle: it has the keys whenever nothing else does.
pub fn window_root(id: &'static str, home: &FocusHandle, window: &Window) -> Stateful<Div> {
    theme::match_frame(window);
    let root = div()
        .id(id)
        .relative()
        .size_full()
        .flex()
        .flex_col()
        .bg(theme::window())
        .font_family(theme::ui_font())
        .text_size(fs(UI_SIZE))
        .text_color(theme::text());
    focus::root(root, home).child(menu::Host)
}

/// The title bar: `left` takes the room there is, `right` stays at the window
/// controls. Who draws those:
/// - Windows: we do, as hit-test areas the OS treats as native caption buttons
///   (so the maximize button offers its layouts). The clicks are ours: see
///   [`system_command`].
/// - macOS: the system, as traffic lights over our bar (room is left for them).
/// - Linux: the window manager when it can; otherwise (GNOME on Wayland) we
///   draw the buttons and start window moves ourselves.
///
/// `close` runs for our own close button on Linux; on Windows the system is
/// asked to close the window (see `on_window_should_close`).
pub fn titlebar(
    window: &Window,
    left: impl IntoElement,
    right: impl IntoElement,
    close: fn(&mut Window, &mut App),
) -> Stateful<Div> {
    let mac = cfg!(target_os = "macos");
    let own_buttons = cfg!(windows)
        || (cfg!(target_os = "linux") && matches!(window.window_decorations(), Decorations::Client { .. }));
    let manual = !cfg!(windows) && own_buttons;

    // Like the other buttons in the bar, but the whole height of it takes the
    // click, and the last one reaches into the window's corner.
    let caption = |id: &'static str, name: &'static str, area: WindowControlArea| {
        let closes = area == WindowControlArea::Close;
        div()
            .id(id)
            .group(id)
            .flex()
            .items_center()
            .pl(px(2.))
            .when(closes, |d| d.pr(px(8.)))
            .h_full()
            .occlude()
            .window_control_area(area)
            .when(cfg!(windows), |d| {
                d.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, window, _| system_command(window, area))
            })
            .when(manual, |d| {
                d.on_click(move |_, window, cx| match area {
                    WindowControlArea::Min => window.minimize_window(),
                    WindowControlArea::Max => window.zoom_window(),
                    WindowControlArea::Close => close(window, cx),
                    WindowControlArea::Drag => {}
                })
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(30.))
                    .rounded(r(round::ROW))
                    .group_hover(id, move |s| s.bg(if closes { theme::danger() } else { theme::hover() }))
                    .child(
                        icon(name, 16., theme::text_muted())
                            .group_hover(id, move |s| s.text_color(if closes { theme::on_danger() } else { theme::text() })),
                    ),
            )
    };

    div()
        .id("titlebar")
        .flex_none()
        .h(px(TITLEBAR_H))
        .flex()
        .items_center()
        .window_control_area(WindowControlArea::Drag)
        .when(mac, |d| {
            d.on_click(|event, window, _| {
                if event.click_count() == 2 {
                    window.titlebar_double_click();
                }
            })
        })
        .when(manual, |d| {
            d.on_mouse_down(MouseButton::Left, |_, window, _| window.start_window_move())
                .on_mouse_down(MouseButton::Right, |event, window, _| window.show_window_menu(event.position))
        })
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .pl(px(if mac { 80. } else { 8. }))
                .min_w_0()
                .flex_1()
                .child(left),
        )
        .child(div().flex_none().flex().items_center().gap(px(6.)).px(px(8.)).child(right))
        .when(own_buttons, |d| {
            let max = if window.is_maximized() { "win-restore" } else { "win-max" };
            d.child(
                div()
                    .flex()
                    .flex_none()
                    .h_full()
                    .child(caption("cap-min", "win-min", WindowControlArea::Min))
                    .child(caption("cap-max", max, WindowControlArea::Max))
                    .child(caption("cap-close", "close", WindowControlArea::Close)),
            )
        })
}

/// Does what a caption button is for, the way Windows' own would: it still asks
/// whether the window may close.
///
/// GPUI can do this itself, but goes by where the pointer was when it last heard
/// of it. A press that comes with the pointer's arrival then counts as one inside
/// the window, its release as one on the button, and nothing happens. The press
/// and the release reach the button either way, so the click is made of those, and
/// taking the press (`stop_propagation`) keeps GPUI from acting on it as well.
#[cfg_attr(not(windows), allow(unused_variables))]
fn system_command(window: &Window, area: WindowControlArea) {
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        #[link(name = "user32")]
        unsafe extern "system" {
            fn PostMessageW(hwnd: isize, message: u32, wparam: usize, lparam: isize) -> i32;
        }
        const WM_SYSCOMMAND: u32 = 0x0112;
        let command = match area {
            WindowControlArea::Min => 0xF020,
            WindowControlArea::Max if window.is_maximized() => 0xF120,
            WindowControlArea::Max => 0xF030,
            WindowControlArea::Close => 0xF060,
            WindowControlArea::Drag => return,
        };
        // `Window` has a method of the same name, for GPUI's own handle.
        let Ok(handle) = HasWindowHandle::window_handle(window) else { return };
        let RawWindowHandle::Win32(handle) = handle.as_raw() else { return };
        unsafe { PostMessageW(handle.hwnd.get(), WM_SYSCOMMAND, command, 0) };
    }
}

/// Controls that belong together in the title bar: a small island, or nothing
/// around them with one bar. Takes clicks, so it doesn't drag the window.
pub fn cluster() -> Div {
    div()
        .flex()
        .items_center()
        .h(px(32.))
        .min_w_0()
        .occlude()
        .when(theme::islands(), |d| {
            d.rounded(r(11.)).p(px(1.)).bg(theme::fill())
        })
}

/// An island over the content.
pub fn island() -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(2.))
        .p(px(5.))
        .occlude()
        .rounded(r(round::SMALL))
        .bg(theme::elevated())
        .border_1()
        .border_color(theme::border_strong())
        .shadow(theme::float_shadow())
}

/// The controls along the bottom, as the theme has them: each group on an
/// island of its own, centered over the content (put it in the content's
/// `relative()` box, last), or all on one bar, the last group at its far end.
/// `over` is for a bar that floats too: full screen.
pub fn dock(groups: Vec<AnyElement>, over: bool) -> Div {
    if theme::islands() {
        return div()
            .absolute()
            .left(px(8.))
            .right(px(8.))
            .bottom(px(ISLAND_GAP))
            .flex()
            .flex_wrap_reverse()
            .justify_center()
            .gap(px(8.))
            .children(groups.into_iter().map(|group| island().child(group)));
    }
    let last = groups.len().saturating_sub(1);
    div()
        .when(over, |d| d.absolute().left_0().right_0().bottom_0().occlude().bg(theme::elevated()))
        .flex_none()
        .flex()
        .flex_wrap()
        .items_center()
        .px(px(8.))
        .children(groups.into_iter().enumerate().map(|(i, group)| {
            div()
                .flex()
                .items_center()
                .h(px(BAR_H))
                .when(i == last && last > 0, |d| d.ml_auto())
                .when(i > 0 && i < last, |d| d.child(divider()))
                .child(group)
        }))
}

/// A row of controls inside an island or a bar.
pub fn group() -> Div {
    div().flex().flex_none().items_center().gap(px(2.))
}

/// Parts the controls in a group: room, not a line.
pub fn divider() -> Div {
    div().flex_none().w(px(10.))
}

/// What belongs together, on a panel: a plain fill.
pub fn card() -> Div {
    div().flex().flex_col().px(px(14.)).py(px(4.)).rounded(r(round::CARD)).bg(theme::fill())
}

// Icons and text

pub fn icon(name: &str, size: f32, color: Hsla) -> Svg {
    svg().flex_none().path(format!("icons/{name}.svg")).size(px(size)).text_color(color)
}

/// A heading over a group of rows.
pub fn heading(text: impl Into<SharedString>) -> Div {
    div().text_size(fs(12.5)).font_weight(FontWeight::SEMIBOLD).text_color(theme::text_muted()).child(text.into())
}

/// Numbers, sizes, times, paths.
pub fn mono(size: f32) -> Div {
    div().font_family(theme::mono_font()).text_size(fs(size))
}

/// One line of text that ends in "…" where there isn't room for all of it.
pub fn one_line(text: impl Into<SharedString>) -> Div {
    div().min_w_0().truncate().child(text.into())
}

/// "Ctrl Shift S", "Left / Right": a cap per key. Words that aren't keys
/// ("two fingers") share one.
pub fn keys(combo: &str) -> Div {
    let cap = |key: &str| {
        div()
            .flex_none()
            .h(px(20.))
            .min_w(px(20.))
            .px(px(5.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(r(6.))
            .bg(theme::fill())
            .font_family(theme::mono_font())
            .text_size(fs(11.))
            .text_color(theme::text_muted())
            .child(key.to_string())
    };
    let mut row = div().flex().flex_none().items_center().gap(px(3.));
    for (i, way) in combo.split(" / ").enumerate() {
        if i > 0 {
            row = row.child(div().text_size(fs(11.)).text_color(theme::text_faint()).child("/"));
        }
        let words = way.split(' ').skip(1).any(|w| w.chars().next().is_some_and(char::is_lowercase));
        row = if words { row.child(cap(way)) } else { row.children(way.split(' ').map(cap)) };
    }
    row
}

// Buttons

/// A 30 px square button with a 16 px icon. `on` marks it as on or open.
pub fn icon_button(id: impl Into<ElementId>, name: &str, on: bool, enabled: bool) -> Stateful<Div> {
    let id = id.into();
    let group = SharedString::from(format!("{id}"));
    div()
        .id(id)
        .group(group.clone())
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(px(30.))
        .rounded(r(round::ROW))
        .when(on, |d| d.bg(theme::accent_subtle()))
        .when(enabled, |d| {
            control(d, ring(0., 0.))
                .cursor_pointer()
                .when(!on, |d| d.hover(|s| s.bg(theme::hover())))
                .active(|s| s.bg(theme::active()))
        })
        .when(!enabled, |d| d.opacity(0.35))
        .child(
            icon(name, 16., if on { theme::accent() } else { theme::text_muted() }).when(enabled, |s| {
                s.group_hover(group, move |s| s.text_color(if on { theme::accent_hover() } else { theme::text() }))
            }),
        )
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The one thing to do: filled with the accent. At most one in sight.
    Primary,
    /// Any other button.
    Plain,
    /// In a bar, beside icon buttons: nothing around it.
    Quiet,
}

/// A 30 px text button.
pub fn button(id: impl Into<ElementId>, label: impl Into<SharedString>, kind: Kind, enabled: bool) -> Stateful<Div> {
    let pad = if kind == Kind::Quiet { 10. } else { 14. };
    div()
        .id(id)
        .flex_none()
        .h(px(30.))
        .px(px(pad))
        .flex()
        .items_center()
        .gap(px(8.))
        .rounded(r(round::ROW))
        .text_size(fs(12.5))
        .font_weight(FontWeight::MEDIUM)
        .map(|d| match kind {
            Kind::Primary => d.bg(theme::accent()).text_color(theme::on_accent()),
            Kind::Plain => d.bg(theme::fill()).text_color(theme::text()),
            Kind::Quiet => d.text_color(theme::text_muted()),
        })
        .when(enabled, |d| {
            let ring = ring(0., pad);
            // On the accent an accent ring wouldn't show.
            let ring = move |s| if kind == Kind::Primary { ring(s).border_color(theme::text()) } else { ring(s) };
            control(d, ring).cursor_pointer().map(|d| match kind {
                Kind::Primary => d.hover(|s| s.bg(theme::accent_hover())).active(|s| s.opacity(0.85)),
                _ => d
                    .hover(|s| s.bg(theme::hover()).text_color(theme::text()))
                    .active(|s| s.bg(theme::active())),
            })
        })
        .when(!enabled, |d| d.opacity(0.4))
        .child(label.into())
}

/// The shortcut inside a button, after its label.
pub fn hint(combo: &str, kind: Kind) -> Div {
    mono(11.)
        .text_color(if kind == Kind::Primary { theme::on_accent().opacity(0.6) } else { theme::text_faint() })
        .child(combo.to_string())
}

/// The box around a row of [`segment`]s.
pub fn segments() -> Div {
    div()
        .flex()
        .flex_none()
        .h(px(30.))
        .p(px(3.))
        .rounded(r(round::ROW))
        .bg(theme::fill())
}

/// One of a few choices, side by side in [`segments`].
pub fn segment(id: impl Into<ElementId>, text: impl Into<SharedString>, on: bool) -> Stateful<Div> {
    control(div().id(id), ring(0., 10.))
        .h_full()
        .px(px(10.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(r(round::CHIP))
        .cursor_pointer()
        .whitespace_nowrap()
        .text_size(fs(12.))
        .font_weight(if on { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
        .text_color(if on { theme::text() } else { theme::text_muted() })
        .map(|d| if on { d.bg(theme::active()) } else { d.hover(|s| s.bg(theme::fill()).text_color(theme::text())) })
        .child(text.into())
}

/// A choice on its own in a bar (an aspect ratio, match case).
pub fn chip(id: impl Into<ElementId>, text: impl Into<SharedString>, on: bool) -> Stateful<Div> {
    control(div().id(id), ring(0., 10.))
        .flex_none()
        .h(px(30.))
        .px(px(10.))
        .flex()
        .items_center()
        .rounded(r(round::ROW))
        .cursor_pointer()
        .text_size(fs(12.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(if on { theme::accent() } else { theme::text_muted() })
        .map(|d| {
            if on {
                d.bg(theme::accent_subtle())
            } else {
                d.hover(|s| s.bg(theme::hover()).text_color(theme::text()))
            }
        })
        .child(text.into())
}

/// A switch. `moved`: it was just flipped, so the knob slides over.
pub fn toggle(id: &'static str, on: bool, moved: bool) -> Stateful<Div> {
    // Inside the 1 px edge that shows the keyboard's ring.
    let place = move |t: f32| px(2. + 20. * if on { t } else { 1. - t });
    let knob = div().absolute().top(px(2.)).size(px(18.)).rounded(theme::pill()).bg(gpui::white());
    // The knob is placed from the edge: no border to push it.
    control(div().id(id), |s| s.border_color(theme::text()))
        .relative()
        .flex_none()
        .w(px(44.))
        .h(px(24.))
        .rounded(theme::pill())
        .border_1()
        .cursor_pointer()
        .map(|d| {
            if on {
                d.bg(theme::accent()).border_color(theme::accent())
            } else {
                d.bg(theme::track()).border_color(gpui::transparent_black())
            }
        })
        .child(if moved && !theme::still() {
            knob.with_animation(
                (id, usize::from(on)),
                Animation::new(Duration::from_millis(160)).with_easing(ease_out_quint()),
                move |el, t| el.left(place(t)),
            )
            .into_any_element()
        } else {
            knob.left(place(1.)).into_any_element()
        })
}

/// The box of a text field, 30 px tall. The one that is typed into has the
/// accent around it: the only outline there is.
pub fn field(focused: bool) -> Div {
    div()
        .flex()
        .items_center()
        .h(px(30.))
        .px(px(10.))
        .rounded(r(round::ROW))
        .bg(theme::fill())
        .border_1()
        .border_color(if focused { theme::accent() } else { gpui::transparent_black() })
}

// Things that float

/// A panel over the window: menus, file info, dialogs.
pub fn surface() -> Div {
    div()
        .flex()
        .flex_col()
        .bg(theme::elevated())
        .border_1()
        .border_color(theme::border_strong())
        .shadow(theme::float_shadow())
        .font_family(theme::ui_font())
        .text_size(fs(UI_SIZE))
        .text_color(theme::text())
        .occlude()
}

/// Places `menu` at the corner of its `relative()` parent given by `at`,
/// growing away from it toward `grow` (`at` = top-right, `grow` = bottom-right
/// opens upward, right-aligned). Flips to the other side if it doesn't fit.
/// While one is open, put [`dismiss_layer`] over the window.
pub fn popover(at: Anchor, grow: Anchor, menu: impl IntoElement) -> impl IntoElement {
    let offset = match grow {
        // Upward is from the dock: clear of the island around the control too.
        Anchor::BottomLeft | Anchor::BottomRight => point(px(0.), px(-14.)),
        _ => point(px(0.), px(8.)),
    };
    let corner = div().absolute().map(|d| match at {
        Anchor::TopRight => d.top_0().right_0(),
        Anchor::BottomLeft => d.bottom_0().left_0(),
        Anchor::BottomRight => d.bottom_0().right_0(),
        _ => d.top_0().left_0(),
    });
    let menu = appear("popover", div().child(menu));
    corner.child(
        deferred(anchored().anchor(grow).offset(offset).snap_to_window_with_margin(px(8.)).child(menu)).with_priority(1),
    )
}

/// A transparent layer over the window while a menu is open: a press anywhere
/// else lands on it and closes the menu, which is drawn above it.
pub fn dismiss_layer() -> Stateful<Div> {
    div().id("dismiss").absolute().inset_0().occlude()
}

/// The menu's panel.
pub fn menu(id: &'static str) -> Stateful<Div> {
    surface().id(id).min_w(px(200.)).p(px(6.)).rounded(r(round::SMALL))
}

/// One choice in a [`menu`]: its label, a tick when it is the current one, and
/// its shortcut. `checks`: the menu ticks its choices, so leave room for it.
pub fn menu_row(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    checked: Option<bool>,
    enabled: bool,
    combo: Option<&str>,
) -> Stateful<Div> {
    let row = menu_row_at(id, text, checked, enabled, combo, false);
    if enabled { control(row, ring(0., 9.)) } else { row }
}

/// A [`menu_row`] in a menu that follows the arrow keys itself: `at` is the
/// row they are on.
pub(super) fn menu_row_at(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    checked: Option<bool>,
    enabled: bool,
    combo: Option<&str>,
    at: bool,
) -> Stateful<Div> {
    let on = checked == Some(true);
    div()
        .id(id)
        .flex_none()
        .h(px(30.))
        .px(px(9.))
        .flex()
        .items_center()
        .gap(px(12.))
        .rounded(r(round::ROW))
        .text_color(if on || at { theme::text() } else { theme::text_muted() })
        .when(at, |d| d.bg(theme::hover()))
        .map(|d| {
            if enabled {
                d.cursor_pointer()
                    .hover(|s| s.bg(theme::hover()).text_color(theme::text()))
                    .active(|s| s.bg(theme::active()))
            } else {
                d.opacity(0.4)
            }
        })
        .child(one_line(text).flex_1().when(on, |d| d.font_weight(FontWeight::MEDIUM)))
        .when_some(combo, |d, combo| d.child(mono(11.).flex_none().text_color(theme::text_faint()).child(combo.to_string())))
        .when_some(checked, |d, on| {
            d.child(div().flex_none().size(px(14.)).when(on, |d| d.child(icon("check", 14., theme::accent()))))
        })
}

pub fn menu_heading(text: &str) -> Div {
    div()
        .flex_none()
        .px(px(9.))
        .pt(px(7.))
        .pb(px(4.))
        .text_size(fs(11.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme::text_faint())
        .child(text.to_string())
}

pub fn menu_separator() -> Div {
    div().flex_none().h(px(9.))
}

/// A dialog in the middle of the window, over a scrim. Put the content on
/// `card`; handle a click on the returned layer to close it. It has the keys
/// while it is there, and Tab stays inside it ([`focus::keep`]). The app gives
/// the window's root another key context meanwhile, so that its own shortcuts
/// don't act behind the dialog.
pub fn dialog_layer(id: &'static str, card: impl IntoElement) -> Stateful<Div> {
    div()
        .id(id)
        .absolute()
        .inset_0()
        .p(px(16.))
        .bg(theme::scrim())
        .occlude()
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .child(focus::keep(card))
}

/// The dialog itself: 22 px around its content, which stacks
/// with 10 px between.
pub fn dialog(id: &'static str, width: f32) -> Stateful<Div> {
    surface()
        .id(id)
        .w(px(width))
        .max_w_full()
        .max_h_full()
        .p(px(22.))
        .gap(px(10.))
        .rounded(r(round::PANEL))
        .on_click(|_, _, cx| cx.stop_propagation())
}

/// A dialog's headline.
pub fn dialog_title(text: impl Into<SharedString>) -> Div {
    div().text_size(fs(16.)).line_height(px(22.)).font_weight(FontWeight::SEMIBOLD).child(text.into())
}

/// Fades something in as it appears, rising a few pixels. Not for what a key
/// opens many times a day.
pub fn appear(id: impl Into<ElementId>, el: Div) -> AnyElement {
    if theme::still() {
        return el.into_any_element();
    }
    el.relative()
        .with_animation(
            id,
            Animation::new(Duration::from_millis(180)).with_easing(ease_out_quint()),
            |el, t| el.opacity(t).top(px(5. * (1. - t))),
        )
        .into_any_element()
}

// The file's name and info, in the title bar

/// The file name as a button. `enabled` is false when nothing is open.
pub fn name_button(name: SharedString, enabled: bool, open: bool) -> Stateful<Div> {
    div()
        .id("file-name")
        .h(px(30.))
        .px(px(9.))
        .flex()
        .items_center()
        .gap(px(5.))
        .min_w_0()
        .rounded(r(round::ROW))
        .font_weight(FontWeight::MEDIUM)
        .text_color(if enabled { theme::text() } else { theme::text_faint() })
        .when(enabled, |d| {
            control(d, ring(0., 9.))
                .cursor_pointer()
                .map(|d| if open { d.bg(theme::active()) } else { d.hover(|s| s.bg(theme::hover())) })
        })
        .child(one_line(name))
        .when(enabled, |d| d.child(icon("down", 12., theme::text_faint())))
}

/// The panel under a file's name: the name, its folder on one line (its end, which
/// tells folders apart), and what is known about it. The app adds its rows after.
pub fn file_info<W: Into<SharedString>, V: Into<SharedString>>(
    id: &'static str,
    name: SharedString,
    folder: Option<String>,
    facts: impl IntoIterator<Item = (W, V)>,
) -> Stateful<Div> {
    let facts: Vec<_> = facts
        .into_iter()
        .map(|(what, value)| {
            div()
                .flex()
                .justify_between()
                .gap(px(16.))
                .py(px(4.))
                .child(div().flex_none().text_color(theme::text_muted()).child(what.into()))
                .child(one_line(value))
        })
        .collect();
    let folder = folder.map(|folder| {
        mono(11.)
            .id("info-folder")
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis_start()
            .text_color(theme::text_faint())
            .tooltip(path_tip(folder.clone()))
            .child(folder)
    });
    let head = div()
        .flex()
        .flex_col()
        .gap(px(2.))
        .px(px(9.))
        .pt(px(7.))
        .pb(px(9.))
        .child(div().font_weight(FontWeight::SEMIBOLD).line_height(relative(1.35)).child(name))
        .children(folder);
    let card = div()
        .flex()
        .flex_col()
        .px(px(10.))
        .py(px(6.))
        .rounded(r(round::ROW))
        .bg(theme::fill())
        .text_size(fs(12.));
    menu(id).w(fs(300.)).child(head).when(!facts.is_empty(), |d| d.child(card.children(facts)))
}

pub const SHOW_IN_FOLDER: &str = if cfg!(target_os = "macos") { "Show in Finder" } else { "Show in folder" };

// Tooltips and messages

struct Tip {
    label: SharedString,
    keys: Option<SharedString>,
    path: bool,
}

/// GPUI puts a tooltip right at the pointer, over the button's neighbours. This
/// much nothing above and below it (it opens upward near the bottom) moves it
/// clear of a 30 px button.
const TIP_CLEAR: f32 = 26.;

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let tip = surface()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .pl(px(10.))
            .pr(px(if self.keys.is_some() { 6. } else { 10. }))
            .py(px(5.))
            .rounded(r(round::ROW))
            .text_size(fs(12.5))
            .when(self.path, |d| d.max_w(px(420.)).font_family(theme::mono_font()).text_size(fs(11.)).line_height(px(16.)))
            // In a box of its own a long path wraps; in the row it would run out of it.
            .child(div().min_w_0().child(self.label.clone()))
            .when_some(self.keys.clone(), |d, combo| d.child(keys(&combo)));
        div().py(px(TIP_CLEAR)).child(tip)
    }
}

/// Tooltip naming an action and its shortcut.
pub fn tip(label: impl Into<SharedString>, combo: Option<&str>) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let label = label.into();
    let combo = combo.map(|k| SharedString::from(k.to_string()));
    move |_, cx| {
        let tip = Tip { label: label.clone(), keys: combo.clone(), path: false };
        cx.new(|_| tip).into()
    }
}

/// Tooltip showing a full file path.
pub fn path_tip(path: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let path = path.into();
    move |_, cx| {
        let tip = Tip { label: path.clone(), keys: None, path: true };
        cx.new(|_| tip).into()
    }
}

/// A short message: a pill at the top of the content, in the middle.
/// `generation` is new for each message.
pub fn osd(text: SharedString, generation: usize) -> impl IntoElement {
    div().absolute().top(px(ISLAND_GAP)).left_0().right_0().flex().justify_center().child(appear(
        ("osd", generation),
        div()
            .max_w(px(520.))
            .px(px(14.))
            .py(px(7.))
            .rounded(r(round::SMALL))
            .bg(theme::elevated())
            .border_1()
            .border_color(theme::border_strong())
            .shadow(theme::float_shadow())
            .font_weight(FontWeight::MEDIUM)
            .text_size(fs(12.5))
            .child(text),
    ))
}

/// Work going on: a line along the top edge of the content.
pub fn loading_line() -> impl IntoElement {
    div().absolute().top_0().left_0().right_0().h(px(2.)).overflow_hidden().child(
        div().absolute().top_0().h_full().w(relative(0.28)).rounded_full().bg(theme::accent()).with_animation(
            "loading-line",
            Animation::new(Duration::from_millis(1100)).repeat().with_easing(ease_in_out),
            |el, t| el.left(relative(-0.28 + 1.28 * t)),
        ),
    )
}

// What shows instead of content

/// Nothing is open: the app's icon, one headline, one sentence, the buttons,
/// and whatever else helps to start (`below`), centered.
pub fn empty_state(
    logo: &'static str,
    headline: &'static str,
    body: &'static str,
    actions: impl IntoElement,
    below: Option<AnyElement>,
) -> impl IntoElement {
    div().absolute().inset_0().flex().flex_col().items_center().justify_center().p(px(24.)).child(
        div()
            .w_full()
            .max_w(px(440.))
            .flex()
            .flex_col()
            .items_center()
            .child(img(logo).flex_none().size(px(104.)))
            .child(
                div().mt(px(14.)).text_size(fs(22.)).line_height(px(30.)).font_weight(FontWeight::SEMIBOLD).child(headline),
            )
            .child(div().mt(px(4.)).text_center().line_height(px(20.)).text_color(theme::text_muted()).child(body))
            .child(div().mt(px(18.)).flex().gap(px(8.)).child(actions))
            .when_some(below, |d, below| d.child(div().mt(px(26.)).w_full().child(below))),
    )
}

/// The file can't be shown: what happened, which file, why, and a way on.
pub fn error_state(
    what: &'static str,
    name: SharedString,
    message: String,
    actions: impl IntoElement,
) -> impl IntoElement {
    div().absolute().inset_0().flex().flex_col().items_center().justify_center().p(px(24.)).child(
        div()
            .w_full()
            .max_w(px(460.))
            .flex()
            .flex_col()
            .items_center()
            .child(
                div()
                    .flex_none()
                    .size(px(44.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(theme::pill())
                    .bg(theme::danger().opacity(0.14))
                    .child(icon("alert", 20., theme::danger())),
            )
            .child(div().mt(px(14.)).text_size(fs(18.)).line_height(px(26.)).font_weight(FontWeight::SEMIBOLD).child(what))
            .when(!name.is_empty(), |d| {
                d.child(mono(12.).mt(px(2.)).max_w_full().text_color(theme::text_muted()).child(one_line(name)))
            })
            .child(
                div().mt(px(8.)).text_center().line_height(px(20.)).text_color(theme::text_muted()).child(message),
            )
            .child(div().mt(px(18.)).flex().gap(px(8.)).child(actions)),
    )
}
