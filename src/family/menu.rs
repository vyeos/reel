//! The menu a right click opens. An app builds its rows and shows them at the
//! pointer; everything else, from the arrow keys to staying inside the window,
//! is done here. It needs [`super::kit::window_root`] around the window's
//! content, which draws it.
//!
//! ```ignore
//! .on_mouse_down(MouseButton::Right, cx.listener(|this, event: &MouseDownEvent, window, cx| {
//!     let this = cx.entity().downgrade();
//!     menu::show(event.position, vec![
//!         menu::item("Copy", move |window, cx| { _ = this.update(cx, |v, cx| v.copy(window, cx)) })
//!             .keys("Ctrl C")
//!             .enabled(has_selection),
//!         menu::separator(),
//!         menu::action("Settings", ToggleSettings).keys("Ctrl ,"),
//!     ], window, cx);
//! }))
//! ```
//!
//! While it is open it has every key: none reaches the content behind it.

use std::collections::HashMap;
use std::rc::Rc;

use gpui::{prelude::*, *};

use super::kit;

type Run = Rc<dyn Fn(&mut Window, &mut App)>;

/// A row of the menu, or a line between rows.
pub struct Item {
    label: SharedString,
    keys: Option<SharedString>,
    checked: Option<bool>,
    enabled: bool,
    /// `None` is a separator.
    run: Option<Run>,
}

/// A row that calls `run` once the menu has closed.
pub fn item(label: impl Into<SharedString>, run: impl Fn(&mut Window, &mut App) + 'static) -> Item {
    Item { label: label.into(), keys: None, checked: None, enabled: true, run: Some(Rc::new(run)) }
}

/// A row that does what a key bound to `action` does.
pub fn action(label: impl Into<SharedString>, action: impl Action) -> Item {
    item(label, move |window, cx| window.dispatch_action(action.boxed_clone(), cx))
}

pub fn separator() -> Item {
    Item { label: SharedString::default(), keys: None, checked: None, enabled: false, run: None }
}

impl Item {
    /// The shortcut, as text: "Ctrl C".
    pub fn keys(mut self, keys: impl Into<SharedString>) -> Self {
        self.keys = Some(keys.into());
        self
    }

    /// `false` dims the row: it is there, but not now.
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// Ticked or not, for a choice that is on or off.
    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = Some(checked);
        self
    }
}

struct ContextMenu {
    items: Vec<Item>,
    at: Point<Pixels>,
    /// The corner of the menu that is put there.
    corner: Anchor,
    /// The row the arrow keys or the pointer are on.
    row: Option<usize>,
    scroll: ScrollHandle,
    _keys: Subscription,
    _active: Subscription,
}

/// The open menu of each window.
#[derive(Default)]
struct Menus(HashMap<WindowId, Entity<ContextMenu>>);

impl Global for Menus {}

fn id(window: &Window) -> WindowId {
    window.window_handle().window_id()
}

/// Opens a menu at `at` (a mouse event's position), in place of the one that is
/// open. Without any row that can be chosen nothing opens.
pub fn show(at: Point<Pixels>, items: Vec<Item>, window: &mut Window, cx: &mut App) {
    open(at, Anchor::TopLeft, items, window, cx);
}

/// Opens a menu upward from `at`, for a button at the bottom of the window.
pub fn show_above(at: Point<Pixels>, items: Vec<Item>, window: &mut Window, cx: &mut App) {
    open(at, Anchor::BottomLeft, items, window, cx);
}

fn open(at: Point<Pixels>, corner: Anchor, items: Vec<Item>, window: &mut Window, cx: &mut App) {
    if !items.iter().any(|i| i.enabled) {
        return close(window, cx);
    }
    let own = id(window);
    let menu = cx.new(|cx| {
        let this = cx.weak_entity();
        // Before any key binding: what is behind the menu must not hear them.
        let _keys = cx.intercept_keystrokes(move |event, window, cx| {
            if id(window) != own {
                return;
            }
            if let Some(this) = this.upgrade() {
                cx.stop_propagation();
                key(&this, &event.keystroke, window, cx);
            }
        });
        let _active = cx.observe_window_activation(window, |_, window, cx| {
            if !window.is_window_active() {
                window.defer(cx, close);
            }
        });
        ContextMenu { items, at, corner, row: None, scroll: ScrollHandle::new(), _keys, _active }
    });
    cx.default_global::<Menus>().0.insert(own, menu);
    window.refresh();
}

/// Closes the window's menu, if one is open.
pub fn close(window: &mut Window, cx: &mut App) {
    if cx.default_global::<Menus>().0.remove(&id(window)).is_some() {
        window.refresh();
    }
}

