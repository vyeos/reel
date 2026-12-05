//! The Settings panel (theme and updates) and the title bar's update button.
//!
//! [`Settings`] owns the theme state and the update check for the window. The
//! app keeps one, shows it docked like the shortcuts panel when it's open,
//! closes it on [`Closed`], and draws [`update_button`] in its title bar.
//! An app with settings of its own hands the panel a view for them
//! ([`Settings::set_app_section`]), drawn between Theme and Updates with
//! [`section`], [`label`] and [`segment`] so it matches.
//! Colors and fonts come from the app's `theme` module, which reads the look
//! this sets ([`palette::set_look`]).

use std::path::PathBuf;
use std::time::Duration;

use gpui::{prelude::*, *};

use super::AppInfo;
use super::palette::{self, ACCENTS, Look, Palette};
use super::themes::{self, Accent, State};
use super::update::{self, Install, Prepared, Version};
use crate::theme::{self, MONO_FONT, UI_FONT};

/// How often the shared folder is looked at for a theme picked in another app.
const WATCH_EVERY: Duration = Duration::from_millis(1500);

#[derive(Clone, Debug)]
pub enum UpdateState {
    Idle,
    Checking,
    UpToDate,
    Downloading(Version),
    /// Downloaded and checked: restarting installs it.
    Ready(Prepared),
    /// Newer, but this copy can't install it (a package manager's or a
    /// development build): the button opens the release page.
    Available(Version),
    Installing,
    Failed(SharedString),
}

/// Sent when the panel asks to be closed (its close button, or a click outside).
pub struct Closed;

pub struct Settings {
    app: &'static AppInfo,
    pub themes: State,
    pub update: UpdateState,
    auto_update: bool,
    install: Install,
    /// A line under the theme buttons after saving, importing or exporting.
    note: Option<(SharedString, bool)>,
    /// Writes in flight: the folder watcher waits for them, so it never reads
    /// back a half-saved choice over the one on screen.
    writing: usize,
    _watch: Task<()>,
    _schedule: Task<()>,
    work: Option<Task<()>>,
    theme_work: Option<Task<()>>,
    /// The app's own settings, if it has any.
    app_section: Option<AnyView>,
}

impl EventEmitter<Closed> for Settings {}

impl Settings {
    /// Reads the theme before the first frame, so the window never opens in
    /// the wrong colors, then starts watching the shared folder and, in
    /// release builds, looking for updates.
    pub fn new(app: &'static AppInfo, cx: &mut Context<Self>) -> Self {
        let themes = State::load(app.slug);
        palette::set_look(Look::new(&themes.palette(), app.accent));
        cx.background_executor().spawn(async move { update::clean_up(app) }).detach();

        let mut settings = Self {
            app,
            themes,
            update: UpdateState::Idle,
            auto_update: update::auto_enabled(),
            install: Install::detect(),
            note: None,
            writing: 0,
            _watch: Task::ready(()),
            _schedule: Task::ready(()),
            work: None,
            theme_work: None,
            app_section: None,
        };
        settings._watch = settings.watch(cx);
        settings._schedule = settings.schedule(cx);
        settings
    }

    fn watch(&self, cx: &mut Context<Self>) -> Task<()> {
        let slug = self.app.slug;
        cx.spawn(async move |this, cx| {
            let bg = cx.background_executor().clone();
            let mut last = bg.spawn(async move { themes::fingerprint(slug) }).await;
            loop {
                bg.timer(WATCH_EVERY).await;
                let Ok(writing) = this.read_with(cx, |s, _| s.writing) else {
                    break;
                };
                if writing > 0 {
                    continue;
                }
                let now = bg.spawn(async move { themes::fingerprint(slug) }).await;
                if now == last {
                    continue;
                }
                last = now;
                let state = bg.spawn(async move { State::load(slug) }).await;
                if this.update(cx, |s, cx| s.adopt(state, cx)).is_err() {
                    break;
                }
            }
        })
    }

