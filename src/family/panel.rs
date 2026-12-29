//! The Settings window (the look, the app's own settings, the shortcuts and
//! updates) and the title bar's update button.
//!
//! [`Settings`] owns the theme and the update check. There is one for all of
//! an app's windows ([`Settings::shared`]): each draws it over its content
//! while it's open there, and closes it on a [`Closed`] with its own id. An app
//! with settings of its own hands over a view for them
//! ([`Settings::set_app_page`]), built from [`row`]s so it matches.
//!
//! While it's open it has the keys ([`super::focus::keep`]), and the arrows
//! scroll its page. The app gives the window's root the key context "Settings"
//! instead of its own meanwhile, and binds there only what still works: Esc,
//! the key for Settings and `?`.

use std::time::Duration;

use gpui::{prelude::*, *};

use super::{AppInfo, quit};
use super::file::{self, Bars, Choice, Corners, DARK, Edit, LIGHT, State, Theme};
use super::fonts::{FontEvent, FontList};
use super::kit::{self, Kind, button, heading, icon, icon_button, keys, segment, segments, tip, toggle};
use super::focus::{control, ring};
use super::look::{self as theme, fs, r, round};
use super::update::{self, Install, Prepared, Version};

/// How often the theme file is looked at for changes made elsewhere.
const WATCH_EVERY: Duration = Duration::from_millis(1500);

/// Accents to pick from besides the app's own; the theme file takes any.
const ACCENTS: &[(&str, u32)] = &[
    ("Indigo", 0x7c8cff),
    ("Cyan", 0x55b4d4),
    ("Green", 0x6cc38a),
    ("Gold", 0xebb83c),
    ("Orange", 0xe8853d),
    ("Rose", 0xe0708f),
];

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

/// Sent when Settings asks to be closed (its close button, or a click outside)
/// in one of the app's windows.
pub struct Closed {
    pub window: WindowId,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    Look,
    /// The app's own settings.
    App,
    Shortcuts,
    Updates,
}

/// Groups of (keys, what they do), as the Shortcuts page lists them.
pub type Shortcuts = Vec<(SharedString, Vec<(SharedString, SharedString)>)>;

pub struct Settings {
    app: &'static AppInfo,
    state: State,
    /// Changes go to this app's section of the theme file, not to every app.
    only_here: bool,
    page: Page,
    shortcuts: Shortcuts,
    /// The app can draw its controls right on the picture ([`Bars::Cinema`]).
    cinema: bool,
    /// The app's own page: its name, icon and content.
    app_page: Option<(&'static str, &'static str, AnyView)>,
    pub update: UpdateState,
    auto_update: bool,
    /// The automatic-updates switch was just flipped (its knob slides).
    flipped: bool,
    install: Install,
    /// The list of fonts, while it is open, and which of the two it is for.
    fonts: Option<(&'static str, Entity<FontList>, Subscription)>,
    /// The theme file couldn't be written.
    error: Option<SharedString>,
    /// Changes not in the file yet, and whether they are being written. The
    /// watcher waits for them, so it never reads back an older look.
    pending: Vec<Edit>,
    writing: bool,
    _watch: Task<()>,
    _schedule: Task<()>,
    work: Option<Task<()>>,
}

impl EventEmitter<Closed> for Settings {}

/// The one of [`Settings::shared`].
struct Shared(Entity<Settings>);

impl Global for Shared {}

impl Settings {
    /// The app's Settings, the same for all of its windows. The first call
    /// makes it; nothing of `shortcuts` is used after that.
    pub fn shared(app: &'static AppInfo, shortcuts: fn() -> Shortcuts, cx: &mut App) -> Entity<Self> {
        if let Some(shared) = cx.try_global::<Shared>() {
            return shared.0.clone();
        }
        let settings = cx.new(|cx| Self::new(app, shortcuts(), cx));
        cx.set_global(Shared(settings.clone()));
        settings
    }

