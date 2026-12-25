//! Leaving the app without losing anything: before it quits, or restarts into
//! an update, every window is asked, one after the other. A window with
//! nothing to lose says yes at once; one with unsaved edits or a file still
//! being written shows its own dialog and answers when that is done.
//!
//! A window says how it wants to be asked with [`guard`], once, as it opens.

use std::rc::Rc;

use gpui::{AnyWindowHandle, App, Global, Task, Window, WindowId};

/// The way on, given to a window that is asked. [`Leave::go`] says yes, now or
/// later; dropping it says no, and the app stays.
pub struct Leave {
    on: Box<dyn FnOnce(&mut App)>,
    /// Alive until it is answered.
    waiting: Rc<()>,
}

impl Leave {
    pub fn go(self, cx: &mut App) {
        // The window that says so is busy: whatever comes next may need it.
        cx.defer(self.on);
    }
}

type Ask = Rc<dyn Fn(Leave, &mut Window, &mut App)>;

#[derive(Default)]
struct Guards(Vec<(WindowId, Ask)>);

impl Global for Guards {}

/// `ask` is called when the app wants to leave: call [`Leave::go`] when this
/// window is ready, or drop it to stay.
pub fn guard(window: &Window, cx: &mut App, ask: impl Fn(Leave, &mut Window, &mut App) + 'static) {
    let id = window.window_handle().window_id();
    let guards = &mut cx.default_global::<Guards>().0;
    guards.retain(|g| g.0 != id);
    guards.push((id, Rc::new(ask)));
}

/// Asks every window; `true` once all have said yes, `false` when one didn't.
pub fn may_leave(cx: &mut App) -> Task<bool> {
    let (tx, rx) = flume::bounded(1);
    let windows = cx.windows();
    cx.defer(move |cx| next(windows, tx, cx));
    // A window that says no drops `tx`.
    cx.spawn(async move |_| rx.recv_async().await.is_ok())
}

/// Quits, once every window agrees.
pub fn quit(cx: &mut App) {
    let agreed = may_leave(cx);
    cx.spawn(async move |cx| {
        if agreed.await {
            let _ = cx.update(|cx| cx.quit());
        }
    })
    .detach();
}

fn next(mut windows: Vec<AnyWindowHandle>, tx: flume::Sender<()>, cx: &mut App) {
    while let Some(window) = windows.pop() {
        let id = window.window_id();
        let ask = cx.default_global::<Guards>().0.iter().find(|g| g.0 == id).map(|g| g.1.clone());
        let Some(ask) = ask else { continue };
        let (rest, done) = (windows.clone(), tx.clone());
        let waiting = Rc::new(());
        let leave = Leave { on: Box::new(move |cx| next(rest, done, cx)), waiting: waiting.clone() };
        let asked = window.update(cx, |_, window, cx| {
            ask(leave, window, cx);
            // It has a question of its own: show it.
            if Rc::strong_count(&waiting) > 1 {
                window.activate_window();
            }
        });
        // Closed meanwhile: on to the next one. Without an answer from one that
        // is there, stay.
        if asked.is_ok() || cx.windows().contains(&window) {
            return;
        }
    }
    let _ = tx.send(());
}

#[cfg(test)]
mod tests {
    // Drives the chain without windows; the apps' own tests cover their guards.
    #[test]
    fn dropping_the_way_on_means_no() {
        let (tx, rx) = flume::bounded::<()>(1);
        let leave = super::Leave {
            on: Box::new(move |_| {
                let _ = tx.send(());
            }),
            waiting: Default::default(),
        };
        drop(leave);
        assert!(rx.recv().is_err());
    }
}
