//! Rasterises the core board scene with SDL's geometry API, then draws its
//! labels. Works on any canvas, including a software surface for snapshots.

use std::ffi::CString;

use sdl3::render::{Canvas, RenderTarget};
use sdl3::sys;
use tetronome_core::board::{self, BOARD_H, BOARD_W, Label, Scene};
use tetronome_core::mesh::{Color, Mesh};

#[derive(Default)]
pub struct BoardRenderer {
    mesh: Mesh,
    vertices: Vec<sys::render::SDL_Vertex>,
}

impl BoardRenderer {
    pub fn draw<T: RenderTarget>(&mut self, canvas: &mut Canvas<T>, scene: &Scene) -> Result<(), String> {
        let (w, h) = canvas.output_size().map_err(|e| e.to_string())?;
        let scale = (w as f32 / BOARD_W).min(h as f32 / BOARD_H);
        let renderer = canvas.raw();
        let bg = board::palette(scene.needle.running).background;

        self.mesh.clear();
        let layers = board::build(&mut self.mesh, scene, scale);
        self.vertices.clear();
        self.vertices.extend(self.mesh.vertices.iter().map(|v| sys::render::SDL_Vertex {
            position: sys::rect::SDL_FPoint { x: v.x, y: v.y },
            color: sys::pixels::SDL_FColor { r: v.color.r, g: v.color.g, b: v.color.b, a: v.color.a },
            tex_coord: sys::rect::SDL_FPoint { x: 0.0, y: 0.0 },
        }));

        // SAFETY: `renderer` is the canvas's live renderer; vertex and index
        // buffers outlive the call and every index is in bounds (core tests).
        unsafe {
            // Compositors expect premultiplied alpha. Clearing with a
            // premultiplied background keeps blended drawing consistent, and
            // anything opaque drawn on top stays fully opaque.
            let a = scene.opacity.clamp(0.0, 1.0);
            sys::render::SDL_SetRenderDrawColorFloat(renderer, bg.r * a, bg.g * a, bg.b * a, a);
            sys::render::SDL_RenderClear(renderer);
            sys::render::SDL_SetRenderDrawBlendMode(renderer, sys::blendmode::SDL_BLENDMODE_BLEND);
        }
        for layer in &layers {
            let indices = &self.mesh.indices[layer.indices.clone()];
            // SAFETY: as above; the index slice lies within the mesh.
            if !indices.is_empty()
                && !unsafe {
                    sys::render::SDL_RenderGeometry(
                        renderer,
                        std::ptr::null_mut(),
                        self.vertices.as_ptr(),
                        self.vertices.len() as i32,
                        indices.as_ptr(),
                        indices.len() as i32,
                    )
                }
            {
                return Err(sdl3::get_error().to_string());
            }
            for label in &layer.labels {
                text(renderer, label, scale);
            }
        }
        Ok(())
    }
}

/// SDL's built-in 8 px monospace font: tabular by construction, so digits
/// never jitter. Integer scales keep the bitmap crisp.
fn text(renderer: *mut sys::render::SDL_Renderer, label: &Label, scale: f32) {
    let Ok(s) = CString::new(label.text.as_str()) else { return };
    let k = label.size / sys::render::SDL_DEBUG_TEXT_FONT_CHARACTER_SIZE as f32 * scale;
    let (x, y) = (label.left() * scale / k, label.y * scale / k);
    // SAFETY: live renderer, NUL-terminated string; scale is restored after.
    unsafe {
        sys::render::SDL_SetRenderScale(renderer, k, k);
        if label.halo {
            // Outline: the glyphs drawn dark one font pixel out in each
            // direction, so text reads over any backdrop.
            let Color { r, g, b, a } = board::RUNNING.outline;
            sys::render::SDL_SetRenderDrawColorFloat(renderer, r, g, b, a);
            for (dx, dy) in [(-1.0, 0.0), (1.0, 0.0), (0.0, -1.0), (0.0, 1.0)] {
                sys::render::SDL_RenderDebugText(renderer, x + dx * 0.5, y + dy * 0.5, s.as_ptr());
            }
        }
        let Color { r, g, b, a } = label.color;
        sys::render::SDL_SetRenderDrawColorFloat(renderer, r, g, b, a);
        sys::render::SDL_RenderDebugText(renderer, x, y, s.as_ptr());
        sys::render::SDL_SetRenderScale(renderer, 1.0, 1.0);
    }
}
