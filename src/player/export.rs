//! Saving a clip, trimming the file, and the questions Reel asks: before
//! anything is replaced, and before it closes on unfinished work.

use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::{prelude::*, *};

use super::Player;
use crate::clip::{self, Mode, Plan};
use crate::engine::Command;
use crate::frame;
use crate::replace::{self, BIN, End, Files, Swap, name, unasked};

/// The marked part of the file, in seconds.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct ClipRange {
    pub(crate) start: f64,
    pub(crate) end: f64,
}

impl ClipRange {
    pub(crate) fn len(&self) -> f64 {
        self.end - self.start
    }

    pub(crate) fn valid(&self) -> bool {
        self.len() >= clip::MIN_LENGTH
    }

    /// Moves one end to `at`, pushing the other out of the way if they would cross.
    pub(crate) fn set(&mut self, end: bool, at: f64, duration: f64) {
        let at = at.clamp(0.0, duration);
        if end {
            self.end = at;
            if !self.valid() {
                self.start = 0.0;
            }
        } else {
            self.start = at;
            if !self.valid() {
                self.end = duration;
            }
        }
    }
}

pub(crate) enum ExportKind {
    Save,
    /// The clip takes the original's place once it is written.
    Trim(Swap),
}

pub(crate) struct Export {
    pub(crate) job: clip::Job,
    pub(crate) kind: ExportKind,
    dest: PathBuf,
}

/// What the clip row says after an export.
pub(crate) enum ClipNote {
    Saved(PathBuf),
    Trimmed,
    Failed(SharedString),
}

/// A picture or clip that would be written over an existing file.
pub(crate) enum Unsaved {
    Clip(clip::Request),
    Frame { path: PathBuf, picture: frame::Picture },
}

pub(crate) enum Question {
    Trim { request: clip::Request, swap: Swap },
    /// Reel completed the name in the save dialog, and that file exists.
    Overwrite(Unsaved),
    /// The original can't go to the bin.
    NoBin(Swap),
    /// A clip is still being saved, and Reel is to close.
    Leave,
}

/// A question in a dialog over the window.
pub(crate) struct Ask {
    pub(crate) headline: SharedString,
    pub(crate) detail: Vec<SharedString>,
    pub(crate) question: Question,
}

/// The dialog's buttons, from the right.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Answer {
    /// The primary one, and Enter.
    First,
    /// Beside it. No key: it is the one that can't be undone.
    Second,
    /// Cancel, Esc and a click outside.
    Cancel,
}

impl Question {
    /// The primary button, the one beside it, and whether there is a Cancel.
    pub(crate) fn buttons(&self) -> (&'static str, Option<&'static str>, bool) {
        match self {
            Question::Trim { .. } => ("Trim", None, true),
            Question::Overwrite(_) => ("Pick another name", Some("Replace"), true),
            Question::NoBin(_) => ("Keep both", Some("Delete the original"), false),
            Question::Leave => ("Close when done", Some("Stop and close"), true),
        }
    }
}

impl Player {
    fn clip_available(&self) -> bool {
        self.ready() && self.snap.duration > 0.0 && self.source.is_some()
    }

    /// An export is running, about to run (awaiting an answer) or finishing.
    pub(crate) fn busy(&self) -> bool {
        self.export.is_some()
            || self.swapping.is_some()
            || self.asks.iter().any(|a| matches!(a.question, Question::Trim { .. } | Question::NoBin(_)))
    }

    /// The row shows while there are marks, and also to report on an export
    /// (a trim reopens the file, which clears the marks).
    pub(crate) fn clip_row_shown(&self) -> bool {
        self.clip.is_some() || self.clip_note.is_some() || self.busy()
    }

    /// Shows the clip row (marking from the playhead to the end) or hides it.
    pub(crate) fn toggle_clip(&mut self, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        if self.clip_row_shown() {
            self.clip = None;
        } else if self.clip_available() {
            let duration = self.snap.duration;
            let mut start = self.position().clamp(0.0, duration);
            if duration - start < clip::MIN_LENGTH {
                start = 0.0;
            }
            self.clip = Some(ClipRange { start, end: duration });
        }
        self.marks_changed(cx);
    }

