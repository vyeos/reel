//! Headless check of the playback engine against the clip from `make_test_video`.
//!
//! cargo run --example engine_probe -- test.mp4

#[allow(dead_code)]
#[path = "../src/crop.rs"]
mod crop;
#[allow(dead_code)]
#[path = "../src/engine/mod.rs"]
mod engine;
#[allow(dead_code)]
#[path = "../src/media/mod.rs"]
mod media;

use std::time::{Duration, Instant};

use engine::{Command, Engine, Frame, Status};

fn main() {
    let path = std::env::args().nth(1).expect("usage: engine_probe <file>");
    let (tx, rx) = flume::bounded(1);
    let engine = Engine::spawn(tx);
    engine.send(Command::SetMuted(true));
    engine.send(Command::Open(path.into()));

    let wait_frame = |what: &str, pred: &dyn Fn(&Frame) -> bool| -> Frame {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            let _ = rx.recv_timeout(Duration::from_millis(100));
            if let Some(f) = engine.take_frame() {
                if pred(&f) {
                    return f;
                }
            }
        }
        panic!("timed out waiting for: {what}");
    };
    let px = |f: &Frame, x: u32, y: u32| {
        let i = ((y * f.width + x) * 4) as usize;
        let d = &f.data[i..i + 4];
        (d[2], d[1], d[0], d[3]) // BGRA -> (r, g, b, a)
    };
    let is_orange = |c: (u8, u8, u8, u8)| c.0 > 200 && (100..170).contains(&c.1) && c.2 < 100 && c.3 == 255;
    // The sweeping white bar can cover any single point of the marker, so sample a few.
    let marker_at = |f: &Frame, pts: &[(u32, u32)]| pts.iter().any(|&(x, y)| is_orange(px(f, x, y)));

    let f = wait_frame("first frame", &|_| true);
    let s = engine.shared.state.lock().unwrap().clone();
    println!("status={:?} duration={:.2}s video={:?} fps={:.3} frame={}x{}", s.status, s.duration, s.video_size, s.frame_rate, f.width, f.height);
    assert!((s.frame_rate - 30.0).abs() < 0.01, "frame rate {}", s.frame_rate);
    assert_eq!(s.status, Status::Ready);
    assert_eq!((f.width, f.height), (1280, 720));
    assert!(marker_at(&f, &[(20, 20), (80, 40), (140, 70)]), "top-left marker should be orange");
    println!("ok  native frame, BGRA colors and opaque alpha");

    std::thread::sleep(Duration::from_millis(1500));
    let pos = engine.shared.state.lock().unwrap().position;
    println!("ok  clock advancing: {pos:.2}s after ~1.5s");
    assert!(pos > 0.8);

    engine.send(Command::SetViewport(640, 360));
    let f = wait_frame("scaled frame", &|f| f.width == 640);
    assert_eq!(f.height, 360);
    println!("ok  decoder scales to viewport: {}x{}", f.width, f.height);

    engine.send(Command::SetRotation(90));
    let f = wait_frame("rotated frame", &|f| f.width < f.height);
    println!("    rotated frame {}x{}", f.width, f.height);
    let w = f.width;
    assert!(marker_at(&f, &[(w - 5, 5), (w - 12, 20), (w - 20, 38)]), "after 90 deg cw the marker should be top-right");
    println!("ok  rotation 90 cw (marker moved to top-right)");

    // A capture is full size whatever the viewport, and turned like the view.
    let (reply, answer) = flume::bounded(1);
    engine.send(Command::Capture(reply));
    let f = answer.recv_timeout(Duration::from_secs(5)).expect("no captured frame");
    assert_eq!((f.width, f.height), (720, 1280));
    assert!(marker_at(&f, &[(f.width - 10, 10), (f.width - 30, 50)]), "the capture should be turned too");
    println!("ok  capture at full size, rotated: {}x{}", f.width, f.height);
    engine.send(Command::SetRotation(0));
    engine.send(Command::SetViewport(0, 0));

    engine.send(Command::Pause);
    engine.send(Command::Seek { to: 12.0, fast: false });
    std::thread::sleep(Duration::from_millis(600));
    let s = engine.shared.state.lock().unwrap().clone();
    println!("ok? seek while paused -> position {:.2}s paused={}", s.position, s.paused);
    assert!((s.position - 12.0).abs() < 0.2 && s.paused);

    engine.send(Command::SetRate(2.0));
    engine.send(Command::Play);
    std::thread::sleep(Duration::from_millis(1000));
    let p2 = engine.shared.state.lock().unwrap().position;
    println!("ok? 2x speed: advanced {:.2}s in 1.0s", p2 - 12.0);
    assert!(p2 - 12.0 > 1.5);

    // Count delivered frames for a second at 1x.
    engine.send(Command::SetRate(1.0));
    engine.send(Command::Seek { to: 2.0, fast: false });
    std::thread::sleep(Duration::from_millis(300));
    let start = Instant::now();
    let mut frames = 0;
    while start.elapsed() < Duration::from_secs(2) {
        let _ = rx.recv_timeout(Duration::from_millis(50));
        if engine.take_frame().is_some() {
            frames += 1;
        }
    }
    println!("ok? delivered {:.1} fps for a 30 fps clip", frames as f32 / 2.0);
    assert!(frames >= 50);

    drop(engine);
    println!("all checks passed");
}
