//! Renders the needle board offscreen to PNGs, for checking how it looks at
//! different intervals and phases without a display.
//!
//! usage: tetronome-snapshot OUT_DIR [SCALE]

use std::ffi::CString;
use std::path::Path;
use std::process::ExitCode;

use sdl3::pixels::PixelFormat;
use sdl3::render::WindowCanvas;
use sdl3::surface::Surface;
use sdl3::sys;
use tetronome::render::BoardRenderer;
use tetronome_core::board::{
    BOARD_H, BOARD_W, CloseButton, HapticsState, Needle, Scene, arc_degrees, format_elapsed, swing,
};
use tetronome_core::menu::{self, Menu, Page};
use tetronome_core::{Interval, Strike};

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let Some(out) = args.next() else {
        eprintln!("usage: tetronome-snapshot OUT_DIR [SCALE]");
        return ExitCode::FAILURE;
    };
    let scale: f32 = args.next().and_then(|s| s.parse().ok()).unwrap_or(2.0);
    match run(Path::new(&out), scale) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn running(interval_s: u8, phase: f64, from: Strike) -> Needle {
    Needle {
        x: swing(phase, from),
        phase,
        from,
        elapsed_s: phase * interval_s as f64,
        swing_s: interval_s,
        running: true,
    }
}

fn run(out: &Path, scale: f32) -> Result<(), String> {
    std::fs::create_dir_all(out).map_err(|e| e.to_string())?;
    let (w, h) = ((BOARD_W * scale) as u32, (BOARD_H * scale) as u32);

    let cases: Vec<(String, Needle, bool)> = vec![
        ("stopped-1s".into(), Needle::rest(Interval::MIN), true),
        ("stopped-10s-nopad".into(), Needle::rest(Interval::MAX), false),
        ("run-1s-p0.30".into(), running(1, 0.30, Strike::Left), true),
        ("run-1s-p0.50".into(), running(1, 0.50, Strike::Left), true),
        ("run-10s-p0.15".into(), running(10, 0.15, Strike::Left), true),
        ("run-10s-p0.62".into(), running(10, 0.62, Strike::Right), true),
        ("run-10s-p0.62-nopad".into(), running(10, 0.62, Strike::Right), false),
        ("run-5s-p0.40".into(), running(5, 0.40, Strike::Left), true),
    ];

    let mut renderer = BoardRenderer::default();
    for (name, needle, has_rumble) in cases {
        let surface = Surface::new(w, h, PixelFormat::ABGR8888).map_err(|e| e.to_string())?;
        let mut canvas = surface.into_canvas().map_err(|e| e.to_string())?;
        let readout = format_elapsed(needle.elapsed_s);
        let haptics = if has_rumble { HapticsState::Active } else { HapticsState::NoPad };
        let scene = Scene { haptics, ..Scene::basic(needle, "1,234", &readout) };
        renderer.draw(&mut canvas, &scene)?;
        save_png(canvas.into_surface(), &out.join(format!("{name}.png")))?;
    }

    // Chrome: menu, close button, lock, overlay handle, notice, transparency.
    let model = menu::Model {
        running: true,
        interval: Interval::new(4).unwrap(),
        audio: true,
        haptics: false,
        needle: true,
        has_pad: true,
        locked: true,
        transparency: 40,
        overlay: false,
        reduced_motion: true,
        global_keys: false,
        modifier: tetronome_core::hotkeys::Modifier::Shift,
    };
    let items = menu::items(&model, Page::Main);
    let mut m = Menu::at_pointer(60.0, 40.0, items.len());
    m.selected = Some(3);
    let settings = menu::items(&model, Page::Settings);
    let mut sm = Menu::at_pointer(60.0, 40.0, settings.len());
    sm.show(Page::Settings, settings.len(), true);
    sm.selected = Some(3);
    let needle = running(4, 0.4, Strike::Left);
    let chrome = [
        (
            "chrome-menu",
            Scene {
                menu: Some((&m, &items)),
                haptics: HapticsState::Muted,
                locked: true,
                ..Scene::basic(needle, "42", "1.60")
            },
        ),
        (
            "chrome-settings",
            Scene { menu: Some((&sm, &settings)), reduced_motion: true, ..Scene::basic(needle, "42", "1.60") },
        ),
        ("chrome-quit-hold", Scene { quit_progress: Some(0.6), ..Scene::basic(needle, "42", "1.60") }),
        ("chrome-hover", Scene { close: CloseButton::Hot, locked: true, ..Scene::basic(needle, "42", "1.60") }),
        (
            "chrome-overlay-40pct",
            Scene {
                overlay: true,
                opacity: 0.6,
                notice: Some("Overlay: clicks pass through. Use the handle to move or open the menu"),
                ..Scene::basic(needle, "42", "1.60")
            },
        ),
    ];
    for (name, scene) in chrome {
        let surface = Surface::new(w, h, PixelFormat::ABGR8888).map_err(|e| e.to_string())?;
        let mut canvas = surface.into_canvas().map_err(|e| e.to_string())?;
        renderer.draw(&mut canvas, &scene)?;
        save_png(canvas.into_surface(), &out.join(format!("{name}.png")))?;
    }

    // Accessibility: the board at maximum transparency composited over the
    // worst backdrop for light-on-dark outlines (white), running and stopped.
    for (name, needle) in
        [("a11y-over-white-running", needle), ("a11y-over-white-stopped", Needle::rest(Interval::new(4).unwrap()))]
    {
        let surface = Surface::new(w, h, PixelFormat::ABGR8888).map_err(|e| e.to_string())?;
        let mut canvas = surface.into_canvas().map_err(|e| e.to_string())?;
        let scene =
            Scene { opacity: 0.4, locked: true, haptics: HapticsState::Muted, ..Scene::basic(needle, "42", "1.60") };
        renderer.draw(&mut canvas, &scene)?;
        let mut surface = canvas.into_surface();
        surface.with_lock_mut(|px| {
            // Premultiplied over white: out = colour + (1 - alpha).
            for p in px.as_chunks_mut::<4>().0 {
                let a = p[3] as u16;
                for c in &mut p[..3] {
                    *c = (*c as u16 + (255 - a)).min(255) as u8;
                }
                p[3] = 255;
            }
        });
        save_png(surface, &out.join(format!("{name}.png")))?;
    }

    // Subpixel check: at 10 s and 144 Hz the needle moves ~0.04 degrees per
    // frame. Without antialiased float positioning consecutive frames render
    // identically and then jump; with it, every frame changes some pixels.
    // Run against the renderer the app uses (a hidden window's accelerated
    // one); SDL's software rasterizer snaps vertices and is not representative.
    let sdl = sdl3::init().map_err(|e| e.to_string())?;
    let video = sdl.video().map_err(|e| e.to_string())?;
    let window = video.window("tetronome-snapshot", w, h).hidden().build().map_err(|e| e.to_string())?;
    let mut gpu = window.into_canvas();
    // SAFETY: live renderer; returns a static string.
    let name = unsafe { std::ffi::CStr::from_ptr(sys::render::SDL_GetRendererName(gpu.raw())) };
    println!("motion check on the {} renderer", name.to_string_lossy());

    let mut still = 0;
    for phase in [0.02, 0.1, 0.25, 0.5] {
        let dp = 1.0 / (144.0 * 10.0);
        let a = render_pixels(&mut renderer, &mut gpu, running(10, phase, Strike::Left))?;
        let b = render_pixels(&mut renderer, &mut gpu, running(10, phase + dp, Strike::Left))?;
        let changed = a.iter().zip(&b).filter(|(x, y)| x != y).count();
        let tip_px = (swing(phase + dp, Strike::Left) - swing(phase, Strike::Left)) as f32
            * (arc_degrees(10) / 2.0).to_radians()
            * 196.0
            * scale;
        println!("10 s swing, phase {phase:.2}: tip moves {tip_px:.3} px/frame at 144 Hz, {changed} bytes change");
        still += (changed == 0) as u32;
    }
    if still > 0 {
        return Err(format!("{still} sampled frame pairs rendered identically (stair-stepping)"));
    }
    Ok(())
}