    /// Reads the theme before the first frame, so the window never opens in
    /// the wrong look, then starts watching the file and, in release builds,
    /// looking for updates.
    fn new(app: &'static AppInfo, shortcuts: Shortcuts, cx: &mut Context<Self>) -> Self {
        let state = State::load(app.slug);
        theme::set(&state.theme, app.accent, cx);
        cx.background_executor().spawn(async move { update::clean_up(app) }).detach();

        let mut settings = Self {
            app,
            only_here: state.own,
            state,
            page: Page::Look,
            shortcuts,
            cinema: false,
            app_page: None,
            update: UpdateState::Idle,
            auto_update: update::auto_enabled(),
            flipped: false,
            install: Install::detect(),
            fonts: None,
            error: None,
            pending: Vec::new(),
            writing: false,
            _watch: Task::ready(()),
            _schedule: Task::ready(()),
            work: None,
        };
        settings._watch = settings.watch(cx);
        settings._schedule = settings.schedule(cx);
        settings
    }

    /// Adds a page for the app's own settings.
    #[allow(dead_code)] // Not every app has any.
    pub fn set_app_page(&mut self, name: &'static str, icon: &'static str, view: AnyView, cx: &mut Context<Self>) {
        self.app_page = Some((name, icon, view));
        cx.notify();
    }

    /// Lets [`Bars::Cinema`] be picked too.
    #[allow(dead_code)] // Not every app has a way to draw it.
    pub fn offer_cinema(&mut self) {
        self.cinema = true;
    }

    /// A key or button for `page` was pressed while the window is `open`:
    /// goes to the page, and returns whether the window is open after it
    /// (pressed again on its own page, it closes).
    pub fn toggle(&mut self, page: Page, open: bool, cx: &mut Context<Self>) -> bool {
        // The settings button closes the window whichever page it shows.
        let close = open && (self.page == page || page == Page::Look);
        if !close {
            self.page = page;
            self.flipped = false;
        }
        self.fonts = None;
        cx.notify();
        !close
    }

    /// Letters go to the search in the list of fonts: the app's own
    /// single-key shortcuts have to wait.
    pub fn typing(&self) -> bool {
        self.fonts.is_some()
    }

    pub fn page(&self) -> Page {
        self.page
    }

