//! The title bar: the file's name and info at the left, the app's actions at
//! the right. In full screen the same two float over the picture.

use gpui::{prelude::*, *};

use super::controls::shade;
use super::measure;
use crate::family::kit::{self, ISLAND_GAP, TITLEBAR_H, file_info, icon_button, menu_row, menu_separator, name_button, popover, tip};
use crate::family::panel::{Page, update_button};
use crate::keys::{CloseWindow, OPEN_KEYS, SETTINGS_KEYS};
use crate::player::Player;
use crate::theme;
use crate::times::format_time;

impl Player {
    pub(super) fn render_titlebar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let actions = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .children(update_button(&self.settings, cx))
            .child(kit::cluster().child(self.render_actions(cx)));
        kit::titlebar(window, kit::cluster().child(self.render_name(cx)), actions, |window, cx| {
            // Not `remove_window`: a clip may still be being saved.
            window.dispatch_action(Box::new(CloseWindow), cx)
        })
    }

    /// The title in full screen, over the picture. It comes and goes with the controls.
    pub(super) fn render_title_overlay(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let [left, right] = &self.title_bounds;
        let actions = |cx: &mut Context<Self>| {
            kit::group().gap(px(8.)).children(update_button(&self.settings, cx)).child(self.render_actions(cx))
        };
        let row = div().absolute().flex().items_center().justify_between().gap(px(8.));
        if theme::cinema() {
            // On the picture as well, which darkens under it too.
            let row = theme::over_picture(|| {
                row.top(px(8.))
                    .left(px(12.))
                    .right(px(12.))
                    .text_color(theme::text())
                    .child(div().relative().min_w_0().occlude().child(measure(left)).child(self.render_name(cx)))
                    .child(div().relative().flex_none().occlude().child(measure(right)).child(actions(cx)))
            });
            let shade = div().absolute().inset_0().bg(shade(0.));
            let all = div().absolute().top_0().left_0().right_0().h(px(TITLEBAR_H + 70.));
            return self.fade("title", all.child(shade).child(row));
        }
        let row = if theme::islands() {
            row.top(px(ISLAND_GAP))
                .left(px(ISLAND_GAP))
                .right(px(ISLAND_GAP))
                .child(kit::island().relative().min_w_0().child(measure(left)).child(self.render_name(cx)))
                .child(kit::island().relative().flex_none().child(measure(right)).child(actions(cx)))
        } else {
            right.set(Bounds::default());
            row.top_0()
                .left_0()
                .right_0()
                .h(px(TITLEBAR_H))
                .px(px(8.))
                .occlude()
                .bg(theme::elevated())
                .child(measure(left))
                .child(self.render_name(cx))
                .child(actions(cx))
        };
        self.fade("title", row)
    }

    fn render_actions(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let page = self.settings_open.then(|| self.settings.read(cx).page());
        let shortcuts = page == Some(Page::Shortcuts);
        kit::group()
            .gap_0()
            .child(
                icon_button("tb-open", "folder", false, true)
                    .tooltip(tip("Open file", Some(OPEN_KEYS)))
                    .on_click(cx.listener(|this, _, _, cx| this.prompt_open(cx))),
            )
            .child(
                icon_button("tb-shortcuts", "keyboard", shortcuts, true)
                    .tooltip(tip("Shortcuts", Some("?")))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_settings(Page::Shortcuts, cx))),
            )
            .child(
                icon_button("tb-settings", "settings", page.is_some() && !shortcuts, true)
                    .tooltip(tip("Settings", Some(SETTINGS_KEYS)))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_settings(Page::Look, cx))),
            )
    }

    /// The file's name. With a file open it is a button for the file's info:
    /// its folder, what is known about it, Copy path, Show in folder.
    fn render_name(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let path = self.source.clone();
        let open = self.info_open && path.is_some();
        let name = if self.title.is_empty() { SharedString::from("No file open") } else { self.title.clone() };
        div()
            .relative()
            .min_w_0()
            .child(name_button(name, path.is_some(), open).when(path.is_some(), |d| {
                d.when(!open, |d| d.tooltip(tip("File info", None))).on_click(cx.listener(|this, _, _, cx| {
                    this.info_open = !this.info_open;
                    cx.notify();
                }))
            }))
            .when_some(path.filter(|_| open), |d, path| {
                let full = path.to_string_lossy().into_owned();
                let folder = path.parent().map(|p| p.to_string_lossy().into_owned());
                let panel = file_info("file-info", self.title.clone(), folder, self.facts())
                    .child(menu_separator())
                    .child(menu_row("info-copy", "Copy path", None, true, None).on_click(cx.listener(
                        move |this, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(full.clone()));
                            this.info_open = false;
                            cx.notify();
                        },
                    )))
                    .child(menu_row("info-show", kit::SHOW_IN_FOLDER, None, true, None).on_click(cx.listener(
                        move |this, _, _, cx| {
                            cx.reveal_path(&path);
                            this.info_open = false;
                            cx.notify();
                        },
                    )));
                d.child(popover(Anchor::BottomLeft, Anchor::TopLeft, panel))
            })
    }

    /// What is known about the file: its picture's size and its length.
    fn facts(&self) -> Vec<(&'static str, String)> {
        let mut facts = Vec::new();
        if !self.ready() {
            return facts;
        }
        if self.snap.has_video && self.snap.video_size.0 > 0 {
            let (w, h) = self.snap.video_size;
            let size = match self.crop {
                Some(c) => format!(
                    "{} × {}, cropped",
                    (w as f32 * (c.right - c.left)).round(),
                    (h as f32 * (c.bottom - c.top)).round()
                ),
                None => format!("{w} × {h}"),
            };
            facts.push(("Dimensions", size));
        } else if self.snap.has_audio {
            facts.push(("Kind", "Sound only".to_string()));
        }
        if self.snap.duration > 0.0 {
            facts.push(("Length", format_time(self.snap.duration, self.snap.duration)));
        }
        facts
    }
}
