//! The main window: no title bar, per-pixel alpha, and SDL hit testing for
//! the drag grip. Also the pointer cursor and the app-driven drag used where
//! the platform lets an app move its own window.

use std::ffi::CStr;
use std::sync::atomic::{AtomicBool, Ordering};

use sdl3::render::WindowCanvas;
use sdl3::sys;
use sdl3::video::WindowFlags;
use tetronome_core::board::{self, BOARD_H, BOARD_W, Region};

use crate::input_region::InputRegion;

// Read by the hit-test callback, which SDL may call at any time during event
// processing; atomics keep it allocation- and lock-free.
static HIT_OVERLAY: AtomicBool = AtomicBool::new(false);
static HIT_MENU_OPEN: AtomicBool = AtomicBool::new(false);

unsafe extern "C" fn hit_test(
    _: *mut sys::video::SDL_Window,
    area: *const sys::rect::SDL_Point,
    _: *mut std::ffi::c_void,
) -> sys::video::SDL_HitTestResult {
    if HIT_MENU_OPEN.load(Ordering::Relaxed) {
        return sys::video::SDL_HITTEST_NORMAL;
    }
    // SAFETY: SDL passes a valid point in window coordinates (points).
    let p = unsafe { *area };
    match board::region_at(p.x as f32, p.y as f32, HIT_OVERLAY.load(Ordering::Relaxed)) {
        // The OS moves the window; the app never sees the press, so a drag
        // here can never toggle the metronome.
        Region::Grip | Region::Handle => sys::video::SDL_HITTEST_DRAGGABLE,
        Region::Close | Region::Board => sys::video::SDL_HITTEST_NORMAL,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CursorKind {
    Default,
    Pointer,
    Move,
}

struct Cursors {
    default: *mut sys::mouse::SDL_Cursor,
    pointer: *mut sys::mouse::SDL_Cursor,
    moving: *mut sys::mouse::SDL_Cursor,
    current: Option<CursorKind>,
}

pub struct MainWindow {
    pub canvas: WindowCanvas,
    pub input: InputRegion,
    /// Wayland lets only the compositor move windows, so the board itself
    /// cannot be dragged there; the grip still can.
    pub can_self_move: bool,
    /// SDL's video driver ("wayland", "x11", "windows", "cocoa", ...).
    pub driver: String,
    cursors: Cursors,
    drag: Option<Drag>,
}

/// An app-driven move in progress: pointer and window origin at press.
struct Drag {
    pointer: (f32, f32),
    window: (i32, i32),
}

impl MainWindow {
    pub fn open(sdl: &sdl3::Sdl) -> Result<Self, String> {
        let video = sdl.video().map_err(|e| e.to_string())?;
        let flags = WindowFlags::from_bits_truncate(
            sys::video::SDL_WINDOW_BORDERLESS.0
                | sys::video::SDL_WINDOW_TRANSPARENT.0
                | sys::video::SDL_WINDOW_HIGH_PIXEL_DENSITY.0,
        );
        let window = video
            .window("Tetronome", BOARD_W as u32, BOARD_H as u32)
            .set_flags(flags)
            .build()
            .map_err(|e| e.to_string())?;
        let canvas = window.into_canvas();
        let raw = canvas.window().raw();

        // SAFETY: live window and renderer; strings returned are static.
        let (renderer, driver) = unsafe {
            sys::render::SDL_SetRenderVSync(canvas.raw(), 1);
            if !sys::video::SDL_SetWindowHitTest(raw, Some(hit_test), std::ptr::null_mut()) {
                eprintln!("hit testing unavailable: {}", sdl3::get_error());
            }
            (
                CStr::from_ptr(sys::render::SDL_GetRendererName(canvas.raw())).to_string_lossy().into_owned(),
                CStr::from_ptr(sys::video::SDL_GetCurrentVideoDriver()).to_string_lossy().into_owned(),
            )
        };
        if renderer == "software" {
            // Its rasterizer snaps vertices, so slow needles stair-step.
            println!("warning: software renderer in use; the needle will not move smoothly at long intervals");
        }

        // SAFETY: system cursors are owned by us and live as long as the window.
        let cursors = unsafe {
            Cursors {
                default: sys::mouse::SDL_CreateSystemCursor(sys::mouse::SDL_SYSTEM_CURSOR_DEFAULT),
                pointer: sys::mouse::SDL_CreateSystemCursor(sys::mouse::SDL_SYSTEM_CURSOR_POINTER),
                moving: sys::mouse::SDL_CreateSystemCursor(sys::mouse::SDL_SYSTEM_CURSOR_MOVE),
                current: None,
            }
        };
        Ok(Self {
            input: InputRegion::new(raw),
            canvas,
            can_self_move: driver != "wayland",
            driver,
            cursors,
            drag: None,
        })
    }

    pub fn raw(&self) -> *mut sys::video::SDL_Window {
        self.canvas.window().raw()
    }

    /// Tell the hit-test callback about the current mode.
    pub fn set_hit_state(&self, overlay: bool, menu_open: bool) {
        HIT_OVERLAY.store(overlay, Ordering::Relaxed);
        HIT_MENU_OPEN.store(menu_open, Ordering::Relaxed);
    }

    /// Returns false where the platform refuses (Wayland has no protocol
    /// for it; compositor window rules are the workaround).
    pub fn set_always_on_top(&self, on: bool) -> bool {
        // SAFETY: live window.
        unsafe { sys::video::SDL_SetWindowAlwaysOnTop(self.raw(), on) }
    }

    pub fn set_cursor(&mut self, kind: CursorKind) {
        if self.cursors.current == Some(kind) {
            return;
        }
        self.cursors.current = Some(kind);
        let c = match kind {
            CursorKind::Default => self.cursors.default,
            CursorKind::Pointer => self.cursors.pointer,
            CursorKind::Move => self.cursors.moving,
        };
        // SAFETY: cursor created in `open` and still alive.
        unsafe { sys::mouse::SDL_SetCursor(c) };
    }

    /// Start a possible board drag at press time (no-op where the app cannot
    /// move its own window).
    pub fn press(&mut self) {
        if !self.can_self_move {
            return;
        }
        let (mut px, mut py, mut wx, mut wy) = (0.0, 0.0, 0, 0);
        // SAFETY: live window; out-params are valid.
        unsafe {
            sys::mouse::SDL_GetGlobalMouseState(&mut px, &mut py);
            sys::video::SDL_GetWindowPosition(self.raw(), &mut wx, &mut wy);
        }
        self.drag = Some(Drag { pointer: (px, py), window: (wx, wy) });
    }

    /// Follow the pointer once it has moved past the click slop.
    pub fn drag_to_pointer(&mut self) {
        let Some(d) = &self.drag else { return };
        let (mut px, mut py) = (0.0, 0.0);
        // SAFETY: live window; out-params are valid.
        unsafe {
            sys::mouse::SDL_GetGlobalMouseState(&mut px, &mut py);
            let x = d.window.0 + (px - d.pointer.0).round() as i32;
            let y = d.window.1 + (py - d.pointer.1).round() as i32;
            sys::video::SDL_SetWindowPosition(self.raw(), x, y);
        }
    }

    pub fn release(&mut self) {
        self.drag = None;
    }
}

impl Drop for MainWindow {
    fn drop(&mut self) {
        // SAFETY: cursors were created by us; SDL restores the default.
        unsafe {
            for c in [self.cursors.default, self.cursors.pointer, self.cursors.moving] {
                sys::mouse::SDL_DestroyCursor(c);
            }
        }
    }
}
