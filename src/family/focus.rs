//! Which part of the window has the keys, and using all of it without a mouse.
//!
//! - Tab and Shift Tab go through the controls, Enter and Space press the one
//!   with the ring, Esc goes back to the content. A click never moves the keys:
//!   after pressing a button with the mouse, the arrows still turn pages.
//! - [`keep`]: a dialog or Settings. It takes the keys as it opens, Tab stays
//!   inside it, and what had them before gets them back.
//! - Whatever else had the keys and went away, the content gets them.
//!
//! The widgets in [`super::kit`] do all this by themselves, with
//! [`super::kit::window_root`] around them. A clickable box an app draws itself
//! takes part through [`control`].

use std::cell::RefCell;

use gpui::{prelude::*, *};

use super::look as theme;

actions!(focus, [Next, Previous, Back]);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("tab", Next, None),
        KeyBinding::new("shift-tab", Previous, None),
        // The app's own Enter, Space and Esc wait while a control has the keys.
        KeyBinding::new("enter", NoAction {}, Some("Control")),
        KeyBinding::new("space", NoAction {}, Some("Control")),
        KeyBinding::new("escape", Back, Some("Control")),
    ]);
}

thread_local! {
    /// The control Enter or Space went down on. GPUI clicks when the key comes
    /// up, on whatever has the keys then.
    static PRESSED: RefCell<Option<FocusHandle>> = const { RefCell::new(None) };
}

/// Makes a clickable box one the keyboard reaches: Tab stops at it, Enter and
/// Space click it, and `ring` marks it meanwhile (see [`ring`]).
pub fn control(el: Stateful<Div>, ring: impl FnOnce(StyleRefinement) -> StyleRefinement) -> Stateful<Div> {
    el.key_context("Control")
        .tab_index(0)
        .focus(ring)
        // GPUI would move the keys to what is clicked.
        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
        .on_mouse_down(MouseButton::Right, |_, window, _| window.prevent_default())
        .on_key_down(|event, window, cx| {
            if presses(&event.keystroke) {
                PRESSED.set(window.focused(cx));
                cx.stop_propagation();
            }
        })
}

/// The ring for a box with a border of `border` px and `pad` px at its sides:
/// 2 px of the accent, with nothing inside moving.
pub fn ring(border: f32, pad: f32) -> impl FnOnce(StyleRefinement) -> StyleRefinement {
    move |s| s.border_2().border_color(theme::accent()).px(px((pad - (2. - border)).max(0.)))
}

fn presses(stroke: &Keystroke) -> bool {
    matches!(stroke.key.as_str(), "enter" | "space") && !stroke.modifiers.modified()
}

/// What [`super::kit::window_root`] needs for all of the above. `home` is the
/// content: what has the keys when nothing else does.
pub fn root(el: Stateful<Div>, home: &FocusHandle) -> Stateful<Div> {
    let back = home.clone();
    el.on_action(|_: &Next, window, cx| move_on(true, None, window, cx))
        .on_action(|_: &Previous, window, cx| move_on(false, None, window, cx))
        .on_action(move |_: &Back, window, cx| {
            // In a dialog Esc is the app's: it closes.
            if window.context_stack().iter().any(|c| c.contains("Keep")) {
                cx.propagate();
            } else {
                back.focus(window, cx);
            }
        })
        .capture_key_up(|event, window, cx| {
            if presses(&event.keystroke) {
                let pressed = PRESSED.take();
                if pressed.is_none() || pressed != window.focused(cx) {
                    window.prevent_default();
                }
            }
        })
        .child(Home(home.clone()))
}

/// Goes to the next or previous control, but not out of `inside`.
fn move_on(forward: bool, inside: Option<&FocusHandle>, window: &mut Window, cx: &mut App) {
    let before = window.focused(cx);
    // More than any window has; ends the search where nothing inside takes the keys.
    for _ in 0..500 {
        if forward { window.focus_next(cx) } else { window.focus_prev(cx) }
        let Some(inside) = inside else { return };
        if inside.contains_focused(window, cx) {
            return;
        }
    }
    if let Some(before) = before {
        before.focus(window, cx);
    }
}

/// Watches for the keys going nowhere: what had them is gone.
#[derive(IntoElement)]
struct Home(FocusHandle);

struct Watch {
    home: FocusHandle,
    _lost: Subscription,
}

impl RenderOnce for Home {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let home = self.0;
        window.use_keyed_state("home", cx, |window, cx| Watch {
            home,
            _lost: cx.on_focus_lost(window, |watch: &mut Watch, window, cx| watch.home.focus(window, cx)),
        });
        div().absolute().size_0()
    }
}

/// Something open over the content that has the keys while it is there.
/// [`super::kit::dialog_layer`] puts its card in one. Fills the layer and
/// centers `card`.
pub fn keep(card: impl IntoElement) -> impl IntoElement {
    Keep(card.into_any_element())
}

#[derive(IntoElement)]
struct Keep(AnyElement);

struct Kept {
    focus: FocusHandle,
}

impl RenderOnce for Keep {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let kept = window.use_keyed_state("keep", cx, |window, cx| {
            let focus = cx.focus_handle();
            let taking = focus.clone();
            let before = window.focused(cx);
            // Once it is drawn: what is inside may have taken the keys already.
            window.defer(cx, move |window, cx| {
                if !taking.contains_focused(window, cx) {
                    taking.focus(window, cx);
                }
            });
            // Closing one dialog over another: the lower one has the keys again.
            // Not when something still there took them meanwhile.
            let (this, handle) = (focus.clone(), window.window_handle());
            cx.on_release(move |_, cx| {
                cx.defer(move |cx| {
                    let _ = handle.update(cx, |_, window, cx| {
                        let Some(before) = before.filter(|b| b.contains(b, window)) else { return };
                        let now = window.focused(cx).filter(|f| *f != this);
                        if now.is_none_or(|now| now.contains(&before, window)) {
                            before.focus(window, cx);
                        }
                    });
                });
            })
            .detach();
            Kept { focus }
        });
        let focus = kept.read(cx).focus.clone();
        let (next, previous) = (focus.clone(), focus.clone());
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .track_focus(&focus)
            .key_context("Keep")
            .on_action(move |_: &Next, window, cx| move_on(true, Some(&next), window, cx))
            .on_action(move |_: &Previous, window, cx| move_on(false, Some(&previous), window, cx))
            .child(self.0)
    }
}