/// A menu is open in this window.
pub fn is_open(window: &Window, cx: &App) -> bool {
    cx.try_global::<Menus>().is_some_and(|m| m.0.contains_key(&id(window)))
}

fn key(menu: &Entity<ContextMenu>, stroke: &Keystroke, window: &mut Window, cx: &mut App) {
    if stroke.modifiers.modified() && stroke.key != "tab" {
        return;
    }
    let go = |from: Option<usize>, step: isize, cx: &mut App| {
        menu.update(cx, |menu, cx| {
            menu.row = next_row(&menu.items, from, step);
            if let Some(row) = menu.row {
                menu.scroll.scroll_to_item(row);
            }
            cx.notify();
        });
    };
    let row = menu.read(cx).row;
    match stroke.key.as_str() {
        "escape" => close(window, cx),
        "down" => go(row, 1, cx),
        "up" => go(row, -1, cx),
        "tab" => go(row, if stroke.modifiers.shift { -1 } else { 1 }, cx),
        "home" => go(None, 1, cx),
        "end" => go(None, -1, cx),
        "enter" | "space" => {
            if let Some(row) = row {
                choose(menu, row, window, cx);
            }
        }
        _ => {}
    }
}

/// The next row that can be chosen, going round at the ends.
fn next_row(items: &[Item], from: Option<usize>, step: isize) -> Option<usize> {
    let count = items.len() as isize;
    let start = match from {
        Some(row) => row as isize,
        None if step > 0 => -1,
        None => count,
    };
    (1..=count).map(|i| (start + step * i).rem_euclid(count) as usize).find(|&row| items[row].enabled)
}

fn choose(menu: &Entity<ContextMenu>, row: usize, window: &mut Window, cx: &mut App) {
    let run = menu.read(cx).items.get(row).filter(|i| i.enabled).and_then(|i| i.run.clone());
    if let Some(run) = run {
        close(window, cx);
        // Whoever it is for may be busy with the click that got here.
        window.defer(cx, move |window, cx| run(window, cx));
    }
}

impl Render for ContextMenu {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let room = window.viewport_size();
        let checks = self.items.iter().any(|i| i.checked.is_some());
        let rows = self.items.iter().enumerate().map(|(i, item)| {
            if item.run.is_none() {
                return kit::menu_separator().into_any_element();
            }
            let checked = item.checked.or(checks.then_some(false));
            kit::menu_row_at(("menu-row", i), item.label.clone(), checked, item.enabled, item.keys.as_ref().map(|k| k.as_ref()), self.row == Some(i))
                .when(item.enabled, |d| {
                    d.on_mouse_move(cx.listener(move |menu, _, _, cx| {
                        if menu.row != Some(i) {
                            menu.row = Some(i);
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(move |_, _, window, cx| {
                        let menu = cx.entity();
                        window.defer(cx, move |window, cx| choose(&menu, i, window, cx));
                    }))
                })
                .into_any_element()
        });
        let panel = kit::menu("context-menu")
            .max_h(room.height - px(16.))
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .children(rows);
        let away = |_: &MouseDownEvent, window: &mut Window, cx: &mut App| {
            cx.stop_propagation();
            window.prevent_default();
            window.defer(cx, close);
        };
        div()
            .w(room.width)
            .h(room.height)
            .occlude()
            .on_mouse_down(MouseButton::Left, away)
            .on_mouse_down(MouseButton::Right, away)
            .on_mouse_down(MouseButton::Middle, away)
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .child(anchored().anchor(self.corner).position(self.at).snap_to_window_with_margin(px(8.)).child(
                // A press on the menu itself is not one beside it.
                panel.on_any_mouse_down(|_, _, cx| cx.stop_propagation()),
            ))
    }
}

/// Draws the window's menu over everything, when one is open.
#[derive(IntoElement)]
pub(super) struct Host;

impl RenderOnce for Host {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let menu = cx.try_global::<Menus>().and_then(|m| m.0.get(&id(window)).cloned());
        div().absolute().top_0().left_0().size_0().children(
            menu.map(|menu| deferred(anchored().position(point(px(0.), px(0.))).child(menu)).with_priority(2)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{item, next_row, separator};

    #[test]
    fn arrows_skip_what_cannot_be_chosen() {
        let row = |enabled| item("x", |_, _| {}).enabled(enabled);
        let items = [row(false), row(true), separator(), row(true), row(false)];
        assert_eq!(next_row(&items, None, 1), Some(1));
        assert_eq!(next_row(&items, None, -1), Some(3));
        assert_eq!(next_row(&items, Some(1), 1), Some(3));
        assert_eq!(next_row(&items, Some(3), 1), Some(1), "round at the end");
        assert_eq!(next_row(&items, Some(1), -1), Some(3));
        assert_eq!(next_row(&[separator()], None, 1), None);
    }
}
