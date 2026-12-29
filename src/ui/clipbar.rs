//! The row over the seek bar while clipping.

use gpui::{prelude::*, *};

use crate::clip::Mode;
use crate::family::kit::{self, Kind, button, icon, icon_button, mono, segment, segments, tip};
use crate::keys::{SAVE_KEYS, TRIM_KEYS};
use crate::player::{ClipNote, ExportKind, Player};
use crate::theme::{self, fs, mono_width};

impl Player {
    /// The marks, the clip's length, and saving or trimming (or how that went).
    pub(super) fn render_clip_row(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let range = self.clip;
        let mark = |id: &'static str, name: &'static str, at: Option<f64>, key: &'static str, end: bool| {
            button(id, name, Kind::Plain, true)
                .px(px(10.))
                .tooltip(tip(format!("Set {} to the playhead", name.to_lowercase()), Some(key)))
                .on_click(cx.listener(move |this, _, _, cx| this.mark(end, cx)))
                .child(mono(11.5).text_color(theme::text_muted()).child(at.map_or("–".into(), |t| self.exact(t))))
        };
        let length = range.map(|range| {
            let time = mono(11.5)
                .text_color(if range.valid() { theme::text() } else { theme::danger() })
                .child(self.exact(range.len().max(0.0)));
            div()
                .mx(px(6.))
                .flex_none()
                .flex()
                .items_center()
                .gap(px(6.))
                .text_size(fs(12.5))
                .child(div().text_color(theme::text_faint()).child("Length"))
                .child(time)
        });
        let close = icon_button("clip-close", "close", false, !self.busy())
            .tooltip(tip("Close", Some("C")))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_clip(cx)));

        div()
            .mb(px(8.))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .child(mark("clip-start", "Start", range.map(|r| r.start), "I", false))
            .child(mark("clip-end", "End", range.map(|r| r.end), "O", true))
            .children(length)
            .child(
                // On a line of its own when it doesn't fit beside the marks.
                div()
                    .flex_grow(1.)
                    .min_w_0()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(6.))
                    .when(range.is_some() && !self.busy(), |d| d.child(self.render_clip_mode(cx)))
                    .child(self.render_clip_status(cx))
                    .child(close),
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
            let bar = div().flex_none().w(px(110.)).h(px(4.)).rounded(theme::pill()).bg(theme::track());
            let cancel = button("clip-cancel", "Cancel", Kind::Plain, true)
                .tooltip(tip("Stop and discard", Some("Esc")))
                .on_click(cx.listener(|this, _, _, _| this.cancel_export()));
            return row()
                .child(bar.child(div().h_full().w(relative(done)).rounded(theme::pill()).bg(theme::accent())))
                .child(mono(11.5).flex_none().w(mono_width(13, 11.5)).child(format!("{verb} {:>3}%", (done * 100.0).round())))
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
