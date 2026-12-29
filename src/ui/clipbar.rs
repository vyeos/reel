//! The row over the seek bar while clipping.

use gpui::{prelude::*, *};

use super::measure;
use crate::clip::Mode;
use crate::family::kit::{self, Kind, button, icon, icon_button, mono, segment, segments, tip};
use crate::keys::{SAVE_KEYS, TRIM_KEYS};
use crate::player::{ClipNote, ExportKind, Player};
use crate::theme::{self, LINE, fs, mono_width};

impl Player {
    /// The marks, the clip's length, and saving or trimming (or how that went).
    pub(super) fn render_clip_row(&self, cx: &mut Context<Self>) -> Div {
        let range = self.clip;
        let mark = |id: &'static str, name: &'static str, at: Option<f64>, key: &'static str, end: bool| {
            button(id, name, Kind::Plain, true)
                .px(px(10.))
                .tooltip(tip(format!("Set {} to the playhead", name.to_lowercase()), Some(key)))
                .on_click(cx.listener(move |this, _, _, cx| this.mark(end, cx)))
                .child(at.map_or_else(|| mono(12.).child("–"), |t| self.render_time_at(t)))
        };
        // Between the marks, as on the seek bar.
        let length = range.map(|range| {
            let color = if range.valid() { theme::text_muted() } else { theme::danger() };
            div()
                .mx(px(4.))
                .flex_none()
                .flex()
                .gap(px(5.))
                .text_color(color)
                .child(self.render_time_at(range.len().max(0.0)).font_weight(FontWeight::NORMAL))
                .child(div().text_size(fs(12.)).child("long"))
        });
        let close = icon_button("clip-close", "close", false, !self.busy())
            .tooltip(tip("Close", Some("C")))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_clip(cx)));

        div()
            .relative()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .child(measure(&self.clip_bounds))
            .when(range.is_some(), |d| {
                d.child(mark("clip-start", "Start", range.map(|r| r.start), "I", false))
                    .children(length)
                    .child(mark("clip-end", "End", range.map(|r| r.end), "O", true).mr(px(10.)))
            })
            .child(
                // On a line of its own when it doesn't fit beside the marks.
                div()
                    .flex_grow(1.)
                    .min_w_0()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.))
                    // How at the left, what to do at the right.
                    .child(div().min_w_0().when(range.is_some() && !self.busy(), |d| d.child(self.render_clip_mode(cx))))
                    .child(
                        div()
                            .flex_grow(1.)
                            .min_w_0()
                            .pl(px(10.))
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(px(6.))
                            .child(self.render_clip_status(cx))
                            .child(close),
                    ),
            )
    }

    /// Exactly the marked frames, or as they are in the file: at once and with
    /// nothing lost, but from the whole picture before the mark.
    fn render_clip_mode(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let choice = |id, name: &'static str, mode: Mode, about: &'static str, cx: &mut Context<Self>| {
            segment(id, name, self.clip_mode == mode)
                .tooltip(tip(about, None))
                .on_click(cx.listener(move |this, _, _, cx| this.set_clip_mode(mode, cx)))
        };
        let start = match (&self.fast_start, self.clip) {
            (Some(Ok(start)), Some(range)) if range.start - start > 0.001 => {
                Some((format!("Starts at {}", self.exact(*start)), theme::text_muted()))
            }
            (Some(Err(why)), _) => Some((why.clone(), theme::danger())),
            _ => None,
        };
        let said = start.map(|(said, color)| {
            div().min_w_0().text_size(fs(12.5)).line_height(px(16.)).line_clamp(2).text_color(color).child(said)
        });
        div().min_w_0().flex().items_center().gap(px(8.)).children(said).child(
            segments()
                .child(choice("clip-exact", "Exact", Mode::Exact, "Starts and ends on the marks", cx))
                .child(choice("clip-fast", "Fast", Mode::Fast, "Quicker and in full quality; may start a little early", cx)),
        )
    }

    fn render_clip_status(&self, cx: &mut Context<Self>) -> AnyElement {
        let row = || div().min_w_0().flex().items_center().gap(px(8.)).text_color(theme::text_muted());
        if let Some(export) = &self.export {
            let verb = if matches!(export.kind, ExportKind::Trim(_)) { "Trimming" } else { "Saving" };
            let done = export.job.progress();
            let percent = format!("{}%", (done * 100.0).round());
            let bar = div().flex_1().min_w(px(80.)).max_w(px(260.)).h(px(LINE)).rounded(theme::pill()).bg(theme::track());
            let cancel = button("clip-cancel", "Cancel", Kind::Plain, true)
                .tooltip(tip("Stop and discard", Some("Esc")))
                .on_click(cx.listener(|this, _, _, _| this.cancel_export()));
            let said = div()
                .flex()
                .flex_none()
                .gap(px(6.))
                .child(verb)
                .child(mono(12.).w(mono_width(4, 12.)).text_right().text_color(theme::text()).child(percent));
            return row()
                .flex_1()
                .justify_end()
                .gap(px(10.))
                .child(said)
                .child(bar.child(div().h_full().w(relative(done)).rounded(theme::pill()).bg(theme::accent())))
                .child(cancel)
                .into_any_element();
        }
        if self.swapping.is_some() {
            return row().px(px(8.)).child("Finishing…").into_any_element();
        }

        let note = |name: &str, color: Hsla, text: SharedString| {
            let text = div().min_w_0().line_height(px(16.)).line_clamp(2).child(text);
            row().pr(px(4.)).text_size(fs(12.5)).child(icon(name, 14., color)).child(text)
        };
        let note = self.clip_note.as_ref().map(|said| match said {
            ClipNote::Saved(path) => {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let path = path.clone();
                note("check", theme::accent(), format!("Saved {name}").into()).child(
                    button("clip-reveal", kit::SHOW_IN_FOLDER, Kind::Quiet, true)
                        .on_click(move |_, _, cx| cx.reveal_path(&path)),
                )
            }
            ClipNote::Trimmed => note("check", theme::accent(), "Trimmed".into()),
            ClipNote::Failed(message) => note("alert", theme::danger(), message.clone()),
        });
        let can_export = self.exportable().is_some();
        row()
            .gap(px(6.))
            .children(note)
            .child(
                button("clip-trim", "Trim file", Kind::Plain, can_export)
                    // Not under the dialog it opens.
                    .when(!self.busy(), |d| d.tooltip(tip("Keep only the clip in place of the file", Some(TRIM_KEYS))))
                    .on_click(cx.listener(|this, _, _, cx| this.trim_file(cx))),
            )
            .child(
                button("clip-save", "Save clip", Kind::Primary, can_export)
                    .tooltip(tip("Save the clip as a new file", Some(SAVE_KEYS)))
                    .on_click(cx.listener(|this, _, _, cx| this.save_clip(cx))),
            )
            .into_any_element()
    }
}