    fn watch(&self, cx: &mut Context<Self>) -> Task<()> {
        let slug = self.app.slug;
        cx.spawn(async move |this, cx| {
            let bg = cx.background_executor().clone();
            let mut last = bg.spawn(async { file::stamp() }).await;
            loop {
                bg.timer(WATCH_EVERY).await;
                let Ok(busy) = this.read_with(cx, |s, _| s.writing) else {
                    break;
                };
                if busy {
                    continue;
                }
                let now = bg.spawn(async { file::stamp() }).await;
                // Windows' animation switch counts too.
                let system = this.update(cx, |_, cx| {
                    if theme::look_at_system() {
                        cx.refresh_windows();
                    }
                });
                if system.is_err() {
                    break;
                }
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

    // The theme

    /// The file as it is now. Changes made meanwhile stay on top.
    fn adopt(&mut self, state: State, cx: &mut Context<Self>) {
        if self.writing || state == self.state {
            return;
        }
        self.only_here = state.own || (self.only_here && self.state.own == state.own);
        self.state = state;
        self.apply(cx);
    }

    fn apply(&mut self, cx: &mut Context<Self>) {
        theme::set(&self.state.theme, self.app.accent, cx);
        cx.refresh_windows();
        cx.notify();
    }

    fn section(&self) -> &'static str {
        if self.only_here { self.app.slug } else { "look" }
    }

    fn set(&mut self, values: &[(&'static str, String)], cx: &mut Context<Self>) {
        let section = self.section();
        for (key, value) in values {
            self.state.theme.set(key, value);
            self.pending.push(Edit::Set { section, key, value: value.clone() });
        }
        self.state.own |= self.only_here;
        self.apply(cx);
        self.write(cx);
    }

    fn pick<C: Choice>(&mut self, key: &'static str, choice: C, cx: &mut Context<Self>) {
        self.set(&[(key, choice.id().to_string())], cx);
    }

    /// For every app again: what differs here is forgotten.
    fn share(&mut self, cx: &mut Context<Self>) {
        self.only_here = false;
        if self.state.own {
            self.pending.push(Edit::Clear { section: self.app.slug });
            self.write(cx);
        }
        cx.notify();
    }

    fn reset(&mut self, cx: &mut Context<Self>) {
        if self.only_here {
            self.pending.push(Edit::Clear { section: self.app.slug });
            self.write(cx);
        } else {
            self.set(&Theme::default().entries(), cx);
        }
    }

    /// Writes what is pending, then reads the file back: it may hold changes
    /// made by hand or in another app.
    fn write(&mut self, cx: &mut Context<Self>) {
        if self.writing {
            return;
        }
        self.writing = true;
        let slug = self.app.slug;
        cx.spawn(async move |this, cx| {
            loop {
                let Ok(edits) = this.update(cx, |s, _| std::mem::take(&mut s.pending)) else {
                    return;
                };
                let (written, state) = cx
                    .background_executor()
                    .spawn(async move { (file::edit(&edits), State::load(slug)) })
                    .await;
                let more = this.update(cx, |s, cx| {
                    if !s.pending.is_empty() {
                        return true;
                    }
                    s.writing = false;
                    match written {
                        Ok(()) => {
                            s.error = None;
                            s.adopt(state, cx);
                        }
                        Err(err) => s.error = Some(format!("Couldn't save theme.toml: {err}").into()),
                    }
                    cx.notify();
                    false
                });
                if !more.unwrap_or(false) {
                    return;
                }
            }
        })
        .detach();
    }

    fn show_file(&mut self, cx: &mut Context<Self>) {
        match file::ensure() {
            Ok(path) => cx.reveal_path(&path),
            Err(err) => self.error = Some(format!("Couldn't make theme.toml: {err}").into()),
        }
        cx.notify();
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
                    let bg = cx.background_executor().clone();
                    let set = |state: UpdateState, cx: &mut AsyncApp| {
                        this.update(cx, |s, cx| {
                            s.update = state;
                            cx.notify();
                        })
                        .ok();
                    };
                    let ready = prepared.clone();
                    let staged = match bg.spawn(async move { update::stage(app, &ready) }).await {
                        Ok(staged) => staged,
                        Err(err) => return set(UpdateState::Failed(format!("{err:#}").into()), cx),
                    };
                    // Unsaved work first: nothing is replaced until every window agrees.
                    let agreed = cx.update(quit::may_leave);
                    if !agreed.await {
                        bg.spawn(async move { drop(staged) }).detach();
                        return set(UpdateState::Ready(prepared), cx);
                    }
                    match bg.spawn(async move { staged.finish() }).await {
                        Ok(()) => {
                            cx.update(|cx| cx.quit());
                        }
                        Err(err) => set(UpdateState::Failed(format!("{err:#}").into()), cx),
                    }
                }));
            }
            UpdateState::Available(version) => cx.open_url(&update::release_page(self.app, *version)),
            _ => {}
        }
    }
}

/// The title bar's update button: "Update to 0.3.1" once a download is
/// ready, "0.3.1 is out" when this copy can't install it. `None` otherwise.
pub fn update_button(settings: &Entity<Settings>, cx: &App) -> Option<AnyElement> {
    let s = settings.read(cx);
    let (text, kind) = match &s.update {
        UpdateState::Ready(p) => (format!("Update to {}", p.version), Kind::Primary),
        UpdateState::Available(v) => (format!("{v} is out"), Kind::Plain),
        UpdateState::Installing => ("Updating…".to_string(), Kind::Primary),
        _ => return None,
    };
    let about = if kind == Kind::Primary {
        format!("Restart {} with the new version", s.app.name)
    } else {
        "Open the release page".to_string()
    };
    let settings = settings.clone();
    Some(
        button("tb-update", text, kind, true)
            .occlude()
            .tooltip(tip(about, None))
            .on_click(move |_, _, cx| settings.update(cx, |s, cx| s.install(cx)))
            .into_any_element(),
    )
}

// Drawing

/// One setting: its name (and a few words about it), and its control. Rows
/// that belong together lie on one [`kit::card`].
pub fn row(name: &'static str, about: Option<SharedString>, control: impl IntoElement) -> Div {
    div()
        .flex_none()
        .min_h(px(44.))
        .py(px(7.))
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_x(px(16.))
        .gap_y(px(6.))
        .child(
            div()
                .flex()
                .flex_col()
                .child(div().font_weight(FontWeight::MEDIUM).child(name))
                .when_some(about, |d, about| {
                    d.child(div().text_size(fs(12.)).text_color(theme::text_faint()).child(about))
                }),
        )
        .child(control)
}

impl Settings {
    /// How the controls sit. Picked for every app in one that offers more, it
    /// is islands here.
    fn render_bars(&self, cx: &mut Context<Self>) -> Div {
        let now = self.state.theme.bars;
        let now = if now == Bars::Cinema && !self.cinema { Bars::Islands } else { now };
        let offered = Bars::ALL.iter().filter(|c| c.0 != Bars::Cinema || self.cinema);
        segments().children(offered.enumerate().map(|(i, &(value, _, label))| {
            segment(("bars", i), label, value == now).on_click(cx.listener(move |s, _, _, cx| s.pick("bars", value, cx)))
        }))
    }

