//! Tetronome: the needle board plus audio and rumble cues. Everything is
//! reachable from the right-click menu (or Menu key / Shift+F10); typed
//! terminal commands remain as a calibration console until the calibration
//! screen exists.
//!
//! Calibration: run, hold the pad, and nudge `h+`/`h-` until the click and
//! the buzz land together; `v+`/`v-` until the needle hits the extreme as
//! the click is heard.

use std::process::ExitCode;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use sdl3::event::{Event, WindowEvent};
use sdl3::keyboard::{Keycode, Mod};
use sdl3::mouse::MouseButton;
use sdl3::render::WindowCanvas;
use sdl3::sys;
use tetronome::audio::{Engine, EngineEvent};
use tetronome::config;
use tetronome::global_keys::{GlobalKeys, Status};
use tetronome::haptics::{self, Haptics};
use tetronome::inhibit::Inhibitor;
use tetronome::render::BoardRenderer;
use tetronome::window::{CursorKind, MainWindow};
use tetronome_core::board::{self, CloseButton, HapticsState, Needle, Region, Scene, format_elapsed, needle_at};
use tetronome_core::counter::format_count;
use tetronome_core::hotkeys::{Hold, Keys, QuitHold};
use tetronome_core::menu::{self, Action, Menu, Page};
use tetronome_core::mesh::Rect;
use tetronome_core::settings::Settings;
use tetronome_core::stats::RunningStats;
use tetronome_core::timeline::estimate_audio_ms;
use tetronome_core::{Interval, Offsets, Strike, Tick};

const HELP: &str = "\
window: click the board or press Space to start/stop; right-click, Menu key
or Shift+F10 for the menu; H toggles haptics, M toggles audio, 1-9 and 0 set
the interval. Drag the top strip to move the window. Hold Shift+Esc (or the
chosen modifier) for 3 s to quit; with Global keys on, that works from any app.

terminal commands (type and press Enter):
  <Enter>        start / stop
  1 .. 10        set interval in seconds (applies at the next strike)
  r              reset tick counter
  t              test rumble (left motor, then right)
  h+ h- [ms]     nudge haptic offset (fire rumble earlier / later), default 5 ms
  a+ a- [ms]     nudge audio latency estimate, default 5 ms
  v+ v- [ms]     nudge display latency estimate, default 5 ms
  audio          toggle audio cue
  rumble         toggle haptic cue
  i              calibration readout
  ?              this help
  q              quit";

/// Pointer travel (in window points) beyond which a press is a drag, not a
/// click, so moving the window never toggles the metronome.
const CLICK_SLOP: f32 = 4.0;
/// Notices stay up for this long plus time to read longer text.
const NOTICE_FOR: Duration = Duration::from_secs(5);
const NOTICE_PER_CHAR: Duration = Duration::from_millis(40);

fn main() -> ExitCode {
    let mut interval = None;
    let mut headless = false;
    let mut capture = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--headless" => headless = true,
            // Dev aid: save this app's own frame (never the desktop) after SECS.
            "--capture" => {
                let secs = args.next().and_then(|s| s.parse::<f64>().ok());
                let path = args.next();
                match (secs, path) {
                    (Some(secs), Some(path)) => capture = Some((Duration::from_secs_f64(secs), path)),
                    _ => {
                        eprintln!("--capture needs SECS PATH");
                        return ExitCode::FAILURE;
                    }
                }
            }
            a => match a.parse().ok().and_then(Interval::new) {
                Some(i) => interval = Some(i),
                None => {
                    eprintln!("usage: tetronome [--headless] [--capture SECS PATH] [INTERVAL]   (whole seconds, 1-10)");
                    return ExitCode::FAILURE;
                }
            },
        }
    }
    match run(interval, headless, capture) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

#[derive(Default)]
struct Diagnostics {
    last: Option<(Tick, u32, u64)>,
    /// Measured strike-to-strike interval minus nominal, in microseconds.
    interval_error_us: RunningStats,
    last_interval_ns: Option<u64>,
}

impl Diagnostics {
    fn on_tick(&mut self, tick: Tick, sample_rate: u32, wall_ns: u64) {
        if let Some((prev, prev_rate, prev_wall)) = self.last
            && tick.index == prev.index + 1
            && tick.run_index > 0
            && sample_rate == prev_rate
        {
            // Nominal comes from the strike positions, so it is exact even
            // across an interval change.
            let measured = wall_ns - prev_wall;
            let nominal = (tick.position - prev.position) as f64 * 1e9 / sample_rate as f64;
            self.interval_error_us.push((measured as f64 - nominal) / 1e3);
            self.last_interval_ns = Some(measured);
        }
        self.last = Some((tick, sample_rate, wall_ns));
    }
}

