//! The list of fonts Settings opens, as Hull's does: a search, the font the
//! apps come with, then every font that is installed, each in its own letters.

use std::ops::Range;
use std::rc::Rc;

use gpui::{prelude::*, *};

use super::input::{InputEvent, TextInput};
use super::kit::{self, icon};
use super::look::{self as theme, fs, r};

actions!(font_list, [Up, Down, PageUp, PageDown, Dismiss]);

const ROW_H: f32 = 32.;
const ROWS: usize = 7;

pub fn bind_keys(cx: &mut App) {
    let ctx = Some("FontList");
    cx.bind_keys([
        KeyBinding::new("up", Up, ctx),
        KeyBinding::new("down", Down, ctx),
        KeyBinding::new("pageup", PageUp, ctx),
        KeyBinding::new("pagedown", PageDown, ctx),
        KeyBinding::new("escape", Dismiss, ctx),
        // Would close Settings under the list.
        KeyBinding::new(secondary!(","), Dismiss, ctx),
    ]);
}

pub enum FontEvent {
    /// The font to use; empty for the one the apps come with.
    Picked(String),
    Closed,
}

pub struct FontList {
    /// Every installed font, by name.
    names: Rc<[SharedString]>,
    own: SharedString,
    /// The font in use: a place in `names`, or the own one.
    now: Option<usize>,
    /// What the search finds. `None` is the own font.
    found: Vec<Option<usize>>,
    /// The row the arrow keys are on.
    at: usize,
    search: Entity<TextInput>,
    scroll: UniformListScrollHandle,
    window: AnyWindowHandle,
    /// What had the keys before, and gets them back.
    before: Option<FocusHandle>,
    _search: Subscription,
}

impl EventEmitter<FontEvent> for FontList {}

impl FontList {
    /// `chosen` is what the theme file has: empty for the own font.
    pub fn new(chosen: &str, mono: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let installed = cx.text_system().all_font_names();
        let own = theme::own_font(mono, &installed);
        let names: Rc<[SharedString]> = real(installed, cx).into();
        let now = names.iter().position(|n| !chosen.is_empty() && n.eq_ignore_ascii_case(chosen));
        let found = find(&names, "");
        let at = found.iter().position(|f| *f == now).unwrap_or(0);
        let scroll = UniformListScrollHandle::new();
        scroll.scroll_to_item(at, ScrollStrategy::Center);

        let before = window.focused(cx);
        let search = cx.new(|cx| TextInput::new("Search fonts", window, cx));
        let _search = cx.subscribe_in(&search, window, |this, search, event, window, cx| match event {
            InputEvent::Changed => {
                this.found = find(&this.names, search.read(cx).text());
                this.go_to(0, ScrollStrategy::Top, cx);
            }
            InputEvent::Submit { .. } => this.pick(this.at, window, cx),
            InputEvent::Blur => this.close(window, cx),
            InputEvent::Focus => {}
        });
        search.focus_handle(cx).focus(window, cx);
        Self { names, own, now, found, at, search, scroll, window: window.window_handle(), before, _search }
    }

