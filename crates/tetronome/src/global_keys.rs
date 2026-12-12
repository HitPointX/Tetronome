//! Keyboard input while another app is focused: the interaction modifier for
//! the click-through overlay, and modifier+hold-Esc to quit.
//!
//! Off by default, because a global keyboard hook plus an always-on-top
//! overlay is a textbook cheat-tool signature. When on, the backend depends
//! on the platform, and `GlobalKeys::summary` says plainly what was obtained:
//!
//! - X11, Windows, macOS: key state is *polled*. Nothing is grabbed or
//!   swallowed, so the user's game still sees every key.
//! - Wayland: there is no protocol for reading keys globally. The quit
//!   shortcut goes through the desktop portal's GlobalShortcuts (the
//!   compositor owns that combination); a held modifier cannot be seen, so
//!   overlay interaction falls back to the handle.

use tetronome_core::hotkeys::{Keys, Modifier};

/// What the backend could observe this frame. `None` means "cannot know",
/// not "not held".
#[derive(Clone, Copy, Debug, Default)]
pub struct Sample {
    pub modifier: Option<bool>,
    pub quit_combo: Option<bool>,
}

/// Status changes from a backend that sets up asynchronously (the portal).
#[derive(Clone, Debug)]
pub enum Status {
    Ready(String),
    Failed(String),
}

pub struct GlobalKeys {
    backend: Backend,
    summary: String,
}

enum Backend {
    Poll(poll::Poller),
    #[cfg(target_os = "linux")]
    Portal(portal::Portal),
}

impl GlobalKeys {
    /// Start the best backend for this platform. `video_driver` is SDL's
    /// ("wayland", "x11", ...), or `None` without a window.
    pub fn start(video_driver: Option<&str>, modifier: Modifier) -> Result<Self, String> {
        #[cfg(target_os = "linux")]
        {
            let wayland = match video_driver {
                Some(d) => d == "wayland",
                None => std::env::var_os("WAYLAND_DISPLAY").is_some(),
            };
            if wayland {
                // XWayland key state only updates while an X window is
                // focused, so polling it here would silently lie.
                let portal = portal::Portal::start(modifier);
                return Ok(Self {
                    backend: Backend::Portal(portal),
                    summary: format!(
                        "desktop portal: approve the shortcut in the system dialog, then hold {}+Esc 3 s to quit. \
                         Wayland cannot report a held modifier, so use the overlay handle",
                        modifier.label()
                    ),
                });
            }
        }
        let _ = video_driver;
        let poller = poll::Poller::new()?;
        let summary = format!(
            "{}: hold {} to use the overlay, {}+Esc 3 s to quit. Keys are read, never blocked",
            poller.name(),
            modifier.label(),
            modifier.label()
        );
        Ok(Self { backend: Backend::Poll(poller), summary })
    }

    pub fn summary(&self) -> &str {
        &self.summary
    }

    pub fn sample(&mut self, modifier: Modifier) -> Sample {
        match &mut self.backend {
            Backend::Poll(p) => {
                let k = p.keys();
                let held = modifier.held(&k);
                Sample { modifier: Some(held), quit_combo: Some(held && k.esc) }
            }
            #[cfg(target_os = "linux")]
            Backend::Portal(p) => Sample { modifier: None, quit_combo: Some(p.pressed()) },
        }
    }

    /// Asynchronous status updates (portal approval or failure).
    pub fn status(&mut self) -> Vec<Status> {
        match &mut self.backend {
            Backend::Poll(_) => Vec::new(),
            #[cfg(target_os = "linux")]
            Backend::Portal(p) => p.status.try_iter().collect(),
        }
    }

    /// Whether changing the modifier needs a restart (the portal binds a
    /// fixed trigger; polling reads the modifier fresh each frame).
    pub fn binds_modifier(&self) -> bool {
        match self.backend {
            Backend::Poll(_) => false,
            #[cfg(target_os = "linux")]
            Backend::Portal(_) => true,
        }
    }
}

mod poll {
    use super::Keys;

    pub enum Poller {
        #[cfg(target_os = "linux")]
        X11(x11::Keymap),
        #[cfg(windows)]
        Windows,
        #[cfg(target_os = "macos")]
        Mac,
    }