/// A left press on the board, waiting to become a click or a drag.
struct Press {
    at: (f32, f32),
    dragging: bool,
}

struct App {
    engine: Engine,
    haptics: Haptics,
    window: Option<MainWindow>,
    settings: Settings,
    /// Audio latency estimated from the device; the saved trim is added on top.
    audio_estimate_ms: f32,
    counter_base: u64,
    /// Strikes the viewer has seen this session; persists across stop/start.
    shown_count: u64,
    diag: Diagnostics,
    locked: bool,
    menu: Option<Menu>,
    /// Item under a left press inside the menu; activates on release.
    menu_press: Option<usize>,
    /// Whether the menu is being driven by the keyboard (page switches then
    /// select the first item, so focus is never lost).
    menu_keyboard: bool,
    close_press: bool,
    press: Option<Press>,
    /// Pointer position while it is over the window.
    hover: Option<(f32, f32)>,
    notice: Option<(String, Instant)>,
    /// Input region last sent, so it is only changed when it must be.
    input_region: Option<Option<Rect>>,
    inhibitor: Inhibitor,
    /// Global keyboard backend, only while the user has opted in.
    global: Option<GlobalKeys>,
    quit_hold: QuitHold,
    quit_progress: Option<f32>,
    /// The interaction modifier is held (globally, or in our focused window).
    modifier_held: bool,
    started: Instant,
    quit: bool,
}

fn run(interval: Option<Interval>, headless: bool, mut capture: Option<(Duration, String)>) -> Result<(), String> {
    let sdl = sdl3::init().map_err(|e| e.to_string())?;
    let audio = sdl.audio().map_err(|e| e.to_string())?;
    let gamepads = sdl.gamepad().map_err(|e| e.to_string())?;
    let mut pump = sdl.event_pump().map_err(|e| e.to_string())?;

    let mut settings = config::load();
    if let Some(i) = interval {
        settings.interval = i;
    }

    let window = if headless {
        None
    } else {
        match MainWindow::open(&sdl) {
            Ok(w) => Some(w),
            Err(e) => {
                println!("no window ({e}); running headless");
                None
            }
        }
    };

    let (tx, rx) = mpsc::sync_channel(64);
    let mut engine = Engine::open(&audio, settings.interval, tx).map_err(|e| e.to_string())?;
    engine.set_muted(!settings.audio);
    let info = engine.info().clone();
    let audio_estimate_ms = estimate_audio_ms(info.buffer_frames, info.sample_rate);
    let offsets = Offsets {
        audio_ms: (audio_estimate_ms + settings.audio_trim_ms).max(0.0),
        haptic_ms: 0.0,
        visual_ms: settings.visual_ms,
    };
    let haptics = Haptics::new(
        gamepads,
        engine.cursor(),
        engine.epoch(),
        haptics::Settings {
            enabled: settings.haptics,
            intensity: 1.0,
            haptic_trim_ms: settings.haptic_trim_ms,
            offsets,
        },
    );

    println!("audio: {} via {} at {} Hz", info.name.as_deref().unwrap_or("default"), info.driver, info.sample_rate);
    print_pad(&haptics);
    println!("\n{HELP}\n\nstopped, interval {} s", settings.interval.seconds());

    let mut app = App {
        engine,
        haptics,
        window,
        settings,
        audio_estimate_ms,
        counter_base: 0,
        shown_count: 0,
        diag: Diagnostics::default(),
        locked: false,
        menu: None,
        menu_press: None,
        menu_keyboard: false,
        close_press: false,
        press: None,
        hover: None,
        notice: None,
        input_region: None,
        inhibitor: Inhibitor::default(),
        global: None,
        quit_hold: QuitHold::default(),
        quit_progress: None,
        modifier_held: false,
        started: Instant::now(),
        quit: false,
    };
    if app.settings.global_keys {
        app.start_global();
    }
    app.check_cues();
    if app.settings.overlay {
        app.apply_overlay();
    }

    let input = spawn_stdin();
    let mut board = BoardRenderer::default();
    let started = Instant::now();

    while !app.quit {
        let events: Vec<Event> = match app.window {
            // Vsync paces the loop when there is a window.
            Some(_) => pump.poll_iter().collect(),
            // Short timeout so SDL services rumble expiry promptly.
            None => pump.wait_event_timeout(Duration::from_millis(10)).into_iter().chain(pump.poll_iter()).collect(),
        };
        for event in events {
            app.on_event(event);
        }
        for event in rx.try_iter() {
            app.on_engine(event);
        }
        while let Ok(line) = input.try_recv() {
            app.on_command(&line);
        }
        app.update_keys();
        app.inhibitor.set(app.engine.clock().is_running());

        if app.window.is_some() {
            let frame_start = Instant::now();
            app.draw(&mut board)?;
            if let Some(w) = app.window.as_mut() {
                if capture.as_ref().is_some_and(|(after, _)| started.elapsed() >= *after)
                    && let Some((_, path)) = capture.take()
                {
                    match save_frame(&w.canvas, &path) {
                        Ok(()) => println!("captured frame to {path}"),
                        Err(e) => println!("capture failed: {e}"),
                    }
                }
                w.canvas.present();
            }
            // If vsync is not blocking (hidden or minimised window), do not spin.
            if frame_start.elapsed() < Duration::from_millis(1) {
                std::thread::sleep(Duration::from_millis(4));
            }
        }
    }
    app.engine.stop();
    Ok(())
}

