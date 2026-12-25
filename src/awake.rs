//! Keeps the screen on while a video plays: nobody touches the mouse during a
//! film, and the system takes that for nobody being there.
//!
//! Each player asks for itself, so one window that pauses doesn't let the screen
//! go off over another that plays. Whatever ends the asking (a pause, the end, a
//! closed window, a crash) gives the screen back to the system.

/// One player's wish. Dropping it takes the wish back.
#[derive(Default)]
pub struct Awake {
    held: Option<system::Hold>,
    wanted: bool,
}

impl Awake {
    /// Keeps the screen on, or lets it go. Cheap to call again with the same.
    pub fn set(&mut self, on: bool) {
        if self.wanted == on {
            return;
        }
        self.wanted = on;
        // A system that refuses isn't asked again until the next time it plays.
        self.held = if on { system::Hold::new() } else { None };
    }
}

/// What the system shows as the reason, where it does.
const WHY: &str = "Playing a video";

/// A power request, as `powercfg /requests` lists them.
#[cfg(windows)]
mod system {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::Power::{
        POWER_REQUEST_TYPE, PowerClearRequest, PowerCreateRequest, PowerRequestDisplayRequired, PowerRequestSystemRequired,
        PowerSetRequest,
    };
    use windows::Win32::System::SystemServices::POWER_REQUEST_CONTEXT_VERSION;
    use windows::Win32::System::Threading::{POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0};
    use windows::core::{HSTRING, PWSTR};

    /// The screen, and the computer with it.
    const BOTH: [POWER_REQUEST_TYPE; 2] = [PowerRequestDisplayRequired, PowerRequestSystemRequired];

    pub struct Hold(HANDLE);

    impl Hold {
        pub fn new() -> Option<Hold> {
            let why = HSTRING::from(super::WHY);
            let context = REASON_CONTEXT {
                Version: POWER_REQUEST_CONTEXT_VERSION,
                Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
                Reason: REASON_CONTEXT_0 { SimpleReasonString: PWSTR(why.as_ptr().cast_mut()) },
            };
            // SAFETY: the text is only read, and copied before this returns.
            let hold = Hold(unsafe { PowerCreateRequest(&context) }.ok()?);
            // SAFETY: a request just made.
            let asked = BOTH.map(|what| unsafe { PowerSetRequest(hold.0, what) }.is_ok());
            asked[0].then_some(hold)
        }
    }

    impl Drop for Hold {
        fn drop(&mut self) {
            // SAFETY: the request made in `new`, closed once.
            unsafe {
                for what in BOTH {
                    let _ = PowerClearRequest(self.0, what);
                }
                let _ = CloseHandle(self.0);
            }
        }
    }
}

/// An activity, as `pmset -g assertions` lists them.
#[cfg(target_os = "macos")]
mod system {
    use objc2::rc::Retained;
    use objc2::runtime::{NSObjectProtocol, ProtocolObject};
    use objc2_foundation::{NSActivityOptions, NSProcessInfo, NSString};

    pub struct Hold(Retained<ProtocolObject<dyn NSObjectProtocol>>);

    impl Hold {
        pub fn new() -> Option<Hold> {
            let what = NSActivityOptions::IdleDisplaySleepDisabled | NSActivityOptions::IdleSystemSleepDisabled;
            let why = NSString::from_str(super::WHY);
            Some(Hold(NSProcessInfo::processInfo().beginActivityWithOptions_reason(what, &why)))
        }
    }

    impl Drop for Hold {
        fn drop(&mut self) {
            // SAFETY: the activity begun in `new`, ended once.
            unsafe { NSProcessInfo::processInfo().endActivity(&self.0) };
        }
    }
}

/// The desktop's own service for it, or else its portal (GNOME and KDE have
/// both). Either ends the wish when the connection it came over closes.
#[cfg(target_os = "linux")]
mod system {
    use std::collections::HashMap;
    use std::sync::mpsc::{Sender, channel};

    use zbus::blocking::Connection;
    use zbus::zvariant::Value;

    /// Dropping it ends the thread below, and the connection with it.
    pub struct Hold(#[allow(dead_code)] Sender<()>);

    impl Hold {
        /// On a thread of its own: a desktop can take its time to answer.
        pub fn new() -> Option<Hold> {
            let (hold, held) = channel::<()>();
            std::thread::Builder::new()
                .name("reel-awake".into())
                .spawn(move || {
                    let Some(bus) = Connection::session().ok().filter(ask) else { return };
                    // Nothing is ever sent: this waits for the other end to go.
                    let _ = held.recv();
                    let _ = bus.close();
                })
                .ok()?;
            Some(Hold(hold))
        }
    }

    fn ask(bus: &Connection) -> bool {
        const SAVER: &str = "org.freedesktop.ScreenSaver";
        const PORTAL: &str = "org.freedesktop.portal.Desktop";
        /// Don't take the session for idle.
        const IDLE: u32 = 8;
        let saver = bus.call_method(Some(SAVER), "/org/freedesktop/ScreenSaver", Some(SAVER), "Inhibit", &("Reel", super::WHY));
        saver.is_ok() || {
            let options = HashMap::from([("reason", Value::from(super::WHY))]);
            let inhibit = Some("org.freedesktop.portal.Inhibit");
            let path = "/org/freedesktop/portal/desktop";
            bus.call_method(Some(PORTAL), path, inhibit, "Inhibit", &("", IDLE, options)).is_ok()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Awake;

    #[test]
    fn asked_for_and_let_go() {
        let mut awake = Awake::default();
        awake.set(true);
        assert!(awake.held.is_some());
        awake.set(true);
        awake.set(false);
        assert!(awake.held.is_none());
    }
}
