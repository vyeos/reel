//! Plays real little files (see `media::sample`) with this system's own engine, the
//! way the window does, and looks at the frames that come out.
//!
//! cargo test --test engine
//!
//! With REEL_CHECK set, only the checks with that in their name.
//!
//! Not an ordinary test: macOS only plays from the main thread, and ordinary tests
//! never run there. So the checks are called one after another from `main`, and the
//! first one that fails ends the run.

#[allow(dead_code, unused_imports)]
#[path = "../src/crop.rs"]
mod crop;
#[allow(dead_code, unused_imports)]
#[path = "../src/engine/mod.rs"]
mod engine;
#[allow(dead_code, unused_imports)]
#[path = "../src/media/mod.rs"]
mod media;

use std::path::Path;
#[cfg(windows)]
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crop::Region;
use engine::{Command, Engine, Frame, Peek, Snapshot, Status, View};
use media::sample::{self, AREAS, Dir, HEIGHT, Spec, WIDTH};

fn main() {
    let checks: &[(&str, fn())] = &[
        ("opens, seeks and steps to the frame", seeks_to_the_frame),
        ("starts where it is told to", starts_in_the_middle),
        ("crops and turns", crops_and_turns),
        ("turns sideways videos upright", turns_sideways_videos),
        ("saves frames at full size", captures_at_full_size),
        ("lists and switches tracks, shows subtitles", switches_tracks),
        ("goes where it is told while the sound changes", seeks_while_switching),
        ("steps right after the sound changed", steps_after_switching),
        #[cfg(windows)]
        ("goes on without the graphics card", survives_the_graphics_card),
        #[cfg(windows)]
        ("frames on the card: seeks and steps", || on_the_card(seeks_to_the_frame)),
        #[cfg(windows)]
        ("frames on the card: crops and turns", || on_the_card(crops_and_turns)),
        #[cfg(windows)]
        ("frames on the card: sideways videos", || on_the_card(turns_sideways_videos)),
        #[cfg(windows)]
        ("frames on the card: goes on without it", || on_the_card(survives_the_graphics_card)),
        #[cfg(windows)]
        ("gives memory back while nothing moves", gives_memory_back),
        #[cfg(windows)]
        ("frames on the card: gives memory back", || on_the_card(gives_memory_back)),
        ("small pictures of other moments", peeks),
        ("lets go of the file", releases_the_file),
        ("rests while paused", rests_while_paused),
        ("makes no frames for a hidden window", stops_for_a_hidden_window),
        ("plays sound alone, at the speed picked before", plays_sound_alone),
        ("says why a file can't be played", explains_failures),
    ];
    let mut failed = 0;
    let only = std::env::var("REEL_CHECK").unwrap_or_default();
    for (name, check) in checks.iter().filter(|(name, _)| name.contains(&only)) {
        let began = Instant::now();
        println!("     {name}");
        let fine = std::panic::catch_unwind(check).is_ok();
        failed += usize::from(!fine);
        println!("{} {name} ({:.1} s)", if fine { "ok  " } else { "FAIL" }, began.elapsed().as_secs_f64());
    }
    // The rest is still worth knowing when one fails.
    assert!(failed == 0, "{failed} of {} checks failed", checks.len());
}

/// Whether players leave their frames on the graphics card.
#[cfg(windows)]
static ON_THE_CARD: AtomicBool = AtomicBool::new(false);

/// Does a check once more with frames that stay on the graphics card, where there is one.
#[cfg(windows)]
fn on_the_card(check: fn()) {
    ON_THE_CARD.store(true, Ordering::Relaxed);
    let result = std::panic::catch_unwind(|| {
        let dir = Dir::new("engine-card");
        let player = Player::new();
        player.engine.send(Command::Open(dir.mp4("film.mp4", &sample::full())));
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            player.turn();
            if player.engine.take_card_frame().is_some() {
                break;
            }
            // Windows' own software card reads its frames back, and that is fine.
            if player.engine.take_frame().is_some() {
                println!("     no graphics card here: frames in memory");
                break;
            }
            assert!(Instant::now() < deadline, "no frame at all");
        }
        drop(player);
        check();
    });
    ON_THE_CARD.store(false, Ordering::Relaxed);
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