impl App {
    fn toggle(&mut self) {
        if self.engine.clock().is_running() {
            self.engine.stop();
            println!("stopped");
        } else {
            self.diag.last = None;
            self.engine.start();
        }
    }

    /// Overlay mode is click-through unless the menu is open or the
    /// interaction modifier is held.
    fn click_through(&self) -> bool {
        self.settings.overlay && self.menu.is_none() && !self.modifier_held
    }

    /// Start (or restart) the global keyboard backend and say what it does.
    fn start_global(&mut self) {
        // Drop the old backend first, so a portal session is closed before
        // a new one binds.
        self.global = None;
        let driver = self.window.as_ref().map(|w| w.driver.clone());
        match GlobalKeys::start(driver.as_deref(), self.settings.modifier) {
            Ok(g) => {
                self.notify(format!(
                    "Global keys on ({}). Tetronome reads keys while other apps are focused; some anti-cheat software flags that.",
                    g.summary()
                ));
                self.global = Some(g);
            }
            Err(e) => self.notify(format!("Global keys unavailable: {e}. Shortcuts work while Tetronome is focused.")),
        }
    }

    /// Sample the keyboard: the interaction modifier and the hold-to-quit
    /// combination, from the global backend and from our focused window.
    fn update_keys(&mut self) {
        let modifier = self.settings.modifier;
        let focused = if self.window.is_some() { focused_keys() } else { Keys::default() };
        let (sample, statuses) = match self.global.as_mut() {
            Some(g) => (g.sample(modifier), g.status()),
            None => Default::default(),
        };
        for status in statuses {
            match status {
                Status::Ready(trigger) => self.notify(format!("Quit shortcut ready: hold {trigger} for 3 s")),
                Status::Failed(e) => self.notify(format!("Global quit shortcut unavailable: {e}")),
            }
        }
        self.modifier_held = sample.modifier.unwrap_or(false) || modifier.held(&focused);
        let combo = sample.quit_combo.unwrap_or(false) || (modifier.held(&focused) && focused.esc);
        self.quit_progress = match self.quit_hold.update(self.started.elapsed().as_secs_f64(), combo) {
            Hold::Idle => None,
            Hold::Holding(p) => Some(p),
            Hold::Quit => {
                println!("quit by hold");
                self.quit = true;
                None
            }
        };
    }

    fn save(&mut self) {
        if let Err(e) = config::save(&self.settings) {
            self.notify(format!("Settings not saved: {e}"));
        }
    }

    fn notify(&mut self, text: impl Into<String>) {
        let text = text.into();
        println!("{text}");
        self.notice = Some((text, Instant::now()));
    }

    fn set_interval(&mut self, interval: Interval) {
        self.engine.set_interval(interval);
        self.settings.interval = interval;
        self.save();
        println!("interval {} s", interval.seconds());
    }

    fn toggle_audio(&mut self) {
        self.settings.audio = !self.settings.audio;
        self.engine.set_muted(!self.settings.audio);
        self.save();
        println!("audio cue {}", on_off(self.settings.audio));
        self.check_cues();
    }

    fn toggle_haptics(&mut self) {
        self.settings.haptics = !self.settings.haptics;
        let on = self.settings.haptics;
        self.haptics.update_settings(|s| s.enabled = on);
        self.save();
        if self.haptics.pad().is_some() {
            self.notify(format!("Haptics {}", on_off(on)));
        } else {
            self.notify(format!("Haptics {} (no gamepad attached)", on_off(on)));
        }
        self.check_cues();
    }

