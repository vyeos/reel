//! What shows while nothing is open: the long videos that were left in the
//! middle, to go on with, or a welcome where there are none.

use std::sync::Arc;

use gpui::{prelude::*, *};

use crate::assets::LOGO;
use crate::family::focus::{control, ring};
use crate::family::kit::{self, Kind, SHOW_IN_FOLDER, button, hint, icon, mono, one_line, path_tip};
use crate::family::look::round;
use crate::family::menu;
use crate::family::panel::Page;
use crate::folder::is_sound;
use crate::keys::OPEN_KEYS;
use crate::memory::Unfinished;
use crate::player::{CARD_PICTURE, FORMATS, GoingOn, Player};
use crate::prefs::Offer;
use crate::theme::{self, LINE, fs, r};
use crate::times::format_left;

/// Cards side by side, at most.
const ACROSS: usize = 3;
const CARD_PAD: f32 = 8.;
const CARD_W: f32 = CARD_PICTURE.0 + CARD_PAD * 2.;
const CARD_GAP: f32 = 12.;
/// Around it all.
const MARGIN: f32 = 28.;

impl Player {
    pub(super) fn render_welcome(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        if self.unfinished.is_empty() {
            return self.render_empty(cx).into_any_element();
        }
        let room = f32::from(window.viewport_size().width) - MARGIN * 2. + CARD_GAP;
        let across = ((room / (CARD_W + CARD_GAP)) as usize).clamp(1, ACROSS);
        let width = across as f32 * (CARD_W + CARD_GAP) - CARD_GAP;
        let line = |text: &'static str, size: f32, height: f32| {
            div().text_size(fs(size)).line_height(fs(height)).child(text)
        };
        let words = div()
            .flex_1()
            // With one card across, the button goes under the words.
            .min_w(fs(180.))
            .child(line("Continue watching", 20., 26.).font_weight(FontWeight::SEMIBOLD))
            .child(line("Or drop a video anywhere in this window", 13., 20.).text_color(theme::text_muted()));
        let heading = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(14.))
            .child(img(LOGO).flex_none().size(px(48.)))
            .child(words)
            .child(self.open_button(cx));
        let pictures = self.playback.read(cx).offer == Offer::Pictures;
        let cards: Vec<_> = self.unfinished.iter().enumerate().map(|(at, shown)| self.render_card(at, shown, pictures, cx)).collect();
        let page = div()
            .w(px(width))
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(22.))
            .child(heading)
            .child(div().flex().flex_wrap().gap(px(CARD_GAP)).children(cards));
        // In the middle, or scrolling where the window is too low for it.
        let middle = div().min_h_full().flex().flex_col().items_center().justify_center().p(px(MARGIN)).child(page);
        div()
            .id("welcome")
            .size_full()
            .overflow_y_scroll()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .child(middle)
            .into_any_element()
    }

    fn render_empty(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let shortcuts = button("show-shortcuts", "Shortcuts", Kind::Plain, true)
            .child(hint("?", Kind::Plain))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_settings(Page::Shortcuts, cx)));
        kit::empty_state(
            LOGO,
            "Open a video",
            "Drop one anywhere in this window, or browse for it.",
            div().flex().gap(px(8.)).child(self.open_button(cx)).child(shortcuts),
            Some(mono(11.).text_center().text_color(theme::text_faint()).child(FORMATS).into_any_element()),
        )
    }

    fn open_button(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        button("open-file", "Open file", Kind::Primary, true)
            .child(hint(OPEN_KEYS, Kind::Primary))
            .on_click(cx.listener(|this, _, _, cx| this.prompt_open(cx)))
    }

    /// A file to go on with: the picture it was left at with how far that is, its
    /// name, and how much is left. Without the picture, only the rest.
    fn render_card(&self, at: usize, shown: &GoingOn, pictures: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let Unfinished { path, seconds, duration } = shown.file.clone();
        let name = path.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let done = relative((seconds / duration.max(1.)).clamp(0., 1.) as f32);
        let line = |track: Hsla| {
            let line = div().h(px(LINE)).rounded(theme::pill()).bg(track);
            line.child(div().h_full().w(done).min_w(px(LINE)).rounded(theme::pill()).bg(theme::accent()))
        };
        let name = one_line(name).line_height(fs(18.)).font_weight(FontWeight::MEDIUM);
        let left = one_line(format_left(duration - seconds)).text_size(fs(12.)).line_height(fs(17.));
        let left = left.text_color(theme::text_faint());
        let (pad, inside) = if pictures {
            let picture = self.render_still(at, shown).child(theme::over_picture(|| {
                // The seek bar as it is on the picture.
                let line = line(theme::picture_track()).shadow(theme::picture_shadow());
                line.absolute().left(px(10.)).right(px(10.)).bottom(px(9.))
            }));
            (CARD_PAD, div().child(picture).child(div().px(px(4.)).pt(px(9.)).pb(px(2.)).child(name).child(left)))
        } else {
            (14., div().child(name).child(left).child(line(theme::track()).mt(px(9.))))
        };
        let (open, menu_path) = (path.clone(), path.clone());
        control(div().id(("unfinished", at)), |s| ring(0., pad)(s).py(px(pad - 1.)))
            .flex_none()
            .w(px(CARD_W))
            .p(px(pad))
            .flex()
            .flex_col()
            .rounded(r(round::CARD))
            .bg(theme::fill())
            .cursor_pointer()
            .hover(|s| s.bg(theme::hover()))
            .active(|s| s.bg(theme::active()))
            .tooltip(path_tip(path.display().to_string()))
            .child(inside)
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.open(open.clone(), cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    // Like any click, this one leaves the keys where they are.
                    window.prevent_default();
                    cx.stop_propagation();
                    this.show_card_menu(menu_path.clone(), event.position, window, cx);
                }),
            )
    }

    /// The picture a file was left at. Until it is there, or for sound, a mark.
    fn render_still(&self, at: usize, shown: &GoingOn) -> Div {
        let corners = r(round::CARD - CARD_PAD + 2.);
        let picture = match &shown.picture {
            Some(image) => kit::appear(("still", at), div().size_full().child(fill_with(image, corners))),
            None => {
                let what = if is_sound(&shown.file.path) { "volume" } else { "play" };
                let mark = icon(what, 22., theme::text_faint());
                div().size_full().flex().items_center().justify_center().child(mark).into_any_element()
            }
        };
        div().relative().h(px(CARD_PICTURE.1)).rounded(corners).bg(theme::fill()).child(picture)
    }

    fn show_card_menu(&self, path: std::path::PathBuf, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        let on_player = move |act: fn(&mut Player, &std::path::Path, &mut Context<Player>)| {
            let (this, path) = (this.clone(), path.clone());
            move |_: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |player, cx| act(player, &path, cx));
            }
        };
        let items = vec![
            menu::item("Resume", on_player(|player, path, cx| player.open(path.into(), cx))),
            menu::separator(),
            menu::item(SHOW_IN_FOLDER, on_player(|_, path, cx| cx.reveal_path(path))),
            menu::item("Copy path", on_player(|_, path, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(path.display().to_string()));
            })),
            menu::separator(),
            menu::item("Remove from this list", on_player(|player, path, cx| player.forget_unfinished(path, cx))),
        ];
        menu::show(at, items, window, cx);
    }
}

/// A picture as large as its box, which has its shape.
pub(super) fn fill_with(image: &Arc<RenderImage>, corners: Pixels) -> impl IntoElement + use<> {
    img(ImageSource::Render(image.clone())).size_full().object_fit(ObjectFit::Fill).rounded(corners)
}