struct Player {
    engine: Engine,
    wake: flume::Receiver<()>,
}

impl Player {
    fn new() -> Self {
        let (tx, wake) = flume::bounded(1);
        let engine = Engine::spawn(tx);
        engine.send(Command::SetMuted(true));
        engine.send(Command::SetViewport(WIDTH as u32, HEIGHT as u32));
        #[cfg(windows)]
        engine.send(Command::LeaveOnCard(ON_THE_CARD.load(Ordering::Relaxed)));
        Self { engine, wake }
    }

    fn take_frame(&self) -> Option<Frame> {
        #[cfg(windows)]
        if let Some(frame) = self.engine.take_card_frame() {
            return Some(frame.read().expect("the frame can be read"));
        }
        self.engine.take_frame()
    }

    /// Waits until the engine has something new, or a moment.
    fn turn(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            // AVFoundation reports through the main thread's run loop.
            use objc2_core_foundation::{CFRunLoop, kCFRunLoopDefaultMode};
            CFRunLoop::run_in_mode(unsafe { kCFRunLoopDefaultMode }, 0.004, true);
        }
        let _ = self.engine.pump();
        let wait = if cfg!(target_os = "macos") { Duration::ZERO } else { Duration::from_millis(10) };
        self.wake.recv_timeout(wait).is_ok()
    }

    fn state(&self) -> Snapshot {
        self.engine.shared.state.lock().unwrap().clone()
    }

    fn until(&self, what: &str, ready: impl Fn(&Snapshot) -> bool) -> Snapshot {
        let deadline = Instant::now() + Duration::from_secs(20);
        // An error that is there already is the last file's.
        let before = if matches!(self.state().status, Status::Error(_)) { self.state().opened } else { u32::MAX };
        loop {
            self.turn();
            let state = self.state();
            if ready(&state) {
                return state;
            }
            if let Status::Error(message) = &state.status
                && state.opened != before
            {
                panic!("{what}: {message}");
            }
            assert!(Instant::now() < deadline, "never got to: {what}. {state:?}");
        }
    }

    fn frame(&self, what: &str, wanted: impl Fn(&Frame) -> bool) -> Frame {
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut last = String::from("no frame at all");
        loop {
            self.turn();
            if let Some(frame) = self.take_frame() {
                if wanted(&frame) {
                    return frame;
                }
                last = format!("a frame of {}×{}", frame.width, frame.height);
                if (frame.width as usize, frame.height as usize) == (WIDTH, HEIGHT) {
                    last += &format!(" with number {}", number(&frame));
                }
            }
            assert!(Instant::now() < deadline, "never saw: {what}. The last was {last}. {:?}", self.state());
        }
    }

    /// Waits for the whole test picture with a number.
    fn shows(&self, wanted: usize) -> Frame {
        self.frame(&format!("frame {wanted}"), |f| f.width as usize == WIDTH && number(f) == wanted)
    }

    /// Opens a file and waits until it really plays. On a machine without sound output
    /// Windows takes two seconds to find that out, for each file with sound.
    fn play(&self, path: &Path) {
        self.open(path);
        self.until("under way", |s| s.position > 0.1);
    }

    fn open(&self, path: &Path) -> Snapshot {
        // What is still told about the last file doesn't count.
        let opened = self.state().opened + 1;
        self.engine.send(Command::Open(path.into()));
        self.until("ready", |s| s.opened == opened && s.status == Status::Ready)
    }

    /// Waits for the file that was opened last to be ready, or not to be.
    fn settled(&self) -> Snapshot {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            self.turn();
            let state = self.state();
            if state.opened > 0 && matches!(state.status, Status::Ready | Status::Error(_)) {
                return state;
            }
            assert!(Instant::now() < deadline, "neither opened nor refused. {state:?}");
        }
    }

    fn open_paused(&self, path: &Path) -> Snapshot {
        let state = self.open(path);
        self.engine.send(Command::Pause);
        self.until("paused", |s| s.paused);
        state
    }

    /// Lets time pass, leaving the frame that comes for whoever looks next.
    fn wait(&self, seconds: f64) {
        let end = Instant::now() + Duration::from_secs_f64(seconds);
        while Instant::now() < end {
            self.turn();
        }
    }

    /// Frames and wake-ups over a while.
    fn watch(&self, seconds: f64) -> (usize, usize) {
        let (mut frames, mut wakes) = (0, 0);
        let end = Instant::now() + Duration::from_secs_f64(seconds);
        while Instant::now() < end {
            wakes += usize::from(self.turn());
            frames += usize::from(self.take_frame().is_some());
        }
        (frames, wakes)
    }
}