    /// A [`Choice`] as a segmented control.
    fn choice<C: Choice>(&self, key: &'static str, now: C, cx: &mut Context<Self>) -> Div {
        segments().children(C::ALL.iter().enumerate().map(|(i, &(value, _, label))| {
            segment((key, i), label, value == now).on_click(cx.listener(move |s, _, _, cx| s.pick(key, value, cx)))
        }))
    }

    fn render_look(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let t = &self.state.theme;
        let backdrop = (t.background, t.foreground);
        let backdrops = segments().children([("Dark", DARK), ("Light", LIGHT)].into_iter().enumerate().map(
            |(i, (label, colors))| {
                segment(("backdrop", i), label, backdrop == colors).on_click(cx.listener(move |s, _, _, cx| {
                    s.set(&[("background", file::hex(colors.0)), ("foreground", file::hex(colors.1))], cx)
                }))
            },
        ));

        let swatch = |i: usize, name: String, color: Option<u32>, cx: &mut Context<Self>| {
            let on = t.accent == color;
            control(div().id(("accent", i)), |s| s.border_color(theme::accent()))
                .size(px(26.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(theme::pill())
                .border_2()
                .border_color(if on { theme::text() } else { gpui::transparent_black() })
                .cursor_pointer()
                .when(!on, |d| d.hover(|s| s.border_color(theme::border_strong())))
                .tooltip(tip(name, None))
                .on_click(cx.listener(move |s, _, _, cx| {
                    s.set(&[("accent", color.map(file::hex).unwrap_or_default())], cx)
                }))
                .child(div().size(px(16.)).rounded(theme::pill()).bg(theme::accent_shown(color)))
        };
        // The app's own first, then the others that aren't it.
        let mut accents = vec![swatch(0, format!("{}'s own", self.app.name), None, cx)];
        for (i, (name, color)) in ACCENTS.iter().enumerate().filter(|(_, a)| a.1 != self.app.accent) {
            accents.push(swatch(i + 1, name.to_string(), Some(*color), cx));
        }

        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                kit::card()
                    .child(row("Background", None, backdrops))
                    .child(row("Accent", None, div().flex().gap(px(2.)).children(accents)))
                    .child(row("Corners", None, self.choice::<Corners>("corners", t.corners, cx)))
                    .child(row("Controls", None, self.render_bars(cx))),
            )
            .child(
                kit::card()
                    .child(self.font_row("font", "Font", &t.font, theme::ui_font(), window, cx))
                    .child(self.font_row(
                        "mono_font",
                        "Font for numbers and keys",
                        &t.mono_font,
                        theme::mono_font(),
                        window,
                        cx,
                    ))
                    .child(row("Text size", None, self.text_size(cx))),
            )
            .child(kit::card().child(row(
                "Theme file",
                Some("For any other color".into()),
                button("theme-file", "Show file", Kind::Plain, true).on_click(cx.listener(|s, _, _, cx| s.show_file(cx))),
            )))
            .when_some(self.error.clone(), |d, error| {
                d.child(div().px(px(14.)).text_size(fs(12.)).text_color(theme::danger()).child(error))
            })
    }

    /// Smaller, the size now, larger.
    fn text_size(&self, cx: &mut Context<Self>) -> Div {
        let now = self.state.theme.text_size;
        let step = |id: &'static str, glyph: &'static str, about: &'static str, by: i32, cx: &mut Context<Self>| {
            let to = now.saturating_add_signed(by).clamp(*file::TEXT_SIZES.start(), *file::TEXT_SIZES.end());
            icon_button(id, glyph, false, to != now)
                .tooltip(tip(about, None))
                .when(to != now, |d| d.on_click(cx.listener(move |s, _, _, cx| s.set(&[("text_size", to.to_string())], cx))))
        };
        div()
            .flex()
            .items_center()
            .gap(px(4.))
            .child(step("text-smaller", "minus", "Smaller", -5, cx))
            .child(div().w(px(52.)).text_center().font_family(theme::mono_font()).child(format!("{now}%")))
            .child(step("text-larger", "plus", "Larger", 5, cx))
    }