    fn toggle_needle(&mut self) {
        self.settings.needle = !self.settings.needle;
        self.save();
        self.notify(format!("Needle {}", on_off(self.settings.needle)));
        self.check_cues();
    }

    /// Each cue toggles independently, which is what makes the three-cue
    /// design accessible; but with all of them off nothing marks the beat.
    fn check_cues(&mut self) {
        let rumble = self.settings.haptics && self.haptics.pad().is_some();
        if !self.settings.audio && !self.settings.needle && !rumble {
            self.notify("All cues are off: nothing marks the beat. Turn on Audio, Haptics or Needle.");
        }
    }

    /// The open menu page's items (the main page when no menu is open).
    fn menu_items(&mut self) -> Vec<menu::Item> {
        let page = self.menu.map(|m| m.page).unwrap_or_default();
        menu::items(&self.menu_model(), page)
    }

    fn show_page(&mut self, page: Page) {
        let n = menu::items(&self.menu_model(), page).len();
        let keyboard = self.menu_keyboard;
        if let Some(m) = self.menu.as_mut() {
            m.show(page, n, keyboard);
        }
    }

    fn menu_model(&mut self) -> menu::Model {
        menu::Model {
            running: self.engine.clock().is_running(),
            interval: self.settings.interval,
            audio: self.settings.audio,
            haptics: self.settings.haptics,
            needle: self.settings.needle,
            has_pad: self.haptics.pad().is_some(),
            locked: self.locked,
            transparency: self.settings.transparency,
            overlay: self.settings.overlay,
            reduced_motion: self.settings.reduced_motion,
            global_keys: self.settings.global_keys,
            modifier: self.settings.modifier,
        }
    }

    fn open_menu(&mut self, menu: Menu) {
        self.menu = Some(menu);
        self.press = None;
    }

    /// Run a menu action. Value items step by `delta`; commands close the menu.
    fn perform(&mut self, action: Action, delta: i32) {
        if !action.keeps_menu_open() {
            self.menu = None;
        }
        match action {
            Action::StartStop => self.toggle(),
            Action::Interval => self.set_interval(menu::step_interval(self.settings.interval, delta)),
            Action::Audio => self.toggle_audio(),
            Action::Haptics => self.toggle_haptics(),
            Action::Needle => self.toggle_needle(),
            Action::OpenSettings => self.show_page(Page::Settings),
            Action::Back => self.show_page(Page::Main),
            Action::ReducedMotion => {
                self.settings.reduced_motion = !self.settings.reduced_motion;
                self.save();
                self.notify(if self.settings.reduced_motion {
                    "Reduced motion on: the needle trail is off"
                } else {
                    "Reduced motion off"
                });
            }
            Action::TestRumble => match self.haptics.test() {
                Ok(()) => self.notify("Rumble sent: left, then right"),
                Err(e) => self.notify(format!("Rumble failed: {e}")),
            },
            Action::Lock => {
                self.locked = !self.locked;
                if self.locked {
                    self.notify("Board locked: clicks no longer start or stop");
                }
            }
            Action::Transparency => {
                self.settings.transparency = self.settings.next_transparency(delta);
                self.save();
            }
            Action::Overlay => {
                self.settings.overlay = !self.settings.overlay;
                self.save();
                self.apply_overlay();
            }
            Action::GlobalKeys => {
                self.settings.global_keys = !self.settings.global_keys;
                self.save();
                if self.settings.global_keys {
                    self.start_global();
                } else {
                    self.global = None;
                    self.notify("Global keys off: shortcuts work only while Tetronome is focused");
                }
            }
            Action::Modifier => {
                self.settings.modifier = self.settings.modifier.step(delta);
                self.save();
                if self.global.as_ref().is_some_and(|g| g.binds_modifier()) {
                    self.start_global();
                }
            }
            Action::ResetCounter => {
                self.counter_base = self.shown_count;
                println!("counter reset");
            }
            Action::Quit => self.quit = true,
        }
    }

