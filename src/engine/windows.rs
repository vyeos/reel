//! Windows backend: Media Foundation's Media Engine.
//!
//! The engine lives on its own thread. Media Foundation does the heavy lifting
//! (demuxing, hardware decoding, audio output, A/V sync, rate changes); this
//! thread only pulls finished frames out of the decoder, scaled on the GPU to
//! the size they are actually displayed at, and hands them to the UI.
//!
//! Frame pacing: while playing, the thread wakes once per display vblank. When
//! paused it sleeps on the command channel, so an idle player costs no CPU; and
//! with no picture to show (sound only, a hidden window) it only looks in a few
//! times a second.
//!
//! Memory: nothing is set up before the first file, and after a while without
//! anything to draw what only drawing needs is let go of ([`Backend::rest`]).

use std::cell::Cell;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HMODULE, RECT};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0,
};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Dxgi::{IDXGIDevice, IDXGIDevice3, IDXGIOutput};
use windows::Win32::Media::Audio::waveOutGetNumDevs;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Variant::{VT_CLSID, VT_UI8};
use windows::core::{BSTR, Interface, implement};

use super::on_card::{self, CardFrame, CardTextures};
use super::subtitles::Subtitles;
use super::{
    Command, Frame, Msg, Shared, Snapshot, Status, UNSEEN_INTERVAL, cropped_size, output_size,
    publish_error,
};
use crate::crop::Region;
use crate::media::order::{self, Listed};
use crate::media::{self, Kind};

const NO_SOUND_DEVICE: &str = "This computer has nothing to play sound on. Connect speakers or headphones and open the file again.";
/// How long after a command or a seek its picture is looked for at every vblank.
const SETTLE: Duration = Duration::from_millis(600);
/// How long the seek to where a file starts may take before it is asked for again.
const LATE_START: Duration = Duration::from_secs(5);
/// How long after that seek is done its picture may take. Until then the one from
/// before is still there, and isn't to be shown.
const LATE_FIRST: Duration = Duration::from_millis(500);
/// How long a set-up that has just ended is left alone, so that it can show its frame.
const BREATHER: Duration = Duration::from_millis(50);
/// How long after a seek its picture may take.
const LATE_PICTURE: Duration = Duration::from_millis(120);
/// How often a seek that comes to nothing is made again.
const ENOUGH: u32 = 6;
/// Exact seeks that take longer than this show the keyframe before first.
const SLOW_SEEK: Duration = Duration::from_millis(150);
/// How long nothing is drawn before the memory for it is given back.
const REST_AFTER: Duration = Duration::from_secs(10);

/// Receives Media Engine events on MF worker threads and forwards them to the engine thread.
#[implement(IMFMediaEngineNotify)]
struct Notify {
    tx: Mutex<Sender<Msg>>,
    engine: u32,
}

impl IMFMediaEngineNotify_Impl for Notify_Impl {
    fn EventNotify(&self, event: u32, _param1: usize, _param2: u32) -> windows::core::Result<()> {
        if let Ok(tx) = self.tx.lock() {
            let _ = tx.send(Msg::Event { engine: self.engine, event });
        }
        Ok(())
    }
}

/// Waits for the first file and returns what there is to do then: how things were set
/// meanwhile, and that file. `None` when there won't be one.
///
/// Media Foundation and its graphics device take some 20 MB, which a window with
/// nothing open can do without.
fn wait_for_file(rx: &Receiver<Msg>) -> Option<Vec<Command>> {
    let mut commands = Vec::new();
    loop {
        match rx.recv().ok()? {
            Msg::Quit => return None,
            Msg::Cmd(cmd) => {
                if keep_for_start(&mut commands, cmd) {
                    return Some(commands);
                }
            }
            Msg::Event { .. } | Msg::Nudge => {}
        }
    }
}

/// Notes a command that came before there is an engine. Returns whether it needs one now.
fn keep_for_start(commands: &mut Vec<Command>, cmd: Command) -> bool {
    let starts = matches!(cmd, Command::Open(_) | Command::OpenAt(..) | Command::Release);
    let sets = matches!(
        cmd,
        Command::SetRate(_)
            | Command::SetVolume(_)
            | Command::SetMuted(_)
            | Command::SetRotation(_)
            | Command::SetViewport(..)
            | Command::SetCrop(_)
            | Command::LeaveOnCard(_)
    );
    // The rest is about a file, and there is none.
    if starts || sets {
        // Only the last of each kind counts.
        commands.retain(|there| std::mem::discriminant(there) != std::mem::discriminant(&cmd));
        commands.push(cmd);
    }
    starts
}

pub(super) fn run(rx: Receiver<Msg>, tx: Sender<Msg>, shared: Arc<Shared>, wake: flume::Sender<()>) {
    let Some(first) = wait_for_file(&rx) else { return };
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        if let Err(err) = MFStartup(MF_VERSION, MFSTARTUP_FULL) {
            publish_error(&shared, &wake, format!("Media Foundation is unavailable ({err})"));
            drain_until_quit(&rx);
            return;
        }
    }

    match Backend::new(tx, shared.clone(), wake.clone()) {
        Ok(mut backend) => {
            first.into_iter().for_each(|cmd| backend.handle_command(cmd));
            backend.event_loop(&rx);
            backend.shutdown();
        }
        Err(err) => {
            publish_error(&shared, &wake, format!("Could not start the video engine ({err})"));
            drain_until_quit(&rx);
        }
    }

    unsafe {
        let _ = MFShutdown();
        CoUninitialize();
    }
}

fn drain_until_quit(rx: &Receiver<Msg>) {
    while let Ok(msg) = rx.recv() {
        if matches!(msg, Msg::Quit) {
            break;
        }
    }
}

/// Notices when nothing has been drawn for [`REST_AFTER`], once each time.
#[derive(Default)]
struct Rest {
    since: Option<Instant>,
    done: bool,
}

impl Rest {
    fn is_due(&mut self, quiet: bool, now: Instant) -> bool {
        if !quiet {
            *self = Self::default();
            return false;
        }
        let since = *self.since.get_or_insert(now);
        !self.done && now.saturating_duration_since(since) >= REST_AFTER && {
            self.done = true;
            true
        }
    }
}

/// What a frame is drawn into that is read back.
struct Targets {
    width: u32,
    height: u32,
    render_target: ID3D11Texture2D,
    staging: ID3D11Texture2D,
}

/// `number` comes with everything the engine says, to tell it from one before.
fn create_engine(manager: &IMFDXGIDeviceManager, tx: Sender<Msg>, number: u32) -> windows::core::Result<IMFMediaEngineEx> {
    unsafe {
        let notify: IMFMediaEngineNotify = Notify { tx: Mutex::new(tx), engine: number }.into();

        let mut attributes = None;
        MFCreateAttributes(&mut attributes, 3)?;
        let attributes = attributes.unwrap();
        attributes.SetUnknown(&MF_MEDIA_ENGINE_DXGI_MANAGER, manager)?;
        attributes.SetUnknown(&MF_MEDIA_ENGINE_CALLBACK, &notify)?;
        attributes.SetUINT32(&MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM.0 as u32)?;

        let factory: IMFMediaEngineClassFactory =
            CoCreateInstance(&CLSID_MFMediaEngineClassFactory, None, CLSCTX_INPROC_SERVER)?;
        let engine = factory.CreateInstance(0, &attributes)?.cast::<IMFMediaEngineEx>()?;
        engine.SetAutoPlay(false)?;
        Ok(engine)
    }
}