    /// A font: a button with its name in its own letters, which opens the list.
    /// `chosen` is what the theme file has, `used` what is drawn with.
    fn font_row(
        &self,
        key: &'static str,
        name: &'static str,
        chosen: &str,
        used: SharedString,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let missing = !chosen.is_empty() && !used.eq_ignore_ascii_case(chosen);
        let about = missing.then(|| format!("{chosen} isn't installed").into());
        let list = self.fonts_in(window, cx).filter(|f| f.0 == key).map(|f| f.1.clone());
        let open = list.is_some();
        let button = control(div().id(key), |s| s.border_2().border_color(theme::accent()).pl(px(10.)).pr(px(7.)))
            .w(px(230.))
            .h(px(30.))
            .pl(px(12.))
            .pr(px(9.))
            .flex()
            .items_center()
            .gap(px(8.))
            .rounded(r(round::ROW))
            .bg(if open { theme::active() } else { theme::fill() })
            .cursor_pointer()
            .when(!open, |d| d.hover(|s| s.bg(theme::hover())))
            .child(kit::one_line(used.clone()).flex_1().font_family(used))
            .child(icon("down", 12., theme::text_faint()))
            .on_click(cx.listener(move |s, _, window, cx| s.open_fonts(key, window, cx)));
        let button = div()
            .relative()
            .child(button)
            // Upward: the fonts are near the bottom, where there is no room for it.
            .children(list.map(|list| kit::popover(Anchor::TopRight, Anchor::BottomRight, list)));
        row(name, about, button)
    }

    /// The list of fonts, in the window it was opened in: Leaf shows the same
    /// Settings in all of its windows.
    fn fonts_in(&self, window: &Window, cx: &App) -> Option<&(&'static str, Entity<FontList>, Subscription)> {
        self.fonts.as_ref().filter(|f| f.1.read(cx).is_in(window))
    }

    fn open_fonts(&mut self, key: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let mono = key == "mono_font";
        let t = &self.state.theme;
        let chosen = if mono { t.mono_font.clone() } else { t.font.clone() };
        let list = cx.new(|cx| FontList::new(&chosen, mono, window, cx));
        let events = cx.subscribe(&list, move |s, _, event, cx| match event {
            FontEvent::Picked(font) => s.set(&[(key, font.clone())], cx),
            FontEvent::Closed => {
                s.fonts = None;
                cx.notify();
            }
        });
        self.fonts = Some((key, list, events));
        cx.notify();
    }