    /// Always-on-top plus click-through, and tell the user exactly which
    /// parts they got: a mode that silently half-works is worse than none.
    fn apply_overlay(&mut self) {
        let overlay = self.settings.overlay;
        let Some(w) = self.window.as_ref() else { return };
        let on_top = w.set_always_on_top(overlay);
        if !overlay {
            self.notify("Overlay off");
            return;
        }
        let pass_through = w.input.supported();
        let msg = match (pass_through, on_top) {
            (true, true) => "Overlay: clicks pass through. Use the handle to move or open the menu",
            (true, false) => "Overlay: clicks pass through; always-on-top is not available here",
            (false, true) => "Overlay: on top, but click-through is not supported here yet",
            (false, false) => "Overlay: not supported on this platform yet",
        };
        self.notify(msg);
    }

    fn on_engine(&mut self, event: EngineEvent) {
        match event {
            EngineEvent::Tick { tick, sample_rate, wall_ns, .. } => {
                self.diag.on_tick(tick, sample_rate, wall_ns);
                if self.window.is_none() {
                    // No needle to derive the visible count from.
                    self.shown_count = tick.index + 1;
                    let shown = format_count(tick.index + 1 - self.counter_base);
                    let side = if matches!(tick.strike(), Strike::Left) { "L" } else { "  R" };
                    println!("{shown:>9}  {side}");
                }
            }
            EngineEvent::RateChanged { from, to, .. } => println!("[audio] device rate {from} -> {to} Hz"),
        }
    }

    fn on_event(&mut self, event: Event) {
        let overlay = self.click_through();
        match event {
            Event::Quit { .. } => self.quit = true,
            Event::GamepadAdded { which, .. } => {
                if self.haptics.on_added(which) {
                    print_pad(&self.haptics);
                    let name = self.haptics.pad().map(|p| p.name.clone()).unwrap_or_default();
                    self.notify(format!("Gamepad connected: {name}"));
                }
            }
            Event::GamepadRemoved { which, .. } => {
                if self.haptics.on_removed(which) {
                    print_pad(&self.haptics);
                    self.notify("Gamepad disconnected");
                }
            }
            Event::Window { win_event: WindowEvent::MouseLeave, .. } => self.hover = None,
            Event::MouseMotion { x, y, .. } => {
                self.hover = Some((x, y));
                if self.menu.is_some() {
                    let items = self.menu_items();
                    if let Some(m) = self.menu.as_mut()
                        && let Some(i) = m.item_at(x, y, items.len()).filter(|&i| items[i].enabled)
                    {
                        m.selected = Some(i);
                    }
                }
                if let Some(p) = self.press.as_mut() {
                    if !p.dragging && (x - p.at.0).hypot(y - p.at.1) >= CLICK_SLOP {
                        p.dragging = true;
                    }
                    if p.dragging
                        && let Some(w) = self.window.as_mut()
                    {
                        w.drag_to_pointer();
                    }
                }
            }
            Event::MouseButtonDown { mouse_btn: MouseButton::Left, x, y, .. } => {
                if let Some(m) = self.menu {
                    let n = self.menu_items().len();
                    self.menu_press = m.item_at(x, y, n);
                    if self.menu_press.is_none() && !m.rect(n).contains(x, y) {
                        // Clicking outside dismisses without doing anything else.
                        self.menu = None;
                    }
                    return;
                }
                match board::region_at(x, y, overlay) {
                    Region::Close => self.close_press = true,
                    Region::Board => {
                        self.press = Some(Press { at: (x, y), dragging: false });
                        if let Some(w) = self.window.as_mut() {
                            w.press();
                        }
                    }
                    // Grip and handle drags are performed by the OS.
                    Region::Grip | Region::Handle => {}
                }
            }
            Event::MouseButtonUp { mouse_btn: MouseButton::Left, x, y, .. } => {
                if let Some(m) = self.menu {
                    let items = self.menu_items();
                    if let Some(i) = self.menu_press.take()
                        && m.item_at(x, y, items.len()) == Some(i)
                        && items[i].enabled
                    {
                        self.menu_keyboard = false;
                        self.perform(items[i].action, 1);
                    }
                    return;
                }
                if std::mem::take(&mut self.close_press) && board::region_at(x, y, overlay) == Region::Close {
                    self.quit = true;
                }
                if let Some(w) = self.window.as_mut() {
                    w.release();
                }
                if let Some(p) = self.press.take()
                    && !p.dragging
                {
                    if self.locked {
                        self.notify("Board is locked (unlock from the menu)");
                    } else {
                        self.toggle();
                    }
                }
            }
            Event::MouseButtonDown { mouse_btn: MouseButton::Right, x, y, .. } => {
                let n = self.menu_items().len();
                self.open_menu(Menu::at_pointer(x, y, n));
            }
            Event::MouseWheel { y, mouse_x, mouse_y, .. } if self.menu.is_some() => {
                let items = self.menu_items();
                let m = self.menu.unwrap();
                if let Some(i) = m.item_at(mouse_x, mouse_y, items.len())
                    && items[i].action.is_adjustable()
                    && y != 0.0
                {
                    self.perform(items[i].action, if y > 0.0 { 1 } else { -1 });
                }
            }
            Event::KeyDown { keycode: Some(key), keymod, repeat, .. } => self.on_key(key, keymod, repeat),
            _ => {}
        }
    }