fn rgb(frame: &Frame, x: f32, y: f32) -> [u8; 3] {
    let at = |v: f32, size: u32| ((v * size as f32) as u32).min(size - 1);
    let i = ((at(y, frame.height) * frame.width + at(x, frame.width)) * 4) as usize;
    [frame.data[i + 2], frame.data[i + 1], frame.data[i]]
}

fn number(frame: &Frame) -> usize {
    sample::number(|x, y| rgb(frame, x as f32 / WIDTH as f32, y as f32 / HEIGHT as f32)[1])
}

/// Which of the test picture's areas is at a place: red, green, blue or grey.
fn area(frame: &Frame, x: f32, y: f32) -> usize {
    let [r, g, b] = rgb(frame, x, y).map(i32::from);
    let colour = (0..AREAS.len()).min_by_key(|&n| {
        let target = [[255, 0, 0], [0, 255, 0], [0, 0, 255], [128, 128, 128]][n];
        (r - target[0]).pow(2) + (g - target[1]).pow(2) + (b - target[2]).pow(2)
    });
    colour.unwrap()
}

fn seeks_to_the_frame() {
    let dir = Dir::new("engine-seek");
    let player = Player::new();
    let state = player.open_paused(&dir.mp4("film.mp4", &sample::full()));
    assert!((state.duration - 5.0).abs() < 0.1, "{} s long", state.duration);
    assert!((state.frame_rate - 30.0).abs() < 0.05, "{} frames a second", state.frame_rate);
    assert_eq!(state.video_size, (WIDTH as u32, HEIGHT as u32));
    assert!(state.has_video && state.has_audio);

    let send = |command| player.engine.send(command);
    // Aim at the middle of a frame: its edges are a matter of rounding.
    let middle = |n: usize| (n as f64 + 0.5) / 30.0;
    send(Command::Seek { to: middle(75), fast: false });
    let frame = player.shows(75);
    assert!(frame.data.chunks_exact(4).all(|p| p[3] == 255), "frames are opaque");
    let colours = [(0.25, 0.4), (0.75, 0.4), (0.25, 0.8), (0.75, 0.8)].map(|(x, y)| area(&frame, x, y));
    assert_eq!(colours, [0, 1, 2, 3], "red, green, blue and grey");
    let state = player.until("the position", |s| (s.position - middle(75)).abs() < 0.04);
    assert!(state.paused);

    send(Command::FrameStep);
    player.shows(76);
    for before in (70..76).rev() {
        send(Command::FrameBack);
        player.shows(before);
    }
    // Several steps, the last ones past the end.
    send(Command::Seek { to: middle(147), fast: false });
    (0..5).for_each(|_| send(Command::FrameStep));
    player.shows(149);
    send(Command::Seek { to: middle(10), fast: false });
    player.shows(10);
    // A fast seek may land on any keyframe near.
    send(Command::Seek { to: middle(100), fast: true });
    player.frame("a keyframe", |f| f.width as usize == WIDTH && [90, 120].contains(&number(f)));
    // Several presses in a row add up.
    send(Command::Seek { to: middle(30), fast: false });
    player.shows(30);
    (0..3).for_each(|_| send(Command::SeekBy(1.0)));
    player.shows(120);

    send(Command::Play);
    player.until("the end", |s| s.ended);
    // The last frame stays when the window changes, and it is still the end.
    player.wait(1.0);
    send(Command::SetViewport(WIDTH as u32 / 2, HEIGHT as u32 / 2));
    let last = player.frame("the end, smaller", |f| f.width as usize == WIDTH / 2);
    assert_eq!(area(&last, 0.75, 0.4), 1, "green is where it was");
    player.wait(0.3);
    assert!(player.state().ended, "{:?}", player.state());
    send(Command::Play);
    player.until("playing again", |s| !s.ended && !s.paused && s.position < 3.0);
}