/// What pictures are decoded and scaled with.
struct Graphics {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    manager: IMFDXGIDeviceManager,
    /// The graphics card, not Windows' own software one.
    hardware: bool,
}

/// The graphics card, or Windows' own software one where there is none (a virtual
/// machine, a remote desktop) or it isn't wanted.
fn create_graphics(hardware: bool) -> windows::core::Result<Graphics> {
    let (device, context, hardware) = create_device(hardware)?;
    // Media Foundation uses the device from its own threads.
    if let Ok(mt) = device.cast::<ID3D11Multithread>() {
        let _ = unsafe { mt.SetMultithreadProtected(true) };
    }
    let mut token = 0u32;
    let mut manager = None;
    unsafe { MFCreateDXGIDeviceManager(&mut token, &mut manager)? };
    let manager = manager.unwrap();
    unsafe { manager.ResetDevice(&device, token)? };
    Ok(Graphics { device, context, manager, hardware })
}

fn create_device(hardware: bool) -> windows::core::Result<(ID3D11Device, ID3D11DeviceContext, bool)> {
    let ways = [
        (D3D_DRIVER_TYPE_HARDWARE, D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT),
        (D3D_DRIVER_TYPE_WARP, D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT),
        (D3D_DRIVER_TYPE_WARP, D3D11_CREATE_DEVICE_BGRA_SUPPORT),
    ];
    let mut result = Ok(());
    for (driver, flags) in ways.into_iter().skip(usize::from(!hardware)) {
        let (mut device, mut context) = (None, None);
        let created = unsafe {
            D3D11CreateDevice(
                None,
                driver,
                HMODULE::default(),
                flags,
                Some(&[D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_1]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        };
        if let (Ok(()), Some(device), Some(context)) = (&created, device, context) {
            return Ok((device, context, driver == D3D_DRIVER_TYPE_HARDWARE));
        }
        // What is wrong with the graphics card says more than what is wrong with the rest.
        result = result.and(created);
    }
    Err(result.err().unwrap_or_else(windows::core::Error::from_thread))
}

/// Windows' own software card, for tests.
#[cfg(test)]
pub(super) fn software_graphics() -> Option<(ID3D11Device, ID3D11DeviceContext)> {
    create_device(false).ok().map(|(device, context, _)| (device, context))
}

/// Where a file goes on after the graphics card failed at it (see [`Backend::fall_back`]).
struct Resume {
    at: f64,
    paused: bool,
    audio: usize,
    /// What was asked for meanwhile.
    commands: Vec<Command>,
}

/// What the engine has to draw.
#[derive(Clone, Copy, PartialEq)]
enum Look {
    /// A new frame, and when it is due.
    New(i64),
    /// The one from before.
    Same,
    /// None for a moment, as just after opening a file. Asked for one, it would hand
    /// over a black one and call it done.
    Blank,
}

struct Backend {
    /// For the notify callback of engines created after the first (see `renew`).
    tx: Sender<Msg>,
    shared: Arc<Shared>,
    wake: flume::Sender<()>,
    graphics: Graphics,
    output: Option<IDXGIOutput>,
    engine: IMFMediaEngineEx,
    /// Which engine this is, counting from the first.
    number: u32,
    /// The file being opened once more, without the graphics card.
    resume: Option<Resume>,
    /// Files the graphics card failed at and Windows' own decoder didn't.
    let_down: u32,
    /// The open file is one the graphics card failed at.
    fell_back: bool,
    /// For frames that are read back.
    targets: Option<Targets>,
    /// Frames stay on the graphics card, for a window that can draw them from there.
    on_card: bool,
    textures: CardTextures,
    /// How many frames in a row couldn't be drawn into those.
    refused: u32,
    rest: Rest,

    loaded: bool,
    snapshot: Snapshot,
    rotation: u16,
    /// Part of the picture shown, before rotation; `None` for all of it.
    crop: Option<Region>,
    viewport: (u32, u32),
    /// Set when the current frame must be re-read (resize, rotation, seek while paused).
    redraw: bool,
    /// The decoder has presented at least one frame, so there is something to re-read.
    has_frame: bool,
    pending_seek: Option<(f64, bool)>,
    /// A keyframe is being shown on the way to this moment.
    refine: Option<f64>,
    /// When the exact seek in flight began, and how long the last one took.
    exact_since: Option<Instant>,
    exact_took: Duration,
    /// Where to start once the file is understood.
    start_at: Option<f64>,
    /// Frames are not to be shown yet: the file is still going to where it starts.
    held: Option<f64>,
    held_since: Instant,
    /// When the seek to where the file starts was done.
    landed: Option<Instant>,
    /// Where the last seek went, while nothing else has moved since.
    sought: Option<f64>,
    /// When another sound track was chosen. Media Foundation then sets everything up
    /// anew, without a word about when it is ready, and a seek meanwhile is lost: it
    /// says "seeked" and is where it was (see [`Backend::lost`]).
    switched: Option<Instant>,
    /// The picture of where the last seek went is there. It may never come, even when
    /// the engine says it went there.
    pictured: bool,
    /// The same, and the seek may still be under way.
    arrived: bool,
    seeked_at: Instant,
    /// On the way to this place by way of another one, which isn't shown: once a picture
    /// was missed, asking for the same frame again does nothing.
    detour: Option<f64>,
    hide: bool,
    /// How often a lost seek was made again.
    repeats: u32,
    /// No seek has got anywhere since then, and until one has, steps do nothing.
    unsteady: bool,
    /// When the seek or step under way was asked for, until the engine says it is done.
    /// One at a time: what comes in between waits here.
    under_way: Option<Instant>,
    pending_audio: Option<usize>,
    pending_steps: u32,
    /// The keyframe on the way to an exact place, and when it was asked for, until its
    /// picture is there.
    passing: Option<Instant>,
    /// Frames to save, once the seek under way is done.
    captures: Vec<flume::Sender<Frame>>,
    /// When the frame on screen is due, in seconds.
    frame_time: Option<f64>,
    /// Where the last step back went, while nothing has moved since.
    stepped_to: Option<f64>,
    busy_until: Instant,
    last_look: Instant,
    /// What a look that came too early found, for the next one.
    early: Option<Look>,
    /// The sound tracks, by the engine's stream numbers.
    sounds: Vec<u32>,
    subtitles: Subtitles,
    /// Whether frames come out with a zero alpha channel and need patching.
    fix_alpha: Cell<Option<bool>>,
    last_publish: Instant,
}

impl Backend {
    fn new(tx: Sender<Msg>, shared: Arc<Shared>, wake: flume::Sender<()>) -> windows::core::Result<Self> {
        unsafe {
            let graphics = create_graphics(true)?;

            let output = graphics
                .device
                .cast::<IDXGIDevice>()
                .and_then(|d| d.GetAdapter())
                .and_then(|a| a.EnumOutputs(0))
                .ok();

            let engine = create_engine(&graphics.manager, tx.clone(), 0)?;

            let nudge = tx.clone();
            Ok(Self {
                tx,
                shared,
                wake,
                graphics,
                output,
                engine,
                number: 0,
                resume: None,
                let_down: 0,
                fell_back: false,
                targets: None,
                on_card: false,
                textures: CardTextures::default(),
                refused: 0,
                rest: Rest::default(),
                loaded: false,
                snapshot: Snapshot::default(),
                rotation: 0,
                crop: None,
                viewport: (0, 0),
                redraw: false,
                has_frame: false,
                pending_seek: None,
                refine: None,
                exact_since: None,
                exact_took: Duration::ZERO,
                start_at: None,
                held: None,
                held_since: Instant::now(),
                landed: None,
                sought: None,
                switched: None,
                pictured: false,
                arrived: false,
                seeked_at: Instant::now(),
                detour: None,
                hide: false,
                repeats: 0,
                unsteady: false,
                under_way: None,
                pending_audio: None,
                pending_steps: 0,
                passing: None,
                captures: Vec::new(),
                frame_time: None,
                stepped_to: None,
                busy_until: Instant::now(),
                last_look: Instant::now(),
                early: None,
                sounds: Vec::new(),
                subtitles: Subtitles::new(move || drop(nudge.send(Msg::Nudge))),
                fix_alpha: Cell::new(None),
                last_publish: Instant::now(),
            })
        }
    }

    fn playing(&self) -> bool {
        self.loaded && !self.snapshot.paused && !self.snapshot.ended
    }

    fn event_loop(&mut self, rx: &Receiver<Msg>) {
        loop {
            let settling = Instant::now() < self.busy_until;
            let watched = self.playing() && self.snapshot.has_video && !self.shared.unseen();
            let first = if watched || settling {
                self.wait_for_vblank();
                match rx.try_recv() {
                    Ok(msg) => Some(msg),
                    Err(mpsc::TryRecvError::Empty) => None,
                    Err(mpsc::TryRecvError::Disconnected) => return,
                }
            } else {
                // Nothing to draw: sleep until something happens. Playing, the clock
                // still moves a few times a second; paused, the timeout only keeps the
                // position fresh if an event is ever missed.
                let wait = if self.playing() { 200 } else { 500 };
                match rx.recv_timeout(Duration::from_millis(wait)) {
                    Ok(msg) => Some(msg),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            };

            for msg in first.into_iter().chain(rx.try_iter()) {
                match msg {
                    Msg::Quit => return,
                    Msg::Cmd(cmd) => self.handle_command(cmd),
                    // An engine that was replaced has nothing more to say.
                    Msg::Event { engine, event } if engine == self.number => self.handle_event(event),
                    Msg::Event { .. } => {}
                    Msg::Nudge => {}
                }
            }
            self.tick();
            let watched = self.playing() && self.snapshot.has_video && !self.shared.unseen();
            let now = Instant::now();
            if self.rest.is_due(!watched && now >= self.busy_until, now) {
                self.rest();
            }
        }
    }

    /// Gives back the memory that only drawing frames takes: paused, ended, or with the
    /// window hidden. The frame on screen is the window's and stays. All of it is there
    /// again with the next frame.
    fn rest(&mut self) {
        self.targets = None;
        let spares = self.textures.free_spares(Instant::now(), Duration::ZERO);
        unsafe {
            // What was let go of is only freed with the next commands sent.
            self.graphics.context.Flush();
            if let Ok(device) = self.graphics.device.cast::<IDXGIDevice3>() {
                device.Trim();
            }
        }
        if spares {
            // The window has them open too.
            self.shared.freed.store(true, Ordering::Relaxed);
            let _ = self.wake.try_send(());
        }
    }

    fn wait_for_vblank(&self) {
        let waited = self.output.as_ref().is_some_and(|o| unsafe { o.WaitForVBlank().is_ok() });
        if !waited {
            std::thread::sleep(Duration::from_millis(4));
        }
    }

    /// Whether a seek or a step is under way. The engine calls a seek done a moment
    /// before it says so, and never says so of one that came to nothing.
    fn moving(&self) -> bool {
        const PATIENCE: Duration = Duration::from_millis(500);
        let seeking = unsafe { self.engine.IsSeeking().as_bool() };
        seeking || self.under_way.is_some_and(|since| since.elapsed() < PATIENCE)
    }

    /// Whether Media Foundation may still be at setting up another sound track. It takes
    /// a moment, or two seconds where it has to find out that there is no sound output.
    fn settling(&self) -> bool {
        self.switched.is_some_and(|since| since.elapsed() < Duration::from_secs(6))
    }

    /// Whether the last seek came to nothing, going by where the engine is.
    fn lost(&self) -> bool {
        let Some(to) = self.sought.filter(|_| self.settling()) else { return false };
        let off = unsafe { self.engine.GetCurrentTime() } - to;
        // Playing, it has gone on a little.
        if unsafe { self.engine.IsPaused().as_bool() } { off.abs() > 0.001 } else { !(-0.1..0.5).contains(&off) }
    }

    /// Whether the picture of the last seek may still have to be asked for again. When a
    /// seek gets done very quickly, Media Foundation can miss handing it over.
    fn unseen(&self) -> bool {
        let last = self.sought.is_some_and(|to| to > self.snapshot.duration - 0.1);
        let waits = self.snapshot.has_video && self.sought.is_some() && !self.pictured && !last;
        waits && self.repeats < ENOUGH && unsafe { self.engine.IsPaused().as_bool() }
    }

    /// Makes the last seek again, unless there is a newer one.
    fn seek_again(&mut self) {
        let Some(to) = self.refine.or(self.detour).or(self.sought) else { return };
        if self.pending_seek.is_some() || self.repeats >= ENOUGH {
            return;
        }
        self.refine = None;
        self.landed = None;
        self.repeats += 1;
        self.pending_seek = if !unsafe { self.engine.IsPaused().as_bool() } {
            Some((to, false))
        } else if self.repeats == 1 {
            // After another sound track was chosen while paused, Media Foundation can say
            // of every seek that it is done and never show a picture again. A step wakes
            // it up. Its own picture isn't the one that was asked for.
            let _ = unsafe { self.engine.FrameStep(true) };
            self.hide = true;
            Some((to, false))
        } else {
            self.detour = Some(to);
            self.hide = true;
            Some((if to > 0.5 { to - 0.3 } else { to + 0.3 }, false))
        };
    }

    /// The file is where it starts, so its frames are to be seen.
    fn show_start(&mut self) {
        (self.held, self.landed) = (None, None);
        self.sought = self.sought.filter(|_| unsafe { self.engine.IsPaused().as_bool() });
    }

    /// Where playback is going, or is.
    fn target(&self) -> f64 {
        let going = self.detour.or(self.pending_seek.map(|(to, _)| to)).or(self.refine);
        going.unwrap_or_else(|| unsafe { self.engine.GetCurrentTime() })
    }

    /// Asks for a seek. An exact one can take a second in a large video, so when
    /// the last one was slow the keyframe before is shown on the way.
    fn seek(&mut self, to: f64, fast: bool) {
        let hurry = !fast && self.snapshot.has_video && self.exact_took > SLOW_SEEK;
        self.refine = hurry.then_some(to);
        self.go(to, fast || hurry);
    }

    /// Asks for a seek, in place of any other.
    fn go(&mut self, to: f64, fast: bool) {
        self.pending_seek = Some((to, fast));
        // On the way to the start, that is there now. A keyframe may be well before it.
        (self.held, self.landed) = (self.held.filter(|_| !fast).map(|_| to), None);
        self.detour = None;
        self.hide = false;
    }

    fn handle_command(&mut self, cmd: Command) {
        let needs_file = matches!(
            cmd,
            Command::Play
                | Command::Pause
                | Command::Seek { .. }
                | Command::SeekBy(_)
                | Command::FrameStep
                | Command::FrameBack
                | Command::Capture(_)
                | Command::SetAudioTrack(_)
        );
        if needs_file && let Some(resume) = &mut self.resume {
            resume.commands.push(cmd);
            return;
        }
        self.busy_until = Instant::now() + SETTLE;
        let moves = matches!(cmd, Command::Play | Command::Seek { .. } | Command::SeekBy(_) | Command::FrameStep | Command::FrameBack);
        let stepped_to = if moves { self.stepped_to.take() } else { None };
        if moves && !matches!(cmd, Command::FrameStep) {
            self.pending_steps = 0;
        }
        if moves {
            self.repeats = 0;
        }
        unsafe {
            match cmd {
                Command::Open(path) => self.open(path, None),
                Command::OpenAt(path, at) => self.open(path, Some(at).filter(|&at| at > 0.0)),
                Command::Play if self.loaded => {
                    if self.snapshot.ended {
                        let _ = self.engine.SetCurrentTime(0.0);
                    }
                    if !self.moving() && !self.lost() && !self.unseen() {
                        self.sought = None;
                    }
                    let _ = self.engine.Play();
                }
                Command::Pause if self.loaded => {
                    let _ = self.engine.Pause();
                }
                Command::Seek { to, fast } if self.loaded => self.seek(to, fast),
                Command::SeekBy(delta) if self.loaded => self.seek(self.target() + delta, false),
                Command::FrameBack if self.loaded => {
                    if !self.snapshot.paused {
                        let _ = self.engine.Pause();
                    }
                    let frame = 1.0 / if self.snapshot.frame_rate > 0.0 { self.snapshot.frame_rate } else { 30.0 };
                    let still = self.pending_seek.is_none() && self.refine.is_none() && self.detour.is_none() && !self.engine.IsSeeking().as_bool();
                    // A frame earlier than the frame on screen starts, and a hair: times in
                    // the file are rounded. After a seek the engine gives where that went
                    // for the start of the frame, which is at most a frame late; steps
                    // that follow go by the last one, so hairs don't add up.
                    let to = match (stepped_to, self.frame_time) {
                        (Some(last), _) => last - frame,
                        (None, Some(time)) if still => time - frame + 0.001,
                        _ => self.target() - frame,
                    };
                    self.stepped_to = Some(to);
                    // Straight there: a keyframe from seconds ago in between would flicker.
                    self.refine = None;
                    self.go(to, false);
                }
                Command::FrameStep if self.loaded => {
                    if !self.snapshot.paused {
                        let _ = self.engine.Pause();
                    }
                    self.pending_steps += 1;
                }
                Command::SetRate(rate) => {
                    let _ = self.engine.SetDefaultPlaybackRate(rate);
                    let _ = self.engine.SetPlaybackRate(rate);
                }
                Command::SetVolume(volume) => {
                    let _ = self.engine.SetVolume(volume.clamp(0.0, 1.0));
                }
                Command::SetMuted(muted) => {
                    let _ = self.engine.SetMuted(muted);
                }
                Command::SetRotation(rotation) => {
                    self.rotation = rotation % 360;
                    self.redraw = true;
                }
                Command::SetViewport(w, h) => {
                    if (w, h) != self.viewport {
                        self.viewport = (w, h);
                        self.redraw = true;
                    }
                }
                Command::SetCrop(crop) => {
                    let crop = crop.filter(|c| !c.is_full());
                    if crop != self.crop {
                        self.crop = crop;
                        self.redraw = true;
                    }
                }
                Command::Release => self.release(),
                Command::LeaveOnCard(yes) => {
                    self.keep_on_card(yes);
                    self.redraw = true;
                }
                Command::LoseGraphics if self.loaded => {
                    self.fall_back();
                }
                Command::Capture(reply) if self.loaded => self.captures.push(reply),
                Command::SetAudioTrack(track) if self.loaded && track < self.sounds.len() => self.pending_audio = Some(track),
                Command::SetSubtitleTrack(track) => self.subtitles.select(track, self.target()),
                Command::AddSubtitles(file) => self.subtitles.add(file, self.target()),
                _ => {}
            }
        }
    }

    /// Forgets the last file.
    fn unload(&mut self) {
        self.stop();
        self.resume = None;
        let opened = self.snapshot.opened;
        self.snapshot = Snapshot { status: Status::Loading, opened, paused: true, ..Default::default() };
        *self.shared.frame.lock().unwrap() = None;
    }

    /// Forgets how far things were with the file.
    fn stop(&mut self) {
        self.loaded = false;
        self.has_frame = false;
        self.pending_seek = None;
        self.refine = None;
        self.exact_since = None;
        self.exact_took = Duration::ZERO;
        self.start_at = None;
        self.held = None;
        self.landed = None;
        self.sought = None;
        self.arrived = false;
        self.detour = None;
        self.hide = false;
        self.switched = None;
        self.unsteady = false;
        self.under_way = None;
        self.pending_audio = None;
        self.pending_steps = 0;
        self.passing = None;
        self.captures.clear();
        self.frame_time = None;
        self.early = None;
        self.stepped_to = None;
        self.sounds.clear();
        self.fix_alpha.set(None);
    }

    fn open(&mut self, path: PathBuf, at: Option<f64>) {
        // The last file may only have been too much for the graphics card. When that
        // happened before, it is left alone from then on.
        const ENOUGH: u32 = 2;
        let another_try = self.let_down > 0 && self.let_down < ENOUGH && !self.graphics.hardware;
        if another_try && let Ok(graphics) = create_graphics(true) {
            let _ = self.renew(Some(graphics));
        }
        self.unload();
        self.fell_back = false;
        self.snapshot.opened = self.snapshot.opened.wrapping_add(1);
        self.start_at = at;
        self.publish(true);
        self.subtitles.open(&path);

        let url = BSTR::from(path.to_string_lossy().as_ref());
        if let Err(err) = unsafe { self.engine.SetSource(&url) } {
            self.snapshot.status = Status::Error(format!("Could not open the file ({})", err.message()));
            self.publish(true);
        }
    }

    /// The Media Engine keeps its file open until it is shut down, so letting go
    /// of the file means swapping in a fresh engine.
    fn release(&mut self) {
        let renewed = self.renew(None);
        self.unload();
        self.subtitles.close();
        if let Err(err) = renewed {
            self.snapshot.status = Status::Error(format!("Could not restart the video engine ({err})"));
        }
        self.publish(true);
    }

    /// Shuts the engine down and puts a fresh one in its place, set the same way, on
    /// other graphics if there are any.
    fn renew(&mut self, graphics: Option<Graphics>) -> windows::core::Result<()> {
        unsafe {
            let (volume, muted) = (self.engine.GetVolume(), self.engine.GetMuted());
            let rate = self.engine.GetDefaultPlaybackRate();
            let _ = self.engine.Shutdown();
            if let Some(graphics) = graphics {
                self.targets = None;
                self.textures.clear();
                self.graphics = graphics;
            }
            self.number += 1;
            let engine = create_engine(&self.graphics.manager, self.tx.clone(), self.number)?;
            let _ = engine.SetVolume(volume);
            let _ = engine.SetMuted(muted.as_bool());
            let _ = engine.SetDefaultPlaybackRate(rate);
            self.engine = engine;
        }
        Ok(())
    }

    /// Opens the file once more without the graphics card, and goes on where it was.
    /// Some cards' decoders give up on files that are fine, for one when another sound
    /// track is chosen; Media Foundation says "can't decode" and doesn't try its own.
    /// The window sees nothing of it but a short stop. `false` if that can't be done.
    fn fall_back(&mut self) -> bool {
        let Ok(graphics) = create_graphics(false) else { return false };
        let asked = self.pending_seek.map(|(to, _)| to).or(self.refine).or(self.detour);
        let at = asked.or(self.sought).or(self.held).or(self.start_at).unwrap_or(self.snapshot.position);
        let audio = self.pending_audio.unwrap_or(self.snapshot.audio_track);
        let steps = self.pending_steps;
        let paused = self.snapshot.paused;
        let captures = std::mem::take(&mut self.captures);
        self.stop();
        let commands = (0..steps).map(|_| Command::FrameStep).chain(captures.into_iter().map(Command::Capture)).collect();
        let url = BSTR::from(self.subtitles.video().to_string_lossy().as_ref());
        if self.renew(Some(graphics)).is_err() || unsafe { self.engine.SetSource(&url) }.is_err() {
            return false;
        }
        self.let_down += 1;
        self.fell_back = true;
        self.resume = Some(Resume { at, paused, audio, commands });
        true
    }

    fn handle_event(&mut self, event: u32) {
        self.busy_until = match MF_MEDIA_ENGINE_EVENT(event as i32) {
            // Comes all the time and means nothing here.
            MF_MEDIA_ENGINE_EVENT_TIMEUPDATE => self.busy_until,
            _ => Instant::now() + SETTLE,
        };
        let event = MF_MEDIA_ENGINE_EVENT(event as i32);
        unsafe {
            match event {
                MF_MEDIA_ENGINE_EVENT_LOADEDMETADATA => {
                    self.loaded = true;
                    self.snapshot.status = Status::Ready;
                    self.snapshot.has_video = self.engine.HasVideo().as_bool();
                    self.snapshot.has_audio = self.engine.HasAudio().as_bool();
                    self.snapshot.video_size = self.display_size().unwrap_or((0, 0));
                    self.snapshot.frame_rate = self.frame_rate().unwrap_or(0.0);
                    self.sounds = self.sound_streams();
                    let selected = |&s: &u32| self.engine.GetStreamSelection(s).is_ok_and(|on| on.as_bool());
                    self.snapshot.audio_track = self.sounds.iter().position(selected).unwrap_or(0);
                    if let Some(resume) = self.resume.take() {
                        return self.go_on(resume);
                    }
                    // Of an MP4, Media Foundation picks the last sound track (it lists them
                    // last one first). Other players start with the first.
                    let extension = self.subtitles.video().extension().unwrap_or_default().to_ascii_lowercase();
                    if self.snapshot.audio_track > 0 && ["mp4", "m4v", "m4a", "mov"].iter().any(|e| extension == *e) {
                        self.play_sound(0);
                    }
                    if let Some(at) = self.start_at.take() {
                        let _ = self.engine.SetCurrentTimeEx(at, MF_MEDIA_ENGINE_SEEK_MODE_NORMAL);
                        self.sought = Some(at);
                        self.under_way = Some(Instant::now());
                        self.held = Some(at);
                        self.held_since = Instant::now();
                    }
                    let _ = self.engine.Play();
                    self.redraw = true;
                }
                MF_MEDIA_ENGINE_EVENT_FORMATCHANGE => {
                    self.snapshot.video_size = self.display_size().unwrap_or((0, 0));
                    self.snapshot.frame_rate = self.frame_rate().unwrap_or(self.snapshot.frame_rate);
                    self.redraw = true;
                }
                MF_MEDIA_ENGINE_EVENT_SEEKED if self.detour.is_some() => {
                    self.under_way = None;
                    let to = self.detour.take().map(|to| (to, false));
                    self.pending_seek = self.pending_seek.or(to);
                }
                MF_MEDIA_ENGINE_EVENT_SEEKED if self.lost() => {
                    self.under_way = None;
                    self.exact_since = None;
                    self.seeked_at = Instant::now();
                }
                MF_MEDIA_ENGINE_EVENT_SEEKED => {
                    self.landed = self.held.map(|_| Instant::now());
                    self.under_way = None;
                    self.seeked_at = Instant::now();
                    if !self.snapshot.has_video {
                        (self.switched, self.unsteady) = (None, false);
                    }
                    // To the start of the file it may turn out lost later: see `tick`.
                    if !self.engine.IsPaused().as_bool() && self.held.is_none() {
                        self.sought = None;
                    }
                    self.redraw = true;
                    if let Some(since) = self.exact_since.take() {
                        self.exact_took = since.elapsed();
                    }
                }
                MF_MEDIA_ENGINE_EVENT_FRAMESTEPCOMPLETED => {
                    self.under_way = None;
                    self.redraw = true;
                }
                MF_MEDIA_ENGINE_EVENT_FIRSTFRAMEREADY | MF_MEDIA_ENGINE_EVENT_LOADEDDATA => self.redraw = true,
                MF_MEDIA_ENGINE_EVENT_ERROR if self.graphics.hardware && self.failed_to_decode() && self.fall_back() => {}
                MF_MEDIA_ENGINE_EVENT_ERROR => {
                    if std::mem::take(&mut self.fell_back) {
                        // Not the graphics card's fault, then: the file is no good.
                        self.let_down -= 1;
                    }
                    self.resume = None;
                    self.loaded = false;
                    self.snapshot.status = Status::Error(self.describe_error());
                    self.publish(true);
                }
                _ => {}
            }
        }
    }

    /// The rest of [`Backend::fall_back`], once the file is open.
    fn go_on(&mut self, resume: Resume) {
        if resume.audio != self.snapshot.audio_track && resume.audio < self.sounds.len() {
            unsafe { self.play_sound(resume.audio) };
        }
        self.go(resume.at, false);
        // The start isn't to be seen on the way.
        (self.held, self.held_since, self.landed) = (Some(resume.at), Instant::now(), None);
        if !resume.paused {
            let _ = unsafe { self.engine.Play() };
        }
        resume.commands.into_iter().for_each(|cmd| self.handle_command(cmd));
    }

    fn failed_to_decode(&self) -> bool {
        let code = unsafe { self.engine.GetError().map(|e| e.GetErrorCode()).unwrap_or(0) };
        MF_MEDIA_ENGINE_ERR(code as i32) == MF_MEDIA_ENGINE_ERR_DECODE
    }

    fn describe_error(&self) -> String {
        let code = unsafe { self.engine.GetError().map(|e| e.GetErrorCode()).unwrap_or(0) };
        match MF_MEDIA_ENGINE_ERR(code as i32) {
            // What the engine says about sound alone when there is nothing to play it on.
            MF_MEDIA_ENGINE_ERR_SRC_NOT_SUPPORTED if unsafe { waveOutGetNumDevs() } == 0 && !self.pictured() => {
                NO_SOUND_DEVICE.into()
            }
            MF_MEDIA_ENGINE_ERR_SRC_NOT_SUPPORTED => {
                "This format or codec isn't supported. HEVC, AV1 and VP9 need the matching video extension from the Microsoft Store.".into()
            }
            MF_MEDIA_ENGINE_ERR_DECODE => "The file is damaged or uses an encoding this PC can't decode.".into(),
            MF_MEDIA_ENGINE_ERR_NETWORK => "The file could not be read.".into(),
            MF_MEDIA_ENGINE_ERR_ENCRYPTED => "This file is DRM protected.".into(),
            _ => "Playback failed for an unknown reason.".into(),
        }
    }

    /// Whether the file has a picture, as far as can be told without playing it.
    fn pictured(&self) -> bool {
        let info = media::open(self.subtitles.video());
        !info.is_ok_and(|movie| movie.is_some_and(|movie| movie.info().count(Kind::Video) == 0))
    }

    fn display_size(&self) -> Option<(u32, u32)> {
        let (mut w, mut h) = (0u32, 0u32);
        unsafe { self.engine.GetNativeVideoSize(Some(&mut w), Some(&mut h)).ok()? };
        if w == 0 || h == 0 {
            return None;
        }
        // Anamorphic video: stretch to the intended picture aspect ratio.
        let (mut ax, mut ay) = (0u32, 0u32);
        if unsafe { self.engine.GetVideoAspectRatio(Some(&mut ax), Some(&mut ay)) }.is_ok() && ax > 0 && ay > 0 {
            let dw = (h as f64 * ax as f64 / ay as f64).round() as u32;
            if dw > 0 {
                return Some((dw, h));
            }
        }
        Some((w, h))
    }

    unsafe fn play_sound(&mut self, track: usize) {
        // The last seek is over, or to be made again: the frame that is there already
        // must not pass for the first one after the change.
        if self.pending_seek.is_none() && (self.lost() || self.unseen()) {
            self.pending_seek = self.detour.take().or(self.sought).map(|to| (to, false));
        }
        (self.sought, self.arrived) = (None, false);
        unsafe {
            for (n, &stream) in self.sounds.iter().enumerate() {
                let _ = self.engine.SetStreamSelection(stream, n == track);
            }
            if self.engine.ApplyStreamSelections().is_ok() {
                (self.switched, self.repeats, self.unsteady) = (Some(Instant::now()), 0, true);
                self.snapshot.audio_track = track;
            }
        }
    }

    /// The streams that are sound tracks, in the order of the file.
    fn sound_streams(&self) -> Vec<u32> {
        unsafe {
            let is_sound = |&stream: &u32| {
                self.engine.GetStreamAttribute(stream, &MF_MT_MAJOR_TYPE).is_ok_and(|value| {
                    let inner = &value.Anonymous.Anonymous;
                    inner.vt == VT_CLSID && inner.Anonymous.puuid.as_ref().is_some_and(|id| *id == MFMediaType_Audio)
                })
            };
            let mut sounds: Vec<u32> = (0..self.engine.GetNumberOfStreams().unwrap_or(0)).filter(is_sound).collect();
            if sounds.len() > 1
                && let Ok(Some(movie)) = media::open(self.subtitles.video())
            {
                let describe = |stream| Listed {
                    video: false,
                    language: self.engine.GetStreamAttribute(stream, &MF_SD_LANGUAGE).ok().map(|l| l.to_string()),
                };
                let listed: Vec<_> = sounds.iter().copied().map(describe).collect();
                if order::is_reversed(&listed, movie.info(), false) {
                    sounds.reverse();
                }
            }
            sounds
        }
    }

    /// The picture's frame rate, read from the first stream that has one.
    fn frame_rate(&self) -> Option<f64> {
        unsafe {
            let streams = self.engine.GetNumberOfStreams().ok()?;
            (0..streams).find_map(|stream| {
                let value = self.engine.GetStreamAttribute(stream, &MF_MT_FRAME_RATE).ok()?;
                let inner = &value.Anonymous.Anonymous;
                if inner.vt != VT_UI8 {
                    return None;
                }
                let packed = inner.Anonymous.uhVal;
                let (num, den) = ((packed >> 32) as u32, packed as u32);
                (num > 0 && den > 0).then(|| num as f64 / den as f64)
            })
        }
    }

    /// Runs once per wakeup: applies a pending seek, pulls a new frame if one is
    /// due and publishes state changes.
    fn tick(&mut self) {
        if !self.loaded {
            return;
        }
        unsafe {
            // While a seek is in flight, keep only the newest target: scrubbing never
            // builds up a backlog of seeks.
            if !self.moving() {
                let since = self.seeked_at.elapsed();
                if since > BREATHER && self.lost() || since > LATE_PICTURE && self.unseen() {
                    self.seek_again();
                }
                if let Some(track) = self.pending_audio.take() {
                    self.play_sound(track);
                }
                // From a keyframe on the way only once it was seen.
                let passing = self.passing.is_some_and(|since| since.elapsed() < SLOW_SEEK);
                let refine = |s: &mut Self| s.refine.take_if(|_| !passing).map(|to| (to, false));
                let next = self.pending_seek.take().or_else(|| refine(self));
                if let Some((to, fast)) = next {
                    let to = to.clamp(0.0, self.snapshot.duration.max(0.0));
                    // The approximate mode is only a wish, and one that Media Foundation
                    // may ignore: it then decodes all the way from the keyframe. So go to
                    // the keyframe itself (and a hair, for rounding) where it is known.
                    let (to, mode) = match self.subtitles.keyframe_near(to).filter(|_| fast) {
                        Some(keyframe) => (keyframe + 0.001, MF_MEDIA_ENGINE_SEEK_MODE_NORMAL),
                        None if fast => (to, MF_MEDIA_ENGINE_SEEK_MODE_APPROXIMATE),
                        None => (to, MF_MEDIA_ENGINE_SEEK_MODE_NORMAL),
                    };
                    let _ = self.engine.SetCurrentTimeEx(to, mode);
                    (self.pictured, self.arrived) = (false, false);
                    self.seeked_at = Instant::now();
                    self.sought = Some(to).filter(|_| mode == MF_MEDIA_ENGINE_SEEK_MODE_NORMAL);
                    self.under_way = Some(Instant::now());
                    self.exact_since = (!fast).then(Instant::now);
                    self.passing = fast.then(Instant::now);
                    self.snapshot.ended = false;
                } else if self.pending_steps > 0 && self.refine.is_none() && !self.unseen() {
                    self.pending_steps -= 1;
                    match self.frame_time.filter(|_| self.unsteady) {
                        Some(time) => {
                            let frame = 1.0 / if self.snapshot.frame_rate > 0.0 { self.snapshot.frame_rate } else { 30.0 };
                            self.pending_seek = Some((time + frame + 0.001, false));
                        }
                        None => {
                            self.sought = None;
                            self.under_way = self.engine.FrameStep(true).is_ok().then(Instant::now);
                        }
                    }
                }
            }

            if self.hide && !self.moving() && self.seeked_at.elapsed() > 2 * LATE_PICTURE && self.pending_seek.is_none() {
                // Better this frame than none.
                (self.hide, self.redraw) = (false, true);
            }

            let mut new_frame = false;
            let mut blank = false;
            // A hidden window gets a frame now and then, to find out that it is back.
            let hidden = self.playing() && !self.redraw && self.shared.unseen();
            if self.landed.is_some_and(|since| since.elapsed() > LATE_FIRST) && !self.lost() {
                // Better the picture there is than none.
                self.show_start();
            }
            if self.held.is_some() && self.held_since.elapsed() > LATE_START {
                // Lost, it seems: once more, now that the file is under way.
                self.pending_seek = self.pending_seek.or(self.held.take().map(|at| (at, false)));
            }
            if self.snapshot.has_video && !(hidden && self.last_look.elapsed() < UNSEEN_INTERVAL) {
                self.last_look = Instant::now();
                let look = self.early.take().unwrap_or_else(|| self.look());
                blank = look == Look::Blank;
                if let Look::New(pts) = look {
                    self.has_frame = true;
                    self.passing = None;
                    self.frame_time = Some(pts as f64 / 1e7);
                    // While things are unsettled the old frame comes again and again.
                    let paused = self.engine.IsPaused().as_bool();
                    let here = self.sought.is_some_and(|to| {
                        let off = pts as f64 / 1e7 - to;
                        if paused { off.abs() < 0.002 } else { (-0.1..0.5).contains(&off) }
                    });
                    if here && self.detour.is_none() {
                        (self.arrived, self.hide) = (true, false);
                    }
                    self.pictured |= here || !self.settling() && !self.hide;
                    // Frames from before the start are asked for all the same: the seek
                    // doesn't get done while the first one is waiting.
                    if self.held.is_some_and(|at| pts as f64 / 1e7 >= at - 0.5) {
                        self.show_start();
                    }
                }
                if self.held.is_none() && !self.hide && (matches!(look, Look::New(_)) || (self.redraw && self.has_frame && !blank)) {
                    self.redraw = false;
                    new_frame = self.show_frame(!matches!(look, Look::New(_)));
                }
            }
            // The picture can be there before the seek is done, and before the sound is.
            if self.arrived && !self.moving() {
                (self.arrived, self.switched, self.unsteady) = (false, None, false);
                self.sought = self.sought.filter(|_| self.engine.IsPaused().as_bool());
            }
            let there = self.pending_seek.is_none() && self.refine.is_none() && self.pending_steps == 0;
            let there = there && !self.moving() && !self.unseen() && !blank;
            if there && !self.captures.is_empty() {
                for reply in std::mem::take(&mut self.captures) {
                    if let Some(frame) = self.capture() {
                        let _ = reply.send(frame);
                    }
                }
            }

            let duration = self.engine.GetDuration();
            self.snapshot.duration = if duration.is_finite() { duration } else { 0.0 };
            self.snapshot.position = self.detour.unwrap_or_else(|| self.engine.GetCurrentTime());
            self.snapshot.paused = self.engine.IsPaused().as_bool();
            self.snapshot.ended = self.engine.IsEnded().as_bool();

            // Audio-only files still need the clock to move a few times a second.
            let clock_due = self.playing() && self.last_publish.elapsed() >= Duration::from_millis(200);
            self.publish(new_frame || clock_due);
        }
    }

    /// What the engine has to draw now.
    fn look(&self) -> Look {
        let mut pts = 0i64;
        let hr = unsafe { (Interface::vtable(&self.engine).base__.OnVideoStreamTick)(Interface::as_raw(&self.engine), &mut pts) };
        match hr.0 {
            // S_OK: a new frame is ready. S_FALSE: nothing new.
            0 => Look::New(pts),
            // At the end it says so for good, and still has the last frame.
            _ if pts == i64::MIN && !unsafe { self.engine.IsEnded().as_bool() } => Look::Blank,
            _ => Look::Same,
        }
    }

    /// Whether a frame that was just drawn once more may be a black one, because the
    /// engine lost it meanwhile.
    fn went_blank(&mut self) -> bool {
        let look = self.look();
        if matches!(look, Look::New(_)) {
            self.early = Some(look);
        }
        look == Look::Blank
    }

    fn publish(&mut self, force: bool) {
        self.subtitles.update(&mut self.snapshot, self.sounds.len());
        let playing = self.playing();
        let mut state = self.shared.state.lock().unwrap();
        if force || self.snapshot.news(&state, playing) {
            *state = self.snapshot.clone();
            drop(state);
            self.last_publish = Instant::now();
            let _ = self.wake.try_send(());
        }
    }

    /// Display size of the part of the picture that is shown (all of it, or the crop).
    fn shown_size(&self) -> Option<(u32, u32)> {
        Some(cropped_size(self.display_size()?, self.crop))
    }

    fn target_size(&self) -> Option<(u32, u32)> {
        Some(output_size(self.shown_size()?, self.viewport, self.rotation))
    }

    fn ensure_targets(&mut self, width: u32, height: u32) -> windows::core::Result<()> {
        if self.targets.as_ref().is_some_and(|t| t.width == width && t.height == height) {
            return Ok(());
        }
        self.targets = None;
        self.targets = Some(self.make_targets(width, height)?);
        Ok(())
    }

    fn make_targets(&self, width: u32, height: u32) -> windows::core::Result<Targets> {
        let render_target = on_card::create_target(&self.graphics.device, width, height)?;
        let staging = on_card::create_staging(&self.graphics.device, width, height)?;
        Ok(Targets { width, height, render_target, staging })
    }

    /// Hands the current frame to the window, for the first time or `again`. False when
    /// there is none to be had now.
    fn show_frame(&mut self, again: bool) -> bool {
        /// Frames that a texture of the window's refuses before it is left at that.
        const REFUSED: u32 = 3;
        let on_card = self.on_card && self.graphics.hardware;
        if on_card {
            match self.leave_frame() {
                Some(Ok(Some(_))) if again && self.went_blank() => {
                    self.redraw = true;
                    return false;
                }
                Some(Ok(Some(frame))) => {
                    (self.refused, self.targets) = (0, None);
                    self.shared.put_card(frame);
                    return true;
                }
                Some(Ok(None)) => {
                    // The window is late. Paused, no other frame would come.
                    self.redraw = true;
                    return false;
                }
                Some(Err(_)) => self.keep_on_card(false),
                // No frame, or none that can be drawn there: the other way tells.
                None => {}
            }
        }
        let Some(frame) = self.read_frame() else { return false };
        if again && self.went_blank() {
            self.redraw = true;
            return false;
        }
        if on_card && self.on_card {
            self.refused += 1;
            if self.refused >= REFUSED {
                self.keep_on_card(false);
            }
        }
        self.shared.put_frame(frame);
        true
    }

    /// The current frame in a texture the window can open.
    fn leave_frame(&mut self) -> Option<windows::core::Result<Option<CardFrame>>> {
        let size = self.target_size()?;
        // Borrowed apart: the engine draws while the textures are in use.
        let (engine, crop) = (&self.engine, self.crop);
        let draw = |texture: &ID3D11Texture2D| draw(engine, texture, size, crop);
        self.textures.leave(&self.graphics.context, size, self.rotation, draw)
    }

    fn keep_on_card(&mut self, yes: bool) {
        self.on_card = yes;
        self.refused = 0;
        self.targets = None;
        self.textures.clear();
    }

    fn read_frame(&mut self) -> Option<Frame> {
        let (w, h) = self.target_size()?;
        self.ensure_targets(w, h).ok()?;
        self.transfer(self.targets.as_ref()?)
    }

    /// The frame on screen at the video's own size (cropped like the view), for
    /// saving. Textures this size are only needed once, so they aren't kept.
    fn capture(&mut self) -> Option<Frame> {
        if !self.has_frame {
            return None;
        }
        let (w, h) = self.shown_size()?;
        let targets = self.make_targets(w, h).ok()?;
        self.transfer(&targets)
    }

    /// Draws the current frame into `targets` and reads it back, turned.
    fn transfer(&self, targets: &Targets) -> Option<Frame> {
        let (w, h) = (targets.width, targets.height);
        draw(&self.engine, &targets.render_target, (w, h), self.crop)?;
        let mut frame = unsafe {
            self.graphics.context.CopyResource(&targets.staging, &targets.render_target);
            on_card::read_back(&self.graphics.context, &targets.staging, w, h, self.rotation)?
        };
        let fix = self.fix_alpha.get().unwrap_or_else(|| frame.data.get(3).is_some_and(|&a| a == 0));
        self.fix_alpha.set(Some(fix));
        if fix {
            for px in frame.data.chunks_exact_mut(4) {
                px[3] = 255;
            }
        }
        Some(frame)
    }

    fn shutdown(&mut self) {
        unsafe {
            let _ = self.engine.Shutdown();
        }
    }
}

/// Draws the engine's current frame, or `crop` of it, into a texture of that size.
fn draw(engine: &IMFMediaEngineEx, into: &ID3D11Texture2D, (w, h): (u32, u32), crop: Option<Region>) -> Option<()> {
    let dst = RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 };
    let border = MFARGB { rgbBlue: 0, rgbGreen: 0, rgbRed: 0, rgbAlpha: 255 };
    // The source rect crops on the GPU, in the picture's own orientation.
    let src = crop.map(|c| MFVideoNormalizedRect { left: c.left, top: c.top, right: c.right, bottom: c.bottom });
    let src = src.as_ref().map(|s| s as *const _);
    unsafe { engine.TransferVideoFrame(into, src, &dst, Some(&border)) }.ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_set_before_the_first_file_is_kept_for_it() {
        let (tx, rx) = mpsc::channel();
        let send = |cmd| tx.send(Msg::Cmd(cmd)).unwrap();
        send(Command::SetVolume(0.5));
        send(Command::SetMuted(true));
        send(Command::LeaveOnCard(true));
        send(Command::SetViewport(800, 600));
        // About a file, and there is none.
        send(Command::Play);
        send(Command::SeekBy(5.0));
        let (reply, answer) = flume::bounded(1);
        send(Command::Capture(reply));
        // Only the last counts.
        send(Command::SetViewport(1280, 720));
        send(Command::SetVolume(0.25));
        send(Command::SetRate(2.0));
        send(Command::Open("film.mp4".into()));
        send(Command::Pause);
        let kept = wait_for_file(&rx).expect("a file");
        let kept: Vec<_> = kept.iter().map(|cmd| format!("{cmd:?}")).collect();
        let wanted =
            ["SetMuted(true)", "LeaveOnCard(true)", "SetViewport(1280, 720)", "SetVolume(0.25)", "SetRate(2.0)", "Open(\"film.mp4\")"];
        assert_eq!(kept, wanted);
        assert!(answer.recv().is_err(), "whoever waits for a frame is told there is none");
        assert!(matches!(rx.try_recv(), Ok(Msg::Cmd(Command::Pause))), "what comes after the file is left for the engine");
    }

    #[test]
    fn without_a_file_there_is_no_engine() {
        let (tx, rx) = mpsc::channel();
        tx.send(Msg::Cmd(Command::SetVolume(0.5))).unwrap();
        tx.send(Msg::Quit).unwrap();
        assert!(wait_for_file(&rx).is_none());
        drop(tx);
        assert!(wait_for_file(&rx).is_none(), "the window is gone");
    }

    #[test]
    fn rests_once_after_a_while_without_drawing() {
        let mut rest = Rest::default();
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        assert!(!rest.is_due(true, at(0)));
        assert!(!rest.is_due(true, at(9)));
        assert!(rest.is_due(true, at(10)));
        assert!(!rest.is_due(true, at(60)), "once is enough");
        // Something is drawn, and it begins again.
        assert!(!rest.is_due(false, at(61)));
        assert!(!rest.is_due(true, at(62)));
        assert!(!rest.is_due(true, at(71)));
        assert!(rest.is_due(true, at(72)));
    }
}
