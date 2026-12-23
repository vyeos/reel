//! The dialog for a question (see [`crate::player::Ask`]): what it is about,
//! and up to three answers, the safe one at the right.

use gpui::{prelude::*, *};

use crate::family::kit::{self, Kind, button, hint};
use crate::player::{Answer, Player};
use crate::theme;

impl Player {
    pub(super) fn render_ask(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let ask = self.asks.last()?;
        let (first, second, cancels) = ask.question.buttons();
        let this = cx.entity().downgrade();
        let answers = |answer: Answer| {
            let this = this.clone();
            move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                this.update(cx, |this, cx| this.answer(answer, cx)).ok();
            }
        };
        let first = button("ask-first", first, Kind::Primary, true)
            .child(hint("Enter", Kind::Primary))
            .on_click(answers(Answer::First));
        let second = second
            .map(|label| button("ask-second", label, Kind::Plain, true).on_click(answers(Answer::Second)));
        let cancel = cancels.then(|| {
            button("ask-cancel", "Cancel", Kind::Plain, true)
                .child(hint("Esc", Kind::Plain))
                .on_click(answers(Answer::Cancel))
        });
        let lines = ask.detail.iter().map(|line| div().line_height(px(20.)).child(line.clone()));
        let card = kit::dialog("ask", 440.)
            .child(kit::dialog_title(ask.headline.clone()))
            .child(div().flex().flex_col().gap(px(6.)).text_color(theme::text_muted()).children(lines))
            .child(
                div()
                    .mt(px(8.))
                    .flex()
                    .flex_wrap()
                    .justify_end()
                    .gap(px(8.))
                    .children(cancel)
                    .children(second)
                    .child(first),
            );
        // A click outside only puts a question away that can be cancelled.
        Some(kit::dialog_layer("ask-scrim", card).when(cancels, |d| d.on_click(answers(Answer::Cancel))))
    }
}