    /// Who a change is for, at the top of the Look page.
    fn render_scope(&self, cx: &mut Context<Self>) -> Div {
        segments()
            .child(segment("scope-all", "All apps", !self.only_here).on_click(cx.listener(|s, _, _, cx| s.share(cx))))
            .child(segment("scope-app", format!("Only {}", self.app.name), self.only_here).on_click(cx.listener(
                |s, _, _, cx| {
                    s.only_here = true;
                    cx.notify();
                },
            )))
    }

    fn render_shortcuts(&self) -> Div {
        div().flex().flex_col().gap(px(16.)).children(self.shortcuts.iter().map(|(group, rows)| {
            let rows = kit::card().children(rows.iter().map(|(combo, what)| {
                div()
                    .min_h(px(34.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(16.))
                    .child(div().min_w_0().child(what.clone()))
                    .child(keys(combo))
            }));
            div().flex().flex_col().child(heading(group.clone()).px(px(14.)).pb(px(7.))).child(rows)
        }))
    }

    fn render_updates(&self, cx: &mut Context<Self>) -> Div {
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
        let (go, label, kind, enabled) = match &self.update {
            UpdateState::Ready(_) => (true, "Restart to update", Kind::Primary, true),
            UpdateState::Available(_) => (true, "Release page", Kind::Plain, true),
            UpdateState::Checking | UpdateState::Downloading(_) | UpdateState::Installing => {
                (false, "Check now", Kind::Plain, false)
            }
            _ => (false, "Check now", Kind::Plain, true),
        };
        let auto = self.auto_update;

        kit::card()
            .child(row(
                "Update automatically",
                Some("Looks for a new version every few hours".into()),
                toggle("update-auto", auto, self.flipped).on_click(cx.listener(move |s, _, _, cx| {
                    s.flipped = true;
                    s.set_auto_update(!auto, cx)
                })),
            ))
            .child(
                div()
                    .py(px(10.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .line_height(px(18.))
                            .text_color(if error { theme::danger() } else { theme::text_muted() })
                            .child(status),
                    )
                    .child(button("update-go", label, kind, enabled).when(enabled, |b| {
                        b.on_click(cx.listener(move |s, _, _, cx| if go { s.install(cx) } else { s.check_now(cx) }))
                    })),
            )
    }

    fn closed(&mut self, _: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        cx.emit(Closed { window: window.window_handle().window_id() });
    }

    fn changed(&self) -> bool {
        if self.only_here { self.state.own } else { self.state.theme != Theme::default() }
    }
}

impl Render for Settings {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let fonts = self.fonts_in(window, cx).map(|f| f.1.clone());
        let mut pages = vec![(Page::Look, "Look", "look")];
        if let Some((name, icon, _)) = &self.app_page {
            pages.push((Page::App, name, icon));
        }
        pages.extend([(Page::Shortcuts, "Shortcuts", "keyboard"), (Page::Updates, "Updates", "update")]);
        let page = self.page;
        let title = pages.iter().find(|p| p.0 == page).map_or("Settings", |p| p.1);

        let sidebar = div()
            .flex_none()
            .w(px(166.))
            .h_full()
            .p(px(12.))
            .flex()
            .flex_col()
            .gap(px(3.))
            // Its own corners: nothing is clipped to the window's.
            .rounded_l(r(round::PANEL))
            .bg(theme::stage().opacity(0.5))
            .children(pages.into_iter().enumerate().map(|(i, (to, name, glyph))| {
                let on = to == page;
                control(div().id(("page", i)), ring(0., 10.))
                    .h(px(34.))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .rounded(r(round::ROW))
                    .cursor_pointer()
                    .map(|d| {
                        if on {
                            d.bg(theme::active()).font_weight(FontWeight::SEMIBOLD)
                        } else {
                            d.text_color(theme::text_muted()).hover(|s| s.bg(theme::fill()).text_color(theme::text()))
                        }
                    })
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.page = to;
                        s.flipped = false;
                        cx.notify();
                    }))
                    .child(icon(glyph, 15., if on { theme::accent() } else { theme::text_muted() }))
                    .child(name)
            }))
            .child(div().flex_1())
            .child(
                div()
                    .px(px(10.))
                    .pb(px(4.))
                    .text_size(fs(11.5))
                    .text_color(theme::text_faint())
                    .child(format!("{} {}", self.app.name, Version::current())),
            );