/// Save `surface` (ABGR8888, i.e. RGBA bytes) as PNG, plus a `-grey`
/// copy: the README's accessibility test is "desaturate and confirm it
/// still reads".
fn save_png(mut surface: Surface, path: &Path) -> Result<(), String> {
    write_png(&surface, path)?;
    surface.with_lock_mut(|px| {
        for p in px.as_chunks_mut::<4>().0 {
            let l = (0.2126 * p[0] as f32 + 0.7152 * p[1] as f32 + 0.0722 * p[2] as f32).round() as u8;
            p[..3].fill(l);
        }
    });
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    write_png(&surface, &path.with_file_name(format!("{stem}-grey.png")))
}

fn write_png(surface: &Surface, path: &Path) -> Result<(), String> {
    let c_path = CString::new(path.to_string_lossy().as_bytes()).map_err(|e| e.to_string())?;
    // SAFETY: live surface and NUL-terminated path.
    if !unsafe { sys::surface::SDL_SavePNG(surface.raw(), c_path.as_ptr()) } {
        return Err(sdl3::get_error().to_string());
    }
    println!("{}", path.display());
    Ok(())
}

fn render_pixels(renderer: &mut BoardRenderer, canvas: &mut WindowCanvas, needle: Needle) -> Result<Vec<u8>, String> {
    let scene = Scene { reduced_motion: true, ..Scene::basic(needle, "", "") };
    renderer.draw(canvas, &scene)?;
    // SAFETY: live renderer; the surface is destroyed after copying.
    unsafe {
        let surface = sys::render::SDL_RenderReadPixels(canvas.raw(), std::ptr::null());
        if surface.is_null() {
            return Err(sdl3::get_error().to_string());
        }
        let s = &*surface;
        let bytes = std::slice::from_raw_parts(s.pixels as *const u8, (s.pitch * s.h) as usize).to_vec();
        sys::surface::SDL_DestroySurface(surface);
        Ok(bytes)
    }
}