    pub(crate) fn mark(&mut self, end: bool, cx: &mut Context<Self>) {
        if !self.clip_available() || self.busy() {
            return;
        }
        let duration = self.snap.duration;
        let at = self.position();
        let mut range = self.clip.unwrap_or(ClipRange { start: 0.0, end: duration });
        range.set(end, at, duration);
        self.clip = Some(range);
        self.marks_changed(cx);
        // The clip row shows the new mark.
        self.reveal_chrome(cx);
    }

    pub(crate) fn set_clip_mode(&mut self, mode: Mode, cx: &mut Context<Self>) {
        if self.clip_mode != mode {
            self.clip_mode = mode;
            self.marks_changed(cx);
        }
    }

    /// Forgets how the last export went, and works out anew where a fast clip
    /// would start: that is at the last whole picture before the mark.
    pub(crate) fn marks_changed(&mut self, cx: &mut Context<Self>) {
        self.clip_note = None;
        self.fast_start = None;
        self.fast_task = None;
        cx.notify();
        let (Mode::Fast, Some(range), Some(source)) = (self.clip_mode, self.clip, self.source.clone()) else { return };
        let request = self.request(source, PathBuf::new(), range);
        self.fast_task = Some(cx.spawn(async move |this, cx| {
            // Not for every step of a mark being dragged.
            cx.background_executor().timer(Duration::from_millis(120)).await;
            let plan = cx.background_executor().spawn(async move { clip::plan(&request) }).await;
            this.update(cx, |player, cx| {
                player.fast_start = Some(plan.fast);
                cx.notify();
            })
            .ok();
        }));
    }

    /// The marks, when they make a clip that can be exported right now.
    pub(crate) fn exportable(&self) -> Option<ClipRange> {
        // Not while a crop is being drawn: apply or cancel it first.
        let refused = self.clip_mode == Mode::Fast && matches!(self.fast_start, Some(Err(_)));
        self.clip.filter(|r| {
            r.valid() && !refused && self.clip_available() && !self.busy() && self.crop_edit.is_none()
        })
    }

    /// The clip as marked: turned and cropped the way it is shown.
    fn request(&self, source: PathBuf, dest: PathBuf, range: ClipRange) -> clip::Request {
        clip::Request {
            source,
            dest,
            start: range.start,
            end: range.end,
            rotation: self.rotation,
            crop: self.crop,
            mode: self.clip_mode,
        }
    }