        let head = div()
            .flex_none()
            .h(px(60.))
            .pl(px(34.))
            .pr(px(14.))
            .flex()
            .items_center()
            .gap(px(8.))
            .child(div().flex_1().text_size(fs(18.)).font_weight(FontWeight::SEMIBOLD).child(title))
            .when(page == Page::Look, |d| {
                d.when(self.changed(), |d| {
                    d.child(
                        button("look-reset", "Reset", Kind::Quiet, true)
                            .tooltip(tip(if self.only_here { "Look like the other apps" } else { "Back to how it came" }, None))
                            .on_click(cx.listener(|s, _, _, cx| s.reset(cx))),
                    )
                })
                .child(self.render_scope(cx))
            })
            .child(
                icon_button("settings-close", "close", false, true)
                    .tooltip(tip("Close", Some("Esc")))
                    .on_click(cx.listener(Self::closed)),
            );

        let scroll = window.use_keyed_state(("settings-scroll", page as usize), cx, |_, _| ScrollHandle::new());
        let scroll = scroll.read(cx).clone();
        let scrolled = scroll.clone();
        let content = match page {
            Page::Look => self.render_look(window, cx),
            Page::App => div().children(self.app_page.as_ref().map(|p| p.2.clone())),
            Page::Shortcuts => self.render_shortcuts(),
            Page::Updates => self.render_updates(cx),
        };

        kit::dialog_layer(
            "settings",
            kit::surface()
                .id("settings-window")
                .flex_row()
                .w(px(700.))
                .h(px(540.))
                .max_w_full()
                .max_h_full()
                .rounded(r(round::PANEL))
                .overflow_hidden()
                .on_click(|_, _, cx| cx.stop_propagation())
                .on_key_down(move |event, window, cx| {
                    if scroll_by_key(&scroll, &event.keystroke) {
                        cx.stop_propagation();
                        window.refresh();
                    }
                })
                .child(sidebar)
                .child(
                    div().flex_1().min_w_0().h_full().flex().flex_col().child(head).child(
                        div()
                            .id(("settings-page", page as usize))
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .track_scroll(&scrolled)
                            .px(px(20.))
                            .pb(px(20.))
                            .child(content),
                    ),
                ),
        )
        .on_click(cx.listener(Self::closed))
        .children(fonts.map(|list| {
            kit::dismiss_layer().on_any_mouse_down(move |_, window, cx| {
                cx.stop_propagation();
                list.update(cx, |list, cx| list.close(window, cx));
            })
        }))
    }
}

/// The arrows, Page Up and Down, Home and End on a page longer than the window.
fn scroll_by_key(scroll: &ScrollHandle, stroke: &Keystroke) -> bool {
    if stroke.modifiers.modified() {
        return false;
    }
    let (at, longest) = (scroll.offset().y, scroll.max_offset().y);
    let page = scroll.bounds().size.height - px(40.);
    let to = match stroke.key.as_str() {
        "up" => at + px(48.),
        "down" => at - px(48.),
        "pageup" => at + page,
        "pagedown" => at - page,
        "home" => px(0.),
        "end" => -longest,
        _ => return false,
    };
    scroll.set_offset(point(scroll.offset().x, to.max(-longest).min(px(0.))));
    true
}