    impl Poller {
        pub fn new() -> Result<Self, String> {
            #[cfg(target_os = "linux")]
            return x11::Keymap::open().map(Poller::X11);
            #[cfg(windows)]
            return Ok(Poller::Windows);
            #[cfg(target_os = "macos")]
            return mac::check_permission().map(|()| Poller::Mac);
            #[allow(unreachable_code)]
            Err("global keys are not implemented on this platform".into())
        }

        pub fn name(&self) -> &'static str {
            match self {
                #[cfg(target_os = "linux")]
                Poller::X11(_) => "X11",
                #[cfg(windows)]
                Poller::Windows => "Windows",
                #[cfg(target_os = "macos")]
                Poller::Mac => "macOS",
            }
        }

        pub fn keys(&mut self) -> Keys {
            match self {
                #[cfg(target_os = "linux")]
                Poller::X11(k) => k.keys(),
                #[cfg(windows)]
                Poller::Windows => windows::keys(),
                #[cfg(target_os = "macos")]
                Poller::Mac => mac::keys(),
            }
        }
    }

    #[cfg(target_os = "linux")]
    mod x11 {
        use std::ffi::{c_char, c_int, c_void};

        use super::Keys;
        use crate::dl::Lib;

        type OpenDisplay = unsafe extern "C" fn(*const c_char) -> *mut c_void;
        type QueryKeymap = unsafe extern "C" fn(*mut c_void, *mut [c_char; 32]) -> c_int;
        type KeysymToKeycode = unsafe extern "C" fn(*mut c_void, u64) -> u8;

        // Keysyms from X11/keysymdef.h.
        const XK_ESCAPE: u64 = 0xff1b;
        const XK_SHIFT: [u64; 2] = [0xffe1, 0xffe2];
        const XK_CONTROL: [u64; 2] = [0xffe3, 0xffe4];
        const XK_ALT: [u64; 2] = [0xffe9, 0xffea];

        /// Polls the global key map on our own X connection. `XQueryKeymap`
        /// reports keys regardless of focus and grabs nothing.
        pub struct Keymap {
            display: *mut c_void,
            query: QueryKeymap,
            esc: u8,
            shift: [u8; 2],
            ctrl: [u8; 2],
            alt: [u8; 2],
        }

        impl Keymap {
            pub fn open() -> Result<Self, String> {
                let lib = Lib::open("libX11.so.6")?;
                // SAFETY: signatures from Xlib.h; the display is ours and
                // lives for the process.
                unsafe {
                    let open: OpenDisplay = lib.sym("XOpenDisplay")?;
                    let query: QueryKeymap = lib.sym("XQueryKeymap")?;
                    let to_code: KeysymToKeycode = lib.sym("XKeysymToKeycode")?;
                    let display = open(std::ptr::null());
                    if display.is_null() {
                        return Err("cannot connect to the X server".into());
                    }
                    let pair = |k: [u64; 2]| [to_code(display, k[0]), to_code(display, k[1])];
                    Ok(Self {
                        display,
                        query,
                        esc: to_code(display, XK_ESCAPE),
                        shift: pair(XK_SHIFT),
                        ctrl: pair(XK_CONTROL),
                        alt: pair(XK_ALT),
                    })
                }
            }

            pub fn keys(&mut self) -> Keys {
                let mut map = [0 as c_char; 32];
                // SAFETY: live display; `map` is the 32-byte buffer Xlib fills.
                unsafe { (self.query)(self.display, &mut map) };
                let down = |code: u8| code != 0 && (map[code as usize / 8] as u8) & (1 << (code % 8)) != 0;
                Keys {
                    shift: self.shift.iter().any(|&c| down(c)),
                    ctrl: self.ctrl.iter().any(|&c| down(c)),
                    alt: self.alt.iter().any(|&c| down(c)),
                    esc: down(self.esc),
                }
            }
        }
    }

    #[cfg(windows)]
    mod windows {
        use super::Keys;

        #[link(name = "user32")]
        unsafe extern "system" {
            fn GetAsyncKeyState(vkey: i32) -> i16;
        }

        const VK_SHIFT: i32 = 0x10;
        const VK_CONTROL: i32 = 0x11;
        const VK_MENU: i32 = 0x12;
        const VK_ESCAPE: i32 = 0x1b;

        /// Reads key state without a hook; nothing is intercepted.
        pub fn keys() -> Keys {
            // SAFETY: plain query; the high bit means "down now".
            let down = |vk| unsafe { GetAsyncKeyState(vk) } as u16 & 0x8000 != 0;
            Keys { shift: down(VK_SHIFT), ctrl: down(VK_CONTROL), alt: down(VK_MENU), esc: down(VK_ESCAPE) }
        }
    }

    #[cfg(target_os = "macos")]
    mod mac {
        use super::Keys;

        #[link(name = "CoreGraphics", kind = "framework")]
        unsafe extern "C" {
            fn CGEventSourceKeyState(state: i32, key: u16) -> bool;
            fn CGPreflightListenEventAccess() -> bool;
            fn CGRequestListenEventAccess() -> bool;
        }

        const COMBINED_SESSION_STATE: i32 = 0;
        // Virtual key codes from HIToolbox/Events.h.
        const ESCAPE: u16 = 53;
        const SHIFT: [u16; 2] = [56, 60];
        const CONTROL: [u16; 2] = [59, 62];
        const OPTION: [u16; 2] = [58, 61];

        /// Reading other apps' keys needs the Input Monitoring permission.
        /// Ask once; the user grants it in System Settings.
        pub fn check_permission() -> Result<(), String> {
            // SAFETY: plain permission queries.
            unsafe {
                if CGPreflightListenEventAccess() {
                    return Ok(());
                }
                CGRequestListenEventAccess();
            }
            Err("needs Input Monitoring permission: allow Tetronome in System Settings > Privacy & Security, \
                 then turn global keys on again"
                .into())
        }

        pub fn keys() -> Keys {
            // SAFETY: plain state query.
            let down = |k: u16| unsafe { CGEventSourceKeyState(COMBINED_SESSION_STATE, k) };
            Keys {
                shift: SHIFT.into_iter().any(down),
                ctrl: CONTROL.into_iter().any(down),
                alt: OPTION.into_iter().any(down),
                esc: down(ESCAPE),
            }
        }
    }
}