/// Pictures for the seek bar, which come without the engine that plays.
fn peeks() {
    let dir = Dir::new("engine-peek");
    let (film, sideways) = (dir.mp4("film.mp4", &sample::full()), dir.mp4("sideways.mp4", &Spec { rotation: 90, ..sample::full() }));
    let peek = Peek::new();
    let whole = View { room: (WIDTH as u32, HEIGHT as u32), ..View::default() };
    let see = |path: &Path, seconds: f64, view: View| peek.ask(path, seconds, view).recv_timeout(Duration::from_secs(20));
    let middle = |n: usize| (n as f64 + 0.5) / 30.0;
    for wanted in [75, 10, 149, 0] {
        let frame = see(&film, middle(wanted), whole).expect("a picture");
        assert_eq!((frame.width as usize, frame.height as usize), (WIDTH, HEIGHT));
        assert!(frame.data.chunks_exact(4).all(|p| p[3] == 255), "pictures are opaque");
        let shown = number(&frame);
        // A machine that is busy may stop at a frame before it, but not before the keyframe.
        assert!((wanted / 30 * 30..=wanted).contains(&shown), "asked for frame {wanted}, got {shown}");
    }
    let colours = |f: &Frame| [(0.25, 0.4), (0.75, 0.4), (0.25, 0.8), (0.75, 0.8)].map(|(x, y)| area(f, x, y));
    let small = see(&film, 2.0, View { room: (80, 80), ..View::default() }).expect("a small picture");
    assert_eq!((small.width, small.height), (80, 48));
    assert_eq!(colours(&small), [0, 1, 2, 3]);

    // The right half, without the numbers: green above grey. Then turned.
    let crop = Some(Region { left: 0.5, top: 0.25, right: 1.0, bottom: 1.0 });
    let frame = see(&film, 2.0, View { crop, ..whole }).expect("a cropped picture");
    assert_eq!((frame.width, frame.height), (160, 144));
    assert_eq!([area(&frame, 0.1, 0.1), area(&frame, 0.9, 0.9)], [1, 3]);
    let frame = see(&film, 2.0, View { crop, rotation: 90, ..whole }).expect("a turned picture");
    assert_eq!((frame.width, frame.height), (144, 160));
    assert_eq!([area(&frame, 0.9, 0.5), area(&frame, 0.1, 0.5)], [1, 3]);

    let frame = see(&sideways, 2.0, View { room: (HEIGHT as u32, WIDTH as u32), ..View::default() }).expect("a sideways picture");
    assert_eq!((frame.width as usize, frame.height as usize), (HEIGHT, WIDTH), "upright, as it plays");
    // Turned clockwise, the picture's lower left corner (blue) is at the upper left.
    assert_eq!([area(&frame, 0.2, 0.25), area(&frame, 0.6, 0.25)], [2, 0]);

    assert!(see(&dir.0.join("missing.mp4"), 1.0, whole).is_err(), "no file, no picture");
    // Of many questions, the last is answered.
    let answers: Vec<_> = (0..40).map(|n| peek.ask(&film, f64::from(n) * 0.1, whole)).collect();
    let last = answers.last().unwrap().recv_timeout(Duration::from_secs(20)).expect("the last answer");
    assert!((90..=117).contains(&number(&last)), "got {}", number(&last));
    assert!(answers.iter().filter(|answer| answer.try_recv().is_ok()).count() < 20, "most are skipped");
    // Let go of, the file can be replaced.
    peek.close();
    let gone = Instant::now() + Duration::from_secs(5);
    while std::fs::remove_file(&film).is_err() {
        assert!(Instant::now() < gone, "the file is still held");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn starts_in_the_middle() {
    let dir = Dir::new("engine-start");
    let player = Player::new();
    let film = dir.mp4("film.mp4", &sample::full());
    player.engine.send(Command::OpenAt(film, 3.0));
    let first = player.frame("the first frame", |_| true);
    assert!((89..100).contains(&number(&first)), "started with frame {}", number(&first));
}

fn crops_and_turns() {
    let dir = Dir::new("engine-crop");
    let player = Player::new();
    player.open_paused(&dir.mp4("film.mp4", &sample::full()));
    let send = |command| player.engine.send(command);
    // The right half, without the numbers: green above grey.
    send(Command::SetCrop(Some(Region { left: 0.5, top: 0.25, right: 1.0, bottom: 1.0 })));
    let frame = player.frame("the cropped picture", |f| (f.width, f.height) == (160, 144));
    assert_eq!([area(&frame, 0.1, 0.1), area(&frame, 0.9, 0.9)], [1, 3]);
    send(Command::SetRotation(90));
    let frame = player.frame("the cropped picture, turned", |f| (f.width, f.height) == (144, 160));
    assert_eq!([area(&frame, 0.9, 0.5), area(&frame, 0.1, 0.5)], [1, 3]);
    send(Command::SetCrop(None));
    // Turned, the whole picture is made smaller to fit.
    let frame = player.frame("all of it, turned", |f| f.height == HEIGHT as u32 && f.width < f.height);
    assert_eq!([area(&frame, 0.6, 0.25), area(&frame, 0.2, 0.75)], [0, 3]);
    send(Command::SetRotation(0));
    player.frame("all of it again", |f| f.width as usize == WIDTH);
}

/// Phones store video sideways and say so in the file.
fn turns_sideways_videos() {
    let dir = Dir::new("engine-sideways");
    let player = Player::new();
    player.engine.send(Command::SetViewport(400, 400));
    let film = dir.mp4("film.mp4", &Spec { rotation: 90, ..sample::full() });
    let state = player.open_paused(&film);
    assert_eq!(state.video_size, (HEIGHT as u32, WIDTH as u32));
    let upright = |f: &Frame| (f.width as usize, f.height as usize) == (HEIGHT, WIDTH);
    // A new view, since the frames so far may have been left behind.
    player.engine.send(Command::Seek { to: 2.0, fast: false });
    let frame = player.frame("the upright picture", upright);
    // Blue and red on top, grey and green below; the numbers run down the right side.
    let colours = [(0.2, 0.25), (0.6, 0.25), (0.2, 0.75), (0.6, 0.75)].map(|(x, y)| area(&frame, x, y));
    assert_eq!(colours, [2, 0, 3, 1]);
    player.engine.send(Command::SetCrop(Some(Region { left: 0.0, top: 0.0, right: 0.75, bottom: 0.5 })));
    let frame = player.frame("its top", |f| (f.width, f.height) == (144, 160));
    assert_eq!([area(&frame, 0.2, 0.5), area(&frame, 0.8, 0.5)], [2, 0]);
}

fn captures_at_full_size() {
    let dir = Dir::new("engine-capture");
    let player = Player::new();
    player.engine.send(Command::SetViewport(WIDTH as u32 / 2, HEIGHT as u32 / 2));
    player.open_paused(&dir.mp4("film.mp4", &sample::full()));
    player.engine.send(Command::Seek { to: 75.5 / 30.0, fast: false });
    player.until("the position", |s| (s.position - 75.5 / 30.0).abs() < 0.04);
    player.watch(0.7);
    let capture = || {
        let (tx, rx) = flume::bounded(1);
        player.engine.send(Command::Capture(tx));
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            player.turn();
            match rx.try_recv() {
                Ok(frame) => return frame,
                Err(flume::TryRecvError::Disconnected) => panic!("the engine has no frame to save"),
                Err(flume::TryRecvError::Empty) => assert!(Instant::now() < deadline, "no answer"),
            }
        }
    };
    let frame = capture();
    assert_eq!((frame.width as usize, frame.height as usize), (WIDTH, HEIGHT));
    assert_eq!(number(&frame), 75);
    player.engine.send(Command::SetCrop(Some(Region { left: 0.5, top: 0.25, right: 1.0, bottom: 1.0 })));
    player.engine.send(Command::SetRotation(90));
    player.watch(0.7);
    let frame = capture();
    assert_eq!((frame.width, frame.height), (144, 160));
    assert_eq!([area(&frame, 0.9, 0.5), area(&frame, 0.1, 0.5)], [1, 3]);
}

fn switches_tracks() {
    let dir = Dir::new("engine-tracks");
    dir.write("film.en.srt", "1\n00:00:02,000 --> 00:00:03,000\nfrom a file\n");
    let player = Player::new();
    player.open_paused(&dir.mp4("film.mp4", &sample::full()));
    let state = player.until("the tracks", |s| s.audio_tracks.len() == 2 && s.subtitle_tracks.len() == 2);
    assert_eq!(state.audio_tracks[1].name, "Kommentar (German)");
    assert_eq!((state.audio_track, state.subtitle_track), (0, None));
    let send = |command| player.engine.send(command);

    send(Command::SetAudioTrack(1));
    player.until("the other sound", |s| s.audio_track == 1);
    send(Command::Seek { to: 2.5, fast: false });
    send(Command::SetSubtitleTrack(Some(0)));
    let state = player.until("a subtitle", |s| s.subtitle.is_some());
    assert_eq!(state.subtitle.as_deref(), Some("deux\ntrois"));
    send(Command::SetSubtitleTrack(Some(1)));
    player.until("the other subtitle", |s| s.subtitle.as_deref() == Some("from a file"));
    send(Command::SetSubtitleTrack(None));
    player.until("no subtitle", |s| s.subtitle.is_none() && s.subtitle_track.is_none());
    send(Command::AddSubtitles(dir.write("other.srt", "1\n00:00:00,000 --> 00:00:09,000\nadded\n")));
    let state = player.until("the added subtitle", |s| s.subtitle.as_deref() == Some("added"));
    assert_eq!((state.subtitle_tracks.len(), state.subtitle_track), (3, Some(2)));
    // The picture is still there, without words drawn into it.
    send(Command::Seek { to: 75.5 / 30.0, fast: false });
    player.shows(75);
    // And goes on from there with another sound.
    send(Command::SetAudioTrack(0));
    send(Command::FrameStep);
    player.shows(76);
    send(Command::SetAudioTrack(1));
    send(Command::Seek { to: 40.5 / 30.0, fast: false });
    player.shows(40);
}

/// Windows sets everything up anew for each change, and forgets seeks made meanwhile.
/// So changes come at different moments of that here, before and after the seek.
/// Media Foundation used to stop showing pictures about once in ten times here.
fn steps_after_switching() {
    let dir = Dir::new("engine-step-switching");
    let film = dir.mp4("film.mp4", &sample::full());
    for round in 0..12 {
        let player = Player::new();
        player.open_paused(&film);
        let send = |command| player.engine.send(command);
        let frame = 10 + round * 9;
        send(Command::SetAudioTrack(1));
        send(Command::Seek { to: (frame as f64 + 0.5) / 30.0, fast: false });
        player.shows(frame);
        send(Command::SetAudioTrack(0));
        if round % 3 == 0 {
            player.wait(0.12);
        }
        send(Command::FrameStep);
        player.shows(frame + 1);
    }
}

fn seeks_while_switching() {
    let dir = Dir::new("engine-switching");
    let film = dir.mp4("film.mp4", &sample::full());
    for (round, wait) in [0.0, 0.1, 0.7, 1.5, 2.2].into_iter().enumerate() {
        let player = Player::new();
        player.open_paused(&film);
        let send = |command| player.engine.send(command);
        let (first, second) = (20 + round, 110 - round);
        send(Command::SetAudioTrack(1));
        player.wait(wait);
        send(Command::Seek { to: (first as f64 + 0.5) / 30.0, fast: false });
        player.wait(wait);
        send(Command::SetAudioTrack(0));
        player.shows(first);
        // Together: the step must not take the frame from before for its own.
        send(Command::SetAudioTrack(1));
        send(Command::SetAudioTrack(0));
        send(Command::FrameStep);
        player.shows(first + 1);
        send(Command::SetAudioTrack(1));
        player.wait(wait);
        send(Command::Seek { to: (second as f64 + 0.5) / 30.0, fast: false });
        player.shows(second);
        player.watch(0.3);
        let position = player.state().position;
        assert!((position - (second as f64 + 0.5) / 30.0).abs() < 0.04, "ended up at {position}");
    }
}

/// Some graphics cards' decoders give up on a good file. It then goes on with Windows'
/// own, from the same place, and what is asked for meanwhile is done too.
#[cfg(windows)]
fn survives_the_graphics_card() {
    let dir = Dir::new("engine-graphics");
    let film = dir.mp4("film.mp4", &sample::full());
    let player = Player::new();
    let send = |command| player.engine.send(command);
    let middle = |n: usize| (n as f64 + 0.5) / 30.0;
    let opened = player.open_paused(&film).opened;
    send(Command::SetAudioTrack(1));
    send(Command::Seek { to: middle(75), fast: false });
    player.shows(75);
    send(Command::LoseGraphics);
    let first = player.frame("the picture again", |_| true);
    assert_eq!(number(&first), 75, "nothing else is shown on the way");
    let state = player.until("the position", |s| (s.position - middle(75)).abs() < 0.04);
    assert!(state.paused && state.status == Status::Ready, "{state:?}");
    assert_eq!((state.audio_track, state.opened), (1, opened));

    send(Command::LoseGraphics);
    send(Command::Seek { to: middle(30), fast: false });
    player.shows(30);
    send(Command::Play);
    player.until("under way", |s| s.position > 1.5);
    send(Command::LoseGraphics);
    let state = player.until("under way again", |s| s.position > 2.5);
    assert!(!state.paused);
    // And the next file opens as ever.
    player.open_paused(&film);
    send(Command::Seek { to: middle(10), fast: false });
    player.shows(10);
}

/// What trimming needs: once the file is let go of it can be replaced, on Windows too.
fn releases_the_file() {
    let dir = Dir::new("engine-release");
    let player = Player::new();
    let film = dir.mp4("film.mp4", &sample::full());
    player.open(&film);
    player.until("the tracks", |s| s.subtitle_tracks.len() == 1);
    player.engine.send(Command::SetSubtitleTrack(Some(0)));
    player.watch(0.3);
    player.engine.send(Command::Release);
    player.until("released", |s| s.status == Status::Loading);
    let moved = dir.0.join("moved.mp4");
    let deadline = Instant::now() + Duration::from_secs(5);
    while let Err(err) = std::fs::rename(&film, &moved) {
        assert!(Instant::now() < deadline, "the file is still in use: {err}");
        player.watch(0.1);
    }
    std::fs::write(&film, b"something else").unwrap();
    // On Unix a file in use can be renamed too, so look for it among the open ones.
    #[cfg(target_os = "linux")]
    {
        let open: Vec<_> = std::fs::read_dir("/proc/self/fd").unwrap().flatten().filter_map(|f| f.path().read_link().ok()).collect();
        assert!(!open.contains(&moved), "the file is still open");
    }
    assert_eq!(player.open(&moved).status, Status::Ready);
}

fn rests_while_paused() {
    let dir = Dir::new("engine-rest");
    let player = Player::new();
    player.play(&dir.mp4("film.mp4", &sample::full()));
    player.engine.send(Command::Pause);
    player.until("paused", |s| s.paused);
    player.watch(1.5);
    let (frames, wakes) = player.watch(2.0);
    assert!(frames == 0 && wakes <= 1, "{frames} frames and {wakes} wake-ups in 2 s of nothing");
}

/// After ten seconds of nothing the engine lets go of what it draws with. The frame on
/// screen stays, and everything works at once afterwards.
#[cfg(windows)]
fn gives_memory_back() {
    let dir = Dir::new("engine-memory");
    let player = Player::new();
    let send = |command| player.engine.send(command);
    let middle = |n: usize| (n as f64 + 0.5) / 30.0;
    player.open_paused(&dir.mp4("film.mp4", &sample::full()));
    // What the window has of a frame on the card: the texture, which isn't used again
    // until that is dropped. `None` for one in memory.
    let hold = |wanted: usize| {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            player.turn();
            if let Some(frame) = player.engine.take_card_frame()
                && number(&frame.read().expect("the frame can be read")) == wanted
            {
                return Some(frame);
            }
            if player.engine.take_frame().is_some_and(|frame| number(&frame) == wanted) {
                return None;
            }
            assert!(Instant::now() < deadline, "never saw frame {wanted}");
        }
    };
    send(Command::Seek { to: middle(40), fast: false });
    let before = hold(40);
    send(Command::FrameStep);
    let mut shown = hold(41);
    drop(before);
    player.engine.shared.take_freed();
    // The same frame can come once more, and takes the place of the one before, as in
    // the window: one that nobody picks up has a texture too.
    let end = Instant::now() + Duration::from_secs_f64(11.5);
    while Instant::now() < end {
        player.turn();
        shown = player.engine.take_card_frame().or(shown);
    }
    if let Some(shown) = &shown {
        assert!(player.engine.shared.take_freed(), "the texture of the frame before was let go of");
        assert_eq!(number(&shown.read().expect("it is still there")), 41);
    }
    let quick = |what: &str, act: &dyn Fn()| {
        let began = Instant::now();
        act();
        println!("     {what} after a rest: {:.0} ms", began.elapsed().as_secs_f64() * 1000.0);
        assert!(began.elapsed() < Duration::from_secs(3), "{what} took too long");
    };
    quick("a step", &|| {
        send(Command::FrameStep);
        player.shows(42);
    });
    quick("a seek", &|| {
        send(Command::Seek { to: middle(100), fast: false });
        player.shows(100);
    });
    quick("another size", &|| {
        send(Command::SetViewport(WIDTH as u32 / 2, HEIGHT as u32 / 2));
        player.frame("a smaller frame", |f| f.width as usize == WIDTH / 2);
    });
    send(Command::Play);
    player.until("under way", |s| !s.paused && s.position > middle(110));
}