    // Window key events only arrive while focused, so nothing here is global.
    fn on_key(&mut self, key: Keycode, keymod: Mod, repeat: bool) {
        let shift = keymod.intersects(Mod::LSHIFTMOD | Mod::RSHIFTMOD);
        let menu_key = key == Keycode::Application || key == Keycode::Menu || (shift && key == Keycode::F10);

        if let Some(mut m) = self.menu {
            self.menu_keyboard = true;
            let items = self.menu_items();
            match key {
                Keycode::Escape => self.menu = None,
                Keycode::Backspace if m.page == Page::Settings => self.perform(Action::Back, 1),
                _ if menu_key => self.menu = None,
                Keycode::Up => m.step(&items, -1),
                Keycode::Down | Keycode::Tab => m.step(&items, 1),
                Keycode::Home => {
                    m.selected = None;
                    m.step(&items, 1);
                }
                Keycode::End => {
                    m.selected = None;
                    m.step(&items, -1);
                }
                Keycode::Left | Keycode::Right => {
                    if let Some(i) = m.selected.filter(|&i| items[i].action.is_adjustable()) {
                        self.perform(items[i].action, if key == Keycode::Left { -1 } else { 1 });
                    }
                }
                Keycode::Return | Keycode::KpEnter | Keycode::Space if !repeat => {
                    if let Some(i) = m.selected.filter(|&i| items[i].enabled) {
                        self.perform(items[i].action, 1);
                    }
                }
                _ => {}
            }
            // `perform` may have closed the menu; only write back if still open.
            if let Some(open) = self.menu.as_mut()
                && !matches!(
                    key,
                    Keycode::Left
                        | Keycode::Right
                        | Keycode::Return
                        | Keycode::KpEnter
                        | Keycode::Space
                        | Keycode::Backspace
                )
            {
                open.selected = m.selected;
            }
            return;
        }

        if repeat {
            return;
        }
        if menu_key {
            let n = self.menu_items().len();
            self.open_menu(Menu::centred(n));
            return;
        }
        match key {
            Keycode::Space => self.toggle(),
            Keycode::H => self.toggle_haptics(),
            Keycode::M => self.toggle_audio(),
            k => {
                if let Some(new) = digit_interval(k) {
                    self.set_interval(new);
                }
            }
        }
    }

    fn on_command(&mut self, line: &str) {
        let mut words = line.split_whitespace();
        let cmd = words.next().unwrap_or("");
        let amount = words.next().and_then(|w| w.parse::<f32>().ok()).unwrap_or(5.0);
        match cmd {
            "" => self.toggle(),
            "q" | "quit" => self.quit = true,
            "r" => self.perform(Action::ResetCounter, 1),
            "t" => self.perform(Action::TestRumble, 1),
            "h+" | "h-" | "a+" | "a-" | "v+" | "v-" => {
                let delta = if cmd.ends_with('+') { amount } else { -amount };
                let estimate = self.audio_estimate_ms;
                let s = &mut self.settings;
                match cmd.as_bytes()[0] {
                    b'h' => s.haptic_trim_ms += delta,
                    b'a' => s.audio_trim_ms += delta,
                    _ => s.visual_ms = (s.visual_ms + delta).max(0.0),
                }
                let (audio_trim, haptic_delta, visual) =
                    (s.audio_trim_ms, if cmd.starts_with('h') { delta } else { 0.0 }, s.visual_ms);
                self.haptics.update_settings(|h| {
                    h.haptic_trim_ms += haptic_delta;
                    h.offsets.haptic_ms = (h.offsets.haptic_ms + haptic_delta).max(0.0);
                    h.offsets.audio_ms = (estimate + audio_trim).max(0.0);
                    h.offsets.visual_ms = visual;
                });
                self.save();
                let o = self.haptics.settings().offsets;
                println!("audio {:.1} ms, haptic {:.1} ms, visual {:.1} ms", o.audio_ms, o.haptic_ms, o.visual_ms);
            }
            "audio" => self.toggle_audio(),
            "rumble" => self.toggle_haptics(),
            "i" => print_readout(&mut self.engine, &self.haptics, &self.diag),
            "?" | "h" | "help" => println!("{HELP}"),
            other => match other.parse().ok().and_then(Interval::new) {
                Some(new) => self.set_interval(new),
                None => println!("unknown command {other:?}; ? for help"),
            },
        }
    }

