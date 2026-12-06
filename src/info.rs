//! File info: the name in the title bar is a button, and a click opens a
//! small panel under it with the file's full path, its details (size,
//! format, …), Copy path and Show in folder. The same in every app (see
//! DESIGN.md, "The window"); each app supplies the path and details.

use gpui::{prelude::*, *};

use crate::theme::{self, MONO_FONT};

/// The file name as a button. `enabled` is false when nothing is open.
pub fn name_button(name: SharedString, enabled: bool, open: bool) -> Stateful<Div> {
    div()
        .id("file-name")
        .occlude()
        .h(px(26.))
        .px(px(6.))
        .flex()
        .items_center()
        .gap(px(4.))
        .min_w_0()
        .rounded(px(3.))
        .when(enabled, |d| {
            d.cursor_pointer().hover(|s| s.bg(theme::hover())).when(open, |d| d.bg(theme::active()))
        })
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_color(if enabled { theme::text() } else { theme::text_faint() })
                .child(name),
        )
        .when(enabled, |d| {
            d.child(svg().flex_none().path("icons/down.svg").size(px(14.)).text_color(theme::text_faint()))
        })
}

/// The panel, hung below the name (put it inside the name's `relative()` parent).
pub fn popover(panel: impl IntoElement) -> impl IntoElement {
    div().absolute().bottom_0().left_0().child(
        deferred(anchored().anchor(Corner::TopLeft).offset(point(px(0.), px(4.))).snap_to_window_with_margin(px(8.)).child(panel))
            .with_priority(1),
    )
}

/// The panel's surface and its first part: the full path and the details.
pub fn panel(path: &str, details: Option<String>) -> Stateful<Div> {
    div()
        .id("file-info")
        .occlude()
        .w(px(300.))
        .py(px(4.))
        .flex()
        .flex_col()
        .bg(theme::elevated())
        .border_1()
        .border_color(theme::border_strong())
        .rounded(px(4.))
        .shadow(vec![BoxShadow {
            color: hsla(0., 0., 0., 0.45),
            offset: point(px(0.), px(8.)),
            blur_radius: px(24.),
            spread_radius: px(0.),
        }])
        .font_family(crate::theme::UI_FONT)
        .text_size(px(theme::UI_SIZE))
        .text_color(theme::text())
        .child(
            div()
                .px(px(10.))
                .pt(px(8.))
                .pb(px(4.))
                .font_family(MONO_FONT)
                .text_size(px(11.5))
                .line_height(px(17.))
                .text_color(theme::text())
                .child(path.to_string()),
        )
        .when_some(details, |d, details| {
            d.child(
                div()
                    .px(px(10.))
                    .pb(px(6.))
                    .font_family(MONO_FONT)
                    .text_size(px(11.5))
                    .line_height(px(17.))
                    .text_color(theme::text_faint())
                    .child(details),
            )
        })
        .child(div().my(px(4.)).h(px(1.)).bg(theme::border()))
}

/// One action row in the panel.
pub fn row(id: &'static str, text: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .mx(px(4.))
        .h(px(28.))
        .px(px(6.))
        .flex()
        .items_center()
        .rounded(px(2.))
        .cursor_pointer()
        .text_color(theme::text_muted())
        .hover(|s| s.bg(theme::hover()).text_color(theme::text()))
        .active(|s| s.bg(theme::active()))
        .child(text)
}

pub const SHOW_IN_FOLDER: &str = if cfg!(target_os = "macos") { "Show in Finder" } else { "Show in folder" };

/// A transparent layer over the window while the panel is open: a press
/// anywhere else lands on it and closes the panel (the panel is drawn above it).
pub fn dismiss_layer() -> Stateful<Div> {
    div().id("info-dismiss").absolute().inset_0().occlude()
}