fn stops_for_a_hidden_window() {
    let dir = Dir::new("engine-hidden");
    let player = Player::new();
    player.play(&dir.mp4("film.mp4", &sample::full()));
    let end = Instant::now() + Duration::from_millis(1200);
    let mut seen = 0;
    while Instant::now() < end {
        player.turn();
        if player.engine.take_frame().is_some() {
            player.engine.painted();
            seen += 1;
        }
    }
    assert!(seen >= 12, "{seen} frames in 1.2 s with the window open");
    // From here on nothing is drawn.
    let before = player.watch(0.5).0;
    let (hidden, _) = player.watch(1.5);
    println!("     {seen} frames in 1.2 s, {before} in 0.5 s, then {hidden} in 1.5 s hidden");
    assert!(hidden <= 8, "{hidden} frames in 1.5 s for a hidden window");
    let state = player.state();
    assert!(!state.paused && state.position > 1.5, "playback goes on: {state:?}");
    player.engine.painted();
    player.frame("a frame once the window is back", |_| true);
}

fn plays_sound_alone() {
    let dir = Dir::new("engine-sound");
    let player = Player::new();
    player.engine.send(Command::SetRate(2.0));
    let song = dir.mp4("song.m4a", &Spec { sound_only: true, ..sample::full() });
    if cfg!(windows) {
        // The build machines have no sound output, and Windows plays sound alone only on
        // one. Then all there is to check is that Reel says so.
        player.engine.send(Command::Open(song.clone()));
        let state = player.settled();
        if let Status::Error(message) = state.status {
            assert!(message.contains("nothing to play sound on"), "{message}");
            println!("::warning::NOT TESTED: this machine has no sound output, so sound alone and its speed weren't played.");
            return;
        }
    }
    let state = player.open(&song);
    assert!(!state.has_video && state.has_audio, "{state:?}");
    let from = player.until("under way", |s| s.position > 0.2).position;
    let began = Instant::now();
    player.watch(1.2);
    let speed = (player.state().position - from) / began.elapsed().as_secs_f64();
    println!("     asked for speed 2, got {speed:.2}");
    assert!((1.6..2.4).contains(&speed), "asked for speed 2, got {speed:.2}");
}

fn explains_failures() {
    let dir = Dir::new("engine-errors");
    let player = Player::new();
    for path in [dir.write("garbage.mp4", [7; 5000]), dir.0.join("missing.mp4")] {
        let opened = player.state().opened + 1;
        player.engine.send(Command::Open(path));
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            player.turn();
            let state = player.state();
            if let (Status::Error(message), true) = (state.status, state.opened == opened) {
                assert!(!message.is_empty());
                break;
            }
            assert!(Instant::now() < deadline, "no error for a file that can't be played");
        }
    }
    // And the next good one plays.
    player.open(&dir.mp4("film.mp4", &sample::full()));
}