    /// The needle where the audio will be heard when this frame is seen.
    fn needle(&mut self) -> Needle {
        let Some(cursor) = self.engine.cursor_now() else {
            return Needle::rest(self.settings.interval);
        };
        let now = self.engine.epoch().elapsed().as_nanos() as i64;
        let seen = self.haptics.settings().offsets.seen_position(&cursor.timeline, now);
        let strikes = cursor.strikes();
        if let Some(t) = strikes.iter().rev().find(|t| t.position as f64 <= seen) {
            self.shown_count = self.shown_count.max(t.index + 1);
        }
        needle_at(seen, &strikes, cursor.timeline.sample_rate, cursor.interval)
    }

    fn draw(&mut self, board: &mut BoardRenderer) -> Result<(), String> {
        let needle = self.needle();
        let overlay = self.click_through();
        let menu_open = self.menu.is_some();

        // Pointer input: everywhere normally; only the handle while the
        // overlay is click-through.
        let region = overlay.then_some(board::HANDLE);
        if self.input_region != Some(region)
            && let Some(w) = self.window.as_mut()
        {
            w.input.set(region.as_ref().map(std::slice::from_ref));
            self.input_region = Some(region);
        }

        if self
            .notice
            .as_ref()
            .is_some_and(|(text, at)| at.elapsed() > NOTICE_FOR + NOTICE_PER_CHAR * text.len() as u32)
        {
            self.notice = None;
        }
        let items = self.menu_items();
        let hover_region = self.hover.map(|(x, y)| board::region_at(x, y, overlay));
        let close = match hover_region {
            _ if overlay || menu_open => CloseButton::Hidden,
            Some(Region::Close) => CloseButton::Hot,
            Some(_) => CloseButton::Shown,
            None => CloseButton::Hidden,
        };
        let cursor = match (menu_open, hover_region) {
            (true, _) => {
                let over_item = self.hover.and_then(|(x, y)| self.menu.and_then(|m| m.item_at(x, y, items.len())));
                if over_item.is_some_and(|i| items[i].enabled) { CursorKind::Pointer } else { CursorKind::Default }
            }
            (false, Some(Region::Grip | Region::Handle)) => CursorKind::Move,
            (false, Some(Region::Close)) => CursorKind::Pointer,
            (false, Some(Region::Board)) if !self.locked && !overlay => CursorKind::Pointer,
            _ => CursorKind::Default,
        };
        let haptics = match (self.haptics.pad().is_some(), self.settings.haptics) {
            (false, _) => HapticsState::NoPad,
            (true, true) => HapticsState::Active,
            (true, false) => HapticsState::Muted,
        };
        let counter = format_count(self.shown_count - self.counter_base);
        let readout = format_elapsed(needle.elapsed_s);
        let scene = Scene {
            needle,
            haptics,
            reduced_motion: self.settings.reduced_motion,
            show_needle: self.settings.needle,
            opacity: 1.0 - self.settings.transparency as f32 / 100.0,
            counter: &counter,
            readout: &readout,
            close,
            overlay: self.settings.overlay,
            locked: self.locked,
            notice: self.notice.as_ref().map(|(t, _)| t.as_str()),
            menu: self.menu.as_ref().map(|m| (m, items.as_slice())),
            quit_progress: self.quit_progress,
        };

        let Some(w) = self.window.as_mut() else { return Ok(()) };
        w.set_hit_state(overlay, menu_open);
        w.set_cursor(cursor);
        board.draw(&mut w.canvas, &scene)
    }
}

/// Keys as seen by our own window. SDL clears this state when focus is
/// lost, so it is only ever "held" while Tetronome is focused.
fn focused_keys() -> Keys {
    // SAFETY: SDL video is initialised whenever a window exists; the
    // keyboard state array is owned by SDL and indexed by scancode.
    unsafe {
        let m = sys::keyboard::SDL_GetModState();
        let state = sys::keyboard::SDL_GetKeyboardState(std::ptr::null_mut());
        let esc = !state.is_null() && *state.add(sys::scancode::SDL_SCANCODE_ESCAPE.0 as usize);
        Keys {
            shift: m & sys::keycode::SDL_KMOD_SHIFT != 0,
            ctrl: m & sys::keycode::SDL_KMOD_CTRL != 0,
            alt: m & sys::keycode::SDL_KMOD_ALT != 0,
            esc,
        }
    }
}