#[cfg(target_os = "linux")]
mod portal {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::sync::{Arc, Mutex};

    use tetronome_core::hotkeys::Modifier;
    use zbus::blocking::{Connection, Proxy};
    use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};

    use super::Status;

    const DEST: &str = "org.freedesktop.portal.Desktop";
    const PATH: &str = "/org/freedesktop/portal/desktop";
    const SHORTCUTS: &str = "org.freedesktop.portal.GlobalShortcuts";
    const APP_ID: &str = "io.github.tetronome";
    const SHORTCUT_ID: &str = "quit";

    /// The live session, so dropping the portal can close it and the old
    /// binding does not linger next to a new one.
    type Session = Arc<Mutex<Option<(Connection, OwnedObjectPath)>>>;

    pub struct Portal {
        pressed: Arc<AtomicBool>,
        session: Session,
        pub status: Receiver<Status>,
    }

    impl Drop for Portal {
        fn drop(&mut self) {
            let taken = self.session.lock().map(|mut s| s.take()).unwrap_or(None);
            if let Some((conn, path)) = taken
                && let Ok(session) = Proxy::new(&conn, DEST, path.as_str(), "org.freedesktop.portal.Session")
            {
                let _ = session.call_method("Close", &());
            }
        }
    }

    impl Portal {
        /// Bind the quit shortcut on a background thread: binding shows a
        /// system dialog and blocks until the user answers.
        pub fn start(modifier: Modifier) -> Self {
            let pressed = Arc::new(AtomicBool::new(false));
            let (tx, status) = mpsc::channel();
            let session: Session = Arc::default();
            let (p, s) = (pressed.clone(), session.clone());
            let trigger = modifier.portal_trigger();
            let _ = std::thread::Builder::new().name("tetronome-portal".into()).spawn(move || {
                if let Err(e) = run(trigger, &p, &s, &tx) {
                    let _ = tx.send(Status::Failed(e));
                }
            });
            Self { pressed, session, status }
        }

        /// Whether the quit combination is currently held, per the portal's
        /// Activated/Deactivated signals.
        pub fn pressed(&self) -> bool {
            self.pressed.load(Ordering::Relaxed)
        }
    }

    fn err(e: impl std::fmt::Display) -> String {
        format!("desktop portal: {e}")
    }

    /// Call a portal method that answers through a Request object's
    /// Response signal. Subscribes before calling, so the answer cannot be
    /// missed.
    fn request(
        conn: &Connection,
        token: &str,
        call: impl FnOnce() -> zbus::Result<zbus::Message>,
    ) -> Result<HashMap<String, OwnedValue>, String> {
        let sender = conn.unique_name().ok_or_else(|| err("no bus name"))?;
        let sender = sender.trim_start_matches(':').replace('.', "_");
        let path = format!("{PATH}/request/{sender}/{token}");
        let req = Proxy::new(conn, DEST, path.as_str(), "org.freedesktop.portal.Request").map_err(err)?;
        let mut responses = req.receive_signal("Response").map_err(err)?;
        call().map_err(err)?;
        let msg = responses.next().ok_or_else(|| err("no response"))?;
        let (code, results): (u32, HashMap<String, OwnedValue>) = msg.body().deserialize().map_err(err)?;
        match code {
            0 => Ok(results),
            1 => Err(err("the shortcut was declined")),
            _ => Err(err("the request failed")),
        }
    }

    fn run(trigger: &str, pressed: &AtomicBool, live: &Session, tx: &Sender<Status>) -> Result<(), String> {
        let conn = Connection::session().map_err(err)?;
        // Unsandboxed apps have no app id; name ourselves so the system
        // dialog and settings show "Tetronome". Older portals lack this.
        if let Ok(registry) = Proxy::new(&conn, DEST, PATH, "org.freedesktop.host.portal.Registry") {
            let _ = registry.call_method("Register", &(APP_ID, HashMap::<&str, Value>::new()));
        }
        let shortcuts = Proxy::new(&conn, DEST, PATH, SHORTCUTS).map_err(err)?;

        // Unique per session: a re-bind after a modifier change must not
        // collide with the previous session's handles.
        static SEQ: AtomicU32 = AtomicU32::new(0);
        let token = format!("tetronome_{}_{}", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed));
        let results = request(&conn, &format!("{token}_s"), || {
            let opts: HashMap<&str, Value> = HashMap::from([
                ("handle_token", Value::from(format!("{token}_s"))),
                ("session_handle_token", Value::from(token.clone())),
            ]);
            shortcuts.call_method("CreateSession", &(opts,))
        })?;
        let session: OwnedObjectPath = match results.get("session_handle").map(|v| &**v) {
            Some(Value::Str(s)) => ObjectPath::try_from(s.as_str()).map_err(err)?.into(),
            Some(Value::ObjectPath(p)) => p.clone().into(),
            _ => return Err(err("no session handle")),
        };
        if let Ok(mut l) = live.lock() {
            *l = Some((conn.clone(), session.clone()));
        }

        let bound = request(&conn, &format!("{token}_b"), || {
            let props: HashMap<&str, Value> = HashMap::from([
                ("description", Value::from("Quit Tetronome (hold for 3 seconds)")),
                ("preferred_trigger", Value::from(trigger)),
            ]);
            let opts: HashMap<&str, Value> = HashMap::from([("handle_token", Value::from(format!("{token}_b")))]);
            shortcuts.call_method("BindShortcuts", &(&session, vec![(SHORTCUT_ID, props)], "", opts))
        })?;
        let description = bound
            .get("shortcuts")
            .and_then(|v| <Vec<(String, HashMap<String, OwnedValue>)>>::try_from(v.try_clone().ok()?).ok())
            .and_then(|list| list.into_iter().find(|(id, _)| id == SHORTCUT_ID))
            .and_then(|(_, p)| p.get("trigger_description").and_then(|d| String::try_from(d.try_clone().ok()?).ok()))
            .filter(|d| !d.is_empty())
            .unwrap_or_else(|| trigger.to_string());
        let _ = tx.send(Status::Ready(description));

        for msg in shortcuts.receive_all_signals().map_err(err)? {
            let member = msg.header().member().map(|m| m.to_string());
            let Ok((_, id, _, _)) =
                msg.body().deserialize::<(OwnedObjectPath, String, u64, HashMap<String, OwnedValue>)>()
            else {
                continue;
            };
            if id != SHORTCUT_ID {
                continue;
            }
            match member.as_deref() {
                Some("Activated") => pressed.store(true, Ordering::Relaxed),
                Some("Deactivated") => pressed.store(false, Ordering::Relaxed),
                _ => {}
            }
        }
        Err(err("the portal connection closed"))
    }
}