    /// The window it was opened in: Settings can be open in several.
    pub fn is_in(&self, window: &Window) -> bool {
        self.window == window.window_handle()
    }

    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search.read(cx).is_focused(window)
            && let Some(before) = &self.before
        {
            before.focus(window, cx);
        }
        cx.emit(FontEvent::Closed);
    }

    fn pick(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(font) = self.found.get(row) else { return };
        if *font != self.now {
            cx.emit(FontEvent::Picked(font.map(|i| self.names[i].to_string()).unwrap_or_default()));
        }
        self.close(window, cx);
    }

    fn go_to(&mut self, row: usize, strategy: ScrollStrategy, cx: &mut Context<Self>) {
        self.at = row.min(self.found.len().saturating_sub(1));
        self.scroll.scroll_to_item(self.at, strategy);
        cx.notify();
    }

    fn rows(&self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        range
            .map(|row| {
                let font = self.found[row];
                let name = font.map_or(&self.own, |i| &self.names[i]).clone();
                let on = font == self.now;
                let letters = if has_letters(&name) { name.clone() } else { theme::ui_font() };
                div()
                    .id(("font", row))
                    .w_full()
                    .h(px(ROW_H))
                    .px(px(9.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .rounded(r(8.))
                    .cursor_pointer()
                    .when(row == self.at, |d| d.bg(theme::hover()))
                    .hover(|s| s.bg(theme::hover()))
                    .on_click(cx.listener(move |this, _, window, cx| this.pick(row, window, cx)))
                    .child(kit::one_line(name).flex_1().font_family(letters).text_size(fs(14.)).line_height(px(ROW_H)))
                    .when(font.is_none(), |d| {
                        d.child(div().flex_none().text_size(fs(11.5)).text_color(theme::text_faint()).child("Default"))
                    })
                    .when(on, |d| d.child(icon("check", 14., theme::accent())))
                    .into_any_element()
            })
            .collect()
    }
}

impl Render for FontList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.found.len();
        kit::surface()
            .key_context("FontList")
            .w(px(290.))
            .rounded(r(12.))
            .on_action(cx.listener(|this, _: &Up, _, cx| this.go_to(this.at.saturating_sub(1), ScrollStrategy::Top, cx)))
            .on_action(cx.listener(|this, _: &Down, _, cx| this.go_to(this.at + 1, ScrollStrategy::Bottom, cx)))
            .on_action(
                cx.listener(|this, _: &PageUp, _, cx| this.go_to(this.at.saturating_sub(ROWS), ScrollStrategy::Top, cx)),
            )
            .on_action(cx.listener(|this, _: &PageDown, _, cx| this.go_to(this.at + ROWS, ScrollStrategy::Bottom, cx)))
            .on_action(cx.listener(|this, _: &Dismiss, window, cx| this.close(window, cx)))
            .child(
                div()
                    .flex_none()
                    .h(px(38.))
                    .px(px(13.))
                    .flex()
                    .items_center()
                    .gap(px(9.))
                    .border_b_1()
                    .border_color(theme::border())
                    .child(icon("search", 14., theme::text_muted()))
                    .child(div().flex_1().min_w_0().h_full().child(self.search.clone())),
            )
            // As tall whatever is typed, so it doesn't jump.
            .child(div().h(px(ROW_H * ROWS as f32 + 10.)).p(px(5.)).map(|d| {
                if count == 0 {
                    d.child(div().p(px(9.)).text_color(theme::text_faint()).child("No installed font has that in its name"))
                } else {
                    d.child(
                        uniform_list("fonts", count, cx.processor(|this, range, _, cx| this.rows(range, cx)))
                            .track_scroll(&self.scroll)
                            .size_full(),
                    )
                }
            }))
    }
}

/// The fonts that have what is typed in their name, those that begin with it
/// first. With nothing typed, all of them, after the own one.
fn find(names: &[SharedString], typed: &str) -> Vec<Option<usize>> {
    let typed = typed.trim().to_lowercase();
    if typed.is_empty() {
        return std::iter::once(None).chain((0..names.len()).map(Some)).collect();
    }
    let mut found: Vec<(bool, usize)> = names
        .iter()
        .enumerate()
        .filter_map(|(i, name)| name.to_lowercase().find(&typed).map(|at| (at > 0, i)))
        .collect();
    found.sort();
    found.into_iter().map(|(_, i)| Some(i)).collect()
}

/// Fonts of pictures can't spell their own name.
fn has_letters(name: &str) -> bool {
    !["Webdings", "Wingdings", "Marlett", "Symbol", "Icons", "MDL2"].iter().any(|s| name.contains(s))
}

/// The fonts that are there, in order. GPUI adds the ones it falls back on to
/// its list, installed or not; a missing one is drawn in the first of them that
/// is there, which tells them apart.
fn real(mut names: Vec<String>, cx: &App) -> Vec<SharedString> {
    const ADDED: &[&str] = if cfg!(windows) {
        &["Segoe UI", "Helvetica", "Ubuntu", "Adwaita Sans", "Cantarell", "Noto Sans", "DejaVu Sans", "Arial"]
    } else {
        &["Helvetica", "Segoe UI", "Ubuntu", "Adwaita Sans", "Cantarell", "Noto Sans", "DejaVu Sans", "Arial"]
    };
    let widths = |name: &'static str| {
        let id = cx.text_system().resolve_font(&font(name));
        "HamQg10".chars().map(|c| cx.text_system().advance(id, px(1000.), c).map_or(0., |s| f32::from(s.width))).collect()
    };
    let missing: Vec<f32> = widths("no such font");
    let same = ADDED.iter().filter(|name| widths(name) == missing);
    let gone: Vec<&str> = same.skip(1).copied().collect();
    names.retain(|n| !n.starts_with(['.', '@']) && !gone.contains(&n.as_str()));
    names.sort_by_key(|n| n.to_lowercase());
    // The apps' own, when it is installed too.
    names.dedup();
    names.into_iter().map(SharedString::from).collect()
}

#[cfg(test)]
mod tests {
    use super::{SharedString, find};

    #[test]
    fn fonts_that_begin_with_it_come_first() {
        let names: Vec<SharedString> = ["Arial", "Cascadia Mono", "Mona Sans", "Segoe UI"].map(SharedString::from).into();
        assert_eq!(find(&names, " MON"), [Some(2), Some(1)]);
        assert_eq!(find(&names, ""), [None, Some(0), Some(1), Some(2), Some(3)]);
        assert!(find(&names, "xyz").is_empty());
    }
}