    fn schedule(&self, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(update::FIRST_CHECK_AFTER).await;
            loop {
                let alive = this
                    .update(cx, |s, cx| {
                        // Development builds only check when asked.
                        if s.auto_update && !cfg!(debug_assertions) {
                            s.check(false, cx);
                        }
                    })
                    .is_ok();
                if !alive {
                    break;
                }
                cx.background_executor().timer(update::CHECK_EVERY).await;
            }
        })
    }

    /// Shows the app's own settings between Theme and Updates.
    pub fn set_app_section(&mut self, view: AnyView, cx: &mut Context<Self>) {
        self.app_section = Some(view);
        cx.notify();
    }

    // Themes

    fn adopt(&mut self, state: State, cx: &mut Context<Self>) {
        if state != self.themes {
            self.themes = state;
            self.apply(cx);
        }
    }

    fn apply(&mut self, cx: &mut Context<Self>) {
        palette::set_look(Look::new(&self.themes.palette(), self.app.accent));
        cx.refresh_windows();
        cx.notify();
    }

    fn persist(&mut self, cx: &mut Context<Self>) {
        let state = self.themes.clone();
        let slug = self.app.slug;
        self.writing += 1;
        cx.spawn(async move |this, cx| {
            let saved = cx.background_executor().spawn(async move { state.save_choice(slug) }).await;
            this.update(cx, |s, cx| {
                s.writing -= 1;
                if let Err(err) = saved {
                    s.note = Some((format!("Couldn't save the choice: {err}").into(), true));
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn change(&mut self, edit: impl FnOnce(&mut State), cx: &mut Context<Self>) {
        edit(&mut self.themes);
        self.note = None;
        self.apply(cx);
        self.persist(cx);
    }

    pub fn set_per_app(&mut self, per_app: bool, cx: &mut Context<Self>) {
        self.change(|t| t.per_app = per_app, cx);
    }

    pub fn pick_theme(&mut self, id: String, cx: &mut Context<Self>) {
        self.change(
            |t| {
                let choice = t.choice_mut();
                choice.theme = id;
                choice.accent = Accent::Theme;
            },
            cx,
        );
    }

    pub fn pick_accent(&mut self, accent: Accent, cx: &mut Context<Self>) {
        self.change(
            |t| {
                // Picking what the theme already has is the theme's own accent, not an override.
                let own = t.current().theme.palette.accent;
                let same = match accent {
                    Accent::App => own.is_none(),
                    Accent::Color(c) => own == Some(c),
                    Accent::Theme => true,
                };
                t.choice_mut().accent = if same { Accent::Theme } else { accent };
            },
            cx,
        );
    }

    /// Adds the look on screen to the library, where every app lists it.
    pub fn save_theme(&mut self, cx: &mut Context<Self>) {
        let theme = self.themes.as_theme();
        self.run_theme_task(
            move || {
                let id = themes::save(&theme)?;
                Ok((id, format!("Saved {}. It's in {} now.", theme.name, family_list()).into()))
            },
            cx,
        );
    }

    pub fn delete_theme(&mut self, id: String, cx: &mut Context<Self>) {
        let name = self.themes.entry(&id).map(|e| e.theme.name.clone()).unwrap_or_default();
        let slug = self.app.slug;
        self.writing += 1;
        self.theme_work = Some(cx.spawn(async move |this, cx| {
            let gone = id.clone();
            let result =
                cx.background_executor().spawn(async move { themes::delete(&gone).map(|()| State::load(slug)) }).await;
            this.update(cx, |s, cx| {
                s.writing -= 1;
                match result {
                    Ok(mut state) => {
                        // Whatever used it falls back to Charcoal.
                        for choice in [&mut state.global, &mut state.own] {
                            if choice.theme == id {
                                *choice = themes::Choice::default();
                            }
                        }
                        s.themes = state;
                        s.note = Some((format!("Deleted {name}.").into(), false));
                        s.apply(cx);
                        s.persist(cx);
                    }
                    Err(err) => {
                        s.note = Some((format!("{err:#}").into(), true));
                        cx.notify();
                    }
                }
            })
            .ok();
        }));
    }

    pub fn import(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import theme".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            this.update(cx, |s, cx| {
                s.run_theme_task(
                    move || {
                        let (id, name) = themes::import(&path)?;
                        Ok((id, format!("Imported {name}. It's in {} now.", family_list()).into()))
                    },
                    cx,
                )
            })
            .ok();
        })
        .detach();
    }

    pub fn export(&mut self, cx: &mut Context<Self>) {
        let theme = self.themes.as_theme();
        let folder = export_folder();
        let target = cx.prompt_for_new_path(&folder, Some(&format!("{}.theme", theme.name)));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = target.await else {
                return;
            };
            let file = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let result = cx.background_executor().spawn(async move { themes::export(&theme, &path) }).await;
            this.update(cx, |s, cx| {
                s.note = Some(match result {
                    Ok(()) => (format!("Exported {file}. Send it to share the theme.").into(), false),
                    Err(err) => (format!("{err:#}").into(), true),
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Runs a library change in the background, then picks the theme it
    /// returns and shows its message.
    fn run_theme_task(
        &mut self,
        task: impl FnOnce() -> anyhow::Result<(String, SharedString)> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let slug = self.app.slug;
        self.writing += 1;
        self.theme_work = Some(cx.spawn(async move |this, cx| {
            let result =
                cx.background_executor().spawn(async move { task().map(|done| (done, State::load(slug))) }).await;
            this.update(cx, |s, cx| {
                s.writing -= 1;
                match result {
                    Ok(((id, message), mut state)) => {
                        let choice = state.choice_mut();
                        choice.theme = id;
                        choice.accent = Accent::Theme;
                        s.themes = state;
                        s.note = Some((message, false));
                        s.apply(cx);
                        s.persist(cx);
                    }
                    Err(err) => {
                        s.note = Some((format!("{err:#}").into(), true));
                        cx.notify();
                    }
                }
            })
            .ok();
        }));
    }

    // Updates

    pub fn set_auto_update(&mut self, on: bool, cx: &mut Context<Self>) {
        self.auto_update = on;
        cx.background_executor().spawn(async move { update::set_auto_enabled(on) }).detach();
        if on && !cfg!(debug_assertions) {
            self.check(false, cx);
        }
        cx.notify();
    }

    pub fn check_now(&mut self, cx: &mut Context<Self>) {
        self.check(true, cx);
    }

    /// Looks for a newer release and, if this copy can install it, downloads
    /// it. Automatic checks stay quiet about failures.
    fn check(&mut self, manual: bool, cx: &mut Context<Self>) {
        if matches!(
            self.update,
            UpdateState::Checking | UpdateState::Downloading(_) | UpdateState::Ready(_) | UpdateState::Installing
        ) {
            return;
        }
        if manual {
            self.update = UpdateState::Checking;
            cx.notify();
        }
        let app = self.app;
        let install = self.install.clone();
        self.work = Some(cx.spawn(async move |this, cx| {
            let bg = cx.background_executor().clone();
            let set = |state: UpdateState, cx: &mut AsyncApp| {
                this.update(cx, |s, cx| {
                    s.update = state;
                    cx.notify();
                })
                .ok();
            };
            let version = match bg.spawn(async move { update::latest(app) }).await {
                Ok(latest) if latest > Version::current() => latest,
                Ok(_) => return set(UpdateState::UpToDate, cx),
                Err(err) if manual => {
                    return set(UpdateState::Failed(format!("{err:#}").into()), cx);
                }
                Err(_) => return set(UpdateState::Idle, cx),
            };
            if !install.can_install() {
                return set(UpdateState::Available(version), cx);
            }
            set(UpdateState::Downloading(version), cx);
            let state = match bg.spawn(async move { update::download(app, version, &install) }).await {
                Ok(prepared) => UpdateState::Ready(prepared),
                Err(err) if manual => UpdateState::Failed(format!("{err:#}").into()),
                // The release page still works when the download doesn't.
                Err(_) => UpdateState::Available(version),
            };
            set(state, cx);
        }));
    }

    /// Restarts into a downloaded update, or opens the release page for one
    /// this copy can't install.
    pub fn install(&mut self, cx: &mut Context<Self>) {
        match &self.update {
            UpdateState::Ready(prepared) => {
                let prepared = prepared.clone();
                let app = self.app;
                self.update = UpdateState::Installing;
                cx.notify();
                self.work = Some(cx.spawn(async move |this, cx| {
                    let applied = cx.background_executor().spawn(async move { update::apply(app, &prepared) }).await;
                    match applied {
                        Ok(()) => {
                            cx.update(|cx| cx.quit()).ok();
                        }
                        Err(err) => {
                            this.update(cx, |s, cx| {
                                s.update = UpdateState::Failed(format!("{err:#}").into());
                                cx.notify();
                            })
                            .ok();
                        }
                    }
                }));
            }
            UpdateState::Available(version) => cx.open_url(&update::release_page(self.app, *version)),
            _ => {}
        }
    }
}

fn family_list() -> String {
    let [a, b, c] = super::FAMILY;
    format!("{a}, {b} and {c}")
}

fn export_folder() -> PathBuf {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from);
    match home {
        Some(home) if home.join("Downloads").is_dir() => home.join("Downloads"),
        Some(home) => home,
        None => std::env::temp_dir(),
    }
}

/// The title bar's update button: "Update to 0.3.1" once a download is
/// ready, "0.3.1 is out" when this copy can't install it. `None` otherwise.
pub fn update_button(settings: &Entity<Settings>, cx: &App) -> Option<AnyElement> {
    let s = settings.read(cx);
    let (text, ready) = match &s.update {
        UpdateState::Ready(p) => (format!("Update to {}", p.version), true),
        UpdateState::Available(v) => (format!("{v} is out"), false),
        UpdateState::Installing => ("Updating…".to_string(), true),
        _ => return None,
    };
    let tip_text = if ready {
        format!("Restart {} with the new version", s.app.name)
    } else {
        "Open the release page".to_string()
    };
    let settings = settings.clone();
    Some(
        div()
            .id("tb-update")
            .flex_none()
            .h(px(24.))
            .px(px(10.))
            .flex()
            .items_center()
            .rounded(px(3.))
            .occlude()
            .cursor_pointer()
            .text_size(px(12.5))
            .font_weight(FontWeight::MEDIUM)
            .map(|d| {
                if ready {
                    d.bg(theme::accent()).text_color(theme::on_accent()).hover(|s| s.bg(theme::accent_hover()))
                } else {
                    d.border_1()
                        .border_color(theme::accent())
                        .text_color(theme::accent())
                        .hover(|s| s.bg(theme::accent_subtle()))
                }
            })
            .tooltip(move |_, cx| cx.new(|_| Tip(tip_text.clone().into())).into())
            .on_click(move |_, _, cx| settings.update(cx, |s, cx| s.install(cx)))
            .child(text)
            .into_any_element(),
    )
}

struct Tip(SharedString);

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(8.))
            .py(px(4.))
            .bg(theme::elevated())
            .border_1()
            .border_color(theme::border_strong())
            .rounded(px(3.))
            .font_family(UI_FONT)
            .text_size(px(13.))
            .text_color(theme::text())
            .child(self.0.clone())
    }
}

// Drawing. The pieces follow docs/DESIGN.md; they are drawn here, not with the
// app's own widgets, so the panel is the same code in every app.

/// Small label in tracked capitals (GPUI has no letter spacing: a box per letter).
pub fn label(text: &str) -> Div {
    div()
        .flex()
        .gap(px(6.))
        .text_size(px(12.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme::text_faint())
        .children(
            text.to_uppercase()
                .split(' ')
                .map(|word| div().flex().gap(px(1.5)).children(word.chars().map(|c| div().child(c.to_string())))),
        )
}

fn button(id: &'static str, text: &'static str, primary: bool, enabled: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .h(px(30.))
        .px(px(12.))
        .flex()
        .items_center()
        .rounded(px(3.))
        .map(|d| {
            if primary {
                d.bg(theme::accent()).text_color(theme::on_accent()).font_weight(FontWeight::MEDIUM)
            } else {
                d.border_1().border_color(theme::border_strong()).text_color(theme::text())
            }
        })
        .when(enabled, |d| {
            d.cursor_pointer().map(|d| {
                if primary {
                    d.hover(|s| s.bg(theme::accent_hover()))
                } else {
                    d.hover(|s| s.bg(theme::hover())).active(|s| s.bg(theme::active()))
                }
            })
        })
        .when(!enabled, |d| d.opacity(0.4))
        .child(text)
}

pub fn segment(id: impl Into<ElementId>, text: String, selected: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex_1()
        .h(px(28.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(2.))
        .cursor_pointer()
        .text_color(if selected { theme::accent() } else { theme::text_muted() })
        .when(selected, |d| d.bg(theme::accent_subtle()))
        .when(!selected, |d| d.hover(|s| s.bg(theme::hover()).text_color(theme::text())))
        .child(text)
}

fn swatch(id: impl Into<ElementId>, color: Hsla, selected: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .size(px(26.))
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .border_2()
        .border_color(if selected { theme::text() } else { gpui::transparent_black() })
        .cursor_pointer()
        .hover(|s| s.border_color(theme::text_muted()))
        .child(div().size(px(18.)).rounded_full().bg(color))
}

pub fn section(title: &str) -> Div {
    div()
        .flex_none()
        .px(px(16.))
        .py(px(14.))
        .flex()
        .flex_col()
        .gap(px(12.))
        .border_b_1()
        .border_color(theme::border())
        .child(label(title))
}

impl Settings {
    /// A small window drawn in the theme's colors, and its name.
    fn theme_card(&self, index: usize, entry: &themes::Entry, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = self.themes.current().id == entry.id;
        let look = Look::new(&entry.theme.palette, self.app.accent);
        let id = entry.id.clone();
        let delete_id = entry.id.clone();
        let line = |w: f32, color: Hsla| div().h(px(3.)).w(px(w)).rounded(px(1.)).bg(color);
        div()
            .id(("theme", index))
            .w(px(149.))
            .flex()
            .flex_col()
            .gap(px(6.))
            .p(px(5.))
            .rounded(px(4.))
            .border_1()
            .border_color(if selected { theme::accent() } else { gpui::transparent_black() })
            .when(selected, |d| d.bg(theme::accent_subtle()))
            .when(!selected, |d| d.hover(|s| s.bg(theme::hover())))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| this.pick_theme(id.clone(), cx)))
            .child(
                div()
                    .h(px(54.))
                    .rounded(px(3.))
                    .overflow_hidden()
                    .border_1()
                    .border_color(look.border)
                    .bg(look.stage)
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .h(px(12.))
                            .px(px(5.))
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .bg(look.chrome)
                            .border_b_1()
                            .border_color(look.border)
                            .child(div().size(px(5.)).rounded_full().bg(look.accent))
                            .child(line(30., look.text_muted)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .p(px(6.))
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(line(64., look.text))
                            .child(line(44., look.text_faint))
                            .child(div().mt(px(2.)).h(px(6.)).w(px(28.)).rounded(px(1.)).bg(look.accent)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(4.))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.))
                            .text_color(if selected { theme::text() } else { theme::text_muted() })
                            .child(entry.theme.name.clone()),
                    )
                    .when(entry.saved, |d| {
                        d.child(
                            div()
                                .id(("delete-theme", index))
                                .flex_none()
                                .size(px(18.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(2.))
                                .cursor_pointer()
                                .hover(|s| s.bg(theme::active()))
                                .tooltip(|_, cx| cx.new(|_| Tip("Delete this saved theme".into())).into())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.delete_theme(delete_id.clone(), cx);
                                }))
                                .child(svg().path("icons/close.svg").size(px(12.)).text_color(theme::text_faint())),
                        )
                    }),
            )
    }

    fn render_theme_section(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let per_app = self.themes.per_app;
        let palette: Palette = self.themes.palette();
        let light = palette.light;
        // Swatches as they'd look on this theme: light themes darken accents.
        let shown = |accent: Option<u32>| Look::new(&Palette { accent, light, ..palette }, self.app.accent).accent;
        let accent_name = match palette.accent {
            None => format!("{}'s own", self.app.name),
            Some(c) => palette::accent_name(c).map(str::to_string).unwrap_or_else(|| palette::hex(c)),
        };
        let unsaved = self.themes.unsaved();

        let entries: Vec<themes::Entry> = self.themes.entries.clone();
        let cards: Vec<AnyElement> =
            entries.iter().enumerate().map(|(i, e)| self.theme_card(i, e, cx).into_any_element()).collect();

        section("Theme")
            .child(
                div()
                    .flex()
                    .gap(px(2.))
                    .p(px(2.))
                    .rounded(px(3.))
                    .border_1()
                    .border_color(theme::border())
                    .child(
                        segment("scope-all", "All apps".into(), !per_app)
                            .on_click(cx.listener(|this, _, _, cx| this.set_per_app(false, cx))),
                    )
                    .child(
                        segment("scope-app", format!("Only {}", self.app.name), per_app)
                            .on_click(cx.listener(|this, _, _, cx| this.set_per_app(true, cx))),
                    ),
            )
            .child(div().flex().flex_wrap().gap(px(6.)).children(cards))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(label("Accent"))
                    .child(div().text_size(px(12.5)).text_color(theme::text_muted()).child(accent_name)),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(4.))
                    .child(
                        swatch("accent-app", shown(None), palette.accent.is_none())
                            .tooltip({
                                let name = self.app.name;
                                move |_, cx| cx.new(|_| Tip(format!("{name}'s own").into())).into()
                            })
                            .on_click(cx.listener(|this, _, _, cx| this.pick_accent(Accent::App, cx))),
                    )
                    .children(ACCENTS.iter().enumerate().map(|(i, (name, color))| {
                        let color = *color;
                        let name: SharedString = (*name).into();
                        swatch(("accent", i), shown(Some(color)), palette.accent == Some(color))
                            .tooltip(move |_, cx| cx.new(|_| Tip(name.clone())).into())
                            .on_click(cx.listener(move |this, _, _, cx| this.pick_accent(Accent::Color(color), cx)))
                    })),
            )
            .child(
                div()
                    .flex()
                    .gap(px(6.))
                    .child(
                        button("theme-save", "Save theme", unsaved, unsaved)
                            .when(unsaved, |d| d.on_click(cx.listener(|this, _, _, cx| this.save_theme(cx)))),
                    )
                    .child(
                        button("theme-import", "Import…", false, true)
                            .on_click(cx.listener(|this, _, _, cx| this.import(cx))),
                    )
                    .child(
                        button("theme-export", "Export…", false, true)
                            .on_click(cx.listener(|this, _, _, cx| this.export(cx))),
                    ),
            )
            .child(div().text_size(px(12.5)).line_height(px(17.)).map(|d| match &self.note {
                Some((text, error)) => {
                    d.text_color(if *error { theme::danger() } else { theme::text_muted() }).child(text.clone())
                }
                None => d.text_color(theme::text_faint()).child(if unsaved {
                    format!("Save this look to use it in {} too.", other_apps(self.app.name))
                } else {
                    format!("Saved themes show up in {}. Export one to share it as a .theme file.", family_list())
                }),
            }))
    }

    fn render_update_section(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let current = Version::current();
        let name = self.app.name;
        let (status, error): (String, bool) = match &self.update {
            UpdateState::Idle => (format!("{name} {current}"), false),
            UpdateState::Checking => ("Checking for updates…".into(), false),
            UpdateState::UpToDate => (format!("{name} {current} is the latest version"), false),
            UpdateState::Downloading(v) => (format!("Downloading {v}…"), false),
            UpdateState::Ready(p) => (format!("{} is ready. Restart to finish.", p.version), false),
            UpdateState::Available(v) if self.install.can_install() => {
                (format!("{v} is out. Its download didn't finish; get it from the release page."), false)
            }
            UpdateState::Available(v) => {
                let how = if cfg!(debug_assertions) {
                    "Development builds don't update themselves"
                } else {
                    "Update it with your package manager, or from the release page"
                };
                (format!("{v} is out. {how}."), false)
            }
            UpdateState::Installing => ("Installing…".into(), false),
            UpdateState::Failed(err) => (err.to_string(), true),
        };
        let action = match &self.update {
            UpdateState::Ready(_) => Some(("update-go", "Restart to update", true, true)),
            UpdateState::Available(_) => Some(("update-go", "Release page", false, true)),
            UpdateState::Checking | UpdateState::Downloading(_) | UpdateState::Installing => {
                Some(("update-check", "Check now", false, false))
            }
            _ => Some(("update-check", "Check now", false, true)),
        };
        let auto = self.auto_update;

        section("Updates")
            .child(
                div()
                    .id("update-auto")
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| this.set_auto_update(!auto, cx)))
                    .child(
                        div()
                            .flex_none()
                            .size(px(16.))
                            .rounded(px(2.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .map(|d| {
                                if auto {
                                    d.bg(theme::accent())
                                } else {
                                    d.border_1().border_color(theme::border_strong())
                                }
                            })
                            .when(auto, |d| {
                                d.child(svg().path("icons/check.svg").size(px(12.)).text_color(theme::on_accent()))
                            }),
                    )
                    .child(div().text_color(theme::text()).child("Check for updates automatically")),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .line_height(px(17.))
                    .text_color(if error { theme::danger() } else { theme::text_muted() })
                    .child(status),
            )
            .when_some(action, |d, (id, text, primary, enabled)| {
                d.child(div().flex().child(button(id, text, primary, enabled).when(enabled, |b| {
                    b.on_click(cx.listener(
                        move |this, _, _, cx| {
                            if id == "update-go" { this.install(cx) } else { this.check_now(cx) }
                        },
                    ))
                })))
            })
    }
}