fn digit_interval(key: Keycode) -> Option<Interval> {
    let n = match key {
        Keycode::_1 => 1,
        Keycode::_2 => 2,
        Keycode::_3 => 3,
        Keycode::_4 => 4,
        Keycode::_5 => 5,
        Keycode::_6 => 6,
        Keycode::_7 => 7,
        Keycode::_8 => 8,
        Keycode::_9 => 9,
        Keycode::_0 => 10,
        _ => return None,
    };
    Interval::new(n)
}

/// Save the frame currently in the window's backbuffer as PNG.
fn save_frame(canvas: &WindowCanvas, path: &str) -> Result<(), String> {
    let c_path = std::ffi::CString::new(path).map_err(|e| e.to_string())?;
    // SAFETY: live renderer; the returned surface is destroyed after saving.
    unsafe {
        let surface = sys::render::SDL_RenderReadPixels(canvas.raw(), std::ptr::null());
        if surface.is_null() {
            return Err(sdl3::get_error().to_string());
        }
        let ok = sys::surface::SDL_SavePNG(surface, c_path.as_ptr());
        sys::surface::SDL_DestroySurface(surface);
        if ok { Ok(()) } else { Err(sdl3::get_error().to_string()) }
    }
}

fn on_off(on: bool) -> &'static str {
    if on { "on" } else { "off" }
}

fn print_pad(haptics: &Haptics) {
    match haptics.pad() {
        Some(pad) => {
            let p = pad.profile;
            println!(
                "rumble: {} ({:?}, {:?}) preset latency {:.0} ms, pulse {} ms{}",
                pad.name,
                p.family,
                p.transport,
                p.latency_ms,
                p.pulse_ms,
                if pad.reports_rumble { "" } else { "; SDL says no rumble (it can be wrong, try `t`)" }
            );
        }
        None => println!("rumble: [controller crossed out] no gamepad attached"),
    }
}

fn print_readout(engine: &mut Engine, haptics: &Haptics, diag: &Diagnostics) {
    let clock = engine.clock();
    let o = haptics.settings().offsets;
    let r = haptics.report();
    let e = &diag.interval_error_us;

    println!("--- calibration ---");
    println!(
        "clock      {} Hz, interval {} s, {} ticks this session, {}",
        clock.sample_rate(),
        clock.interval().seconds(),
        clock.ticks_fired(),
        if clock.is_running() { "running" } else { "stopped" }
    );
    match diag.last_interval_ns {
        Some(ns) => println!(
            "interval   last {:.6} s; error mean {:+.1} us, jitter {:.1} us rms, {:.1} us max ({} samples)",
            ns as f64 / 1e9,
            e.mean(),
            e.stddev(),
            e.max_deviation(),
            e.count()
        ),
        None => println!("interval   (needs two strikes)"),
    }
    println!("offsets    audio {:.1} ms, haptic {:.1} ms, visual {:.1} ms", o.audio_ms, o.haptic_ms, o.visual_ms);
    println!(
        "rumble     {}; fired {}, missed {}, failed {}; lateness {:.1} us mean, {:.1} us max",
        if haptics.settings().enabled { "on" } else { "off" },
        r.fired,
        r.missed,
        r.failed,
        r.lateness_us.mean(),
        r.lateness_us.max()
    );
    if let Some(err) = &r.last_error {
        println!("           last error: {err}");
    }
    if let Some(pad) = haptics.pad() {
        println!("pad        {} at {}", pad.name, pad.path.as_deref().unwrap_or("?"));
    }
    #[cfg(target_os = "linux")]
    {
        let (nodes, writable) = haptics::evdev_access();
        println!("evdev      {writable} of {nodes} /dev/input/event* writable");
        if nodes > 0 && writable == 0 {
            println!(
                "           force feedback needs write access: `sudo usermod -aG input $USER` and log in again, or a udev uaccess rule"
            );
        }
    }
    let dropped = engine.dropped_events();
    if dropped > 0 {
        println!("events     {dropped} dropped by the display loop (clock unaffected)");
    }
}

fn spawn_stdin() -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lines() {
            let Ok(line) = line else { break };
            if tx.send(line.trim().to_string()).is_err() {
                break;
            }
        }
    });
    rx
}