    /// Works out what `request` comes to, then goes on with `then`, unless this
    /// system can't do it or another file was opened meanwhile.
    fn plan_then(
        &mut self,
        request: clip::Request,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, clip::Request, Plan, &mut Context<Self>) + 'static,
    ) {
        cx.spawn(async move |this, cx| {
            let asked = request.clone();
            let plan = cx.background_executor().spawn(async move { clip::plan(&asked) }).await;
            this.update(cx, |player, cx| {
                if player.busy() || player.source.as_ref() != Some(&request.source) {
                    return;
                }
                let refused = match (&plan.blocked, &plan.fast, request.mode) {
                    (Some(why), ..) => Some(why.clone()),
                    (None, Err(why), Mode::Fast) => Some(why.clone()),
                    _ => None,
                };
                match refused {
                    Some(why) => {
                        player.clip_note = Some(ClipNote::Failed(why.into()));
                        cx.notify();
                    }
                    None => then(player, request, plan, cx),
                }
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn save_clip(&mut self, cx: &mut Context<Self>) {
        let (Some(range), Some(source)) = (self.exportable(), self.source.clone()) else { return };
        let request = self.request(source, PathBuf::new(), range);
        self.plan_then(request, cx, |player, request, _, cx| player.ask_clip_name(request, cx));
    }

    fn ask_clip_name(&mut self, mut request: clip::Request, cx: &mut Context<Self>) {
        let has_video = self.snap.has_video;
        let suggested = clip::suggested_path(&request.source, has_video, request.mode);
        let dir = suggested.parent().map(Path::to_path_buf).unwrap_or_default();
        let answer = cx.prompt_for_new_path(&dir, Some(&name(&suggested)));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = answer.await else { return };
            request.dest = clip::with_clip_extension(path.clone(), &request.source, has_video, request.mode);
            this.update(cx, |player, cx| {
                if unasked(&path, &request.dest) {
                    // The dialog asked about the name it was given, not this one.
                    return player.ask_overwrite(Unsaved::Clip(request), cx);
                }
                player.start_export(request, ExportKind::Save, cx);
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn ask_overwrite(&mut self, unsaved: Unsaved, cx: &mut Context<Self>) {
        let path = match &unsaved {
            Unsaved::Clip(request) => &request.dest,
            Unsaved::Frame { path, .. } => path,
        };
        let headline = format!("Replace {}?", name(path)).into();
        let detail = vec!["There is a file with that name already. Replacing it can't be undone.".into()];
        self.ask(Ask { headline, detail, question: Question::Overwrite(unsaved) }, cx);
    }

    /// Asks before trimming: what is kept, what isn't, and where the original goes.
    pub(crate) fn trim_file(&mut self, cx: &mut Context<Self>) {
        let (Some(range), Some(source)) = (self.exportable(), self.source.clone()) else { return };
        let has_video = self.snap.has_video;
        let target = clip::trimmed_path(&source, has_video, self.clip_mode);
        if target != source && target.exists() {
            let said = format!("Trimming would save {}, which already exists. Use Save clip instead.", name(&target));
            self.clip_note = Some(ClipNote::Failed(said.into()));
            return cx.notify();
        }
        let dest = clip::trim_scratch_path(&source, has_video, self.clip_mode);
        let beside = clip::suggested_path(&source, has_video, self.clip_mode);
        let swap = Swap { trimmed: dest.clone(), original: source.clone(), target, beside };
        let request = self.request(source, dest, range);
        self.plan_then(request, cx, |player, request, plan, cx| {
            let start = match (&plan.fast, request.mode) {
                (Ok(start), Mode::Fast) => *start,
                _ => request.start,
            };
            let kept = format!("{} to {}", player.exact(start), player.exact(request.end));
            let detail = trim_detail(&kept, &swap, &plan, &request);
            player.settings_open = false;
            player.menu = None;
            let headline = format!("Trim {}?", name(&swap.original)).into();
            player.ask(Ask { headline, detail, question: Question::Trim { request, swap } }, cx);
        });
    }

    fn start_export(&mut self, request: clip::Request, kind: ExportKind, cx: &mut Context<Self>) {
        if self.busy() {
            return self.show_error("Another clip is still being saved", cx);
        }
        self.clip_note = None;
        let dest = request.dest.clone();
        self.export = Some(Export { job: clip::start(request), kind, dest });
        // The job runs on its own thread; check on it a few times a second.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(80)).await;
                if this.update(cx, |player, cx| player.poll_export(cx)).unwrap_or(true) {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn cancel_export(&mut self) {
        if let Some(export) = &self.export {
            export.job.cancel();
        }
    }

    /// Returns true once the export has finished.
    fn poll_export(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(outcome) = self.export.as_ref().map(|e| e.job.poll()) else { return true };
        cx.notify();
        let Some(outcome) = outcome else { return false };
        let export = self.export.take().unwrap();
        match outcome {
            clip::Outcome::Done(_) => match export.kind {
                ExportKind::Save => {
                    self.show_osd(format!("Saved {}", name(&export.dest)), cx);
                    self.clip_note = Some(ClipNote::Saved(export.dest));
                    self.work_done(true, cx);
                }
                ExportKind::Trim(swap) => self.replace_with_trim(swap, replace::swap, cx),
            },
            clip::Outcome::Cancelled => {
                self.show_osd("Cancelled", cx);
                self.work_done(true, cx);
            }
            clip::Outcome::Failed(message) => {
                self.clip_note = Some(ClipNote::Failed(message.into()));
                self.work_done(false, cx);
            }
        }
        true
    }

    /// Swaps the trimmed copy in for the original, on a background thread: the
    /// engine lets go of the file in its own time, and that is waited for.
    fn replace_with_trim(&mut self, swap: Swap, how: fn(&Files, &Swap) -> End, cx: &mut Context<Self>) {
        self.swapping = Some(swap.original.clone());
        if self.source.as_ref() == Some(&swap.original) {
            // Times in the original mean nothing in what is left of it.
            self.memory.forget(&swap.original);
            self.let_go();
            self.engine.send(Command::Release);
            self.previews.clear();
        }
        cx.spawn(async move |this, cx| {
            let (end, swap) = cx.background_executor().spawn(async move { (how(&Files, &swap), swap) }).await;
            this.update(cx, |player, cx| player.trim_ended(end, swap, cx)).ok();
        })
        .detach();
        cx.notify();
    }

    fn trim_ended(&mut self, end: End, swap: Swap, cx: &mut Context<Self>) {
        self.swapping = None;
        let (note, show) = match end {
            End::Done => (ClipNote::Trimmed, swap.target.clone()),
            End::NoBin(why) => {
                eprintln!("reel: {} can't go to the {BIN}: {why}", swap.original.display());
                let detail =
                    vec![format!("It can't go to the {BIN} from this folder. Deleting it can't be undone.").into()];
                let headline = format!("Keep the original {}?", name(&swap.original)).into();
                return self.ask(Ask { headline, detail, question: Question::NoBin(swap) }, cx);
            }
            End::Beside(at, why) if why.is_empty() => (ClipNote::Saved(at), swap.original.clone()),
            End::Beside(at, why) => {
                let said = format!("The original stayed ({why}). The trimmed copy is {}.", name(&at));
                (ClipNote::Failed(said.into()), swap.original.clone())
            }
            End::Astray(at, why) => {
                let said = format!(
                    "The trimmed file is saved as {}, since it couldn't take the original's name ({why}). The original is in the {BIN}.",
                    name(&at)
                );
                (ClipNote::Failed(said.into()), at)
            }
        };
        let good = !matches!(note, ClipNote::Failed(_));
        // Something else may have been opened meanwhile: that stays.
        if self.source.as_ref() == Some(&swap.original) {
            self.open(show, cx);
        } else if good {
            self.show_osd(format!("Trimmed {}", name(&swap.target)), cx);
        }
        // The marks start fresh on the new file; the row stays up with the outcome.
        self.clip_note = Some(note);
        self.work_done(good, cx);
        cx.notify();
    }

    // ----- questions -------------------------------------------------------

    pub(crate) fn ask(&mut self, ask: Ask, cx: &mut Context<Self>) {
        self.asks.push(ask);
        self.reveal_chrome(cx);
        cx.notify();
    }

    /// Answers the question on top.
    pub(crate) fn answer(&mut self, answer: Answer, cx: &mut Context<Self>) {
        let Some(ask) = self.asks.pop() else { return };
        cx.notify();
        match (ask.question, answer) {
            (Question::Trim { request, swap }, Answer::First) => {
                self.start_export(request, ExportKind::Trim(swap), cx);
            }
            (Question::Overwrite(Unsaved::Clip(request)), Answer::First) => self.ask_clip_name(request, cx),
            (Question::Overwrite(Unsaved::Clip(request)), Answer::Second) => {
                self.start_export(request, ExportKind::Save, cx);
            }
            (Question::Overwrite(Unsaved::Frame { path, picture }), Answer::First) => {
                self.ask_frame_name(path, picture, cx);
            }
            (Question::Overwrite(Unsaved::Frame { path, picture }), Answer::Second) => {
                self.write_frame(path, picture, cx);
            }
            (Question::NoBin(swap), Answer::Second) => self.replace_with_trim(swap, replace::swap_for_good, cx),
            (Question::NoBin(swap), _) => {
                self.replace_with_trim(swap, |disk, swap| replace::keep_both(disk, swap, String::new()), cx);
            }
            (Question::Leave, Answer::Cancel) => self.leaving = None,
            (Question::Leave, Answer::First) => {}
            (Question::Leave, Answer::Second) => self.cancel_export(),
            (_, Answer::Cancel) | (Question::Trim { .. }, Answer::Second) => {}
        }
    }

    // ----- leaving ---------------------------------------------------------

    /// Nothing is being written. Otherwise closing has to wait, or be asked about.
    pub(crate) fn may_leave(&mut self, cx: &mut Context<Self>) -> bool {
        if self.export.is_some() || self.swapping.is_some() {
            return false;
        }
        // A finished trim waiting for an answer nobody is left to give: both files stay.
        for ask in std::mem::take(&mut self.asks) {
            if let Question::NoBin(swap) = ask.question {
                replace::keep_both(&Files, &swap, String::new());
            }
        }
        self.remember(cx);
        true
    }

    /// The close button and Alt F4: whether the window closes now. Otherwise it
    /// does so by itself, should that be the answer.
    pub(crate) fn should_close(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        if self.may_leave(cx) {
            return true;
        }
        let window = window.window_handle();
        self.leave_then(cx, move |cx| {
            window.update(cx, |_, window, _| window.remove_window()).ok();
        });
        false
    }

    /// Calls `then`, which closes Reel, as soon as nothing is being written:
    /// now, or when the user has said whether to wait for it. `then` is dropped
    /// if they would rather stay.
    pub(crate) fn leave_then(&mut self, cx: &mut Context<Self>, then: impl FnOnce(&mut App) + 'static) {
        if self.may_leave(cx) {
            return cx.defer(then);
        }
        // Putting a trimmed file in place takes a moment, and is best not cut short.
        let moving = self.swapping.is_some();
        self.leaving = Some(Box::new(then));
        self.asks.retain(|a| !matches!(a.question, Question::Leave));
        if moving {
            return;
        }
        let what = match &self.export {
            Some(Export { kind: ExportKind::Save, dest, .. }) => format!("{} is still being saved.", name(dest)),
            _ => "The trimmed file is still being saved.".to_string(),
        };
        let detail = vec![what.into(), "Stopping discards it. The original stays as it is.".into()];
        self.ask(Ask { headline: "Not finished yet".into(), detail, question: Question::Leave }, cx);
    }

    /// An export is over: closes if that is what was waited for, or was still
    /// being asked about. Not if it failed, which would go unseen.
    fn work_done(&mut self, good: bool, cx: &mut Context<Self>) {
        self.list_folder(cx);
        self.asks.retain(|a| !matches!(a.question, Question::Leave));
        if let Some(then) = self.leaving.take().filter(|_| good) {
            self.leave_then(cx, then);
        }
    }
}

/// The trim dialog's text.
fn trim_detail(kept: &str, swap: &Swap, plan: &Plan, request: &clip::Request) -> Vec<SharedString> {
    let mut lines = vec![if swap.target == swap.original {
        format!("Only {kept} is kept. The original goes to the {BIN}.")
    } else {
        format!("Only {kept} is kept, saved as {}. The original goes to the {BIN}.", name(&swap.target))
    }];
    if request.rotation != 0 {
        lines.push(format!("The picture is saved turned {}°, as shown.", request.rotation));
    }
    if plan.encoded {
        lines.push("It is encoded again, so a little quality is lost.".into());
    }
    if !plan.lost.is_empty() {
        lines.push(format!("Not kept: {}.", plan.lost.join(", ")));
    }
    lines.into_iter().map(Into::into).collect()
}