fn other_apps(this: &str) -> String {
    let others: Vec<&str> = super::FAMILY.into_iter().filter(|a| *a != this).collect();
    others.join(" and ")
}

impl Render for Settings {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("settings-scrim")
            .absolute()
            .inset_0()
            .bg(theme::scrim())
            .occlude()
            .font_family(UI_FONT)
            .text_size(px(theme::UI_SIZE))
            .text_color(theme::text())
            .on_click(cx.listener(|_, _, _, cx| cx.emit(Closed)))
            .child(
                div()
                    .id("settings-panel")
                    .absolute()
                    .top(px(16.))
                    .bottom(px(16.))
                    .right(px(16.))
                    .w(px(352.))
                    .flex()
                    .flex_col()
                    .bg(theme::elevated())
                    .border_1()
                    .border_color(theme::border_strong())
                    .rounded(px(4.))
                    .overflow_y_scroll()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_between()
                            .px(px(16.))
                            .h(px(44.))
                            .border_b_1()
                            .border_color(theme::border())
                            .child(div().font_weight(FontWeight::SEMIBOLD).child("Settings"))
                            .child(
                                div()
                                    .id("settings-close")
                                    .size(px(30.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(3.))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme::hover()))
                                    .on_click(cx.listener(|_, _, _, cx| cx.emit(Closed)))
                                    .child(svg().path("icons/close.svg").size(px(16.)).text_color(theme::text_muted())),
                            ),
                    )
                    .child(self.render_theme_section(cx))
                    .when_some(self.app_section.clone(), |d, view| d.child(view))
                    .child(self.render_update_section(cx))
                    .child(
                        div()
                            .flex_none()
                            .px(px(16.))
                            .py(px(12.))
                            .font_family(MONO_FONT)
                            .text_size(px(11.))
                            .text_color(theme::text_faint())
                            .child(format!("{} {}", self.app.name, Version::current())),
                    ),
            )
    }
}
